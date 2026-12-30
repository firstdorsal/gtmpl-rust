use crate::funcs::refuse_past_output_limit;
use crate::{FuncError, Value};
use regex::Regex;
use regex_automata::hybrid::dfa::{Cache, DFA};
use regex_automata::Input;
use std::time::Instant;

/// The bytes every regex call may read, whatever the length of its text.
const WORK_FLOOR: usize = 1 << 28;
/// And how many times over it may read the text on top of that.
const WORK_PER_TEXT_BYTE: usize = 8;

/// Stops a call that visits match after match and does far more work than its text is
/// long. One search is linear in the text, but finding all matches is not:
/// `.*[^A-Z]|[A-Z]` reads to the end of the text for every single letter.
///
/// What is counted is the bytes the searches read and the bytes of replacement expanded,
/// so a call succeeds or fails the same way on every machine. The budget goes with
/// [`function_output`](crate::Limits::function_output): lifting that lifts it. The
/// render's [`deadline`](crate::Limits::deadline) is honoured as well.
struct Work<'t> {
    function: &'static str,
    pattern: &'t str,
    text: &'t str,
    deadline: Option<Instant>,
    left: Option<usize>,
    /// Where the next search begins.
    from: usize,
    scans: Option<Scans>,
}

impl<'t> Work<'t> {
    fn new(function: &'static str, pattern: &'t str, text: &'t str) -> Work<'t> {
        let left = crate::limits::active()
            .function_output
            .map(|_| WORK_FLOOR.saturating_add(text.len().saturating_mul(WORK_PER_TEXT_BYTE)));
        Work {
            function,
            pattern,
            text,
            deadline: crate::limits::expires(),
            left,
            from: 0,
            scans: None,
        }
    }

    fn check_time(&self) -> Result<(), FuncError> {
        match self.deadline {
            Some(deadline) if Instant::now() >= deadline => Err(FuncError::Generic(format!(
                "{}: did not finish within the deadline",
                self.function
            ))),
            _ => Ok(()),
        }
    }

    fn spend(&mut self, bytes: usize) -> Result<(), FuncError> {
        if let Some(left) = self.left {
            self.left = Some(left.checked_sub(bytes).ok_or_else(|| {
                FuncError::Generic(format!(
                    "{}: the pattern does too much work on this text",
                    self.function
                ))
            })?);
        }
        Ok(())
    }

    /// Accounts for the search that found `found`.
    fn matched(&mut self, found: regex::Match<'_>) -> Result<(), FuncError> {
        self.check_time()?;
        let from = self.from;
        // After an empty match the next search begins a character further on.
        self.from = if found.is_empty() {
            character_after(self.text, found.end())
        } else {
            found.end()
        };

        // Every search reading the whole text, and twice, still fits the budget for a
        // short one, which is then not worth measuring.
        let length = self.text.len().saturating_add(1);
        let worst = length.saturating_mul(length).saturating_mul(2);
        if self.left.is_none_or(|left| worst <= left) {
            return Ok(());
        }
        let scans = match &mut self.scans {
            Some(scans) => scans,
            empty => empty.insert(Scans::new(self.pattern)?),
        };
        let mut read = scans.length(self.text, from);
        // An empty match right behind the previous one is passed over, and the search
        // goes again from the next character.
        if scans.matches_empty && found.start() > from {
            let next = character_after(self.text, from);
            read = read.saturating_add(scans.length(self.text, next));
        }
        self.spend(read)
    }
}

fn character_after(text: &str, at: usize) -> usize {
    let step = text
        .get(at..)
        .and_then(|rest| rest.chars().next())
        .map_or(1, char::len_utf8);
    at + step
}

/// How far into a text a search has to read before its match is settled, which the
/// `regex` crate does not say. A lazy DFA over the same pattern dies at that point.
struct Scans {
    dfa: DFA,
    cache: Cache,
    matches_empty: bool,
}

impl Scans {
    fn new(pattern: &str) -> Result<Scans, FuncError> {
        let dfa = DFA::builder()
            .configure(DFA::config().skip_cache_capacity_check(true))
            .build(pattern)
            // Not expected for a pattern the `regex` crate has accepted.
            .map_err(|e| FuncError::Generic(format!("Invalid regex: {e}")))?;
        Ok(Scans {
            cache: dfa.create_cache(),
            matches_empty: dfa.get_nfa().has_empty(),
            dfa,
        })
    }

    /// The bytes a search beginning at `from` reads.
    fn length(&mut self, text: &str, from: usize) -> usize {
        let rest = text.as_bytes().get(from..).unwrap_or_default();
        self.until_dead(text, from, rest).unwrap_or(rest.len())
    }

    /// `None` if the automaton gave up.
    fn until_dead(&mut self, text: &str, from: usize, rest: &[u8]) -> Option<usize> {
        let input = Input::new(text).range(from.min(text.len())..);
        let mut state = self.dfa.start_state_forward(&mut self.cache, &input).ok()?;
        for (at, &byte) in rest.iter().enumerate() {
            state = self.dfa.next_state(&mut self.cache, state, byte).ok()?;
            if state.is_tagged() {
                if state.is_dead() {
                    return Some(at + 1);
                }
                if state.is_quit() {
                    return None;
                }
            }
        }
        Some(rest.len())
    }
}

/// A regex compiled from a template's pattern, and the pattern it was compiled from.
///
/// Go's `\d`, `\s`, `\w` and `\b` know ASCII only, while the `regex` crate's know all
/// of Unicode: `^\d+$` would accept `١٢`. They are written out as what Go means, as
/// are `\Q…\E` and the characters that only the `regex` crate reads as set syntax.
fn compile(pattern: &str) -> Result<(Regex, String), FuncError> {
    let pattern = as_go_reads(pattern)?;
    let re =
        Regex::new(&pattern).map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;
    Ok((re, pattern))
}

fn as_go_reads(pattern: &str) -> Result<String, FuncError> {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars().peekable();
    let mut in_class = false;
    while let Some(c) = chars.next() {
        if c != '\\' {
            match c {
                '[' if !in_class => {
                    in_class = true;
                    out.push('[');
                    // A `]` right at the start is a member, not the end.
                    if chars.next_if_eq(&'^').is_some() {
                        out.push('^');
                    }
                    if chars.next_if_eq(&']').is_some() {
                        out.push_str(r"\]");
                    }
                }
                // `[:alpha:]` is a named class in both. Go reads `[:` as one only
                // where a `:]` follows; any other `[` is a member.
                '[' => match named_class(chars.clone().collect::<String>().as_str())? {
                    Some(length) => {
                        out.push('[');
                        out.extend(chars.by_ref().take(length));
                    }
                    None => out.push_str(r"\["),
                },
                ']' if in_class => {
                    in_class = false;
                    out.push(']');
                }
                '&' | '~' if in_class => {
                    out.push('\\');
                    out.push(c);
                }
                '-' if in_class && chars.peek() == Some(&'-') => out.push_str(r"\-"),
                _ => out.push(c),
            }
            continue;
        }
        // Taken in pairs, so that the `d` of `\\d` stays a letter. Each replacement
        // also stands inside a class, where the `regex` crate allows nesting.
        match chars.next() {
            Some('d') => out.push_str("[0-9]"),
            Some('D') => out.push_str("[^0-9]"),
            // Written without a space, which `(?x)` would drop.
            Some('s') => out.push_str(r"[\t\n\f\r\x20]"),
            Some('S') => out.push_str(r"[^\t\n\f\r\x20]"),
            Some('w') => out.push_str("[0-9A-Za-z_]"),
            Some('W') => out.push_str("[^0-9A-Za-z_]"),
            Some(boundary @ ('b' | 'B')) => {
                out.push_str("(?-u:\\");
                out.push(boundary);
                out.push(')');
                // Go has no `\b{start}`: a brace not followed by a count is literal.
                if chars.next_if_eq(&'{').is_some() {
                    let counted = chars.peek().is_some_and(char::is_ascii_digit);
                    out.push_str(if counted { "{" } else { r"\{" });
                }
            }
            // Literal text up to `\E`, or to the end.
            Some('Q') if !in_class => {
                let mut literal = String::new();
                while let Some(quoted) = chars.next() {
                    if quoted == '\\' && chars.next_if_eq(&'E').is_some() {
                        break;
                    }
                    literal.push(quoted);
                }
                // Not grouped: as in Go, a repeat after `\E` takes the last character.
                out.push_str(&regex::escape(&literal));
            }
            // Punctuation to Go, word boundaries to the `regex` crate.
            Some(angle @ ('<' | '>')) => out.push(angle),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Ok(out)
}

/// The length of the `:name:]` that `rest` starts with, after a `[` in a class.
fn named_class(rest: &str) -> Result<Option<usize>, FuncError> {
    let Some((name, _)) = rest
        .strip_prefix(':')
        .and_then(|rest| rest.split_once(":]"))
    else {
        return Ok(None);
    };
    match name.strip_prefix('^').unwrap_or(name) {
        "alnum" | "alpha" | "ascii" | "blank" | "cntrl" | "digit" | "graph" | "lower" | "print"
        | "punct" | "space" | "upper" | "word" | "xdigit" => Ok(Some(name.len() + 3)),
        _ => Err(FuncError::Generic(format!(
            "Invalid regex: invalid character class [:{name}:]"
        ))),
    }
}

/// Match a regex pattern
pub fn regex_match(args: &[Value]) -> Result<Value, FuncError> {
    let pattern = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;
    let text = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let pattern_str = pattern.to_string();
    let text_str = text.to_string();

    let (re, _) = compile(&pattern_str)?;

    Ok(Value::Bool(re.is_match(&text_str)))
}

/// Match a regex pattern (must version)
pub fn must_regex_match(args: &[Value]) -> Result<Value, FuncError> {
    regex_match(args)
}

/// Find all matches
pub fn regex_find_all(args: &[Value]) -> Result<Value, FuncError> {
    let pattern = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let text = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let count = args.get(2).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;

    let pattern_str = pattern.to_string();
    let text_str = text.to_string();
    let count_num = count
        .to_string()
        .parse::<i32>()
        .map_err(|_| FuncError::Generic("Count must be a number".to_string()))?;

    let (re, pattern_str) = compile(&pattern_str)?;

    let mut work = Work::new("regexFindAll", &pattern_str, &text_str);
    let mut matches = Vec::new();
    // A negative count means all of them.
    for found in re
        .find_iter(&text_str)
        .take(usize::try_from(count_num).unwrap_or(usize::MAX))
    {
        work.matched(found)?;
        matches.push(Value::String(found.as_str().to_string()));
    }

    Ok(Value::Array(matches))
}

/// Find all matches (must version)
pub fn must_regex_find_all(args: &[Value]) -> Result<Value, FuncError> {
    regex_find_all(args)
}

/// Find first match
pub fn regex_find(args: &[Value]) -> Result<Value, FuncError> {
    let pattern = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;
    let text = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let pattern_str = pattern.to_string();
    let text_str = text.to_string();

    let (re, _) = compile(&pattern_str)?;

    let result = re
        .find(&text_str)
        .map(|m| Value::String(m.as_str().to_string()))
        .unwrap_or(Value::String(String::new()));

    Ok(result)
}

/// Find first match (must version)
pub fn must_regex_find(args: &[Value]) -> Result<Value, FuncError> {
    regex_find(args)
}

/// Replace all matches, expanding `$1` and `${name}` in the replacement. As in Sprig:
/// `regexReplaceAll regex text replacement`.
pub fn regex_replace_all(args: &[Value]) -> Result<Value, FuncError> {
    replace_all(args, false)
}

fn replace_all(args: &[Value], literal: bool) -> Result<Value, FuncError> {
    let [pattern, text, replacement] = args else {
        return Err(FuncError::ExactlyXArgs(
            "This function requires exactly 3 arguments.".to_string(),
            3,
        ));
    };

    let (re, pattern) = compile(&pattern.to_string())?;

    replace_within_budget(
        &re,
        &pattern,
        &text.to_string(),
        &replacement.to_string(),
        literal,
    )
    .map(Value::String)
}

/// `Regex::replace_all`, refusing an output past
/// [`Limits::function_output`](crate::Limits::function_output) while building it: the
/// length of the text, the matches and the replacement multiply.
#[expect(
    clippy::string_slice,
    reason = "match boundaries of a `&str` regex are character boundaries"
)]
fn replace_within_budget(
    re: &Regex,
    pattern: &str,
    text: &str,
    replacement: &str,
    literal: bool,
) -> Result<String, FuncError> {
    // Expanded one reference at a time, so that the length is checked before the next
    // one adds up to another whole match.
    let pieces = if literal {
        Vec::new()
    } else {
        split_at_references(replacement)
    };
    let mut work = Work::new("regexReplaceAll", pattern, text);
    // The bytes of replacement expanded since the time was last looked at.
    let mut expanded = 0;
    let mut out = String::new();
    let mut copied = 0;
    for captures in re.captures_iter(text) {
        let Some(found) = captures.get(0) else {
            continue;
        };
        work.matched(found)?;
        out.push_str(&text[copied..found.start()]);
        if literal {
            out.push_str(replacement);
            refuse_past_output_limit("regexReplaceAll", out.len())?;
        }
        for piece in &pieces {
            captures.expand(piece, &mut out);
            refuse_past_output_limit("regexReplaceAll", out.len())?;
            // A reference to an empty group writes nothing, so neither the output
            // limit nor the number of matches bounds this.
            work.spend(piece.len())?;
            expanded += piece.len();
            if expanded >= 4096 {
                expanded = 0;
                work.check_time()?;
            }
        }
        copied = found.end();
    }
    out.push_str(&text[copied..]);
    refuse_past_output_limit("regexReplaceAll", out.len())?;
    Ok(out)
}

/// Cuts a replacement so that no piece holds more than one group reference and
/// expanding the pieces one after another gives what expanding the whole would.
fn split_at_references(replacement: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = replacement;
    // Once no `}` is left there is no point in looking for one again, which for a
    // replacement full of `${` would be the whole rest every time.
    let mut may_close = true;
    while !rest.is_empty() {
        let end = if rest.starts_with("$$") {
            2
        } else if let Some(closing) = (may_close && rest.starts_with("${"))
            .then(|| {
                let closing = rest.find('}');
                may_close = closing.is_some();
                closing
            })
            .flatten()
        {
            closing + 1
        } else {
            // Up to the next `$`, not counting one this piece starts with.
            let skipped = usize::from(rest.starts_with('$'));
            rest.match_indices('$')
                .map(|(at, _)| at)
                .find(|at| *at >= skipped)
                .unwrap_or(rest.len())
        };
        let (piece, after) = rest.split_at(end);
        pieces.push(piece);
        rest = after;
    }
    pieces
}

/// Replace all matches (must version)
pub fn must_regex_replace_all(args: &[Value]) -> Result<Value, FuncError> {
    regex_replace_all(args)
}

/// Replace all matches, taking the replacement as it is, `$` included
pub fn regex_replace_all_literal(args: &[Value]) -> Result<Value, FuncError> {
    replace_all(args, true)
}

/// Replace all matches literally (must version)
pub fn must_regex_replace_all_literal(args: &[Value]) -> Result<Value, FuncError> {
    regex_replace_all_literal(args)
}

/// Go's `Regexp.Split`: a negative count gives every piece, a positive one at most
/// that many, the last being the rest of the text, and zero none. An empty match at the
/// very start or end of the text does not make a piece of its own.
#[expect(
    clippy::string_slice,
    reason = "match boundaries of a `&str` regex are character boundaries"
)]
fn split_as_go(re: &Regex, pattern: &str, text: &str, count: i32) -> Result<Vec<Value>, FuncError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if !pattern.is_empty() && text.is_empty() {
        return Ok(vec![Value::String(String::new())]);
    }
    let count = usize::try_from(count).ok();

    let mut work = Work::new("regexSplit", re.as_str(), text);
    let mut pieces = Vec::new();
    let (mut begin, mut end) = (0, 0);
    for found in re.find_iter(text).take(count.unwrap_or(usize::MAX)) {
        work.matched(found)?;
        if count.is_some_and(|count| pieces.len() == count - 1) {
            break;
        }
        end = found.start();
        if found.end() != 0 {
            pieces.push(Value::String(text[begin..end].to_string()));
        }
        begin = found.end();
    }
    if end != text.len() {
        pieces.push(Value::String(text[begin..].to_string()));
    }
    Ok(pieces)
}

/// Split string by regex
pub fn regex_split(args: &[Value]) -> Result<Value, FuncError> {
    let pattern = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let text = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let count = args.get(2).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;

    let pattern_str = pattern.to_string();
    let text_str = text.to_string();
    let count_num = count
        .to_string()
        .parse::<i32>()
        .map_err(|_| FuncError::Generic("Count must be a number".to_string()))?;

    let (re, _) = compile(&pattern_str)?;

    // The pattern as written: `\Q` alone is not empty to Go, though it matches as if.
    let splits = split_as_go(&re, &pattern_str, &text_str, count_num)?;

    Ok(Value::Array(splits))
}

/// Split string by regex (must version)
pub fn must_regex_split(args: &[Value]) -> Result<Value, FuncError> {
    regex_split(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_regex_match() {
        let result = regex_match(&[
            Value::String("^h.*o$".to_string()),
            Value::String("hello".to_string()),
        ])
        .unwrap();
        assert_eq!(result, Value::Bool(true));

        let result = regex_match(&[
            Value::String("^h.*o$".to_string()),
            Value::String("world".to_string()),
        ])
        .unwrap();
        assert_eq!(result, Value::Bool(false));
    }

    #[test]
    fn test_regex_find() {
        let result = regex_find(&[
            Value::String("[0-9]+".to_string()),
            Value::String("abc123def".to_string()),
        ])
        .unwrap();
        assert_eq!(result.to_string(), "123");
    }

    #[test]
    fn test_regex_replace_all() {
        let result = regex_replace_all(&[
            Value::String("[0-9]".to_string()),
            Value::String("abc123def456".to_string()),
            Value::String("x".to_string()),
        ])
        .unwrap();
        assert_eq!(result.to_string(), "abcxxxdefxxx");
    }

    /// Expanding piece by piece has to mean the same as expanding at once.
    #[test]
    fn a_replacement_is_cut_between_references() {
        const PARTS: [&str; 9] = ["$", "{", "}", "1", "a", "é", " ", "0", "name"];
        let re = Regex::new("(?P<name>b)(a*)").unwrap();
        let text = "xbaaybz";
        let mut replacements = vec![String::new()];
        for _ in 0..5 {
            replacements = replacements
                .iter()
                .flat_map(|start| PARTS.iter().map(move |part| format!("{start}{part}")))
                .collect();
            for replacement in &replacements {
                assert_eq!(
                    replace_within_budget(&re, "(?P<name>b)(a*)", text, replacement, false)
                        .unwrap(),
                    re.replace_all(text, replacement.as_str()),
                    "{replacement:?}"
                );
            }
        }
    }

    /// The measured length of a search is never short of what a search needs, which
    /// is at least up to the end of its match.
    #[test]
    fn a_scan_reaches_at_least_the_end_of_the_match() {
        let texts = ["", "abc abd", "über a1 éb  xab\nab", "aaaaXaaaa", "ß ss ſ"];
        for pattern in [
            "a",
            "a+?",
            ".*X|a",
            r"\b\w+\b",
            r"\bab",
            r"é\b",
            "(?m)^a.*$",
            "a*",
            "",
            r"\B",
            "(?i)S+",
            "x|.*[^a]",
        ] {
            let (re, pattern) = compile(pattern).unwrap();
            let mut scans = Scans::new(&pattern).unwrap();
            for text in texts {
                for (from, _) in text.char_indices() {
                    let Some(found) = re.find_at(text, from) else {
                        continue;
                    };
                    let read = scans.length(text, from);
                    assert!(
                        from + read >= found.end(),
                        "{pattern:?} on {text:?} from {from}: {read}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_scan_stops_where_the_match_is_settled() {
        let length = |pattern: &str, text: &str| {
            let (_, pattern) = compile(pattern).unwrap();
            Scans::new(&pattern).unwrap().length(text, 0)
        };
        // The automaton learns of a match a byte late, and of the end one later.
        assert_eq!(length("ab", "abxxxxxxxx"), 4);
        // A word boundary beside letters outside ASCII.
        assert!(length(r"\b\w+\b", "über alles und noch viel mehr") <= 8);
        assert_eq!(length(".*[^A-Z]|[A-Z]", &"A".repeat(1000)), 1000);
    }

    #[test]
    fn test_regex_find_all() {
        let result = regex_find_all(&[
            Value::String("[0-9]+".to_string()),
            Value::String("abc123def456".to_string()),
            Value::Number((-1).into()),
        ])
        .unwrap();

        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 2);
            assert_eq!(arr[0].to_string(), "123");
            assert_eq!(arr[1].to_string(), "456");
        } else {
            panic!("Expected array");
        }
    }

    #[test]
    fn test_regex_split() {
        let result = regex_split(&[
            Value::String(",".to_string()),
            Value::String("a,b,c".to_string()),
            Value::Number((-1).into()),
        ])
        .unwrap();

        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 3);
            assert_eq!(arr[0].to_string(), "a");
            assert_eq!(arr[1].to_string(), "b");
            assert_eq!(arr[2].to_string(), "c");
        } else {
            panic!("Expected array");
        }
    }
}

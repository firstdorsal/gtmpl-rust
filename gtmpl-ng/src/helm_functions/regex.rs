use crate::funcs::refuse_past_output_limit;
use crate::{FuncError, Value};
use regex::Regex;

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

    let re = Regex::new(&pattern_str)
        .map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;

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

    let re = Regex::new(&pattern_str)
        .map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;

    let matches: Vec<Value> = re
        .find_iter(&text_str)
        .take(if count_num < 0 {
            usize::MAX
        } else {
            usize::try_from(count_num).unwrap_or(usize::MAX)
        })
        .map(|m| Value::String(m.as_str().to_string()))
        .collect();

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

    let re = Regex::new(&pattern_str)
        .map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;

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

    let re = Regex::new(&pattern.to_string())
        .map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;

    replace_within_budget(&re, &text.to_string(), &replacement.to_string(), literal)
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
    let mut out = String::new();
    let mut copied = 0;
    for captures in re.captures_iter(text) {
        let Some(found) = captures.get(0) else {
            continue;
        };
        out.push_str(&text[copied..found.start()]);
        if literal {
            out.push_str(replacement);
            refuse_past_output_limit("regexReplaceAll", out.len())?;
        }
        for piece in &pieces {
            captures.expand(piece, &mut out);
            refuse_past_output_limit("regexReplaceAll", out.len())?;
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
    while !rest.is_empty() {
        let end = if rest.starts_with("$$") {
            2
        } else if let Some(closing) = rest.starts_with("${").then(|| rest.find('}')).flatten() {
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

    let re = Regex::new(&pattern_str)
        .map_err(|e| FuncError::Generic(format!("Invalid regex: {}", e)))?;

    let splits: Vec<Value> = if count_num < 0 {
        re.split(&text_str)
            .map(|s| Value::String(s.to_string()))
            .collect()
    } else {
        re.splitn(&text_str, usize::try_from(count_num).unwrap_or(usize::MAX))
            .map(|s| Value::String(s.to_string()))
            .collect()
    };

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
                    replace_within_budget(&re, text, replacement, false).unwrap(),
                    re.replace_all(text, replacement.as_str()),
                    "{replacement:?}"
                );
            }
        }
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

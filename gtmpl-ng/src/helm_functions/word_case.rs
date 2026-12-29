//! The case conversions of the Go libraries Sprig builds on, `strings`, `xstrings` and
//! `goutils`, which work one character at a time and by Unicode general category.

use unicode_general_category::{get_general_category, GeneralCategory};

/// Go's `unicode.ToUpper`, a mapping from one character to one.
fn to_upper(c: char) -> char {
    match c {
        // Greek with an iota below: the full upper case is two characters.
        '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' => {
            char::from_u32(u32::from(c) + 8).unwrap_or(c)
        }
        '\u{1fb3}' => '\u{1fbc}',
        '\u{1fc3}' => '\u{1fcc}',
        '\u{1ff3}' => '\u{1ffc}',
        _ => {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(single), None) => single,
                _ => c,
            }
        }
    }
}

/// Go's `unicode.ToTitle`.
pub(super) fn to_title(c: char) -> char {
    match c {
        // The digraphs have a title case of their own, between upper and lower.
        '\u{1c4}'..='\u{1c6}' => '\u{1c5}',
        '\u{1c7}'..='\u{1c9}' => '\u{1c8}',
        '\u{1ca}'..='\u{1cc}' => '\u{1cb}',
        '\u{1f1}'..='\u{1f3}' => '\u{1f2}',
        // Georgian has an upper case that title case does not use.
        '\u{10d0}'..='\u{10ff}' => c,
        _ => to_upper(c),
    }
}

/// Go's `unicode.ToLower`.
fn to_lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn is_upper(c: char) -> bool {
    get_general_category(c) == GeneralCategory::UppercaseLetter
}

fn is_letter(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(c),
        UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
    )
}

fn is_number(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(c),
        DecimalNumber | LetterNumber | OtherNumber
    )
}

fn is_punctuation(c: char) -> bool {
    use GeneralCategory::*;
    matches!(
        get_general_category(c),
        ConnectorPunctuation
            | DashPunctuation
            | OpenPunctuation
            | ClosePunctuation
            | InitialPunctuation
            | FinalPunctuation
            | OtherPunctuation
    )
}

/// A letter that words are made of; Chinese characters are not.
fn is_alphabet(c: char) -> bool {
    is_letter(c)
        && !matches!(c, '\u{3400}'..='\u{4d85}' | '\u{4e00}'..='\u{9fcc}' | '\u{20000}'..='\u{2b81d}')
}

fn is_connector(c: char) -> bool {
    c == '-' || c == '_' || c.is_whitespace()
}

/// `xstrings.ToPascalCase`.
pub(super) fn to_pascal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();

    // Leading connectors stay.
    let mut current = None;
    for c in chars.by_ref() {
        if !is_connector(c) {
            current = Some(c);
            break;
        }
        out.push(c);
    }
    let Some(first) = current else {
        // Of nothing but connectors, Go writes the last one twice.
        out.extend(text.chars().next_back());
        return out;
    };

    // Whether the word so far began in upper case, so that the rest of a run of upper
    // case is put into lower case.
    let mut upper_run = is_upper(first);
    let mut current = to_upper(first);
    for next in chars {
        let previous = current;
        current = next;
        if is_connector(current) && is_connector(previous) {
            out.push(previous);
            continue;
        }
        if is_connector(previous) {
            upper_run = is_upper(current);
            current = to_upper(current);
        } else {
            if upper_run {
                if is_upper(current) {
                    current = to_lower(current);
                } else {
                    upper_run = false;
                }
            }
            out.push(previous);
        }
    }
    out.push(current);
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Number,
    UpperCase,
    Alphabet,
    Connector,
    Punctuation,
    Other,
}

/// The kind of the word `text` begins with and how many characters it has.
fn next_word(text: &[char]) -> Option<(Word, usize)> {
    let &first = text.first()?;
    // The characters from `at` for which `belongs` holds.
    let run = |at: usize, belongs: &dyn Fn(char) -> bool| {
        text[at..].iter().take_while(|c| belongs(**c)).count()
    };
    Some(if is_connector(first) {
        (Word::Connector, 1 + run(1, &is_connector))
    } else if is_punctuation(first) {
        (Word::Punctuation, 1 + run(1, &is_punctuation))
    } else if is_upper(first) {
        let length = match text.get(1) {
            Some(&second) if is_upper(second) => {
                let length = 2 + run(2, &is_upper);
                // In "HTTPStatus" the "S" begins the next word.
                match text.get(length) {
                    Some(&after) if is_alphabet(after) => length - 1,
                    _ => length,
                }
            }
            Some(&second) if is_alphabet(second) => 2 + run(2, &|c| is_alphabet(c) && !is_upper(c)),
            _ => 1,
        };
        (Word::UpperCase, length)
    } else if is_alphabet(first) {
        (
            Word::Alphabet,
            1 + run(1, &|c| is_alphabet(c) && !is_upper(c)),
        )
    } else if is_number(first) {
        (Word::Number, 1 + run(1, &is_number))
    } else {
        let other = |c| !(is_connector(c) || is_alphabet(c) || is_number(c) || is_punctuation(c));
        (Word::Other, 1 + run(1, &other))
    })
}

/// `xstrings.ToSnakeCase` and `ToKebabCase`: the words in lower case with `connector`
/// between them.
pub(super) fn to_lower_words(text: &str, connector: char) -> String {
    let text: Vec<char> = text.chars().collect();
    let mut rest = text.as_slice();
    // The next word and its kind, taken off `rest`.
    let mut take = || {
        next_word(rest).map(|(kind, length)| {
            let (word, after) = rest.split_at(length);
            rest = after;
            (kind, word)
        })
    };
    let mut out = String::new();
    let write = |out: &mut String, (kind, word): (Word, &[char])| {
        out.extend(word.iter().map(|&c| match kind {
            Word::UpperCase | Word::Connector if is_connector(c) => connector,
            Word::UpperCase if is_upper(c) => to_lower(c),
            _ => c,
        }));
    };
    let continues = |kind: Word| matches!(kind, Word::Alphabet | Word::Number);
    let separated = |kind: Word| matches!(kind, Word::Connector | Word::Punctuation);

    let Some(mut current) = take() else {
        return out;
    };
    while let Some(mut following) = take() {
        let previous = current;
        if previous.0 != Word::Connector {
            write(&mut out, previous);
        }
        match previous.0 {
            Word::Number => {
                let mut next = Some(following);
                while let Some(word) = next.filter(|word| continues(word.0)) {
                    write(&mut out, word);
                    next = take();
                }
                let Some(word) = next else { return out };
                if !separated(word.0) {
                    out.push(connector);
                }
                following = word;
            }
            Word::Connector => write(&mut out, previous),
            Word::Punctuation => {}
            _ if following.0 != Word::Number => {
                if !separated(following.0) {
                    out.push(connector);
                }
            }
            _ => {
                // A number goes with the word before it, "Bld4Floor" is "bld4_floor",
                // unless lower case follows, "HTTP2xx" is "http_2xx".
                let number = following;
                if let Some(after) = take() {
                    if after.0 != Word::Alphabet {
                        write(&mut out, number);
                        if !separated(after.0) {
                            out.push(connector);
                        }
                        following = after;
                    } else {
                        out.push(connector);
                        write(&mut out, number);
                        let mut next = Some(after);
                        while let Some(word) = next.filter(|word| continues(word.0)) {
                            write(&mut out, word);
                            next = take();
                        }
                        let Some(word) = next else { return out };
                        if !separated(word.0) {
                            out.push(connector);
                        }
                        following = word;
                    }
                } else {
                    following = number;
                }
            }
        }
        current = following;
    }
    write(&mut out, current);
    out
}

/// `goutils.SwapCase`.
pub(super) fn swap(text: &str) -> String {
    let mut word_start = true;
    text.chars()
        .map(|c| match get_general_category(c) {
            GeneralCategory::UppercaseLetter | GeneralCategory::TitlecaseLetter => {
                word_start = false;
                to_lower(c)
            }
            GeneralCategory::LowercaseLetter => {
                if std::mem::take(&mut word_start) {
                    to_title(c)
                } else {
                    to_upper(c)
                }
            }
            _ => {
                word_start = c.is_whitespace();
                c
            }
        })
        .collect()
}

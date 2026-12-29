use gtmpl_value_ng::NumberKind;
use gtmpl_value_ng::Value;
use std::char;

#[expect(
    clippy::string_slice,
    reason = "cuts off the ASCII quotes checked above"
)]
pub fn unquote_char(s: &str, quote: char) -> Option<char> {
    if s.len() < 2 || !s.starts_with(quote) || !s.ends_with(quote) {
        return None;
    }
    let raw = &s[1..s.len() - 1];
    // A lone `\xNN` or `\NNN` names a code point here, not a byte of UTF-8 as it does
    // in a string.
    if let Some((byte, length)) = byte_escape(raw) {
        if length == raw.len() {
            return Some(char::from(byte));
        }
    }
    match unqote(raw) {
        Some((c, l)) => {
            // One escape run can decode to several characters, as in `'\x41\x42'`.
            if l == raw.len() && c.chars().count() == 1 {
                c.chars().next()
            } else {
                None
            }
        }
        _ => None,
    }
}

#[expect(
    clippy::string_slice,
    reason = "cuts off the ASCII quotes and advances by decoded lengths"
)]
pub fn unquote_str(s: &str) -> Option<String> {
    if s.len() < 2 {
        return None;
    }
    let quote = s.get(0..1)?;
    if !s.ends_with(quote) {
        return None;
    }
    let mut r = String::new();
    let raw = &s[1..s.len() - 1];
    // A raw string has no escapes; like Go, only its carriage returns are dropped.
    if quote == "`" {
        return Some(raw.replace('\r', ""));
    }
    let mut i = 0;
    while i < raw.len() {
        match unqote(&raw[i..]) {
            Some((c, len)) => {
                r += &c;
                i += len;
            }
            None => return None,
        }
    }
    Some(r)
}

fn unqote(raw: &str) -> Option<(String, usize)> {
    if !raw.starts_with('\\') {
        return get_char(raw);
    }
    // Every escape starts with two ASCII characters; anything else is malformed.
    match raw.get(..2)? {
        r"\x" | r"\0" | r"\1" | r"\2" | r"\3" => extract_bytes(raw),
        r"\U" => extract_bytes_u32(raw),
        r"\u" => extract_bytes_u16(raw),
        r"\a" => Some(('\u{0007}'.to_string(), 2)),
        r"\b" => Some(('\u{0008}'.to_string(), 2)),
        r"\f" => Some(('\u{000C}'.to_string(), 2)),
        r"\n" => Some(('\n'.to_string(), 2)),
        r"\r" => Some(('\r'.to_string(), 2)),
        r"\t" => Some(('\t'.to_string(), 2)),
        r"\v" => Some(('\u{000B}'.to_string(), 2)),
        r"\'" => Some(('\''.to_string(), 2)),
        r#"\""# => Some(('\"'.to_string(), 2)),
        r#"\\"# => Some(('\\'.to_string(), 2)),
        _ => None,
    }
}

fn get_char(s: &str) -> Option<(String, usize)> {
    s.char_indices()
        .next()
        .map(|(i, c)| (c.to_string(), i + c.len_utf8()))
}

/// Value of the `digits` hex digits that follow the two-byte prefix of the escape at
/// the start of `s`, or `None` if there are not that many.
fn hex_escape(s: &str, digits: usize) -> Option<u32> {
    let hex = s.get(2..2 + digits)?;
    // `from_str_radix` on its own would also accept a leading `+`.
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

fn extract_bytes_u32(s: &str) -> Option<(String, usize)> {
    hex_escape(s, 8)
        .and_then(char::from_u32)
        .map(|c| (c.to_string(), 10))
}

// The two decoders below take a whole run of escapes at once, because one character
// can be spread over several of them.

fn extract_bytes_u16(s: &str) -> Option<(String, usize)> {
    let mut units = vec![];
    let mut i = 0;
    while let Some(escape) = s.get(i..).filter(|rest| rest.starts_with(r"\u")) {
        units.push(u16::try_from(hex_escape(escape, 4)?).ok()?);
        i += 6;
    }
    String::from_utf16(&units).ok().map(|s| (s, i))
}

/// The byte that the `\xNN` or octal `\NNN` escape at the start of `s` stands for,
/// with the length of the escape.
fn byte_escape(s: &str) -> Option<(u8, usize)> {
    let escape = s.strip_prefix('\\')?;
    let (digits, radix) = match escape.strip_prefix('x') {
        Some(hex) => (hex.get(..2)?, 16),
        None => (escape.get(..3)?, 8),
    };
    // `from_str_radix` on its own would also accept a leading `+`.
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u8::from_str_radix(digits, radix).ok().map(|byte| (byte, 4))
}

fn extract_bytes(s: &str) -> Option<(String, usize)> {
    let mut bytes = vec![];
    let mut i = 0;
    while let Some((byte, length)) = s.get(i..).and_then(byte_escape) {
        bytes.push(byte);
        i += length;
    }
    if bytes.is_empty() {
        return None;
    }
    String::from_utf8(bytes).ok().map(|s| (s, i))
}

/// Whether `val` is *absent*: a lookup that found nothing, which Go represents as an
/// invalid value and renders as `<no value>`.
///
/// Absent is not the same as nil, and the difference is load-bearing. A field access
/// on an absent receiver yields another absent value, however deep the chain, while a
/// field access on nil is an error -- Go draws the same line between an invalid
/// `reflect.Value` and a nil interface. Anything deciding emptiness or truthiness,
/// on the other hand, treats the two alike; use [`is_absent_or_nil`] there.
pub fn is_absent(val: &Value) -> bool {
    matches!(val, Value::NoValue)
}

/// Whether `val` carries no data, either because a lookup found nothing or because it
/// is explicitly nil. This is the right test for emptiness and truthiness; see
/// [`is_absent`] for the cases that have to tell the two apart.
pub fn is_absent_or_nil(val: &Value) -> bool {
    matches!(val, Value::NoValue | Value::Nil)
}

pub fn is_true(val: &Value) -> bool {
    match *val {
        Value::Bool(ref b) => *b,
        Value::String(ref s) => !s.is_empty(),
        Value::Array(ref a) => !a.is_empty(),
        Value::Object(ref o) => !o.is_empty(),
        Value::Map(ref m) => !m.is_empty(),
        Value::Function(_) => true,
        Value::NoValue | Value::Nil => false,
        Value::Number(ref n) => match n.kind() {
            NumberKind::Signed(signed) => signed != 0,
            NumberKind::Unsigned(unsigned) => unsigned != 0,
            // `-0.0` is zero too.
            NumberKind::Float(float) => float != 0.0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unquote_char() {
        let s = "'→'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, Some('→'));
        let s = "'→←'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\xf0\x9f\x92\xa9'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, Some('💩'));
        let s = r"'\xf0\x9f\x92\xa'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\xf0\x9f\x92\xa99'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\u263a'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, Some('☺'));
        let s = r"'\uD83D\uDCA9'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, Some('💩'));
        let s = r"'\uD83\uDCA9'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\uD83D\uDCA9B'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\U0001F4A9'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, Some('💩'));
        let s = r"'\U0001F4A'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
        let s = r"'\U0001F4A99'";
        let c = unquote_char(s, '\'');
        assert_eq!(c, None);
    }

    #[test]
    fn test_unquote_str() {
        let s = r#""Fran & Freddie's Diner""#;
        let u = unquote_str(s);
        assert_eq!(u, Some("Fran & Freddie's Diner".to_owned()));
        let s = r#""Fran & Freddie's Diner\t\u263a""#;
        let u = unquote_str(s);
        assert_eq!(u, Some("Fran & Freddie's Diner\t☺".to_owned()));
    }

    #[test]
    fn test_is_true() {
        let t = Value::from(1i8);
        assert!(is_true(&t));
        let t = Value::from(0u32);
        assert!(!is_true(&t));
    }
}

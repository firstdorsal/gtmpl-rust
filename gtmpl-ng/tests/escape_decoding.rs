//! Decoding of string and character literals (issue #25).
//!
//! Expectations are what Go's `text/template` does with the same template. Deliberately
//! ungated: the decoder is part of the core parser.

mod common;

use gtmpl_ng::Value;
use std::sync::mpsc;
use std::time::Duration;

/// Renders on a second thread, because the failure for an incomplete escape was an
/// endless loop, which has to fail the test instead of stalling it. A panic drops the
/// sender and fails it just the same.
fn render(source: &str) -> Result<String, String> {
    let (sender, receiver) = mpsc::channel();
    let owned = source.to_owned();
    std::thread::spawn(move || sender.send(common::render(&owned, Value::Nil)));
    receiver
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

#[test]
fn malformed_escapes_are_parse_errors() {
    for source in [
        // A multi-byte character inside the hex digits used to panic.
        r#"{{"\x$é?"}}"#,
        r#"{{"\x4é"}}"#,
        r#"{{"\x41\x4é"}}"#,
        r#"{{"\u12é4"}}"#,
        r#"{{"\U0000é000"}}"#,
        r#"{{'\x4é'}}"#,
        // Too few digits used to loop forever.
        r#"{{"\x"}}"#,
        r#"{{"\x4"}}"#,
        r#"{{"a\x"}}"#,
        r#"{{"\x41\x4"}}"#,
        r#"{{"\u"}}"#,
        r#"{{"\u12"}}"#,
        r#"{{"\u263a\u12"}}"#,
        r#"{{"\U0001F6"}}"#,
        r#"{{'\x4'}}"#,
        r#"{{template "\x4"}}"#,
        // A sign is not a hex digit.
        r#"{{"\x+f"}}"#,
        r#"{{"\u+fff"}}"#,
        r#"{{"\U+000FFFF"}}"#,
        // A character constant holds exactly one character.
        r#"{{'\x41\x42'}}"#,
        r#"{{'\u0041\u0042'}}"#,
        r#"{{'ab'}}"#,
        // Octal takes three digits from 000 to 377.
        r#"{{"\1"}}"#,
        r#"{{"\12"}}"#,
        r#"{{"\400"}}"#,
        r#"{{"\128"}}"#,
        // Not UTF-8 on its own.
        r#"{{"\xff"}}"#,
        r#"{{"\377"}}"#,
        r#"{{"\q"}}"#,
        r#"{{"\é"}}"#,
    ] {
        let error = render(source).expect_err(source);
        assert!(error.contains("unable to"), "{source}: {error}");
    }
}

/// An odd number of backslashes does escape the quote, which leaves it unterminated.
#[test]
fn an_odd_number_of_backslashes_escapes_the_quote() {
    for source in [r#"{{"\"}}"#, r#"{{"\\\"}}"#, r"{{'\'}}"] {
        assert!(render(source).is_err(), "{source} was accepted");
    }
}

#[test]
fn every_escape_of_go_is_decoded() {
    for (source, expected) in [
        (r#"{{"\a\b\f\n\r\t\v"}}"#, "\x07\x08\x0c\n\r\t\x0b"),
        (r#"{{"\101\000\102"}}"#, "A\0B"),
        // Octal and hex escapes are bytes of one UTF-8 sequence.
        (r#"{{"\303\xa9!"}}"#, "é!"),
        // On its own in a character constant, one is a code point.
        (r"{{'\a'}}", "7"),
        (r"{{'\101'}}", "65"),
        (r"{{'\xff'}}", "255"),
        (r"{{'\xe9'}}", "233"),
        (r"{{'\377'}}", "255"),
    ] {
        assert_eq!(render(source).as_deref(), Ok(expected), "{source}");
    }
}

/// A template name is a literal like any other.
#[test]
fn template_names_are_decoded() {
    for source in [
        r#"{{define `a\b`}}x{{end}}{{template "a\\b"}}"#,
        r#"{{define "C:\\"}}x{{end}}{{template `C:\`}}"#,
        r#"{{block "\x41" .}}x{{end}}"#,
    ] {
        assert_eq!(render(source).as_deref(), Ok("x"), "{source}");
    }
}

#[test]
fn text_after_an_escape_is_kept() {
    for (source, expected) in [
        (r#"{{"\x41é"}}"#, "Aé"),
        (r#"{{"\x41abcd"}}"#, "Aabcd"),
        (r#"{{"\u263a-plain-text"}}"#, "☺-plain-text"),
        (r#"{{"\U0001F600plain"}}"#, "😀plain"),
        (r#"{{"a\U0001F600\U0001F600"}}"#, "a😀😀"),
        (r#"{{"\xc3\xa9\t\u00e9\x41\U00000042"}}"#, "é\téAB"),
    ] {
        assert_eq!(render(source).as_deref(), Ok(expected), "{source}");
    }
}

#[test]
fn raw_strings_are_taken_literally() {
    for (source, expected) in [
        (r"{{`a\nb`}}", r"a\nb"),
        (r"{{`\d+`}}", r"\d+"),
        (r"{{`\x$é?`}}", r"\x$é?"),
        // Go drops carriage returns from raw strings.
        ("{{`a\r\nb`}}", "a\nb"),
    ] {
        assert_eq!(render(source).as_deref(), Ok(expected), "{source}");
    }
}

/// The lexer took the second backslash of `\\` as escaping the closing quote.
#[test]
fn an_escaped_backslash_does_not_escape_the_closing_quote() {
    for (source, expected) in [
        (r#"{{"\\"}}"#, r"\"),
        (r#"{{"C:\\"}}{{"x"}}"#, r"C:\x"),
        (r#"{{"\\\""}}"#, r#"\""#),
        (r"{{'\\'}}", "92"),
    ] {
        assert_eq!(render(source).as_deref(), Ok(expected), "{source}");
    }
}

/// Every literal made of up to three of these pieces has to parse or fail, neither
/// panic nor hang.
#[test]
fn no_combination_of_escape_pieces_panics_or_hangs() {
    const PIECES: [&str; 16] = [
        r"\", r"\x", r"\u", r"\U", "4", "c3", "D8", "0000", "+", "é", "😀", r"\x41", r"\u263a",
        "'", r"\1", r"\101",
    ];
    let (sender, receiver) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        for a in [""].iter().chain(&PIECES) {
            for b in [""].iter().chain(&PIECES) {
                for c in PIECES {
                    for quote in ['"', '\'', '`'] {
                        let source = format!("{{{{{quote}{a}{b}{c}{quote}}}}}");
                        // Names the source if the next call never returns.
                        eprintln!("{source:?}");
                        let _ = common::render(&source, Value::Nil);
                    }
                }
            }
        }
        sender.send(())
    });
    let outcome = receiver.recv_timeout(Duration::from_secs(120));
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(worker.join().is_ok());
}

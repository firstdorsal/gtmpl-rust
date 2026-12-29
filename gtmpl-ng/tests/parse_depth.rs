//! Deeply nested control structures must report an error rather than exhaust the
//! stack: the parser is recursive descent, and overflowing aborts the process
//! outright, which an untrusted template must not be able to do.

mod common;

use gtmpl_ng::{Template, Value};

fn nested(levels: usize) -> String {
    format!("{}x{}", "{{if 1}}".repeat(levels), "{{end}}".repeat(levels))
}

#[test]
fn nesting_within_the_limit_parses() {
    for levels in [1, 8, 32, 64] {
        let mut template = Template::default();
        assert!(
            template.parse(nested(levels)).is_ok(),
            "{} levels should parse",
            levels
        );
    }
    assert_eq!(common::render(&nested(32), Value::Nil).as_deref(), Ok("x"));
}

#[test]
fn nesting_past_the_limit_is_an_error() {
    for levels in [65, 100, 1_000, 10_000] {
        let mut template = Template::default();
        let error = template
            .parse(nested(levels))
            .expect_err("should be rejected");
        assert!(
            error.to_string().contains("nested more than"),
            "{} levels gave {:?}",
            levels,
            error.to_string()
        );
    }
}

/// The limit counts every construct that opens a body, not just `if`.
#[test]
fn the_limit_covers_every_nesting_construct() {
    for opener in ["{{if 1}}", "{{with 1}}", "{{range .}}", "{{block \"b\" .}}"] {
        let closer = "{{end}}";
        let source = format!("{}x{}", opener.repeat(200), closer.repeat(200));
        let mut template = Template::default();
        assert!(
            template.parse(source).is_err(),
            "200 levels of {} should be rejected",
            opener
        );
    }
}

/// Parentheses and `{{else if}}` recurse without opening a body, and each used to
/// overflow the stack and abort the process. Test threads have 2 MiB, the smallest
/// default there is.
#[test]
fn recursion_outside_of_bodies_is_bounded_too() {
    let parens = |n: usize| format!("{{{{ {}1{} }}}}", "(".repeat(n), ")".repeat(n));
    let chain = |n: usize| format!("{{{{if 0}}}}{}{{{{end}}}}", "{{else if 0}}".repeat(n));
    let unclosed = |n: usize| format!("{{{{ {}", "(".repeat(n));
    // Parentheses at the bottom of the deepest bodies add to their stack use.
    let mixed = |n: usize| {
        format!(
            "{}{}{}",
            "{{if 1}}".repeat(40),
            parens(n),
            "{{end}}".repeat(40)
        )
    };

    assert_eq!(common::render(&parens(96), Value::Nil).as_deref(), Ok("1"));
    assert_eq!(common::render(&chain(99), Value::Nil).as_deref(), Ok(""));
    assert_eq!(common::render(&mixed(36), Value::Nil).as_deref(), Ok("1"));

    for source in [
        parens(97),
        parens(100_000),
        unclosed(100_000),
        chain(190),
        chain(100_000),
        mixed(37),
    ] {
        let error = Template::default()
            .parse(source.as_str())
            .expect_err("should be rejected");
        assert!(error.to_string().contains("nested more than"), "{error}");
    }
    // The most the parser takes is more than rendering descends into.
    assert!(Template::default().parse(chain(189)).is_ok());
    let error = common::render(&chain(100), Value::Nil).expect_err("too deep to render");
    assert!(error.contains("maximum template nesting depth"), "{error}");
}

/// The deepest expression at the bottom of the deepest template recursion rendering
/// allows, so both limits are used up at once.
#[test]
fn a_deep_expression_at_the_deepest_template_level_renders() {
    let parens = format!("{}.{}", "(".repeat(90), ")".repeat(90));
    let calls = format!("{}.{}", "(print ".repeat(90), ")".repeat(90));
    let chained = format!("{}.{}", "(and 1 ".repeat(90), ")".repeat(90));
    // `len` of a string of `. + 1` characters counts up without `add`, which is not a
    // builtin.
    let recursive = |parens: &str, levels: usize| {
        format!(
            "{{{{define \"r\"}}}}{{{{if lt . {levels}}}}}{{{{template \"r\" (len (print (printf \"%0*d\" . 0) \"x\"))}}}}{{{{else}}}}{{{{{parens}}}}}{{{{end}}}}{{{{end}}}}{{{{template \"r\" 1}}}}"
        )
    };
    for expression in [&parens, &calls, &chained] {
        assert_eq!(
            common::render(&recursive(expression, 49), Value::Nil).as_deref(),
            Ok("49"),
            "{expression}"
        );
    }
}

/// A dynamic template name is a pipeline, and so another way to recurse.
#[cfg(feature = "gtmpl_dynamic_template")]
#[test]
fn a_dynamic_template_name_is_bounded_too() {
    let source = |n: usize| format!("{{{{template ({}1{})}}}}", "(".repeat(n), ")".repeat(n));
    assert!(Template::default().parse(source(90)).is_ok());
    let error = Template::default()
        .parse(source(100_000))
        .expect_err("should be rejected");
    assert!(error.to_string().contains("nested more than"), "{error}");
}

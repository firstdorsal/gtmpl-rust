//! Calls whose output is the product of several inputs, or that expand what they are
//! given. Each of these either ran the allocator out or ran for most of a minute.

#![cfg(feature = "all-functions")]

use gtmpl_ng::all_functions::all_functions;
use gtmpl_ng::{Context, Limits, Template, Value};

fn render_with(source: &str, limits: Limits) -> Result<String, String> {
    let mut template = Template::with_limits(limits);
    template.add_funcs(&all_functions());
    template.parse(source).map_err(|e| format!("parse: {e}"))?;
    template
        .render(&Context::from(Value::Nil))
        .map_err(|e| e.to_string())
}

fn render(source: &str) -> Result<String, String> {
    render_with(source, Limits::default())
}

fn assert_too_much(source: &str) {
    let error = render(source).expect_err(source);
    assert!(error.contains("more than"), "{source}: {error}");
}

#[test]
fn printf_bounds_the_sum_of_its_verbs() {
    let literal = format!(r#"{{{{ printf "{}" 1 }}}}"#, "%999999[1]d".repeat(3000));
    assert_too_much(&literal);
    assert_too_much(r#"{{ printf (repeat 90000 "%999999[1]d") 1 }}"#);
    assert_too_much(r#"{{ printf "%999999d" (until 10000) }}"#);
    assert_too_much(r#"{{ printf "%999999v" (fromJson "{\"a\":1,\"b\":2,\"c\":3}") }}"#);
    // Below the bound nothing changes.
    assert_eq!(
        render(r#"{{ printf "%3d|" (until 3) }}"#).unwrap(),
        "[  0   1   2]|"
    );
}

#[test]
fn an_unclosed_argument_index_is_not_searched_for_again_and_again() {
    let started = std::time::Instant::now();
    render(r#"{{ printf (repeat 500000 "%[") }}"#).unwrap();
    // Quadratic took 39 seconds in a release build.
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn a_regex_replacement_bounds_the_product() {
    // Every one of the million matches gets the whole replacement.
    let product = r#"(repeat 1000000 "x") (repeat 1000000 "y")"#;
    for name in [
        "regexReplaceAll",
        "regexReplaceAllLiteral",
        "mustRegexReplaceAll",
        "mustRegexReplaceAllLiteral",
    ] {
        assert_too_much(&format!(r#"{{{{ {name} "" {product} }}}}"#));
    }
    assert_too_much(r#"{{ regexReplaceAll "y+" (repeat 1000 "y") (repeat 100000 "$0") }}"#);
}

/// Sprig's argument order is regex, text, replacement, and only the literal variants
/// leave `$` alone.
#[test]
fn a_regex_replacement_matches_sprig() {
    for (source, expected) in [
        (
            r#"{{ regexReplaceAll "a(x*)b" "-ab-axxb-" "${1}W" }}"#,
            "-W-xxW-",
        ),
        (r#"{{ mustRegexReplaceAll "a(x*)b" "-ab-" "$1" }}"#, "--"),
        (r#"{{ regexReplaceAll "b" "abc" "$$" }}"#, "a$c"),
        (
            r#"{{ regexReplaceAllLiteral "a(x*)b" "-ab-axxb-" "${1}" }}"#,
            "-${1}-${1}-",
        ),
        (r#"{{ mustRegexReplaceAllLiteral "b" "abc" "$$" }}"#, "a$$c"),
    ] {
        assert_eq!(render(source).as_deref(), Ok(expected), "{source}");
    }
}

#[test]
fn yaml_aliases_are_weighed_before_they_are_expanded() {
    assert_too_much(
        r#"{{ fromYaml (print "a: &a " (repeat 500000 "x") "\nb: [" (repeat 10000 "*a,") "]") }}"#,
    );
    // An alias in a key and behind a tag count as well.
    assert_too_much(
        r#"{{ fromYaml (print "a: &a " (repeat 500000 "x") "\nb: !t [*a, {*a : 1}]") }}"#,
    );
    assert_eq!(
        render(r#"{{ (fromYaml "a: &a x\nb: [*a, *a]").b }}"#).unwrap(),
        "[x x]"
    );
    // Without a limit the document is taken as it is.
    let unlimited = render_with(
        r#"{{ len (fromYaml (print "a: &a " (repeat 900000 "x") "\nb: [*a, *a]")).b }}"#,
        Limits::unlimited(),
    );
    assert_eq!(unlimited.unwrap(), "2");
}

#[test]
fn until_step_stops_at_the_end_of_the_number_range() {
    for (source, expected) in [
        (
            "{{ untilStep 9223372036854775802 9223372036854775807 10 }}",
            "[9223372036854775802]",
        ),
        (
            "{{ untilStep -9223372036854775803 -9223372036854775808 -10 }}",
            "[-9223372036854775803]",
        ),
        ("{{ untilStep 0 7 3 }}", "[0 3 6]"),
        ("{{ untilStep 7 0 -3 }}", "[7 4 1]"),
        ("{{ untilStep 0 7 -3 }}", "[]"),
        ("{{ untilStep 7 0 3 }}", "[]"),
    ] {
        assert_eq!(render(source).unwrap(), expected, "{source}");
    }
    // The count is rounded up: 10001 elements are one too many.
    assert_too_much("{{ untilStep 0 30001 3 }}");
    assert_eq!(render("{{ len (untilStep 0 30000 3) }}").unwrap(), "10000");
}

#[test]
fn a_length_past_i64_is_refused() {
    for source in [
        r#"{{ indent 18446744073709551615 "x" }}"#,
        r#"{{ nindent 18446744073709551615 "x" }}"#,
        "{{ randAlphaNum 18446744073709551615 }}",
        "{{ randAlpha 18446744073709551615 }}",
        "{{ randNumeric 18446744073709551615 }}",
        "{{ randAscii 18446744073709551615 }}",
    ] {
        assert!(render(source).is_err(), "{source}");
    }
}

#[test]
fn a_huge_code_point_precision_does_not_panic() {
    assert_eq!(
        render(r#"{{ len (printf "%.70000U" 1) }}"#).unwrap(),
        "70002"
    );
    assert_eq!(
        render(r#"{{ len (printf "%.*U" 70000 1) }}"#).unwrap(),
        "70002"
    );
}

/// `function_output` bounds each value; these keep many of them.
#[test]
fn copies_of_a_value_are_counted_together() {
    let big = r#"{{ $a := repeat 1000000 "x" }}"#;
    let copies = format!("{big}{}", "{{ $b := $a }}".repeat(400));
    let arguments = format!("{big}{{{{ len (list{}) }}}}", " $a".repeat(400));
    // Every level of the recursion keeps its own dot and variables.
    let levels = format!(
        "{{{{ define \"r\" }}}}{}{{{{ template \"r\" . }}}}{{{{ end }}}}{{{{ template \"r\" (repeat 1000000 \"x\") }}}}",
        "{{ $a := . }}".repeat(10)
    );
    // A value waiting in a pipeline while the next argument is evaluated.
    let waiting = format!(
        "{big}{{{{ {}$a{} }}}}",
        "and $a (".repeat(90),
        ")".repeat(90)
    );
    let small = Limits::default().with_held_bytes(20 * 1024 * 1024);
    for (source, limits) in [
        (&copies, Limits::default()),
        (&arguments, Limits::default()),
        (&levels, Limits::default()),
        (&waiting, small),
    ] {
        let error = render_with(source, limits).expect_err(source);
        assert!(error.contains("bytes of values"), "{error}");
    }
}

/// What is dropped again is handed back, so a long loop does not add up.
#[test]
fn a_dropped_value_is_handed_back() {
    let limits = Limits::default().with_held_bytes(5 * 1024 * 1024);
    for body in [
        "{{ $b := $a }}",
        "{{ $a = $a }}",
        "{{ $n := len $a }}",
        "{{ with $a }}{{ end }}",
        "{{ range (list (repeat 900000 \"y\")) }}{{ end }}",
        "{{ template \"t\" $a }}",
        "{{ $n := and $a $a $a }}",
        "{{ $n := $a | len }}",
    ] {
        let source = format!(
            r#"{{{{ define "t" }}}}{{{{ $x := . }}}}{{{{ end }}}}{{{{ $a := repeat 1000000 "x" }}}}{{{{ range 100 }}}}{body}{{{{ end }}}}ok"#
        );
        assert_eq!(render_with(&source, limits).as_deref(), Ok("ok"), "{body}");
    }
}

/// An `{{if}}` needs its operand for the decision only, and must not keep it.
#[test]
fn an_if_does_not_keep_its_operand() {
    let source = format!(
        r#"{{{{ $a := repeat 1000000 "x" }}}}{}ok{}"#,
        "{{ if $a }}".repeat(60),
        "{{ end }}".repeat(60)
    );
    // Room for the variable and little else.
    let limits = Limits::default().with_held_bytes(3 * 1024 * 1024);
    assert_eq!(render_with(&source, limits).as_deref(), Ok("ok"));
}

/// Each argument is within bounds, the joined and escaped result would be many times
/// that, and is refused while it is built.
#[test]
fn a_joining_function_stops_at_the_output_limit() {
    for name in ["print", "println", "html", "js", "urlquery", "cat"] {
        let source = format!(
            r#"{{{{ $a := repeat 1000000 "<" }}}}{{{{ {name}{} | len }}}}"#,
            " $a".repeat(200)
        );
        let error = render(&source).expect_err(name);
        assert!(error.contains(&format!("{name}: ")), "{error}");
    }
}

/// Only what is really expanded counts, not what a replacement could expand to.
#[test]
fn a_replacement_that_stays_small_is_not_refused() {
    let small = r#"{{ regexReplaceAll "^(a).*$" (repeat 200000 "a") "$1$1$1$1$1$1" }}"#;
    assert_eq!(render(small).as_deref(), Ok("aaaaaa"));
    let dollars = r#"{{ regexReplaceAll ".*" (repeat 200000 "a") "$$$$$$$$$$$$" }}"#;
    assert_eq!(render(dollars).as_deref(), Ok("$$$$$$"));
}

/// Both range variables once held a copy of the whole value besides the value itself.
#[test]
fn range_variables_do_not_copy_the_whole_value() {
    let data = Value::Array(vec![Value::from("x".repeat(1000)); 1000]);
    for source in [
        "{{ range . }}{{ end }}",
        "{{ range $v := . }}{{ end }}",
        "{{ range $k, $v := . }}{{ end }}",
    ] {
        let limits = Limits::default().with_held_bytes(2 * 1024 * 1024);
        let mut template = Template::with_limits(limits);
        template.parse(source).unwrap();
        let outcome = template.render(&Context::from(data.clone()));
        assert!(outcome.is_ok(), "{source}: {outcome:?}");
    }
    // What the `else` of an empty value sees is unchanged.
    assert_eq!(
        render("{{ range $k, $v := list }}{{ else }}{{ $k }}{{ $v }}{{ end }}").as_deref(),
        Ok("[][]")
    );
}

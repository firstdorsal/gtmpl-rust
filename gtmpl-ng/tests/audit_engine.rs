//! Findings of the audit of the parser and the executor.

use std::time::{Duration, Instant};

use gtmpl_ng::{template, Context, Func, FuncError, Limits, Template, Value};

fn render(source: &str) -> Result<String, String> {
    template(source, Value::Map(Default::default())).map_err(|e| e.to_string())
}

#[test]
fn printing_a_missing_key_through_an_escaper_says_no_value() {
    assert_eq!(
        render("{{ html .missing }}|{{ js .missing }}|{{ urlquery .missing }}").unwrap(),
        "&lt;no value&gt;|\\u003Cno value\\u003E|%3Cno+value%3E"
    );
}

#[test]
fn a_parenthesized_pipeline_takes_no_arguments() {
    for source in [
        "{{ 1 | (print 2) }}",
        "{{ (print 2) 3 }}",
        "{{ 1 | (print) }}",
    ] {
        let error = render(source).expect_err(source);
        assert!(error.contains("non-function"), "{source}: {error}");
    }
    assert_eq!(render("{{ (print 2) }}").unwrap(), "2");
}

#[test]
fn range_declares_only_variables() {
    for source in [
        r#"{{range $a, "junk" 3}}{{end}}"#,
        "{{range $a, 7 3}}{{end}}",
    ] {
        render(source).expect_err(source);
    }
    let source = "{{range $i, $v := .}}{{$i}}{{$v}} {{end}}";
    assert_eq!(template(source, vec![7, 8]).unwrap(), "07 18 ");
}

#[test]
fn negative_zero_is_false() {
    assert_eq!(render("{{if -0.0}}t{{else}}f{{end}}").unwrap(), "f");
    assert_eq!(render("{{if -0.5}}t{{else}}f{{end}}").unwrap(), "t");
}

#[test]
fn a_literal_past_the_largest_float_is_refused() {
    for source in ["{{ 1e400 }}", "{{ -1e400 }}", "{{ 0x1p1024 }}"] {
        render(source).expect_err(source);
    }
}

#[test]
fn hexadecimal_floats_round_as_in_go() {
    // Expected values printed by Go 1.26 with `%g`.
    for (literal, expected) in [
        ("0x1p-1074", "5e-324"),
        ("0x1p-1075", "0"),
        ("0x1.0000000000001p-1075", "5e-324"),
        ("0x1.fffffffffffffp1023", "1.7976931348623157e+308"),
        ("0x0.fffffffffffff8p-1022", "2.2250738585072014e-308"),
    ] {
        let source = format!(r#"{{{{ printf "%g" {literal} }}}}"#);
        assert_eq!(render(&source).unwrap(), expected, "{literal}");
    }
    render("{{ 0x1.fffffffffffff8p1023 }}").expect_err("rounds up past the largest float");
}

#[test]
fn many_hexadecimal_floats_parse_quickly() {
    let source = "{{print 0x1p-1074 0x1p-1074 0x1p-1074 0x1p-1074}}".repeat(10_000);
    let started = Instant::now();
    Template::default().parse(source).unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_chain_on_nested_parentheses_parses_in_linear_time() {
    let source = format!(
        "{{{{ {}print \"{}\"{} }}}}",
        "(".repeat(95),
        "x".repeat(4_000_000),
        ").a".repeat(95)
    );
    let started = Instant::now();
    Template::default().parse(source).unwrap();
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn an_empty_redefinition_keeps_the_body() {
    for source in [
        r#"{{define "a"}}x{{end}}{{define "a"}}{{end}}{{template "a"}}"#,
        r#"{{define "a"}} {{end}}{{define "a"}}x{{end}}{{template "a"}}"#,
        r#"{{block "a" .}}x{{end}}{{define "a"}}{{end}}"#,
    ] {
        assert_eq!(render(source).unwrap(), "x", "{source}");
    }
    let mut tmpl = Template::default();
    tmpl.add_template("a", "x").unwrap();
    tmpl.add_template("a", "  ").unwrap();
    tmpl.parse(r#"{{template "a"}}"#).unwrap();
    assert_eq!(tmpl.render(&Context::empty()).unwrap(), "x");
    render(r#"{{define "a"}}x{{end}}{{define "a"}}y{{end}}"#).expect_err("two bodies");

    // Of two empty definitions the first stays.
    let mut tmpl = Template::default();
    tmpl.add_template("a", "  ").unwrap();
    tmpl.add_template("a", "").unwrap();
    tmpl.parse(r#"{{template "a"}}"#).unwrap();
    assert_eq!(tmpl.render(&Context::empty()).unwrap(), "  ");
}

#[test]
fn a_template_may_define_its_own_name_beside_white_space() {
    let mut tmpl = Template::with_name("t");
    tmpl.parse("\n{{define \"t\"}}body{{end}}\n").unwrap();
    assert_eq!(tmpl.render(&Context::empty()).unwrap(), "body");
}

#[test]
fn else_with() {
    let source = "{{with .a}}a{{else with .b}}b={{.}}{{else}}none={{len .}}{{end}}";
    let run = |key: &str| {
        let data = std::collections::HashMap::from([(key.to_string(), 2)]);
        template(source, data).unwrap()
    };
    assert_eq!(run("a"), "a");
    assert_eq!(run("b"), "b=2");
    assert_eq!(run("c"), "none=1");
    assert_eq!(
        render("{{with 0}}{{else with 0}}{{end}}after").unwrap(),
        "after"
    );
    render("{{if 0}}{{else with 1}}{{end}}").expect_err("else with in if");
    render("{{with 0}}{{else if 1}}{{end}}").expect_err("else if in with");
    render("{{range 0}}{{else with 1}}{{end}}").expect_err("else with in range");
    let deep = format!(
        "{{{{with 0}}}}{}{{{{end}}}}",
        "{{else with 0}}".repeat(100_000)
    );
    render(&deep).expect_err("past the nesting budget");
}

#[test]
fn a_long_format_does_not_stay_reserved() {
    // 512 KiB of repeated flags renders as `1`; 20 000 such results used to reserve
    // 10 GB without counting against the held bytes.
    let source = r#"{{ $d := "-" }}{{ range 19 }}{{ $d = print $d $d }}{{ end }}{{ $f := print "%" $d "d" }}{{ $x := list (printf $f 1) (printf $f 1) }}{{ $x }}"#;
    let mut tmpl = Template::with_limits(Limits::default().with_held_bytes(4 << 20));
    tmpl.add_func("list", |args| Ok(Value::Array(args.to_vec())));
    tmpl.parse(source).unwrap();
    assert_eq!(tmpl.render(&Context::empty()).unwrap(), "[1 1]");
}

/// A map that carries the function that returns it again, one level deeper.
fn wrap(args: &[Value]) -> Result<Value, FuncError> {
    let function = Value::from(wrap as Func);
    Ok(Value::Map(
        [
            ("wrap".to_string(), function),
            ("v".to_string(), args[0].clone()),
        ]
        .into(),
    ))
}

#[test]
fn the_result_of_a_function_field_is_checked() {
    let mut tmpl = Template::default();
    tmpl.parse("{{ $x := . }}{{ range 8000 }}{{ $x = $x.wrap }}{{ end }}")
        .unwrap();
    let data = wrap(&[Value::Nil]).unwrap();
    let error = tmpl.render(&Context::from(data)).unwrap_err().to_string();
    assert!(error.contains("nest"), "{error}");
}

#[test]
fn the_deadline_covers_variable_lookup() {
    let mut source = "{{$z := 1}}".to_string();
    for i in 0..30_000 {
        source.push_str(&format!("{{{{$v{i} := 1}}}}"));
    }
    source.push_str(&"{{$x := $z}}".repeat(30_000));
    let limits = Limits::default().with_deadline(Duration::from_millis(50));
    let mut tmpl = Template::with_limits(limits);
    tmpl.parse(source).unwrap();
    let error = tmpl.render(&Context::empty()).unwrap_err().to_string();
    assert!(error.contains("did not finish within"), "{error}");
}

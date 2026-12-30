//! The Helm functions against what Sprig and Go answer. Expected values were taken from
//! `helm template` 3.20, which renders with Sprig 3, unless a test says otherwise.
#![cfg(feature = "helm-functions")]

use gtmpl_ng::helm_functions::HELM_FUNCTIONS;
use gtmpl_ng::{Context, Limits, Template, Value};
use std::time::{Duration, Instant};
use x509_parser::prelude::{FromDer, X509Certificate};

fn render_with(limits: Limits, source: &str, context: Value) -> Result<String, String> {
    let mut template = Template::with_limits(limits);
    template.add_funcs(HELM_FUNCTIONS);
    template.parse(source).map_err(|e| e.to_string())?;
    template
        .render(&Context::from(context))
        .map_err(|e| e.to_string())
}

fn render(source: &str) -> String {
    render_with(Limits::default(), source, Value::Nil).unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn error(source: &str) -> String {
    render_with(Limits::default(), source, Value::Nil)
        .expect_err(&format!("{source} should be refused"))
}

#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(render(source), *expected, "{source}");
    }
}

#[test]
fn quote_escapes_skips_nil_and_takes_any_number_of_arguments() {
    check(&[
        (r#"{{ quote "a\"b\\c\n" }}"#, r#""a\"b\\c\n""#),
        (
            r#"{{ quote 1 nil "x" 1.5 true }}"#,
            r#""1" "x" "1.5" "true""#,
        ),
        (
            r#"[{{ quote nil }}][{{ quote }}][{{ squote nil }}]"#,
            "[][][]",
        ),
        (r#"{{ quote (list 1 "a" nil) }}"#, r#""[1 a <nil>]""#),
        (r#"{{ quote "é\u200b\x00" }}"#, r#""é\u200b\x00""#),
        (
            r#"{{ squote 1 nil "x'y" (list 1 2) }}"#,
            "'1' 'x'y' '[1 2]'",
        ),
        (r#"{{ cat "a" nil 1 " b " nil }}"#, "a 1  b "),
    ]);
}

#[test]
fn quote_stays_within_the_output_limit() {
    let message = error(r#"{{ $s := repeat 600000 "a" }}{{ quote $s $s }}"#);
    assert!(message.contains("quote"), "{message}");
}

#[test]
fn paths_follow_gos_path_package() {
    // input, clean, base, dir, ext
    let cases = [
        ("", ".", ".", ".", ""),
        (".", ".", ".", ".", "."),
        ("..", "..", "..", ".", "."),
        ("/", "/", "/", "/", ""),
        ("//", "/", "/", "/", ""),
        ("a/b/", "a/b", "b", "a/b", ""),
        ("/a/../../b", "/b", "b", "/", ""),
        ("../a/..", "..", "..", "../a", "."),
        ("a//b/./c/..", "a/b", "..", "a/b/c", "."),
        ("/..", "/", "..", "/", "."),
        ("./a", "a", "a", ".", ""),
        ("a/..", ".", "..", "a", "."),
        ("../../a", "../../a", "a", "../..", ""),
        (".bashrc", ".bashrc", ".bashrc", ".", ".bashrc"),
        ("a.tar.gz", "a.tar.gz", "a.tar.gz", ".", ".gz"),
        ("a/.x/", "a/.x", ".x", "a/.x", ""),
        ("x.", "x.", "x.", ".", "."),
        ("a.b/c", "a.b/c", "c", "a.b", ""),
        ("///a///", "/a", "a", "/a", ""),
        ("abc", "abc", "abc", ".", ""),
    ];
    for (path, clean, base, dir, ext) in cases {
        let source = format!(
            r#"{{{{ clean "{path}" }}}}|{{{{ base "{path}" }}}}|{{{{ dir "{path}" }}}}|{{{{ ext "{path}" }}}}|{{{{ isAbs "{path}" }}}}"#
        );
        let expected = format!("{clean}|{base}|{dir}|{ext}|{}", path.starts_with('/'));
        assert_eq!(render(&source), expected, "{path:?}");
    }
}

/// A call that would take hours has to stop at the render's deadline.
#[track_caller]
fn stops_at_the_deadline(source: &str) {
    let limits = Limits::default().with_deadline(Duration::from_millis(300));
    let started = Instant::now();
    let message = render_with(limits, source, Value::Nil).expect_err(source);
    assert!(message.contains("did not finish"), "{source}: {message}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{source}: {:?}",
        started.elapsed()
    );
}

#[test]
fn quadratic_matching_stops_at_the_deadline() {
    for call in [
        r#"regexFindAll ".*[^A-Z]|[A-Z]" $s -1"#,
        r#"regexSplit ".*[^A-Z]|[A-Z]" $s -1"#,
        r#"regexReplaceAll ".*[^A-Z]|[A-Z]" $s """#,
        r#"regexReplaceAllLiteral ".*[^A-Z]|[A-Z]" $s """#,
    ] {
        stops_at_the_deadline(&format!(
            r#"{{{{ $s := repeat 1000000 "A" }}}}{{{{ $r := {call} }}}}"#
        ));
    }
}

#[test]
fn references_that_write_nothing_stop_at_the_deadline() {
    stops_at_the_deadline(r#"{{ regexReplaceAll "()" (repeat 100000 "a") (repeat 100000 "$1") }}"#);
}

/// Without a deadline the work of a call is bounded by the bytes it reads, so the
/// answer does not depend on how fast the machine is.
#[test]
fn quadratic_matching_stops_without_a_deadline() {
    let message = error(r#"{{ regexFindAll ".*[^A-Z]|[A-Z]" (repeat 30000 "A") -1 }}"#);
    assert!(message.contains("too much work"), "{message}");
    // 20000 searches that each read the rest of the text are 200 million bytes, which
    // is within the budget.
    check(&[(
        r#"{{ len (regexFindAll ".*[^A-Z]|[A-Z]" (repeat 20000 "A") -1) }}"#,
        "20000",
    )]);
    // Without any limit there is no budget.
    let source = r#"{{ len (regexFindAll ".*[^A-Z]|[A-Z]" (repeat 30000 "A") -1) }}"#;
    assert_eq!(
        render_with(Limits::unlimited(), source, Value::Nil).unwrap(),
        "30000"
    );
}

#[test]
fn unclosed_braces_in_a_replacement_are_read_once() {
    let started = Instant::now();
    let out = render(r#"{{ len (regexReplaceAll "x" "x" (repeat 500000 "${")) }}"#);
    assert_eq!(out, "1000000");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn large_ordinary_inputs_are_not_refused() {
    check(&[
        (
            r#"{{ len (regexFindAll "a" (repeat 200000 "a") -1) }}"#,
            "200000",
        ),
        (
            r#"{{ len (regexReplaceAll "(a)" (repeat 200000 "a") "${1}b") }}"#,
            "400000",
        ),
        // Anchors and word boundaries, with letters outside ASCII.
        (
            r#"{{ len (regexFindAll "\\b\\w+\\b" (repeat 50000 "über alles ") -1) }}"#,
            "100000",
        ),
        (
            r#"{{ len (regexFindAll "(?m)^é.*$" (repeat 50000 "é line\n") -1) }}"#,
            "50000",
        ),
        (
            r#"{{ len (regexSplit "" (repeat 100000 "a") -1) }}"#,
            "100000",
        ),
    ]);
}

#[test]
fn lists_compare_dictionaries_by_value() {
    // Many keys, so that two equal maps practically never iterate alike.
    let dict = r#"(dict "a" 1 "b" 2 "c" 3 "d" 4 "e" 5 "f" 6 "g" 7 "h" 8)"#;
    let same = r#"(dict "h" 8 "g" 7 "f" 6 "e" 5 "d" 4 "c" 3 "b" 2 "a" 1)"#;
    for _ in 0..20 {
        check(&[
            (&format!("{{{{ has {dict} (list {same}) }}}}"), "true"),
            (&format!("{{{{ len (uniq (list {dict} {same})) }}}}"), "1"),
            (
                &format!("{{{{ len (without (list {dict} 2) {same}) }}}}"),
                "1",
            ),
        ]);
    }
    check(&[
        (
            r#"{{ has 2 (list 1 2) }} {{ has "2" (list 1 2) }} {{ has nil (list nil) }} {{ has 1 nil }}"#,
            "true false true false",
        ),
        (
            r#"{{ toJson (uniq (list 1 1 "1" nil nil (list 1) (list 1))) }}"#,
            r#"[1,"1",null,[1]]"#,
        ),
        (
            r#"{{ toJson (without (list (dict "a" 1) 2 3) (dict "a" 1) 3) }}"#,
            "[2]",
        ),
        (
            r#"{{ deepEqual (dict "a" 1) (fromJson "{\"a\":1}") }}"#,
            "true",
        ),
    ]);
}

#[test]
fn compact_drops_what_sprig_calls_empty() {
    check(&[(
        r#"{{ toJson (compact (list 0 1 "" "a" false true nil (list) (list 0) (dict) (dict "a" 1) 0.5)) }}"#,
        r#"[1,"a",true,[0],{"a":1},0.5]"#,
    )]);
}

#[test]
fn to_yaml_sorts_keys_and_has_no_final_newline() {
    check(&[
        (
            r#"{{ toYaml (dict "b" 2 "a" (list) "c" (dict) "d" nil "e" (list (dict "z" 1 "a" 2))) }}"#,
            "a: []\nb: 2\nc: {}\nd: null\ne:\n- a: 2\n  z: 1",
        ),
        (
            r#"{{ toYaml (dict "y" 1 "x" 2 "w" 3 "v" 4) }}"#,
            "v: 4\nw: 3\nx: 2\n\"y\": 1",
        ),
        (r#"{{ toYaml nil }}|{{ toYaml "" }}"#, r#"null|"""#),
    ]);
}

#[test]
fn to_yaml_quotes_what_yaml_1_1_reads_as_something_else() {
    for text in [
        "yes",
        "Yes",
        "NO",
        "on",
        "Off",
        "y",
        "N",
        "true",
        "False",
        "null",
        "~",
        "1",
        "-1",
        "+1",
        "007",
        "08",
        "0x1F",
        "0o17",
        "0b101",
        "1_000",
        "1.5",
        ".5",
        "5.",
        "1e3",
        "1:30",
        "190:20:30.15",
        ".inf",
        "-.Inf",
        ".NaN",
        "2001-12-14",
        "<<",
    ] {
        let expected = format!("\"{text}\": \"{text}\"");
        let source = format!(r#"{{{{ toYaml (dict "{text}" "{text}") }}}}"#);
        assert_eq!(render(&source), expected);
    }
    for text in ["yEs", "abc", "1e", "1.2.3", "_1", "e1", "12abc"] {
        let source = format!(r#"{{{{ toYaml (list "{text}") }}}}"#);
        assert_eq!(render(&source), format!("- {text}"));
    }
}

#[test]
fn merge_keeps_the_destination_and_merge_overwrite_the_last_source() {
    let destination = r#"(dict "a" 1 "z" 0 "e" "" "f" false "n" nil "l" (list) "l2" (list 1) "m" (dict "x" 1 "y" "") "em" (dict) "s" "str" "nm" nil)"#;
    let source = r#"(dict "a" 2 "z" 9 "e" "E" "f" true "n" "N" "l" (list 2) "l2" (list 2 3) "m" (dict "x" 2 "y" "Y" "w" 1) "em" (dict "k" 1) "s" (dict "q" 1) "nm" (dict "k" 1) "new" 0 "nn" nil)"#;
    assert_eq!(
        render(&format!("{{{{ toJson (merge {destination} {source}) }}}}")),
        r#"{"a":1,"e":"E","em":{"k":1},"f":true,"l":[2],"l2":[1],"m":{"w":1,"x":1,"y":"Y"},"n":"N","new":0,"nm":{"k":1},"s":"str","z":9}"#
    );

    let destination = r#"(dict "keep" 5 "keeps" "k" "keepl" (list 1) "keepm" (dict "a" 1) "kn" 1 "ms" (dict "a" 1))"#;
    let source = r#"(dict "keep" 0 "keeps" "" "keepl" (list) "keepm" (dict) "kn" nil "ms" "scalar" "new" nil "new2" (list))"#;
    assert_eq!(
        render(&format!(
            "{{{{ toJson (mergeOverwrite {destination} {source}) }}}}"
        )),
        r#"{"keep":0,"keepl":[],"keepm":{"a":1},"keeps":"","kn":null,"ms":"scalar","new":null,"new2":[]}"#
    );

    check(&[
        (
            r#"{{ toJson (merge (dict "a" (dict "b" (dict "c" 0))) (dict "a" (dict "b" (dict "c" 1 "d" 2))) (dict "a" (dict "b" (dict "c" 3 "e" 4)))) }}"#,
            r#"{"a":{"b":{"c":1,"d":2,"e":4}}}"#,
        ),
        (
            r#"{{ toJson (mustMergeOverwrite (dict "a" (dict "b" (dict "c" 1))) (dict "a" (dict "b" (dict "c" 0 "d" 2))) (dict "a" (dict "b" (dict "c" 3 "e" 4)))) }}"#,
            r#"{"a":{"b":{"c":3,"d":2,"e":4}}}"#,
        ),
        (
            r#"{{ toJson (mustMerge (dict) (dict "a" (list) "b" 0 "c" "" "d" (dict) "e" nil)) }}"#,
            r#"{"a":[],"b":0,"c":"","d":{}}"#,
        ),
    ]);
}

#[test]
fn to_json_escapes_as_go_does() {
    check(&[
        (
            r#"{{ toJson (dict "<a>&" "<b>&\u2028\u2029é") }}"#,
            r#"{"\u003ca\u003e\u0026":"\u003cb\u003e\u0026\u2028\u2029é"}"#,
        ),
        (r#"{{ toPrettyJson (list "<") }}"#, "[\n  \"\\u003c\"\n]"),
    ]);
}

#[test]
fn dig_takes_keys_default_dictionary() {
    check(&[
        (r#"{{ dig "a" "b" "def" (dict "a" (dict "b" 1)) }}"#, "1"),
        (r#"{{ dig "a" "c" "def" (dict "a" (dict "b" 1)) }}"#, "def"),
        (r#"{{ dig "x" "def" (dict) }}"#, "def"),
        (r#"{{ toJson (dig "a" "def" (dict "a" nil)) }}"#, "null"),
    ]);
    for source in [
        r#"{{ dig "a" "b" "d" (dict "a" 1) }}"#,
        r#"{{ dig "d" (dict) }}"#,
        r#"{{ dig 1 "d" (dict) }}"#,
        r#"{{ dig "a" "d" "not a dictionary" }}"#,
    ] {
        error(source);
    }
}

#[test]
fn string_functions_match_sprig() {
    check(&[
        (
            r#"{{ title "hello wORLD-foo_bar o'neil 3rd éa ǆ a.b x\u00a0y" }}"#,
            "Hello WORLD-Foo_bar O'Neil 3rd Éa ǅ A.B X\u{a0}Y",
        ),
        (r#"{{ title "ǳ ა ß ᾳ ŉ İ" }}"#, "ǲ ა ß ᾼ ŉ İ"),
        (
            r#"{{ untitle "Hello WORLD-Foo  ÉA\tB\nC" }}"#,
            "hello wORLD-Foo  éA\tb\nc",
        ),
        (
            r#"[{{ trimPrefix "a" "aaab" }}][{{ trimSuffix "b" "abbb" }}][{{ trimAll "-_" "_-x-y_-" }}][{{ trimAll "" " a " }}]"#,
            "[aab][abb][x-y][ a ]",
        ),
        (r#"{{ nospace " a\tb\nc\u00a0d " }}"#, "abcd"),
        (r#"{{ initials "john o'neil  3rd éa" }}"#, "jo3é"),
    ]);
}

#[test]
fn dictionary_functions_match_sprig() {
    check(&[
        (r#"[{{ get (dict) "x" }}]"#, "[]"),
        (
            r#"{{ toJson (pluck "a" (dict "a" 1) (dict "b" 2) (dict "a" nil)) }}"#,
            "[1,null]",
        ),
        (
            r#"{{ toJson (keys (dict "b" 1 "a" 2) (dict "a" 3)) }}"#,
            r#"["a","b","a"]"#,
        ),
        (
            r#"{{ toJson (values (dict "b" 1 "a" 2 "c" 3)) }}"#,
            "[2,1,3]",
        ),
    ]);
}

#[test]
fn htpasswd_refuses_what_it_cannot_store() {
    check(&[(
        r#"{{ hasPrefix "u:$2" (htpasswd "u" (repeat 72 "a")) }}"#,
        "true",
    )]);
    for source in [
        r#"{{ htpasswd "u" (repeat 73 "a") }}"#,
        r#"{{ htpasswd "a:b" "p" }}"#,
        r#"{{ htpasswd "a\nb" "p" }}"#,
        r#"{{ htpasswd "a\rb" "p" }}"#,
    ] {
        let message = error(source);
        assert!(message.contains("htpasswd"), "{source}: {message}");
    }
}

/// Asserts that the certificate was signed by the CA and names it as its issuer byte
/// for byte, and that it is valid from now rather than from some date in the past.
#[track_caller]
fn verifies(certificate: &str, ca: &str) {
    let der = |text: &str| pem::parse(text).expect("PEM").into_contents();
    let (certificate, ca) = (der(certificate), der(ca));
    let (_, certificate) = X509Certificate::from_der(&certificate).expect("certificate");
    let (_, ca) = X509Certificate::from_der(&ca).expect("CA");
    assert_eq!(certificate.issuer().as_raw(), ca.subject().as_raw());
    certificate
        .verify_signature(Some(ca.public_key()))
        .expect("signed by the CA");
    valid_from_now(&certificate);
}

#[track_caller]
fn valid_from_now(certificate: &X509Certificate) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64;
    let not_before = certificate.validity().not_before.timestamp();
    assert!((now - not_before).abs() < 120, "{not_before} against {now}");
}

fn field(value: &str, name: &str) -> (String, Value) {
    (name.to_string(), Value::from(value))
}

/// A CA made outside this library: several name attributes, no organisation equal to
/// the common name.
fn external_ca(common_name: &str) -> (String, String) {
    use rcgen::{BasicConstraints, CertificateParams, DnType, DnValue, IsCa, KeyPair};
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let name = &mut params.distinguished_name;
    name.push(
        DnType::CountryName,
        DnValue::PrintableString("DE".try_into().unwrap()),
    );
    name.push(DnType::OrganizationName, "External Org");
    name.push(DnType::OrganizationalUnitName, "Unit");
    name.push(DnType::CommonName, common_name);
    let key = KeyPair::generate().unwrap();
    let certificate = params.self_signed(&key).unwrap();
    (certificate.pem(), key.serialize_pem())
}

const SIGN: &str = r#"{{ $c := genSignedCert "leaf.example.org" nil (list "leaf.example.org") 30 . }}{{ $c.Cert }}"#;

#[test]
fn a_certificate_from_an_external_ca_verifies() {
    let (ca, key) = external_ca("External Root");
    let context = Value::Object([field(&ca, "Cert"), field(&key, "Key")].into());
    let certificate = render_with(Limits::default(), SIGN, context).unwrap();
    verifies(&certificate, &ca);
}

#[test]
fn a_certificate_from_gen_ca_verifies() {
    let out = render(
        r#"{{ $ca := genCA "own" 30 }}{{ $c := genSignedCert "leaf" nil (list "leaf") 30 $ca }}{{ $ca.Cert }}|{{ $c.Cert }}"#,
    );
    let (ca, certificate) = out.split_once('|').unwrap();
    verifies(certificate, ca);
}

#[test]
fn a_self_signed_certificate_is_valid_from_now() {
    let out = render(r#"{{ $c := genSelfSignedCert "a" nil (list "a") 30 }}{{ $c.Cert }}"#);
    let der = pem::parse(out).unwrap().into_contents();
    valid_from_now(&X509Certificate::from_der(&der).unwrap().1);
}

#[test]
fn a_ca_key_that_does_not_match_the_certificate_is_refused() {
    let (ca, _) = external_ca("one");
    let (_, other_key) = external_ca("two");
    let context = Value::Object([field(&ca, "Cert"), field(&other_key, "Key")].into());
    let message = render_with(Limits::default(), SIGN, context).unwrap_err();
    assert!(message.contains("does not belong"), "{message}");
}

/// `openssl req -x509 -subj "/DC=org/DC=example/CN=Duplicate CA"`, a test key.
const REPEATED_ATTRIBUTE_CA: &str = "-----BEGIN CERTIFICATE-----\nMIIB4jCCAYegAwIBAgIUbAC7/g17O8vztCPWb7eLVstsAmAwCgYIKoZIzj0EAwIw\nRTETMBEGCgmSJomT8ixkARkWA29yZzEXMBUGCgmSJomT8ixkARkWB2V4YW1wbGUx\nFTATBgNVBAMMDER1cGxpY2F0ZSBDQTAgFw0yNjEyMjkwMjQ2NThaGA8yMTI2MTIw\nNTAyNDY1OFowRTETMBEGCgmSJomT8ixkARkWA29yZzEXMBUGCgmSJomT8ixkARkW\nB2V4YW1wbGUxFTATBgNVBAMMDER1cGxpY2F0ZSBDQTBZMBMGByqGSM49AgEGCCqG\nSM49AwEHA0IABFmkIYIB/LHqVQ8sqh5dLNHDMeb+Yq2ALL0Y/3Zd3CrSj9SJOxRi\nSdwYXXy4+HmtSjcQ75AcnyRXQAWIeVzW9y6jUzBRMB0GA1UdDgQWBBRHdLFa9JDG\nfC6fLyfoDaROKmSwJzAfBgNVHSMEGDAWgBRHdLFa9JDGfC6fLyfoDaROKmSwJzAP\nBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49BAMCA0kAMEYCIQC4OIr7UlsEHLbyiCDE\n2B1brLCdUCxWzX6wNhF4bvzGqwIhALbUdh2dQ6T10H+qvmDSntjZbn0OwnF2cOgF\n9gjpP3Lh\n-----END CERTIFICATE-----\n";
const REPEATED_ATTRIBUTE_KEY: &str = "-----BEGIN PRIVATE KEY-----\nMIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgGqiaYuWHNeSFZux+\nJdaDxVjZyJJ9Pvp8QULtEl7sFSahRANCAARZpCGCAfyx6lUPLKoeXSzRwzHm/mKt\ngCy9GP92Xdwq0o/UiTsUYkncGF18uPh5rUo3EO+QHJ8kV0AFiHlc1vcu\n-----END PRIVATE KEY-----\n";

/// The issuer name cannot be written with both `DC`s, so the certificate would not
/// chain to its CA. Refusing is the alternative to handing that out.
#[test]
fn a_ca_name_that_cannot_be_reproduced_is_refused() {
    let context = Value::Object(
        [
            field(REPEATED_ATTRIBUTE_CA, "Cert"),
            field(REPEATED_ATTRIBUTE_KEY, "Key"),
        ]
        .into(),
    );
    let message = render_with(Limits::default(), SIGN, context).unwrap_err();
    assert!(message.contains("cannot be reproduced"), "{message}");
}

#[test]
fn to_yaml_orders_keys_as_yaml_v2_does() {
    let keys = [
        "a10",
        "a9",
        "a1",
        "B",
        "a",
        "_x",
        "aa",
        "a-b",
        "a.b",
        "a_b",
        "Ab",
        "é",
        "Z",
        "a01",
        "a001",
        "a010",
        "a100",
        "item-2-b",
        "item-10-a",
        "x2y3",
        "x2y10",
    ];
    let expected = [
        "_x",
        "Ab",
        "B",
        "Z",
        "a",
        "a-b",
        "a.b",
        "a_b",
        "a1",
        "a01",
        "a001",
        "a9",
        "a10",
        "a010",
        "a100",
        "aa",
        "item-2-b",
        "item-10-a",
        "x2y3",
        "x2y10",
        "é",
    ];
    let pairs: String = keys.iter().map(|key| format!(r#" "{key}" 1"#)).collect();
    let lines: Vec<String> = expected.iter().map(|key| format!("{key}: 1")).collect();
    assert_eq!(
        render(&format!("{{{{ toYaml (dict{pairs}) }}}}")),
        lines.join("\n")
    );
}

/// A float written in a template as `100.0` is an integer to the engine, so these come
/// from `float64`.
fn floats(function: &str) -> String {
    let values: String = [
        "1.5",
        "100",
        "-0.0",
        "1e19",
        "1e20",
        "1e21",
        "1.5e21",
        "1e-6",
        "1e-7",
        "1234567.5",
        "999999.5",
        "0.00001",
        "-2.5e-10",
        "18446744073709551616",
        "-1e300",
    ]
    .iter()
    .map(|value| format!(r#" (float64 "{value}")"#))
    .collect();
    render(&format!("{{{{ {function} (list{values}) }}}}"))
}

#[test]
fn floats_are_written_as_go_writes_them() {
    assert_eq!(
        floats("toJson"),
        "[1.5,100,-0,10000000000000000000,100000000000000000000,1e+21,1.5e+21,0.000001,1e-7,\
         1234567.5,999999.5,0.00001,-2.5e-10,18446744073709552000,-1e+300]"
    );
    assert_eq!(
        floats("toYaml"),
        "- 1.5\n- 100\n- 0\n- 10000000000000000000\n- 1e+20\n- 1e+21\n- 1.5e+21\n- 1e-06\n\
         - 1e-07\n- 1.2345675e+06\n- 999999.5\n- 1e-05\n- -2.5e-10\n- 1.8446744073709552e+19\n\
         - -1e+300"
    );
    check(&[(
        r#"{{ toPrettyJson (dict "a" (float64 "1e-7") "s" "1.0e5 \\\"2.0") }}"#,
        "{\n  \"a\": 1e-7,\n  \"s\": \"1.0e5 \\\\\\\"2.0\"\n}",
    )]);
}

#[test]
fn regex_split_is_gos_split() {
    check(&[
        (
            r#"{{ toJson (regexSplit "a*" "abaabaccadaaae" -1) }}"#,
            r#"["","b","b","c","c","d","e"]"#,
        ),
        (
            r#"{{ toJson (regexSplit "a*" "abaabaccadaaae" 3) }}"#,
            r#"["","b","baccadaaae"]"#,
        ),
        (
            r#"{{ toJson (regexSplit "" "abc" -1) }}"#,
            r#"["a","b","c"]"#,
        ),
        (r#"{{ toJson (regexSplit "a" "" -1) }}"#, r#"[""]"#),
        (r#"{{ toJson (regexSplit "" "" -1) }}"#, "[]"),
        (
            r#"{{ toJson (regexSplit "a" "banana" -1) }}"#,
            r#"["b","n","n",""]"#,
        ),
        (
            r#"{{ toJson (regexSplit "a" "banana" 1) }}"#,
            r#"["banana"]"#,
        ),
        (r#"{{ len (regexSplit "a" "banana" 0) }}"#, "0"),
        (
            r#"{{ toJson (regexSplit "z*" "pizza" -1) }}"#,
            r#"["p","i","a"]"#,
        ),
        (r#"{{ toJson (regexSplit "$" "abc" -1) }}"#, r#"["abc"]"#),
        (r#"{{ toJson (regexSplit "b" "b" -1) }}"#, r#"["",""]"#),
    ]);
}

#[test]
fn an_empty_list_has_no_first_or_last_element() {
    check(&[(
        r#"{{ toJson (first (list)) }} {{ toJson (last (list)) }} {{ toJson (mustFirst (list)) }} {{ toJson (mustLast (list)) }} {{ toJson (rest (list)) }} {{ toJson (initial (list)) }}"#,
        "null null null null null null",
    )]);
}

/// The word splitting of `xstrings`: text, camelcase, snakecase, kebabcase, swapcase.
#[test]
fn case_conversions_match_sprig() {
    for [text, camel, snake, kebab, swapped] in [
        ["", "", "", "", ""],
        [
            "http_server",
            "HttpServer",
            "http_server",
            "http-server",
            "HTTP_SERVER",
        ],
        [
            "HTTPServer",
            "Httpserver",
            "http_server",
            "http-server",
            "httpsERVER",
        ],
        [
            "helloWorld",
            "HelloWorld",
            "hello_world",
            "hello-world",
            "HELLOwORLD",
        ],
        [
            "hello world",
            "HelloWorld",
            "hello_world",
            "hello-world",
            "HELLO WORLD",
        ],
        [
            "Hello-World",
            "HelloWorld",
            "hello_world",
            "hello-world",
            "hELLO-wORLD",
        ],
        ["_leading", "_Leading", "_leading", "-leading", "_LEADING"],
        ["__a__b__", "__A_B__", "__a__b__", "--a--b--", "__A__B__"],
        [
            "trailing_",
            "Trailing_",
            "trailing_",
            "trailing-",
            "TRAILING_",
        ],
        ["a1b2", "A1b2", "a_1b2", "a-1b2", "A1B2"],
        [
            "abc123Def",
            "Abc123Def",
            "abc123_def",
            "abc123-def",
            "ABC123dEF",
        ],
        [
            "XMLHttpRequest",
            "XmlhttpRequest",
            "xml_http_request",
            "xml-http-request",
            "xmlhTTPrEQUEST",
        ],
        ["ALL CAPS", "AllCaps", "all_caps", "all-caps", "all caps"],
        [
            "  spaced  out ",
            "  Spaced Out ",
            "__spaced__out_",
            "--spaced--out-",
            "  SPACED  OUT ",
        ],
        [
            "éCole_über",
            "ÉColeÜber",
            "é_cole_über",
            "é-cole-über",
            "ÉcOLE_ÜBER",
        ],
        ["a.b_c", "A.bC", "a.b_c", "a.b-c", "A.B_C"],
        ["1_2", "12", "1_2", "1-2", "1_2"],
        ["a--b", "A-B", "a__b", "a--b", "A--B"],
        ["foo_1bar", "Foo1bar", "foo_1bar", "foo-1bar", "FOO_1BAR"],
        ["FOO_BAR", "FooBar", "foo_bar", "foo-bar", "foo_bar"],
        ["a_B", "AB", "a_b", "a-b", "A_b"],
        ["x", "X", "x", "x", "X"],
        ["X", "X", "x", "x", "x"],
        ["user_ID", "UserId", "user_id", "user-id", "USER_id"],
        ["IDValue", "Idvalue", "id_value", "id-value", "idvALUE"],
        ["a\tb", "AB", "a_b", "a-b", "A\tB"],
        ["a\nb", "AB", "a_b", "a-b", "A\nB"],
        ["ǅx", "Ǆx", "ǅx", "ǅx", "ǆX"],
        [
            "http2Server",
            "Http2Server",
            "http2_server",
            "http2-server",
            "HTTP2sERVER",
        ],
        ["v1beta1", "V1beta1", "v_1beta1", "v-1beta1", "V1BETA1"],
        ["_", "__", "_", "-", "_"],
        ["___", "____", "___", "---", "___"],
        ["-", "--", "_", "-", "-"],
        ["a_-_b", "A_-B", "a___b", "a---b", "A_-_B"],
        ["中文abc", "中文abc", "中文_abc", "中文-abc", "中文ABC"],
        [
            "abc中文Def",
            "Abc中文Def",
            "abc_中文_def",
            "abc-中文-def",
            "ABC中文dEF",
        ],
        ["ÅÄÖ", "Åäö", "åäö", "åäö", "åäö"],
        ["A1", "A1", "a1", "a1", "a1"],
        ["AB1c", "Ab1c", "ab_1c", "ab-1c", "ab1C"],
        ["HTTP2xx", "Http2xx", "http_2xx", "http-2xx", "http2XX"],
        [
            "HTTP20xOK",
            "Http20xOK",
            "http_20x_ok",
            "http-20x-ok",
            "http20Xok",
        ],
        [
            "Duration2m3s",
            "Duration2m3s",
            "duration_2m3s",
            "duration-2m3s",
            "dURATION2M3S",
        ],
        [
            "Bld4Floor3rd",
            "Bld4Floor3rd",
            "bld4_floor_3rd",
            "bld4-floor-3rd",
            "bLD4fLOOR3RD",
        ],
        ["Ab12", "Ab12", "ab12", "ab12", "aB12"],
        ["AB12", "Ab12", "ab12", "ab12", "ab12"],
        ["a1-", "A1-", "a1_", "a1-", "A1-"],
        ["a1_b", "A1B", "a1_b", "a1-b", "A1_B"],
        ["A.1.b", "A.1.b", "a.1.b", "a.1.b", "a.1.B"],
        ["!!a??B", "!!a??B", "!!a??b", "!!a??b", "!!A??b"],
        [
            "€abc€Def",
            "€abc€Def",
            "€_abc_€_def",
            "€-abc-€-def",
            "€ABC€dEF",
        ],
        ["ABCd", "Abcd", "ab_cd", "ab-cd", "abcD"],
        ["ǅǅ ǆa", "ǄǅǄa", "ǅǅ_ǆa", "ǅǅ-ǆa", "ǆǆ ǅA"],
        ["ß ᾳᾳ", "ßᾼᾳ", "ß_ᾳᾳ", "ß-ᾳᾳ", "ß ᾼᾼ"],
        ["Ⅻab", "Ⅻab", "Ⅻab", "Ⅻab", "ⅫAB"],
        ["x1y2z3", "X1y2z3", "x_1y2z3", "x-1y2z3", "X1Y2Z3"],
        ["1a", "1a", "1a", "1a", "1A"],
        ["12AB", "12AB", "12_ab", "12-ab", "12ab"],
        ["A B", "AB", "a_b", "a-b", "a b"],
    ] {
        let context = Value::from(text);
        let source = "{{ camelcase . }}|{{ snakecase . }}|{{ kebabcase . }}|{{ swapcase . }}";
        assert_eq!(
            render_with(Limits::default(), source, context).unwrap(),
            format!("{camel}|{snake}|{kebab}|{swapped}"),
            "{text:?}"
        );
    }
}

/// A certificate and its key, made with `openssl`.
fn verifies_with_ca(certificate: &str, key: &str) {
    let context = Value::Object([field(certificate, "Cert"), field(key, "Key")].into());
    let signed = render_with(Limits::default(), SIGN, context).unwrap();
    verifies(&signed, certificate);
}

/// The key forms Sprig writes besides PKCS#8: `genCA` there writes PKCS#1.
#[test]
fn ca_keys_in_pkcs1_and_sec1_form_sign() {
    for (certificate, key) in [
        (
            include_str!("fixtures/rsa_pkcs1.crt"),
            include_str!("fixtures/rsa_pkcs1.key"),
        ),
        (
            include_str!("fixtures/p256_sec1.crt"),
            include_str!("fixtures/p256_sec1.key"),
        ),
        (
            include_str!("fixtures/p384_sec1.crt"),
            include_str!("fixtures/p384_sec1.key"),
        ),
    ] {
        verifies_with_ca(certificate, key);
    }
}

#[test]
fn certificates_that_are_no_ca_have_sprigs_key_usages() {
    let out = render(
        r#"{{ $ca := genCA "own" 30 }}{{ (genSignedCert "a" nil (list "a") 30 $ca).Cert }}|{{ (genSelfSignedCert "a" nil (list "a") 30).Cert }}"#,
    );
    for certificate in out.split('|') {
        let der = pem::parse(certificate).unwrap().into_contents();
        let (_, certificate) = X509Certificate::from_der(&der).unwrap();
        assert!(!certificate.is_ca());
        let usage = certificate.key_usage().unwrap().unwrap().value;
        assert!(usage.digital_signature() && usage.key_encipherment());
        assert!(!usage.key_cert_sign());
        let extended = certificate.extended_key_usage().unwrap().unwrap().value;
        assert!(extended.server_auth && extended.client_auth);
    }
}

/// `\\d`, `\\s`, `\\w` and `\\b` are ASCII in Go. The expected values are what Go's
/// `ReplaceAllString` answers for the pattern, `None` where Go refuses it.
#[test]
fn perl_classes_and_word_boundaries_are_ascii_as_in_go() {
    let text = "abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[";
    for (pattern, expected) in [
        ("\\d", Some("abc <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a<1>_-z.X \\d \\<1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<1><2> \\b ]^-[")),
        ("\\D", Some("<a><b><c>< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}><b><e><r>< ><a><l><l><e><s>< ><a><\u{9}><b><\u{a}><c><\u{c}><d><\u{d}><e><\u{b}><f>< ><g><\u{a0}><h><\u{2003}><i><\u{85}><j>< ><K><e><l><v><i><n>< ><\u{212a}>< ><l><o><n><g>< ><\u{17f}>< ><s>< ><a>1<_><-><z><.><X>< ><\\><d>< ><\\>1< ><d>< ><<><a><>>< ><b><{><s><t><a><r><t><}>< ><{><x><}>< ><\u{e9}><b>< ><b><\u{e9}>< ><a><a><b>< ><m><e><@><e><x><a><m><p><l><e><.><o><r><g>< ><\u{df}><@><\u{fc}><.><d><e>< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\><b>< ><]><^><-><[>")),
        ("\\s", Some("abc< >123< >\u{661}\u{662}\u{969}\u{ff14}< >\u{fc}ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e\u{b}f< >g\u{a0}h\u{2003}i\u{85}j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a1_-z.X< >\\d< >\\1< >d< ><a>< >b{start}< >{x}< >\u{e9}b< >b\u{e9}< >aab< >me@example.org< >\u{df}@\u{fc}.de< >\u{3b1}\u{3b2}\u{3b3}12< >\\b< >]^-[")),
        ("\\S", Some("<a><b><c> <1><2><3> <\u{661}><\u{662}><\u{969}><\u{ff14}> <\u{fc}><b><e><r> <a><l><l><e><s> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e><\u{b}><f> <g><\u{a0}><h><\u{2003}><i><\u{85}><j> <K><e><l><v><i><n> <\u{212a}> <l><o><n><g> <\u{17f}> <s> <a><1><_><-><z><.><X> <\\><d> <\\><1> <d> <<><a><>> <b><{><s><t><a><r><t><}> <{><x><}> <\u{e9}><b> <b><\u{e9}> <a><a><b> <m><e><@><e><x><a><m><p><l><e><.><o><r><g> <\u{df}><@><\u{fc}><.><d><e> <\u{3b1}><\u{3b2}><\u{3b3}><1><2> <\\><b> <]><^><-><[>")),
        ("\\w", Some("<a><b><c> <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<b><e><r> <a><l><l><e><s> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <K><e><l><v><i><n> \u{212a} <l><o><n><g> \u{17f} <s> <a><1><_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<s><t><a><r><t>} {<x>} \u{e9}<b> <b>\u{e9} <a><a><b> <m><e>@<e><x><a><m><p><l><e>.<o><r><g> \u{df}@\u{fc}.<d><e> \u{3b1}\u{3b2}\u{3b3}<1><2> \\<b> ]^-[")),
        ("\\W", Some("abc< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}>ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< ><\u{212a}>< >long< ><\u{17f}>< >s< >a1_<->z<.>X< ><\\>d< ><\\>1< >d< ><<>a<>>< >b<{>start<}>< ><{>x<}>< ><\u{e9}>b< >b<\u{e9}>< >aab< >me<@>example<.>org< ><\u{df}><@><\u{fc}><.>de< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\>b< ><]><^><-><[>")),
        ("\\b", Some("<>abc<> <>123<> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<>ber<> <>alles<> <>a<>\u{9}<>b<>\u{a}<>c<>\u{c}<>d<>\u{d}<>e<>\u{b}<>f<> <>g<>\u{a0}<>h<>\u{2003}<>i<>\u{85}<>j<> <>Kelvin<> \u{212a} <>long<> \u{17f} <>s<> <>a1_<>-<>z<>.<>X<> \\<>d<> \\<>1<> <>d<> <<>a<>> <>b<>{<>start<>} {<>x<>} \u{e9}<>b<> <>b<>\u{e9} <>aab<> <>me<>@<>example<>.<>org<> \u{df}@\u{fc}.<>de<> \u{3b1}\u{3b2}\u{3b3}<>12<> \\<>b<> ]^-[")),
        ("\\B", Some("a<>b<>c 1<>2<>3 <>\u{661}<>\u{662}<>\u{969}<>\u{ff14}<> <>\u{fc}b<>e<>r a<>l<>l<>e<>s a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j K<>e<>l<>v<>i<>n <>\u{212a}<> l<>o<>n<>g <>\u{17f}<> s a<>1<>_-z.X <>\\d <>\\1 d <><a><> b{s<>t<>a<>r<>t}<> <>{x}<> <>\u{e9}b b\u{e9}<> a<>a<>b m<>e@e<>x<>a<>m<>p<>l<>e.o<>r<>g <>\u{df}<>@<>\u{fc}<>.d<>e <>\u{3b1}<>\u{3b2}<>\u{3b3}1<>2 <>\\b <>]<>^<>-<>[<>")),
        ("\\Bb", Some("a<b>c 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aa<b> me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\b\\w+\\b", Some("<abc> <123> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<ber> <alles> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <Kelvin> \u{212a} <long> \u{17f} <s> <a1_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<start>} {<x>} \u{e9}<b> <b>\u{e9} <aab> <me>@<example>.<org> \u{df}@\u{fc}.<de> \u{3b1}\u{3b2}\u{3b3}<12> \\<b> ]^-[")),
        ("[\\d\\s]", Some("abc< ><1><2><3>< >\u{661}\u{662}\u{969}\u{ff14}< >\u{fc}ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e\u{b}f< >g\u{a0}h\u{2003}i\u{85}j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a<1>_-z.X< >\\d< >\\<1>< >d< ><a>< >b{start}< >{x}< >\u{e9}b< >b\u{e9}< >aab< >me@example.org< >\u{df}@\u{fc}.de< >\u{3b1}\u{3b2}\u{3b3}<1><2>< >\\b< >]^-[")),
        ("[a\\W]", Some("<a>bc< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}>ber< ><a>lles< ><a><\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< ><\u{212a}>< >long< ><\u{17f}>< >s< ><a>1_<->z<.>X< ><\\>d< ><\\>1< >d< ><<><a><>>< >b<{>st<a>rt<}>< ><{>x<}>< ><\u{e9}>b< >b<\u{e9}>< ><a><a>b< >me<@>ex<a>mple<.>org< ><\u{df}><@><\u{fc}><.>de< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\>b< ><]><^><-><[>")),
        ("[\\w-z]", Some("<a><b><c> <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<b><e><r> <a><l><l><e><s> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <K><e><l><v><i><n> \u{212a} <l><o><n><g> \u{17f} <s> <a><1><_><-><z>.<X> \\<d> \\<1> <d> <<a>> <b>{<s><t><a><r><t>} {<x>} \u{e9}<b> <b>\u{e9} <a><a><b> <m><e>@<e><x><a><m><p><l><e>.<o><r><g> \u{df}@\u{fc}.<d><e> \u{3b1}\u{3b2}\u{3b3}<1><2> \\<b> ]^<->[")),
        ("[\\d-z]", Some("abc <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a<1>_<-><z>.X \\d \\<1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<1><2> \\b ]^<->[")),
        ("[^\\d]", Some("<a><b><c>< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}><b><e><r>< ><a><l><l><e><s>< ><a><\u{9}><b><\u{a}><c><\u{c}><d><\u{d}><e><\u{b}><f>< ><g><\u{a0}><h><\u{2003}><i><\u{85}><j>< ><K><e><l><v><i><n>< ><\u{212a}>< ><l><o><n><g>< ><\u{17f}>< ><s>< ><a>1<_><-><z><.><X>< ><\\><d>< ><\\>1< ><d>< ><<><a><>>< ><b><{><s><t><a><r><t><}>< ><{><x><}>< ><\u{e9}><b>< ><b><\u{e9}>< ><a><a><b>< ><m><e><@><e><x><a><m><p><l><e><.><o><r><g>< ><\u{df}><@><\u{fc}><.><d><e>< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\><b>< ><]><^><-><[>")),
        ("[^\\D]", Some("abc <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a<1>_-z.X \\d \\<1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<1><2> \\b ]^-[")),
        ("[^\\s]", Some("<a><b><c> <1><2><3> <\u{661}><\u{662}><\u{969}><\u{ff14}> <\u{fc}><b><e><r> <a><l><l><e><s> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e><\u{b}><f> <g><\u{a0}><h><\u{2003}><i><\u{85}><j> <K><e><l><v><i><n> <\u{212a}> <l><o><n><g> <\u{17f}> <s> <a><1><_><-><z><.><X> <\\><d> <\\><1> <d> <<><a><>> <b><{><s><t><a><r><t><}> <{><x><}> <\u{e9}><b> <b><\u{e9}> <a><a><b> <m><e><@><e><x><a><m><p><l><e><.><o><r><g> <\u{df}><@><\u{fc}><.><d><e> <\u{3b1}><\u{3b2}><\u{3b3}><1><2> <\\><b> <]><^><-><[>")),
        ("[^\\S]", Some("abc< >123< >\u{661}\u{662}\u{969}\u{ff14}< >\u{fc}ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e\u{b}f< >g\u{a0}h\u{2003}i\u{85}j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a1_-z.X< >\\d< >\\1< >d< ><a>< >b{start}< >{x}< >\u{e9}b< >b\u{e9}< >aab< >me@example.org< >\u{df}@\u{fc}.de< >\u{3b1}\u{3b2}\u{3b3}12< >\\b< >]^-[")),
        ("[^\\w]", Some("abc< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}>ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< ><\u{212a}>< >long< ><\u{17f}>< >s< >a1_<->z<.>X< ><\\>d< ><\\>1< >d< ><<>a<>>< >b<{>start<}>< ><{>x<}>< ><\u{e9}>b< >b<\u{e9}>< >aab< >me<@>example<.>org< ><\u{df}><@><\u{fc}><.>de< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\>b< ><]><^><-><[>")),
        ("[^\\W]", Some("<a><b><c> <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<b><e><r> <a><l><l><e><s> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <K><e><l><v><i><n> \u{212a} <l><o><n><g> \u{17f} <s> <a><1><_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<s><t><a><r><t>} {<x>} \u{e9}<b> <b>\u{e9} <a><a><b> <m><e>@<e><x><a><m><p><l><e>.<o><r><g> \u{df}@\u{fc}.<d><e> \u{3b1}\u{3b2}\u{3b3}<1><2> \\<b> ]^-[")),
        ("[]\\d]", Some("abc <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a<1>_-z.X \\d \\<1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<1><2> \\b <]>^-[")),
        ("[^]\\d]", Some("<a><b><c>< >123< ><\u{661}><\u{662}><\u{969}><\u{ff14}>< ><\u{fc}><b><e><r>< ><a><l><l><e><s>< ><a><\u{9}><b><\u{a}><c><\u{c}><d><\u{d}><e><\u{b}><f>< ><g><\u{a0}><h><\u{2003}><i><\u{85}><j>< ><K><e><l><v><i><n>< ><\u{212a}>< ><l><o><n><g>< ><\u{17f}>< ><s>< ><a>1<_><-><z><.><X>< ><\\><d>< ><\\>1< ><d>< ><<><a><>>< ><b><{><s><t><a><r><t><}>< ><{><x><}>< ><\u{e9}><b>< ><b><\u{e9}>< ><a><a><b>< ><m><e><@><e><x><a><m><p><l><e><.><o><r><g>< ><\u{df}><@><\u{fc}><.><d><e>< ><\u{3b1}><\u{3b2}><\u{3b3}>12< ><\\><b>< >]<^><-><[>")),
        ("[\\]\\d]", Some("abc <1><2><3> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a<1>_-z.X \\d \\<1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<1><2> \\b <]>^-[")),
        ("[\\\\d]", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}<d>\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X <\\><d> <\\>1 <d> <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.<d>e \u{3b1}\u{3b2}\u{3b3}12 <\\>b ]^-[")),
        ("\\\\d", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X <\\d> \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\\\\\d", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d <\\1> d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\\\\\\\d", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\\\b", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 <\\b> ]^-[")),
        ("(?i)\\w+", Some("<abc> <123> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<ber> <alles> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <Kelvin> <\u{212a}> <long> <\u{17f}> <s> <a1_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<start>} {<x>} \u{e9}<b> <b>\u{e9} <aab> <me>@<example>.<org> \u{df}@\u{fc}.<de> \u{3b1}\u{3b2}\u{3b3}<12> \\<b> ]^-[")),
        ("(?i)\\W+", Some("abc< >123< \u{661}\u{662}\u{969}\u{ff14} \u{fc}>ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a1_<->z<.>X< \\>d< \\>1< >d< <>a<> >b<{>start<} {>x<} \u{e9}>b< >b<\u{e9} >aab< >me<@>example<.>org< \u{df}@\u{fc}.>de< \u{3b1}\u{3b2}\u{3b3}>12< \\>b< ]^-[>")),
        ("(?i)[\\w]+", Some("<abc> <123> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<ber> <alles> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <Kelvin> <\u{212a}> <long> <\u{17f}> <s> <a1_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<start>} {<x>} \u{e9}<b> <b>\u{e9} <aab> <me>@<example>.<org> \u{df}@\u{fc}.<de> \u{3b1}\u{3b2}\u{3b3}<12> \\<b> ]^-[")),
        ("(?i)[\\W]+", Some("abc< >123< \u{661}\u{662}\u{969}\u{ff14} \u{fc}>ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a1_<->z<.>X< \\>d< \\>1< >d< <>a<> >b<{>start<} {>x<} \u{e9}>b< >b<\u{e9} >aab< >me<@>example<.>org< \u{df}@\u{fc}.>de< \u{3b1}\u{3b2}\u{3b3}>12< \\>b< ]^-[>")),
        ("(?i)[^\\w]+", Some("abc< >123< \u{661}\u{662}\u{969}\u{ff14} \u{fc}>ber< >alles< >a<\u{9}>b<\u{a}>c<\u{c}>d<\u{d}>e<\u{b}>f< >g<\u{a0}>h<\u{2003}>i<\u{85}>j< >Kelvin< >\u{212a}< >long< >\u{17f}< >s< >a1_<->z<.>X< \\>d< \\>1< >d< <>a<> >b<{>start<} {>x<} \u{e9}>b< >b<\u{e9} >aab< >me<@>example<.>org< \u{df}@\u{fc}.>de< \u{3b1}\u{3b2}\u{3b3}>12< \\>b< ]^-[>")),
        ("(?i)[^\\W]+", Some("<abc> <123> \u{661}\u{662}\u{969}\u{ff14} \u{fc}<ber> <alles> <a>\u{9}<b>\u{a}<c>\u{c}<d>\u{d}<e>\u{b}<f> <g>\u{a0}<h>\u{2003}<i>\u{85}<j> <Kelvin> <\u{212a}> <long> <\u{17f}> <s> <a1_>-<z>.<X> \\<d> \\<1> <d> <<a>> <b>{<start>} {<x>} \u{e9}<b> <b>\u{e9} <aab> <me>@<example>.<org> \u{df}@\u{fc}.<de> \u{3b1}\u{3b2}\u{3b3}<12> \\<b> ]^-[")),
        ("(?i)\\b.", Some("<a>bc< ><1>23< >\u{661}\u{662}\u{969}\u{ff14} \u{fc}<b>er< ><a>lles< ><a><\u{9}><b>\u{a}<c><\u{c}><d><\u{d}><e><\u{b}><f>< ><g><\u{a0}><h><\u{2003}><i><\u{85}><j>< ><K>elvin< >\u{212a} <l>ong< >\u{17f} <s>< ><a>1_<-><z><.><X>< >\\<d>< >\\<1>< ><d>< ><<a><>> <b><{><s>tart<}> {<x><}> \u{e9}<b>< ><b><\u{e9}> <a>ab< ><m>e<@><e>xample<.><o>rg< >\u{df}@\u{fc}.<d>e< >\u{3b1}\u{3b2}\u{3b3}<1>2< >\\<b>< >]^-[")),
        ("(?m)^\\s*\\w+$", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\<a\\>", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <<a>> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\b{start}", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b<{start}> {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\b{2}a", Some("<a>bc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber <a>lles <a>\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s <a>1_-z.X \\d \\1 d <<a>> b{start} {x} \u{e9}b b\u{e9} <a>ab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\B{x}", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} <{x}> \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("[\\<]", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <<>a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("\\d{2,3}", Some("abc <123> \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab me@example.org \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}<12> \\b ]^-[")),
        ("\\w*?@\\w+\\.\\w{2,}", Some("abc 123 \u{661}\u{662}\u{969}\u{ff14} \u{fc}ber alles a\u{9}b\u{a}c\u{c}d\u{d}e\u{b}f g\u{a0}h\u{2003}i\u{85}j Kelvin \u{212a} long \u{17f} s a1_-z.X \\d \\1 d <a> b{start} {x} \u{e9}b b\u{e9} aab <me@example.org> \u{df}@\u{fc}.de \u{3b1}\u{3b2}\u{3b3}12 \\b ]^-[")),
        ("[\\b]", None),
        ("[\\B]", None),
    ] {
        let context = Value::Object([field(pattern, "p"), field(text, "t")].into());
        let out = render_with(
            Limits::default(),
            r#"{{ regexReplaceAll .p .t "<${0}>" }}"#,
            context,
        );
        assert_eq!(out.ok().as_deref(), expected, "{pattern}");
    }
}

#[test]
fn every_regex_function_reads_a_pattern_as_go_does() {
    check(&[
        (
            r#"{{ regexMatch "^\\d+$" "12" }} {{ regexMatch "^\\d+$" "\u0661\u0662" }} {{ mustRegexMatch "^\\w+$" "\u00fcber" }}"#,
            "true false false",
        ),
        (r#"{{ regexFind "\\d+" "\u0661 42" }}"#, "42"),
        (
            r#"{{ toJson (regexFindAll "\\d" "\u06611\u06622" -1) }}"#,
            r#"["1","2"]"#,
        ),
        (
            r#"{{ toJson (regexSplit "\\s" "a\u00a0b c" -1) }}"#,
            "[\"a\u{a0}b\",\"c\"]",
        ),
        (
            r#"{{ regexReplaceAllLiteral "\\w" "a\u00fc" "-" }}"#,
            "-\u{fc}",
        ),
    ]);
}

#[test]
fn regex_set_syntax_is_literal_and_quoting_works_as_in_go() {
    // Each result checked against Go 1.26 `regexp.MustCompile(p).ReplaceAllString`.
    check(&[
        (r#"{{ regexReplaceAll "[a&&b]" "a&b-c" "_" }}"#, "___-c"),
        (r#"{{ regexReplaceAll "[a~~b]" "a~b-c" "_" }}"#, "___-c"),
        (r#"{{ regexReplaceAll "[[x]" "[x]y" "_" }}"#, "__]y"),
        // `[:` without a `:]` after it is two members.
        (r#"{{ regexReplaceAll "[[:]]" ":]a[]" "_" }}"#, "_a_"),
        (r#"{{ regexReplaceAll "[x[:]y]" ":y]x xy]" "_" }}"#, "_x _"),
        (r#"{{ regexReplaceAll "[[:a]" "[:ab" "_" }}"#, "___b"),
        (r#"{{ toJson (regexSplit "\\Q" "" -1) }}"#, r#"[""]"#),
        (r#"{{ regexReplaceAll "[--a]" "-/a b" "_" }}"#, "___ b"),
        (r#"{{ regexReplaceAll "[][]" "a[b]c" "_" }}"#, "a_b_c"),
        (r#"{{ regexReplaceAll "[[:digit:]x]" "1x[y" "_" }}"#, "__[y"),
        (
            r#"{{ regexReplaceAll "\\Qa.c\\E+" "a.cc abc" "_" }}"#,
            "_ abc",
        ),
        (r#"{{ regexReplaceAll "\\Qa.b" "a.b axb" "_" }}"#, "_ axb"),
    ]);
}

#[test]
fn an_unknown_named_class_is_an_error_as_in_go() {
    let error = gtmpl_ng::template(r#"{{ regexMatch "[[:foo:]]" "f" }}"#, 0);
    assert!(error.is_err());
}

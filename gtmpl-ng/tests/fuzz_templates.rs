//! Throws generated templates at the parser and every function. Whatever a template
//! says, the answer is output or an error: no panic and no endless loop.
//!
//! Two passes: every function with every small tuple of edge values, then random
//! templates. The inputs are generated deterministically, so a failure reproduces,
//! except through the functions that are random or read the clock themselves.
//! `GTMPL_FUZZ_CASES` and `GTMPL_FUZZ_SEED` widen the random pass beyond what CI does:
//!
//! ```sh
//! GTMPL_FUZZ_CASES=5000000 GTMPL_FUZZ_SEED=7 cargo test --all-features --test fuzz_templates
//! ```

use gtmpl_ng::funcs::BUILTINS;
use gtmpl_ng::{Context, Func, Template, Value};
use std::collections::{BTreeMap, HashMap};
use std::panic;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

const DEFAULT_CASES: u64 = 40_000;
const DEFAULT_SEED: u64 = 0x25;

/// Panics of every thread, the lexer's included, which `catch_unwind` would not see.
static PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Rng(u64);

impl Rng {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % bound as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// Pieces of template syntax, glued together in any order.
#[rustfmt::skip]
const SYNTAX: &[&str] = &[
    "{{", "}}", "{{-", "-}}", " ", "\n", "\r", "\t", ".", "$", "$x", ":=", "=", ",", "|",
    "(", ")", "\"", "'", "`", "\\", "\\x", "\\u", "\\U", "4", "0", "9", "D8", "c3", "+", "-",
    "_", "e", "p", "x", "0x", "0b", "0o", "i", "/*", "*/", "if", "else", "end", "range", "with",
    "define", "template", "block", "break", "continue", "nil", "true", "é", "😀", "→",
    "\u{a0}", "\u{3000}", "\0", ".a", ".a.b", "print", "printf", "len", "%", "[", "]", "#",
    "*", "v", "q", "s", "d",
];

/// Arguments of a function call, including the ones at the edges.
#[rustfmt::skip]
const ARGUMENTS: &[&str] = &[
    "0", "1", "-1", "2", "7", "64", "1000", "1000000", "2147483647", "-2147483648",
    "4294967296", "9223372036854775807", "-9223372036854775808", "18446744073709551615",
    "1.5", "-0.0", "1e308", "-1e308", "0x1p-1074", "'é'", "true", "false", "nil", ".",
    ".s", ".u", ".empty", ".i", ".min", ".max", ".big", ".f", ".nan", ".inf", ".list",
    ".mixed", ".empties", ".map", ".deep", ".nil", ".missing",
    r#""""#, r#""a""#, r#""é""#, r#""héllo wörld""#, r#""😀😀😀""#, r#"" \t\n""#,
    r#""a.b.c""#, r#""1.2.3-rc.1+é""#, r#"">=1.x || ~2""#, r#""2006-01-02T15:04:05Z07:00""#,
    r#""-1h30m""#, r#""9999999999999999999h""#, r#""%*d""#, r#""%[3]*.[2]*[1]f""#,
    r#""%!(é""#, r#""%-010.999999x""#, r#""[é-""#, r#""(a*)*""#, r#""$1é${x}""#,
    r#""{\"a\":[1,{\"é\":null}]}""#, r#""[1,2""#, r#""a: &x [*x]""#, r#""- - - é""#,
    r#""-----BEGIN CERTIFICATE-----""#, r#""://é@[::1]:99999/%zz?#""#, r#""999.999.999.999""#,
    r#""sha256""#, r#""\x00""#, r#""İǅﬁ""#, r#""e\u0301""#,
    "(list)", "(list 1 2 3)", r#"(list "é" nil (list))"#, "(dict)", r#"(dict "a" 1 "é" (dict))"#,
];

fn functions() -> Vec<(&'static str, Func)> {
    #[allow(unused_mut)]
    let mut all = BUILTINS.to_vec();
    #[cfg(feature = "helm-functions")]
    all.extend_from_slice(gtmpl_ng::helm_functions::HELM_FUNCTIONS);
    #[cfg(feature = "mows-functions")]
    all.extend_from_slice(gtmpl_ng::mows_functions::MOWS_FUNCTIONS);
    all
}

fn data() -> Value {
    let list = |items: Vec<Value>| Value::Array(items);
    let mut map = HashMap::new();
    map.insert("a".to_owned(), Value::from(1));
    map.insert("é".to_owned(), Value::from("😀"));
    map.insert(String::new(), Value::Nil);
    let mut deep = Value::from(1);
    for _ in 0..200 {
        deep = list(vec![deep]);
    }
    let fields: [(&str, Value); 14] = [
        ("s", Value::from("héllo wörld")),
        ("u", Value::from("😀é→")),
        ("empty", Value::from("")),
        ("i", Value::from(-7)),
        ("min", Value::from(i64::MIN)),
        ("max", Value::from(i64::MAX)),
        ("big", Value::from(u64::MAX)),
        ("f", Value::from(2.5)),
        ("nan", Value::from(f64::NAN)),
        ("inf", Value::from(f64::NEG_INFINITY)),
        ("list", list(vec![1.into(), "é".into(), Value::Nil])),
        ("mixed", list(vec![1.5.into(), Value::from(map.clone())])),
        ("empties", list(vec![])),
        ("deep", deep),
    ];
    let mut root: HashMap<String, Value> = fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    root.insert("map".to_owned(), Value::from(map));
    root.insert("nil".to_owned(), Value::Nil);
    Value::from(root)
}

fn soup(rng: &mut Rng) -> String {
    let body: String = (0..1 + rng.below(12)).map(|_| rng.pick(SYNTAX)).collect();
    match rng.below(4) {
        0 => body,
        1 => format!("{{{{{body}}}}}"),
        2 => format!("{{{{\"{body}\"}}}}"),
        _ => format!("{{{{range .list}}}}{{{{{body}}}}}{{{{end}}}}"),
    }
}

fn call(rng: &mut Rng, names: &[&str]) -> String {
    let arguments = |rng: &mut Rng| -> String {
        (0..rng.below(5))
            .map(|_| format!(" {}", rng.pick(ARGUMENTS)))
            .collect()
    };
    let name = rng.pick(names);
    let first = arguments(rng);
    match rng.below(4) {
        // Feed one function's result to another.
        0 => {
            let second = rng.pick(names);
            let rest = arguments(rng);
            format!("{{{{ {name}{first} | {second}{rest} }}}}")
        }
        1 => {
            let format: String = (0..1 + rng.below(6))
                .map(|_| {
                    rng.pick(&[
                        "%",
                        "-",
                        "+",
                        "#",
                        "0",
                        " ",
                        ".",
                        "*",
                        "[",
                        "]",
                        "1",
                        "9",
                        "65536",
                        "1000000",
                        "999999999",
                        "v",
                        "s",
                        "d",
                        "q",
                        "x",
                        "X",
                        "f",
                        "e",
                        "g",
                        "b",
                        "o",
                        "c",
                        "U",
                        "t",
                        "é",
                    ])
                })
                .collect();
            format!("{{{{ printf \"%{format}\"{first} }}}}")
        }
        _ => format!("{{{{ {name}{first} }}}}"),
    }
}

/// Values at the edges of what a function may be handed.
fn edge_values() -> Vec<Value> {
    vec![
        Value::from(i64::MIN),
        Value::from(i64::MAX),
        Value::from(i64::MAX - 7),
        Value::from(u64::MAX),
        Value::from(-1),
        Value::from(0),
        Value::from(1),
        Value::from(100),
        Value::from(1e308),
        Value::from(""),
        Value::from("é😀"),
        Value::from("%.70000U"),
        Value::Array(vec![1.into(), "é".into()]),
        Value::Object(HashMap::from([("é".to_owned(), Value::Nil)])),
        Value::Nil,
    ]
}

/// Functions that take long by design. They get one argument at most here; the random
/// pass calls them with more.
const SLOW: &[&str] = &[
    "bcrypt",
    "derivePassword",
    "genCA",
    "genPrivateKey",
    "genSelfSignedCert",
    "genSignedCert",
    "htpasswd",
];

/// What the thread running the cases reports to the one watching it.
enum Event {
    Starts(String),
    Panicked(String),
}

/// Runs one case and reports the panics it caused, on this thread or the lexer's.
fn run_case(sender: &mpsc::Sender<Event>, description: String, case: impl FnOnce()) {
    sender.send(Event::Starts(description)).unwrap();
    let _ = panic::catch_unwind(panic::AssertUnwindSafe(case));
    for message in PANICS.lock().unwrap().drain(..) {
        sender.send(Event::Panicked(message)).unwrap();
    }
}

fn call_every_function(sender: &mpsc::Sender<Event>, functions: &[(&'static str, Func)]) {
    let values = edge_values();
    for (name, function) in functions {
        let longest = if SLOW.contains(name) { 1 } else { 3 };
        for length in 0..=longest {
            for tuple in 0..values.len().pow(length) {
                let arguments: Vec<Value> = (0..length)
                    .map(|place| values[tuple / values.len().pow(place) % values.len()].clone())
                    .collect();
                let description = format!("{name} {arguments:?}");
                run_case(sender, description, || {
                    let _ = function(&arguments);
                });
            }
        }
    }
}

/// Each piece of syntax, and what recurses in the parser, far more often than any
/// limit allows. Only returning at all is checked: an overflow aborts the process.
fn repeat_every_piece(sender: &mpsc::Sender<Event>) {
    const DEEPER: &[&str] = &[
        "{{else if 0}}",
        "{{else with 0}}",
        "{{if 1}}{{else if ((0))}}",
        "{{define \"a\"}}",
        "(print ",
    ];
    for piece in SYNTAX.iter().chain(DEEPER) {
        for opening in ["", "{{", "{{if 0}}", "{{with 0}}"] {
            let source = format!("{opening}{}", piece.repeat(100_000));
            run_case(sender, format!("{opening:?} {piece:?} repeated"), || {
                let _ = Template::default().parse(source.as_str());
            });
        }
    }
}

#[test]
fn generated_templates_neither_panic_nor_hang() {
    let setting = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .map(|v| v.parse().expect("a number"))
            .unwrap_or(default)
    };
    let cases = setting("GTMPL_FUZZ_CASES", DEFAULT_CASES);
    // Xorshift stays at zero forever.
    let seed = setting("GTMPL_FUZZ_SEED", DEFAULT_SEED).max(1);

    panic::set_hook(Box::new(|info| {
        PANICS.lock().unwrap().push(info.to_string());
    }));

    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let functions = functions();
        call_every_function(&sender, &functions);
        repeat_every_piece(&sender);

        let names: Vec<&str> = functions.iter().map(|(name, _)| *name).collect();
        let context = Context::from(data());
        let mut rng = Rng(seed);
        for case in 0..cases {
            let source = if case % 2 == 0 {
                soup(&mut rng)
            } else {
                call(&mut rng, &names)
            };
            run_case(&sender, format!("{source:?}"), || {
                let mut template = Template::default();
                template.add_funcs(&functions);
                if template.parse(source.as_str()).is_ok() {
                    let _ = template.render(&context);
                }
            });
        }
    });

    // One entry per panic location, with the shortest case that reached it.
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    let mut current = String::new();
    let mut hung = None;
    loop {
        match receiver.recv_timeout(Duration::from_secs(30)) {
            Ok(Event::Starts(description)) => current = description,
            Ok(Event::Panicked(message)) => {
                // The location without the message, which often quotes the input.
                let location = message.lines().next().unwrap_or_default().to_owned();
                let shortest = found.entry(location).or_insert_with(|| current.clone());
                if current.len() < shortest.len() {
                    shortest.clone_from(&current);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                hung = Some(current.clone());
                break;
            }
        }
    }
    let _ = panic::take_hook();

    assert_eq!(hung, None, "no answer within 30 seconds (seed {seed})");
    assert!(
        found.is_empty(),
        "{} panics (seed {seed}):\n{}",
        found.len(),
        found
            .iter()
            .map(|(location, case)| format!("{case}\n  {location}\n"))
            .collect::<String>()
    );
}

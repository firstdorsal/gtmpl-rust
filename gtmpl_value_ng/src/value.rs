use std::cmp::PartialEq;
use std::collections::HashMap;
use std::fmt;
use thiserror::Error;

#[doc(inline)]
pub use crate::number::{Number, NumberKind};

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum FuncError {
    #[error("unable to convert argument from value")]
    UnableToConvertFromValue,
    #[error("{0} requires at least {1} argument(s)")]
    AtLeastXArgs(String, usize),
    #[error("{0} requires exactly {1} argument(s)")]
    ExactlyXArgs(String, usize),
    /// A function refused to produce as much as the template asked for. `what` names
    /// the unit being counted ("characters", "elements"), so the message says which
    /// argument to look at.
    #[error("{function}: {count} {what} is more than the {limit} this allows")]
    TooMuchOutput {
        function: String,
        count: usize,
        what: String,
        limit: usize,
    },
    /// An index outside the indexed value, carried as text so a non-numeric key can
    /// be named too.
    #[error("index out of range: {index}")]
    IndexOutOfRange { index: String },
    /// A certificate validity that no certificate date can carry.
    #[error(
        "{function}: a validity of {days} days is further off than a certificate date can reach"
    )]
    InvalidValidity { function: String, days: i64 },
    #[error("{0}")]
    Generic(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Function type supported by `gtmpl_value_ng`.
pub type Func = fn(&[Value]) -> Result<Value, FuncError>;

/// Wrapper struct for `Func`.
#[derive(Clone)]
pub struct Function {
    pub f: Func,
}

impl PartialEq for Function {
    /// Two wrappers are equal when they hold the same function.
    ///
    /// Function addresses are not guaranteed to be unique -- the compiler may merge
    /// identical functions or emit one in several codegen units -- so this answers
    /// about the pointer, not about behaviour. It is what the template engine needs to
    /// compare two `Value::Function`s at all.
    fn eq(&self, other: &Function) -> bool {
        std::ptr::fn_addr_eq(self.f, other.f)
    }
}

impl fmt::Debug for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Function")
    }
}

impl fmt::Display for Function {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Function")
    }
}

/// Represents a gtmpl value.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[cfg_attr(feature = "serde", serde(untagged))]
pub enum Value {
    /// A value that is not there at all, which is how Go renders a missing field.
    /// It writes as `null`, but absence is not something a document can state, so
    /// reading `null` back gives [`Value::Nil`].
    NoValue,
    Nil,
    Bool(bool),
    String(String),
    /// A struct's fields, as `#[derive(Gtmpl)]` produces. It has the same shape as
    /// [`Value::Map`] and writes as one; only its provenance differs, and a document
    /// cannot carry that, so reading a map back gives `Map`.
    Object(HashMap<String, Value>),
    Map(HashMap<String, Value>),
    Array(Vec<Value>),
    /// A function cannot be written to a document or read from one.
    #[cfg_attr(feature = "serde", serde(skip))]
    Function(Function),
    Number(Number),
}

/// The key under which `serde_json` hands over a number as a one-entry map, holding
/// its digits as a string. It does that for every number read from text once any crate
/// in the build turns its `arbitrary_precision` feature on.
#[cfg(feature = "serde")]
const SERDE_JSON_NUMBER: &str = "$serde_json::private::Number";

/// Written by hand rather than derived as `untagged`: that buffers the whole input
/// before trying the variants and then buffers it again at every level of nesting, so
/// a small but deeply nested document took hundreds of megabytes to read. A document
/// says what each value is, so one pass is enough. How deep it may nest is for the
/// format to limit, as `serde_json` does.
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for Value {
    fn deserialize<D>(deserializer: D) -> Result<Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_any(ValueVisitor)
    }
}

#[cfg(feature = "serde")]
struct ValueVisitor;

#[cfg(feature = "serde")]
impl<'de> serde::de::Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("null, a boolean, a number, a string, an array or a map with string keys")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Nil)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Nil)
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(Value::Number(Number::unsigned(n)))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(Value::Number(match u64::try_from(n) {
            Ok(n) => Number::unsigned(n),
            Err(_) => Number::signed(n),
        }))
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(Value::Number(Number::float(n)))
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(Value::String(s.to_owned()))
    }

    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(Value::String(s))
    }

    fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<Value, E> {
        match std::str::from_utf8(bytes) {
            Ok(s) => self.visit_str(s),
            Err(_) => Err(E::invalid_value(serde::de::Unexpected::Bytes(bytes), &self)),
        }
    }

    /// Refused, where the default would pass it on as a string.
    fn visit_char<E: serde::de::Error>(self, c: char) -> Result<Value, E> {
        Err(E::invalid_type(serde::de::Unexpected::Char(c), &self))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Value, A::Error>
    where
        A: serde::de::SeqAccess<'de>,
    {
        // The hint is the input's own claim, so it must not size an allocation alone.
        let mut array = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(1024));
        while let Some(item) = seq.next_element()? {
            array.push(item);
        }
        Ok(Value::Array(array))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Value, A::Error>
    where
        A: serde::de::MapAccess<'de>,
    {
        let mut entries = HashMap::new();
        // A key is read as a value first: asking for a `String` would let a format
        // turn a number into one.
        while let Some(key) = map.next_key::<Value>()? {
            let Value::String(key) = key else {
                return Err(serde::de::Error::custom("a map key has to be a string"));
            };
            entries.insert(key, map.next_value()?);
        }
        if entries.len() == 1 {
            if let Some(Value::String(digits)) = entries.get(SERDE_JSON_NUMBER) {
                return parse_number(digits)
                    .map(Value::Number)
                    .ok_or_else(|| serde::de::Error::custom("number out of range"));
            }
        }
        Ok(Value::Map(entries))
    }
}

/// Reads the digits of a JSON number into what `serde_json` yields for it without
/// `arbitrary_precision`: an integer if it fits one, a float otherwise, `-0` included,
/// and nothing for a magnitude no float holds.
#[cfg(feature = "serde")]
fn parse_number(digits: &str) -> Option<Number> {
    if let Ok(n) = digits.parse() {
        return Some(Number::unsigned(n));
    }
    match digits.parse() {
        Ok(n) if n < 0 => Some(Number::signed(n)),
        _ => digits
            .parse()
            .ok()
            .filter(|n: &f64| n.is_finite())
            .map(Number::float),
    }
}

impl Value {
    pub fn from<T>(t: T) -> Self
    where
        T: Into<Value>,
    {
        t.into()
    }
}

impl fmt::Display for Value {
    /// Renders the value the way Go's `fmt` prints it with `%v`.
    ///
    /// A container used to fall back on Rust's `Debug`, so an array rendered as
    /// `[String("a"), Bool(true)]` where Go writes `[a true]`. A map's keys are
    /// sorted, as Go has sorted them since 1.12, so the same data renders the same way
    /// twice.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Value::NoValue => write!(f, "<no value>"),
            Value::Nil => write!(f, "<nil>"),
            Value::Bool(ref b) => write!(f, "{}", b),
            Value::String(ref s) => write!(f, "{}", s),
            Value::Function(ref func) => write!(f, "{}", func),
            Value::Number(ref n) => write!(f, "{}", n),
            Value::Array(ref a) => {
                f.write_str("[")?;
                for (index, item) in a.iter().enumerate() {
                    if index > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}", item)?;
                }
                f.write_str("]")
            }
            Value::Object(ref entries) | Value::Map(ref entries) => {
                f.write_str("map[")?;
                let mut keys: Vec<&String> = entries.keys().collect();
                keys.sort();
                for (index, key) in keys.into_iter().enumerate() {
                    if index > 0 {
                        f.write_str(" ")?;
                    }
                    write!(f, "{}:{}", key, entries[key])?;
                }
                f.write_str("]")
            }
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::number::Number;

    /// `Display` is the path `{{ .list }}` and `{{ print .map }}` take, and it used to
    /// fall back on Rust's `Debug` for a container. Expectations from Go's `fmt`.
    #[test]
    fn a_container_renders_the_way_go_renders_it() {
        let array = Value::Array(vec![
            Value::from("a"),
            Value::from(true),
            Value::from(1u64),
            Value::Nil,
        ]);
        assert_eq!(array.to_string(), "[a true 1 <nil>]");
        assert_eq!(Value::Array(Vec::new()).to_string(), "[]");

        let nested = Value::Array(vec![Value::Array(vec![Value::from("x")])]);
        assert_eq!(nested.to_string(), "[[x]]");
    }

    /// Built in an order that is not the sorted one, so a missing sort shows up.
    #[test]
    fn a_maps_keys_are_sorted() {
        let entries: HashMap<String, Value> = [
            ("z".to_owned(), Value::from(3u64)),
            ("a".to_owned(), Value::from(1u64)),
            ("m".to_owned(), Value::from(2u64)),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            Value::Map(entries.clone()).to_string(),
            "map[a:1 m:2 z:3]",
            "Go has sorted map keys since 1.12"
        );
        assert_eq!(Value::Object(entries).to_string(), "map[a:1 m:2 z:3]");
        assert_eq!(Value::Map(HashMap::new()).to_string(), "map[]");
    }

    #[test]
    fn the_scalars_render_the_way_go_renders_them() {
        assert_eq!(Value::Nil.to_string(), "<nil>");
        assert_eq!(Value::NoValue.to_string(), "<no value>");
        assert_eq!(Value::from(true).to_string(), "true");
        assert_eq!(Value::from("text").to_string(), "text");
        assert_eq!(Value::from(-5i64).to_string(), "-5");
        assert_eq!(Value::Number(Number::float(1e20)).to_string(), "1e+20");
        assert_eq!(Value::Number(Number::float(f64::NAN)).to_string(), "NaN");
    }

    #[test]
    fn a_function_renders_as_its_placeholder() {
        fn f(a: &[Value]) -> Result<Value, FuncError> {
            Ok(a[0].clone())
        }
        assert_eq!(Value::from(f as Func).to_string(), "Function");
    }
}

#[cfg(all(test, feature = "serde"))]
mod serde_test {
    use super::*;
    use crate::number::{Number, NumberKind};

    fn round_trip(value: Value) -> Value {
        let written = serde_json::to_string(&value)
            .unwrap_or_else(|e| panic!("{:?} should serialize: {}", value, e));
        serde_json::from_str(&written)
            .unwrap_or_else(|e| panic!("{} should read back: {}", written, e))
    }

    #[test]
    fn every_representable_variant_round_trips() {
        for value in [
            Value::Nil,
            Value::from(true),
            Value::from(false),
            Value::from("text"),
            Value::from(23u64),
            Value::from(-23i64),
            Value::Number(Number::float(1.5)),
            Value::Array(vec![Value::from(1u64), Value::from("a")]),
            Value::Map(
                [("k".to_owned(), Value::from(1u64))]
                    .into_iter()
                    .collect::<HashMap<_, _>>(),
            ),
        ] {
            assert_eq!(round_trip(value.clone()), value);
        }
    }

    /// `Object` is what `#[derive(Gtmpl)]` produces and used to be `serde(skip)`, so
    /// serializing one failed at runtime with "the enum variant Value::Object cannot
    /// be serialized" -- for the commonest shape there is.
    #[test]
    fn an_object_writes_as_a_map_and_reads_back_as_one() {
        let fields: HashMap<String, Value> =
            [("k".to_owned(), Value::from(1u64))].into_iter().collect();
        let written = serde_json::to_string(&Value::Object(fields.clone())).unwrap();
        assert_eq!(written, r#"{"k":1}"#);
        // A document cannot say "these came from a struct", so they come back as a map.
        assert_eq!(
            round_trip(Value::Object(fields.clone())),
            Value::Map(fields)
        );
    }

    /// Absence is not something a document can state, so it writes as `null` and
    /// reads back as an explicit nil.
    #[test]
    fn an_absent_value_writes_as_null_and_reads_back_as_nil() {
        assert_eq!(serde_json::to_string(&Value::NoValue).unwrap(), "null");
        assert_eq!(round_trip(Value::NoValue), Value::Nil);
    }

    /// What `serde_json` hands over for a number under `arbitrary_precision`, built by
    /// hand so that it is covered without the feature as well.
    fn read_number(digits: &str) -> Result<Value, serde::de::value::Error> {
        use serde::de::value::MapDeserializer;
        let entry = (SERDE_JSON_NUMBER.to_owned(), digits.to_owned());
        serde::Deserialize::deserialize(MapDeserializer::new(std::iter::once(entry)))
    }

    #[test]
    fn an_arbitrary_precision_number_is_read_as_a_number() {
        for (digits, kind) in [
            ("1.5", NumberKind::Float(1.5)),
            ("1", NumberKind::Unsigned(1)),
            ("-1", NumberKind::Signed(-1)),
            ("1e3", NumberKind::Float(1000.0)),
            ("18446744073709551615", NumberKind::Unsigned(u64::MAX)),
            (
                "18446744073709551616",
                NumberKind::Float(18_446_744_073_709_551_616.0),
            ),
        ] {
            match read_number(digits) {
                Ok(Value::Number(n)) => assert_eq!(n.kind(), kind, "{}", digits),
                other => panic!("{} read as {:?}", digits, other),
            }
        }
        match read_number("-0") {
            Ok(Value::Number(n)) => {
                assert!(matches!(n.kind(), NumberKind::Float(f) if f.is_sign_negative()))
            }
            other => panic!("-0 read as {:?}", other),
        }
        assert!(read_number("1e400").is_err());
    }

    /// Under `--features serde_json/arbitrary_precision`, which CI runs, this is the
    /// real thing rather than the imitation above.
    #[test]
    fn numbers_in_a_document_are_read_as_numbers() {
        let read: Value = serde_json::from_str(r#"{"a":[1.5,2,-3]}"#).unwrap();
        assert_eq!(read.to_string(), "map[a:[1.5 2 -3]]");
        let number: Number = serde_json::from_str("1.5").unwrap();
        assert_eq!(number.kind(), NumberKind::Float(1.5));
        assert!(serde_json::from_str::<Number>(r#""1.5""#).is_err());
    }

    #[test]
    fn nesting_stays_bounded_by_the_format() {
        let deep = "[".repeat(100_000);
        let error = serde_json::from_str::<Value>(&deep).unwrap_err();
        assert!(error.to_string().contains("recursion limit"), "{}", error);
    }

    #[test]
    fn a_function_is_refused_rather_than_written_as_something_else() {
        fn f(a: &[Value]) -> Result<Value, FuncError> {
            Ok(a[0].clone())
        }
        assert!(serde_json::to_string(&Value::from(f as Func)).is_err());
    }
}

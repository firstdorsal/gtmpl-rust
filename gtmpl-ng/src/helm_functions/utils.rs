use crate::{FuncError, Value};
use serde::de::{
    DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor,
};
use std::cell::Cell;
use std::collections::HashMap;
use unicode_general_category::{get_general_category, GeneralCategory};

use super::conversion::{
    gtmpl_value_to_serde_json_value, gtmpl_value_to_serde_yaml_value,
    serde_json_value_to_gtmpl_value, serde_yaml_value_to_gtmpl_value,
};

pub fn dict(args: &[Value]) -> Result<Value, FuncError> {
    let mut dict = HashMap::new();
    let mut args = args.iter();
    while let Some(key) = args.next() {
        let value = args
            .next()
            .ok_or(FuncError::Generic("No value found".to_string()))?;
        dict.insert(key.to_string(), value.clone());
    }
    Ok(Value::from(dict))
}

pub fn list(args: &[Value]) -> Result<Value, FuncError> {
    Ok(Value::Array(args.to_vec()))
}

pub fn from_yaml(args: &[Value]) -> Result<Value, FuncError> {
    let value = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;
    let value = value.to_string();
    refuse_oversized_yaml(&value)?;
    let value: serde_yaml_neo::Value =
        serde_yaml_neo::from_str(&value).map_err(|e| FuncError::Generic(e.to_string()))?;
    let value = serde_yaml_value_to_gtmpl_value(value);
    Ok(Value::from(value))
}

/// Refuses a document that would expand past
/// [`Limits::function_output`](crate::Limits::function_output). Every alias repeats
/// what it refers to, so a few hundred kilobytes can stand for gigabytes, and the
/// result would only be measured once it is all in memory. This walks the document
/// first, expanding the same aliases but keeping nothing, and counts the way the
/// produced value is counted: string bytes, elements and keys.
fn refuse_oversized_yaml(document: &str) -> Result<(), FuncError> {
    let Some(limit) = crate::limits::active().function_output else {
        return Ok(());
    };
    let remaining = Cell::new(limit);
    let exhausted = Cell::new(false);
    // A failure that is not about the size is the document's own, which the real
    // parse reports.
    let _ = Weigh {
        remaining: &remaining,
        exhausted: &exhausted,
    }
    .deserialize(serde_yaml_neo::Deserializer::from_str(document));
    if exhausted.get() {
        return Err(FuncError::TooMuchOutput {
            function: "fromYaml".to_owned(),
            count: limit.saturating_add(1),
            what: "bytes and elements".to_owned(),
            limit,
        });
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Weigh<'a> {
    remaining: &'a Cell<usize>,
    exhausted: &'a Cell<bool>,
}

impl Weigh<'_> {
    fn charge<E: serde::de::Error>(self, weight: usize) -> Result<(), E> {
        match self.remaining.get().checked_sub(weight) {
            Some(left) => {
                self.remaining.set(left);
                Ok(())
            }
            None => {
                self.exhausted.set(true);
                Err(E::custom("document too large"))
            }
        }
    }
}

impl<'de> DeserializeSeed<'de> for Weigh<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Weigh<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("any YAML value")
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<(), E> {
        self.charge(text.len())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<(), A::Error> {
        while items.next_element_seed(self)?.is_some() {
            self.charge(1)?;
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<(), A::Error> {
        while entries.next_key_seed(self)?.is_some() {
            entries.next_value_seed(self)?;
            self.charge(1)?;
        }
        Ok(())
    }

    // A tagged value, `!name value`.
    fn visit_enum<A: EnumAccess<'de>>(self, tagged: A) -> Result<(), A::Error> {
        let ((), value) = tagged.variant_seed(self)?;
        value.newtype_variant_seed(self)
    }
}

/// Helm's `toYaml`: keys sorted and numbers written as `gopkg.in/yaml.v2` does, strings that a YAML 1.1 reader would take for
/// something else quoted, and no newline at the end.
pub fn to_yaml(args: &[Value]) -> Result<Value, FuncError> {
    let value = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let mut document = gtmpl_value_to_serde_yaml_value(value)
        .map_err(|e| FuncError::Generic(format!("Error converting to yaml: {}", e)))?;

    // The serializer quotes by the YAML 1.2 rules, writes floats its own way and takes
    // no instructions, so whatever has to be written differently goes through it as a
    // marker no value can hold.
    let marker = format!("gtmpl{}q", uuid::Uuid::new_v4().simple());
    let mut replacements = Vec::new();
    prepare(&mut document, &marker, &mut replacements);

    let written =
        serde_yaml_neo::to_string(&document).map_err(|e| FuncError::Generic(e.to_string()))?;
    let written = written.strip_suffix('\n').unwrap_or(&written);

    let mut parts = written.split(&marker);
    let mut yaml = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let (text, rest) = part
            .split_once('z')
            .and_then(|(index, rest)| Some((replacements.get(index.parse::<usize>().ok()?)?, rest)))
            .ok_or_else(|| FuncError::Generic("toYaml: lost a value".to_string()))?;
        yaml.push_str(text);
        yaml.push_str(rest);
    }

    Ok(Value::String(yaml))
}

lazy_static::lazy_static! {
    /// What `gopkg.in/yaml.v2`, which Helm and Kubernetes read with, takes for a null,
    /// a boolean, a merge key, a number (base 60 included) or a timestamp. Quoting a
    /// string that did not need it changes nothing, so this errs on that side.
    static ref YAML_1_1_NOT_A_STRING: regex::Regex = regex::Regex::new(concat!(
        r"^(?:|~|null|Null|NULL|<<",
        r"|y|Y|yes|Yes|YES|n|N|no|No|NO|true|True|TRUE|false|False|FALSE|on|On|ON|off|Off|OFF",
        r"|\.(?:nan|NaN|NAN)|[-+]?\.(?:inf|Inf|INF)",
        r"|(?:[-+]_*)?0_*(?:[xX][0-9a-fA-F_]+|[bB]_*[-+]?[01_]+|[oO][0-7_]+)",
        r"|(?:[-+]_*)?(?:\._*[0-9][0-9_]*|[0-9][0-9_]*(?:\.[0-9_]*)?)(?:_*[eE]_*[-+]?_*[0-9][0-9_]*)?",
        r"|[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+(?:\.[0-9_]*)?",
        r"|[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}(?:[Tt ][0-9:.]+(?:Z|[-+][0-9:]+)?)?",
        r")$",
    ))
    .expect("the pattern is valid");
}

/// Puts the keys into the order `gopkg.in/yaml.v2` writes them in, and a marker in
/// place of every value the serializer would not write as it does.
fn prepare(value: &mut serde_yaml_neo::Value, marker: &str, replacements: &mut Vec<String>) {
    use serde_yaml_neo::Value as Yaml;
    let mut replace = |written: String| {
        replacements.push(written);
        format!("{marker}{}z", replacements.len() - 1)
    };
    match value {
        // Only digits, letters and punctuation match, none of which needs escaping.
        Yaml::String(text) if YAML_1_1_NOT_A_STRING.is_match(text) => {
            *text = replace(format!("\"{text}\""));
        }
        Yaml::Number(number) if number.is_f64() => {
            if let Some(float) = number.as_f64().filter(|float| float.is_finite()) {
                *value = Yaml::String(replace(yaml_v2_float(float)));
            }
        }
        Yaml::Sequence(items) => {
            for item in items {
                prepare(item, marker, replacements);
            }
        }
        Yaml::Mapping(entries) => {
            let mut sorted: Vec<_> = std::mem::take(entries).into_iter().collect();
            merge_sort(&mut sorted, &|(a, _), (b, _)| {
                yaml_v2_less(a.as_str().unwrap_or(""), b.as_str().unwrap_or(""))
            });
            for (mut key, mut value) in sorted {
                prepare(&mut key, marker, replacements);
                prepare(&mut value, marker, replacements);
                entries.insert(key, value);
            }
        }
        _ => {}
    }
}

/// `keyList.Less` of `gopkg.in/yaml.v2` for two strings: letters and other characters
/// one by one, runs of digits by their value.
fn yaml_v2_less(a: &str, b: &str) -> bool {
    let is_digit = |c: char| get_general_category(c) == GeneralCategory::DecimalNumber;
    let is_letter = |c: char| {
        use GeneralCategory::*;
        matches!(
            get_general_category(c),
            UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter
        )
    };
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let Some(at) = a.iter().zip(&b).position(|(x, y)| x != y) else {
        return a.len() < b.len();
    };
    let (x, y) = (a[at], b[at]);
    match (is_letter(x), is_letter(y)) {
        (true, true) => return x < y,
        (false, false) => {}
        (_, second) => return second,
    }
    // A zero counts as a digit of the number only if it does not lead it.
    let leading = i64::from(
        (x == '0' || y == '0')
            && a[..at]
                .iter()
                .rev()
                .take_while(|c| is_digit(**c))
                .any(|c| *c != '0'),
    );
    let number = |text: &[char]| {
        let digits = text[at..].iter().take_while(|c| is_digit(**c));
        digits.fold((leading, 0_usize), |(value, count), c| {
            let digit = i64::from(u32::from(*c)) - i64::from(u32::from('0'));
            (value.wrapping_mul(10).wrapping_add(digit), count + 1)
        })
    };
    let ((first, first_length), (second, second_length)) = (number(&a), number(&b));
    (first, first_length, x) < (second, second_length, y)
}

/// A stable sort that takes any `less`. The standard sorts may panic on one that is not
/// a total order, and nothing says that Go's order of keys is one.
fn merge_sort<T>(items: &mut Vec<T>, less: &impl Fn(&T, &T) -> bool) {
    if items.len() < 2 {
        return;
    }
    let mut right = items.split_off(items.len() / 2);
    merge_sort(items, less);
    merge_sort(&mut right, less);
    let mut left = std::mem::take(items).into_iter().peekable();
    let mut right = right.into_iter().peekable();
    while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
        let next = if less(b, a) {
            right.next()
        } else {
            left.next()
        };
        items.extend(next);
    }
    items.extend(left);
    items.extend(right);
}

/// Go's shortest digits of a finite float in exponent form: `d.ddd` and the power.
fn mantissa_and_exponent(float: f64) -> (String, i32) {
    let written = format!("{float:e}");
    match written.split_once('e') {
        Some((mantissa, exponent)) => (mantissa.to_string(), exponent.parse().unwrap_or(0)),
        None => (written, 0),
    }
}

/// A finite float in decimal notation as Go writes it: the shortest digits, filled up
/// with zeros. Rust writes every digit of a large whole number instead.
fn go_fixed_float(float: f64) -> String {
    if float.fract() != 0.0 {
        return float.to_string();
    }
    let (mantissa, exponent) = mantissa_and_exponent(float);
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa.as_str()),
    };
    let digits = mantissa.replace('.', "");
    let width = usize::try_from(exponent).map_or(1, |exponent| exponent + 1);
    format!("{sign}{digits:0<width$}")
}

/// A finite float as Go's `encoding/json` writes it.
fn go_json_float(float: f64) -> String {
    let size = float.abs();
    if size != 0.0 && !(1e-6..1e21).contains(&size) {
        let (mantissa, exponent) = mantissa_and_exponent(float);
        format!("{mantissa}e{exponent:+}")
    } else {
        go_fixed_float(float)
    }
}

/// A finite float as Helm's `toYaml` writes it: through JSON, so that a whole number
/// which fits an integer is read back as one, and otherwise as Go's `%g`.
fn yaml_v2_float(float: f64) -> String {
    let json = go_json_float(float);
    if let Ok(integer) = json.parse::<i64>() {
        return integer.to_string();
    }
    if json.parse::<u64>().is_ok() {
        return json;
    }
    let (mantissa, exponent) = mantissa_and_exponent(float);
    if !(-4..6).contains(&exponent) {
        format!("{mantissa}e{exponent:+03}")
    } else {
        go_fixed_float(float)
    }
}

pub fn from_json(args: &[Value]) -> Result<Value, FuncError> {
    let value = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;
    let value = value.to_string();
    let value: serde_json::Value =
        serde_json::from_str(&value).map_err(|e| FuncError::Generic(e.to_string()))?;
    let value = serde_json_value_to_gtmpl_value(value);
    Ok(Value::from(value))
}

/// Rewrites a document `serde_json` wrote into what Go's `encoding/json` writes: it
/// escapes a few characters more, so that the result can be put into HTML, and formats
/// floats differently. The former only occur inside strings and floats only outside.
fn as_go_writes(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut chars = json.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_string = !in_string,
            '<' => {
                out.push_str("\\u003c");
                continue;
            }
            '>' => {
                out.push_str("\\u003e");
                continue;
            }
            '&' => {
                out.push_str("\\u0026");
                continue;
            }
            '\u{2028}' => {
                out.push_str("\\u2028");
                continue;
            }
            '\u{2029}' => {
                out.push_str("\\u2029");
                continue;
            }
            // The escaped character, a quote included, is taken as it is.
            '\\' => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            '-' | '0'..='9' if !in_string => {
                let mut number = String::from(c);
                while let Some(next) = chars.next_if(|c| "+-.eE0123456789".contains(*c)) {
                    number.push(next);
                }
                // Only a float has a point or an exponent.
                match number.parse::<f64>() {
                    Ok(float) if number.contains(['.', 'e', 'E']) => {
                        out.push_str(&go_json_float(float));
                    }
                    _ => out.push_str(&number),
                }
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

pub fn to_json(args: &[Value]) -> Result<Value, FuncError> {
    let value = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let json = serde_json::to_string(
        &gtmpl_value_to_serde_json_value(value)
            .map_err(|e| FuncError::Generic(format!("Error converting to json: {}", e)))?,
    )
    .map_err(|e| FuncError::Generic(e.to_string()))?;

    Ok(Value::String(as_go_writes(&json)))
}

pub fn to_pretty_json(args: &[Value]) -> Result<Value, FuncError> {
    let value = &args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let json = serde_json::to_string_pretty(
        &gtmpl_value_to_serde_json_value(value)
            .map_err(|e| FuncError::Generic(format!("Error converting to json: {}", e)))?,
    )
    .map_err(|e| FuncError::Generic(e.to_string()))?;

    Ok(Value::String(as_go_writes(&json)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn test_dict() {
        let result = dict(&[
            Value::String("key1".to_string()),
            Value::String("value1".to_string()),
            Value::String("key2".to_string()),
            Value::Number(42.into()),
        ])
        .unwrap();

        if let Value::Map(m) = result {
            assert_eq!(m.len(), 2);
            assert_eq!(m.get("key1").unwrap().to_string(), "value1");
            assert_eq!(m.get("key2").unwrap().to_string(), "42");
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_list() {
        let result = list(&[
            Value::Number(1.into()),
            Value::Number(2.into()),
            Value::Number(3.into()),
        ])
        .unwrap();

        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 3);
            assert_eq!(arr[0].to_string(), "1");
        } else {
            panic!("Expected array");
        }
    }

    #[test]
    fn test_to_json_from_json() {
        let mut map = HashMap::new();
        map.insert("foo".to_string(), Value::String("bar".to_string()));
        let dict = Value::Map(map);

        let json_str = to_json(&[dict]).unwrap();
        let parsed = from_json(&[json_str]).unwrap();

        if let Value::Object(obj) = parsed {
            assert_eq!(obj.get("foo").unwrap().to_string(), "bar");
        } else {
            panic!("Expected object");
        }
    }

    #[test]
    fn test_to_yaml_from_yaml() {
        let mut map = HashMap::new();
        map.insert("foo".to_string(), Value::String("bar".to_string()));
        let dict = Value::Map(map);

        let yaml_str = to_yaml(&[dict]).unwrap();
        let parsed = from_yaml(&[yaml_str]).unwrap();

        if let Value::Object(obj) = parsed {
            assert_eq!(obj.get("foo").unwrap().to_string(), "bar");
        } else {
            panic!("Expected object");
        }
    }

    /// `toYaml` read numbers through `as_f64`, which answers only for the float
    /// variant, so it failed outright on any integer -- `{{ toYaml .ports }}` over a
    /// list of port numbers, which is most of what a chart passes it. Expectations
    /// from `gopkg.in/yaml.v3`, which is what Helm marshals with.
    #[test]
    fn to_yaml_writes_integers() {
        for (value, expected) in [
            (Value::from(vec![1u64, 2, 3]), "- 1\n- 2\n- 3"),
            (Value::from(7u64), "7"),
            (Value::from(-5i64), "-5"),
            (Value::from(u64::MAX), "18446744073709551615"),
            (Value::from(1.5f64), "1.5"),
            (Value::from("s"), "s"),
        ] {
            assert_eq!(
                to_yaml(std::slice::from_ref(&value)).unwrap().to_string(),
                expected,
                "toYaml of {:?}",
                value
            );
        }
    }

    /// `serde_yaml` read a leading-zero integer as a string; `serde_yaml_neo` reads it
    /// as octal, which is what Go's YAML readers and Helm do -- so a file mode comes
    /// through as the number it means. Expectations from `gopkg.in/yaml.v3`.
    #[test]
    fn from_yaml_reads_a_leading_zero_integer_as_octal() {
        for (document, expected) in [
            ("mode: 0644", "420"),
            ("mode: 00123", "83"),
            ("mode: 0o644", "420"),
            ("mode: 0x1f", "31"),
            ("mode: 123", "123"),
        ] {
            let parsed = from_yaml(&[Value::from(document)]).unwrap();
            let mode = match parsed {
                Value::Object(ref fields) => fields.get("mode").cloned().unwrap(),
                ref other => panic!("expected an object, got {:?}", other),
            };
            assert_eq!(mode.to_string(), expected, "fromYaml of {:?}", document);
        }
    }

    #[test]
    fn to_json_writes_integers_as_integers() {
        for (value, expected) in [
            (Value::from(vec![1u64, 2, 3]), "[1,2,3]"),
            (Value::from(7u64), "7"),
            (Value::from(-5i64), "-5"),
            (Value::from(1.5f64), "1.5"),
        ] {
            assert_eq!(
                to_json(std::slice::from_ref(&value)).unwrap().to_string(),
                expected,
                "toJson of {:?}",
                value
            );
        }
    }

    /// JSON has no infinity, so there is nothing to write rather than something wrong.
    #[test]
    fn to_json_refuses_an_infinity() {
        assert!(to_json(&[Value::from(f64::INFINITY)]).is_err());
    }
}

use crate::{FuncError, Value};
use std::collections::HashMap;

/// Get value from dictionary by key
pub fn get(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;
    let key = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let key_str = key.to_string();

    match dict {
        // A missing key is an empty string, as in Sprig.
        Value::Map(m) | Value::Object(m) => Ok(m
            .get(&key_str)
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()))),
        _ => Err(FuncError::Generic(
            "First argument must be a dictionary".to_string(),
        )),
    }
}

/// Returns a copy of the dictionary with the key set to the value.
///
/// **Unlike Sprig, this does not change the dictionary it is given.** Template values
/// are copied, not shared, so `{{ $_ := set $d "k" "v" }}` leaves `$d` as it was. Use
/// the result: `{{ $d = set $d "k" "v" }}`.
pub fn set(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let key = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;
    let value = args.get(2).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 3 arguments.".to_string(),
        3,
    ))?;

    let key_str = key.to_string();

    match dict {
        Value::Map(m) => {
            let mut new_map = m.clone();
            new_map.insert(key_str, value.clone());
            Ok(Value::Map(new_map))
        }
        Value::Object(o) => {
            let mut new_obj = o.clone();
            new_obj.insert(key_str, value.clone());
            Ok(Value::Object(new_obj))
        }
        _ => Err(FuncError::Generic(
            "First argument must be a dictionary".to_string(),
        )),
    }
}

/// Returns a copy of the dictionary without the key.
///
/// **Unlike Sprig, this does not change the dictionary it is given.** Template values
/// are copied, not shared, so `{{ $_ := unset $d "k" }}` leaves `$d` as it was. Use
/// the result: `{{ $d = unset $d "k" }}`.
pub fn unset(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;
    let key = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let key_str = key.to_string();

    match dict {
        Value::Map(m) => {
            let mut new_map = m.clone();
            new_map.remove(&key_str);
            Ok(Value::Map(new_map))
        }
        Value::Object(o) => {
            let mut new_obj = o.clone();
            new_obj.remove(&key_str);
            Ok(Value::Object(new_obj))
        }
        _ => Err(FuncError::Generic(
            "First argument must be a dictionary".to_string(),
        )),
    }
}

/// Check if dictionary has key
pub fn has_key(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;
    let key = args.get(1).ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 2 arguments.".to_string(),
        2,
    ))?;

    let key_str = key.to_string();

    let has_key = match dict {
        Value::Map(m) => m.contains_key(&key_str),
        Value::Object(o) => o.contains_key(&key_str),
        _ => {
            return Err(FuncError::Generic(
                "First argument must be a dictionary".to_string(),
            ))
        }
    };

    Ok(Value::Bool(has_key))
}

/// The keys of one or more dictionaries, each dictionary's in sorted order.
pub fn keys(args: &[Value]) -> Result<Value, FuncError> {
    if args.is_empty() {
        return Err(FuncError::AtLeastXArgs(
            "This function requires at least 1 argument.".to_string(),
            1,
        ));
    }

    let mut keys_vec = Vec::new();
    for dict in args {
        let entries = entries_of(dict)?;
        keys_vec.extend(sorted(entries).map(|(key, _)| Value::String(key.clone())));
        crate::funcs::refuse_past_output_limit("keys", keys_vec.len())?;
    }

    Ok(Value::Array(keys_vec))
}

/// The values of a dictionary, in the order of their keys.
pub fn values(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let values_vec = sorted(entries_of(dict)?)
        .map(|(_, value)| value.clone())
        .collect();

    Ok(Value::Array(values_vec))
}

fn entries_of(value: &Value) -> Result<&HashMap<String, Value>, FuncError> {
    match value {
        Value::Map(entries) | Value::Object(entries) => Ok(entries),
        _ => Err(FuncError::Generic(
            "Argument must be a dictionary".to_string(),
        )),
    }
}

/// The entries in key order: a `HashMap` iterates differently every time.
fn sorted(entries: &HashMap<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    let mut entries: Vec<_> = entries.iter().collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    entries.into_iter()
}

/// Pick specific keys from dictionary
pub fn pick(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::AtLeastXArgs(
        "This function requires at least 2 arguments.".to_string(),
        2,
    ))?;

    let keys_to_pick: Vec<String> = args[1..].iter().map(|v| v.to_string()).collect();

    match dict {
        Value::Map(m) => {
            let mut new_map = HashMap::new();
            for key in keys_to_pick {
                if let Some(value) = m.get(&key) {
                    new_map.insert(key, value.clone());
                }
            }
            Ok(Value::Map(new_map))
        }
        Value::Object(o) => {
            let mut new_obj = HashMap::new();
            for key in keys_to_pick {
                if let Some(value) = o.get(&key) {
                    new_obj.insert(key, value.clone());
                }
            }
            Ok(Value::Object(new_obj))
        }
        _ => Err(FuncError::Generic(
            "First argument must be a dictionary".to_string(),
        )),
    }
}

/// Omit specific keys from dictionary
pub fn omit(args: &[Value]) -> Result<Value, FuncError> {
    let dict = args.first().ok_or(FuncError::AtLeastXArgs(
        "This function requires at least 2 arguments.".to_string(),
        2,
    ))?;

    let keys_to_omit: Vec<String> = args[1..].iter().map(|v| v.to_string()).collect();

    match dict {
        Value::Map(m) => {
            let mut new_map = m.clone();
            for key in keys_to_omit {
                new_map.remove(&key);
            }
            Ok(Value::Map(new_map))
        }
        Value::Object(o) => {
            let mut new_obj = o.clone();
            for key in keys_to_omit {
                new_obj.remove(&key);
            }
            Ok(Value::Object(new_obj))
        }
        _ => Err(FuncError::Generic(
            "First argument must be a dictionary".to_string(),
        )),
    }
}

/// Sprig's `merge`: `merge destination source...` returns the destination with every
/// key it lacks, or holds an empty value for, taken from the sources. Dictionaries are
/// merged key by key, and the first one to give a value wins.
///
/// Unlike Sprig, the destination itself is not changed; use the result.
pub fn merge(args: &[Value]) -> Result<Value, FuncError> {
    merge_all(args, false)
}

/// Merge dictionaries (must version)
pub fn must_merge(args: &[Value]) -> Result<Value, FuncError> {
    merge_all(args, false)
}

/// Sprig's `mergeOverwrite`: as [`merge`], but every value a source holds replaces the
/// one before it, empty ones included. The last one wins.
pub fn merge_overwrite(args: &[Value]) -> Result<Value, FuncError> {
    merge_all(args, true)
}

/// Merge dictionaries with overwrite (must version)
pub fn must_merge_overwrite(args: &[Value]) -> Result<Value, FuncError> {
    merge_all(args, true)
}

fn merge_all(args: &[Value], overwrite: bool) -> Result<Value, FuncError> {
    let Some((destination, sources)) = args.split_first() else {
        return Ok(Value::Map(HashMap::new()));
    };

    let mut result = entries_of(destination)?.clone();
    for source in sources {
        merge_into(&mut result, entries_of(source)?, overwrite);
    }

    Ok(Value::Map(result))
}

/// What `mergo`, the library Sprig merges with, does to two `map[string]interface{}`.
fn merge_into(
    destination: &mut HashMap<String, Value>,
    source: &HashMap<String, Value>,
    overwrite: bool,
) {
    for (key, value) in source {
        // A nil erases when overwriting and is otherwise passed over, even for a key
        // the destination does not have.
        if crate::utils::is_absent_or_nil(value) {
            if overwrite {
                destination.insert(key.clone(), value.clone());
            }
            continue;
        }
        if let (
            Some(Value::Map(inner) | Value::Object(inner)),
            Value::Map(from) | Value::Object(from),
        ) = (destination.get_mut(key), value)
        {
            merge_into(inner, from, overwrite);
            continue;
        }
        // `value_is_truthy` answers whether a value is empty.
        if overwrite
            || destination
                .get(key)
                .is_none_or(crate::helm_functions::value_is_truthy)
        {
            destination.insert(key.clone(), value.clone());
        }
    }
}

/// Deep copy a value
pub fn deep_copy(args: &[Value]) -> Result<Value, FuncError> {
    let value = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;
    Ok(value.clone())
}

/// Deep copy a value (must version)
pub fn must_deep_copy(args: &[Value]) -> Result<Value, FuncError> {
    deep_copy(args)
}

/// Sprig's `pluck`: `pluck key dictionary...` lists the value of the key in every
/// dictionary that has it.
pub fn pluck(args: &[Value]) -> Result<Value, FuncError> {
    let (key, dicts) = args.split_first().ok_or(FuncError::AtLeastXArgs(
        "This function requires at least 1 argument.".to_string(),
        1,
    ))?;

    let key_str = key.to_string();

    let mut result = Vec::new();
    for dict in dicts {
        if let Some(value) = entries_of(dict)?.get(&key_str) {
            result.push(value.clone());
        }
    }
    Ok(Value::Array(result))
}

/// Sprig's `dig`: `dig key... default dictionary` follows the keys through nested
/// dictionaries, and answers the default as soon as one is missing. A key that is there
/// but does not hold a dictionary, with keys still to follow, is an error.
pub fn dig(args: &[Value]) -> Result<Value, FuncError> {
    let [keys @ .., default, dict] = args else {
        return Err(FuncError::AtLeastXArgs(
            "This function requires at least 3 arguments.".to_string(),
            3,
        ));
    };
    if keys.is_empty() {
        return Err(FuncError::AtLeastXArgs(
            "This function requires at least 3 arguments.".to_string(),
            3,
        ));
    }

    let mut current = dict;
    for key in keys {
        let Value::String(key) = key else {
            return Err(FuncError::Generic("dig: keys must be strings".to_string()));
        };
        match entries_of(current)?.get(key) {
            Some(value) => current = value,
            None => return Ok(default.clone()),
        }
    }

    Ok(current.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get() {
        let mut map = HashMap::new();
        map.insert("foo".to_string(), Value::String("bar".to_string()));
        let dict = Value::Map(map);

        let result = get(&[dict, Value::String("foo".to_string())]).unwrap();
        assert_eq!(result.to_string(), "bar");
    }

    #[test]
    fn test_set() {
        let mut map = HashMap::new();
        map.insert("foo".to_string(), Value::String("bar".to_string()));
        let dict = Value::Map(map);

        let result = set(&[
            dict,
            Value::String("baz".to_string()),
            Value::String("qux".to_string()),
        ])
        .unwrap();

        if let Value::Map(m) = result {
            assert_eq!(m.get("baz").unwrap().to_string(), "qux");
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_has_key() {
        let mut map = HashMap::new();
        map.insert("foo".to_string(), Value::String("bar".to_string()));
        let dict = Value::Map(map);

        let result = has_key(&[dict, Value::String("foo".to_string())]).unwrap();
        assert_eq!(result, Value::Bool(true));
    }

    #[test]
    fn test_keys() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        map.insert("b".to_string(), Value::Number(2.into()));
        let dict = Value::Map(map);

        let result = keys(&[dict]).unwrap();
        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 2);
        } else {
            panic!("Expected array");
        }
    }

    #[test]
    fn test_values() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        map.insert("b".to_string(), Value::Number(2.into()));
        let dict = Value::Map(map);

        let result = values(&[dict]).unwrap();
        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 2);
        } else {
            panic!("Expected array");
        }
    }

    #[test]
    fn test_merge() {
        let mut map1 = HashMap::new();
        map1.insert("a".to_string(), Value::Number(1.into()));
        let dict1 = Value::Map(map1);

        let mut map2 = HashMap::new();
        map2.insert("b".to_string(), Value::Number(2.into()));
        let dict2 = Value::Map(map2);

        let result = merge(&[dict1, dict2]).unwrap();
        if let Value::Map(m) = result {
            assert_eq!(m.len(), 2);
            assert!(m.contains_key("a"));
            assert!(m.contains_key("b"));
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_unset() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        map.insert("b".to_string(), Value::Number(2.into()));
        let dict = Value::Map(map);

        let result = unset(&[dict, Value::String("a".to_string())]).unwrap();
        if let Value::Map(m) = result {
            assert_eq!(m.len(), 1);
            assert!(!m.contains_key("a"));
            assert!(m.contains_key("b"));
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_pick() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        map.insert("b".to_string(), Value::Number(2.into()));
        map.insert("c".to_string(), Value::Number(3.into()));
        let dict = Value::Map(map);

        let result = pick(&[
            dict,
            Value::String("a".to_string()),
            Value::String("c".to_string()),
        ])
        .unwrap();
        if let Value::Map(m) = result {
            assert_eq!(m.len(), 2);
            assert!(m.contains_key("a"));
            assert!(m.contains_key("c"));
            assert!(!m.contains_key("b"));
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_omit() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        map.insert("b".to_string(), Value::Number(2.into()));
        map.insert("c".to_string(), Value::Number(3.into()));
        let dict = Value::Map(map);

        let result = omit(&[dict, Value::String("b".to_string())]).unwrap();
        if let Value::Map(m) = result {
            assert_eq!(m.len(), 2);
            assert!(m.contains_key("a"));
            assert!(m.contains_key("c"));
            assert!(!m.contains_key("b"));
        } else {
            panic!("Expected map");
        }
    }

    #[test]
    fn test_deep_copy() {
        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Number(1.into()));
        let dict = Value::Map(map);

        let result = deep_copy(std::slice::from_ref(&dict)).unwrap();
        assert_eq!(result, dict);
    }

    #[test]
    fn test_pluck() {
        let mut map1 = HashMap::new();
        map1.insert("name".to_string(), Value::String("Alice".to_string()));
        map1.insert("age".to_string(), Value::Number(30.into()));

        let mut map2 = HashMap::new();
        map2.insert("name".to_string(), Value::String("Bob".to_string()));
        map2.insert("age".to_string(), Value::Number(25.into()));

        let result = pluck(&[
            Value::String("name".to_string()),
            Value::Map(map1),
            Value::Map(map2),
        ])
        .unwrap();
        if let Value::Array(arr) = result {
            assert_eq!(arr.len(), 2);
            assert_eq!(arr[0].to_string(), "Alice");
            assert_eq!(arr[1].to_string(), "Bob");
        } else {
            panic!("Expected array");
        }
    }

    #[test]
    fn test_dig() {
        let mut inner_map = HashMap::new();
        inner_map.insert("c".to_string(), Value::String("value".to_string()));

        let mut map = HashMap::new();
        map.insert("a".to_string(), Value::Map(inner_map));
        let dict = Value::Map(map);

        let result = dig(&[
            Value::String("a".to_string()),
            Value::String("c".to_string()),
            Value::String("fallback".to_string()),
            dict,
        ])
        .unwrap();
        assert_eq!(result.to_string(), "value");
    }
}

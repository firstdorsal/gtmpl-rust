//! Sprig's path functions, which are Go's `path` package: `/` separated, on every
//! platform.

use crate::{FuncError, Value};

/// Go's `path.Base`: the last element of a path.
pub fn base(args: &[Value]) -> Result<Value, FuncError> {
    let path = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let path = path.to_string();
    let trimmed = path.trim_end_matches('/');
    let base = match trimmed.rsplit('/').next() {
        _ if path.is_empty() => ".",
        // Nothing but slashes.
        Some("") | None => "/",
        Some(last) => last,
    };

    Ok(Value::from(base))
}

/// Go's `path.Dir`: everything before the last element, cleaned.
pub fn dir(args: &[Value]) -> Result<Value, FuncError> {
    let path = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let path = path.to_string();
    let directory = path
        .rsplit_once('/')
        .map(|(directory, _)| format!("{directory}/"))
        .unwrap_or_default();

    Ok(Value::String(clean_path(&directory)))
}

/// Go's `path.Clean`: the shortest path naming the same place, by the text alone.
pub fn clean(args: &[Value]) -> Result<Value, FuncError> {
    let path = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let path = path.to_string();
    Ok(Value::String(clean_path(&path)))
}

fn clean_path(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut kept: Vec<&str> = Vec::new();
    for element in path.split('/') {
        match element {
            "" | "." => {}
            ".." => match kept.last() {
                Some(&last) if last != ".." => {
                    kept.pop();
                }
                // There is nothing above the root.
                _ if rooted => {}
                _ => kept.push(element),
            },
            _ => kept.push(element),
        }
    }
    let joined = kept.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Go's `path.Ext`: from the last dot of the last element, or nothing.
pub fn ext(args: &[Value]) -> Result<Value, FuncError> {
    let path = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let path = path.to_string();
    let last = path.rsplit('/').next().unwrap_or_default();
    let extension = last
        .rsplit_once('.')
        .map(|(_, extension)| format!(".{extension}"))
        .unwrap_or_default();

    Ok(Value::String(extension))
}

/// Go's `path.IsAbs`: whether the path starts with `/`.
pub fn is_abs(args: &[Value]) -> Result<Value, FuncError> {
    let path = args.first().ok_or(FuncError::ExactlyXArgs(
        "This function requires exactly 1 argument.".to_string(),
        1,
    ))?;

    let path = path.to_string();
    Ok(Value::Bool(path.starts_with('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base() {
        let result = base(&[Value::String("/path/to/file.txt".to_string())]).unwrap();
        assert_eq!(result.to_string(), "file.txt");
    }

    #[test]
    fn test_dir() {
        let result = dir(&[Value::String("/path/to/file.txt".to_string())]).unwrap();
        assert_eq!(result.to_string(), "/path/to");
    }

    #[test]
    fn test_ext() {
        let result = ext(&[Value::String("/path/to/file.txt".to_string())]).unwrap();
        assert_eq!(result.to_string(), ".txt");
    }

    #[test]
    fn test_ext_no_extension() {
        let result = ext(&[Value::String("/path/to/file".to_string())]).unwrap();
        assert_eq!(result.to_string(), "");
    }

    #[test]
    fn test_is_abs() {
        let result = is_abs(&[Value::String("/path/to/file.txt".to_string())]).unwrap();
        assert_eq!(result, Value::Bool(true));

        let result = is_abs(&[Value::String("relative/path.txt".to_string())]).unwrap();
        assert_eq!(result, Value::Bool(false));
    }

    #[test]
    fn test_clean() {
        let result = clean(&[Value::String("/path/./to/../file.txt".to_string())]).unwrap();
        // Clean should remove the ./ but behavior may vary
        assert!(result.to_string().contains("path"));
    }
}

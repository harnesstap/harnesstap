//! JavaScript and Node behavior the serializers lean on.

use frontmatter_rs::JsValue;
use frontmatter_rs::value::to_date_string;
use serde_json::Value;

/// A thrown error as `${name}: ${message}`.
pub type JsResult<T> = Result<T, String>;

pub(crate) fn frontmatter_error(e: frontmatter_rs::FrontmatterError) -> String {
    format!("{}: {}", e.name(), e.message())
}

/// A JSON value as JavaScript holds it (objects in `Object.keys` order).
pub fn js_from_json(value: &Value) -> JsValue {
    match value {
        Value::Null => JsValue::Null,
        Value::Bool(b) => JsValue::Bool(*b),
        Value::Number(n) => JsValue::Number(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => JsValue::String(s.clone()),
        Value::Array(items) => JsValue::Array(items.iter().map(js_from_json).collect()),
        Value::Object(map) => JsValue::Object(
            emit_rs::js::ordered_entries(map)
                .into_iter()
                .map(|(k, v)| (k.clone(), js_from_json(v)))
                .collect(),
        ),
    }
}

/// JavaScript truthiness.
pub fn js_truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Undefined | JsValue::Null => false,
        JsValue::Bool(b) => *b,
        JsValue::Number(n) => *n != 0.0 && !n.is_nan(),
        JsValue::String(s) => !s.is_empty(),
        JsValue::Array(_) | JsValue::Object(_) | JsValue::Date(_) | JsValue::Buffer(_) => true,
    }
}

/// `String(value)`.
pub fn js_string(value: &JsValue) -> String {
    match value {
        JsValue::Undefined => "undefined".into(),
        JsValue::Null => "null".into(),
        JsValue::Bool(b) => b.to_string(),
        JsValue::Number(n) => match emit_rs::js::number_value(*n) {
            Value::Number(n) => emit_rs::js::number_to_string(&n),
            _ if n.is_nan() => "NaN".into(),
            _ if *n == f64::INFINITY => "Infinity".into(),
            _ => "-Infinity".into(),
        },
        JsValue::String(s) => s.clone(),
        JsValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsValue::Undefined | JsValue::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsValue::Object(_) => "[object Object]".into(),
        JsValue::Date(ms) => to_date_string(*ms),
        JsValue::Buffer(bytes) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Node's `path.normalize` on POSIX.
pub fn normalize(path: &str) -> String {
    os_rs::keep_drive(path, normalize_rooted)
}

fn normalize_rooted(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = path.starts_with('/');
    let trailing = path.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|s| *s != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..");
                }
            }
            s => segments.push(s),
        }
    }
    let mut out = segments.join("/");
    if out.is_empty() && !absolute {
        out.push('.');
    }
    if trailing && !out.is_empty() {
        out.push('/');
    }
    if absolute { format!("/{out}") } else { out }
}

/// Node's `path.join` on POSIX.
pub fn join(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    normalize(&joined)
}

/// Node's `path.resolve` on POSIX, against the working folder.
pub fn resolve(parts: &[&str]) -> String {
    let mut resolved = String::new();
    for part in parts.iter().rev() {
        if part.is_empty() {
            continue;
        }
        resolved = if resolved.is_empty() {
            (*part).to_owned()
        } else {
            format!("{part}/{resolved}")
        };
        if os_rs::is_absolute(part) {
            break;
        }
    }
    if !os_rs::is_absolute(&resolved) {
        let cwd = os_rs::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "/".to_owned());
        resolved = if resolved.is_empty() {
            cwd
        } else {
            format!("{cwd}/{resolved}")
        };
    }
    let normalized = normalize(&resolved);
    match normalized.strip_suffix('/') {
        Some(stripped) if !stripped.is_empty() => stripped.to_owned(),
        _ => normalized,
    }
}

/// Node's `path.relative` on POSIX.
pub fn relative(from: &str, to: &str) -> String {
    let from = resolve(&[from]);
    let to = resolve(&[to]);
    if from == to {
        return String::new();
    }
    let split = |p: &str| -> Vec<String> {
        p.split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (from, to) = (split(&from), split(&to));
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut out: Vec<String> = vec!["..".to_owned(); from.len() - common];
    out.extend(to[common..].iter().cloned());
    out.join("/")
}

/// `path.dirname` on POSIX.
pub fn dirname(path: &str) -> String {
    let dir = dirname_uncut(path);
    os_rs::keep_root(path, &dir).to_owned()
}

fn dirname_uncut(path: &str) -> String {
    let bytes = path.as_bytes();
    let Some(&first) = bytes.first() else {
        return ".".to_owned();
    };
    let has_root = first == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => "/".to_owned(),
        None => ".".to_owned(),
        Some(1) if has_root => "//".to_owned(),
        Some(e) => path[..e].to_owned(),
    }
}

/// `path.basename` on POSIX (no extension argument).
pub fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

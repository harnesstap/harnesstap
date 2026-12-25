//! The bits of Node and JavaScript the inventories lean on.

use serde_json::Value;
use std::cmp::Ordering;
use std::path::Path;

/// A thrown JavaScript error: its `name` and `message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsError {
    pub name: &'static str,
    pub message: String,
}

impl JsError {
    pub fn type_error(message: String) -> Self {
        Self {
            name: "TypeError",
            message,
        }
    }
}

/// Node's `path.join` on POSIX: join the non-empty parts, then normalize.
pub fn join(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    normalize(&joined)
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

/// `existsSync`: follows links; a dangling link does not exist.
pub fn exists(path: &str) -> bool {
    Path::new(path).exists()
}

/// `JSON.parse(readFileSync(path, "utf-8"))` behind `existsSync`, `null` on any failure.
pub fn read_json(path: &str) -> Option<Value> {
    if !exists(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
}

/// A `Held` error (printed `Held: …`) when `path` is a file only `JSON.parse` reads: a reader
/// that takes a refusal as no file would answer otherwise than the original.
pub fn hold_on_only_json_parse_reads(path: &str) -> Result<(), JsError> {
    match std::fs::read(path) {
        Ok(bytes) if js_json_rs::only_json_parse_reads(&String::from_utf8_lossy(&bytes)) => {
            Err(JsError {
                name: "Held",
                message: format!("would read {path}, which holds JSON HarnessTap cannot read"),
            })
        }
        _ => Ok(()),
    }
}

/// `readJsonObject`: a parsed JSON object, `null` for anything else.
pub fn read_json_object(path: &str) -> Option<serde_json::Map<String, Value>> {
    match read_json(path)? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// One `readdirSync(dir, { withFileTypes: true })` entry.
pub struct DirEntry {
    pub name: String,
    /// `Dirent.isDirectory()`: links are not directories.
    pub is_dir: bool,
    /// `Dirent.isFile()`: links are not files.
    pub is_file: bool,
}

/// `readdirSync(dir, { withFileTypes: true })`, in the current [`emit_rs::listing`] order.
pub fn read_dir(dir: &str) -> Result<Vec<DirEntry>, JsError> {
    let entries = std::fs::read_dir(dir).map_err(|e| node_error(&e, "scandir", dir))?;
    let mut out: Vec<DirEntry> = entries
        .filter_map(Result::ok)
        .map(|e| DirEntry {
            name: e.file_name().to_string_lossy().into_owned(),
            is_dir: e.file_type().is_ok_and(|t| t.is_dir()),
            is_file: e.file_type().is_ok_and(|t| t.is_file()),
        })
        .collect();
    emit_rs::listing::arrange(&mut out, |e| e.name.as_bytes());
    Ok(out)
}

/// Node's message for a failed fs call: `ENOTDIR: not a directory, scandir '/x'`.
/// The callers check `existsSync` first, so a listing fails on a file in the
/// folder's place; other failures (a race, a folder without read permission)
/// keep the OS's own text.
fn node_error(error: &std::io::Error, syscall: &str, path: &str) -> JsError {
    let text = if error.raw_os_error() == Some(20) {
        "ENOTDIR: not a directory".to_owned()
    } else {
        error.to_string()
    };
    JsError {
        name: "Error",
        message: format!("{text}, {syscall} '{path}'"),
    }
}

/// `statSync(path).mtimeMs`.
pub fn mtime_ms(path: &str) -> Option<f64> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(meta.mtime() as f64 * 1e3 + meta.mtime_nsec() as f64 / 1e6)
    }
    #[cfg(not(unix))]
    {
        let since = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(since.as_secs_f64() * 1e3)
    }
}

/// `a > b` on strings: UTF-16 code unit order.
pub fn utf16_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// How Node's `ERR_INVALID_ARG_TYPE` names the value it got.
pub fn received(value: Option<&Value>) -> String {
    match value {
        None => "Received undefined".to_owned(),
        Some(Value::Null) => "Received null".to_owned(),
        Some(Value::Object(_)) => "Received an instance of Object".to_owned(),
        Some(Value::Array(_)) => "Received an instance of Array".to_owned(),
        Some(Value::Bool(b)) => format!("Received type boolean ({b})"),
        Some(Value::Number(n)) => {
            let shown = if emit_rs::js::is_negative_zero(n) {
                "-0".to_owned()
            } else {
                emit_rs::js::number_to_string(n)
            };
            format!("Received type number ({shown})")
        }
        Some(Value::String(s)) => format!("Received type string ('{s}')"),
    }
}

/// `path.isAbsolute(value)`, which throws for anything but a string.
pub fn is_absolute(value: Option<&Value>) -> Result<bool, JsError> {
    match value {
        Some(Value::String(s)) => Ok(os_rs::is_absolute(s)),
        other => Err(JsError::type_error(format!(
            "The \"path\" argument must be of type string. {}",
            received(other)
        ))),
    }
}

/// `value[key]` for a JSON value when the result is only read further by
/// index or truthiness. Inherited properties never carry an index `0` or a
/// truthy own key the callers read, so they read as `undefined` here.
pub fn get(value: &Value, key: &str) -> Option<Value> {
    match value {
        Value::Object(map) => map.get(key).cloned(),
        Value::Array(items) => array_index(key).and_then(|i| items.get(i).cloned()),
        Value::String(s) => array_index(key).and_then(|i| {
            s.encode_utf16()
                .nth(i)
                .map(|unit| Value::String(String::from_utf16_lossy(&[unit])))
        }),
        _ => None,
    }
}

/// A canonical array index (`"0"`, `"12"`, not `"01"`). `4294967295` is not
/// an index in JavaScript, but no JSON array or string is that long either.
fn array_index(key: &str) -> Option<usize> {
    let n: u32 = key.parse().ok()?;
    (n.to_string() == key).then_some(n as usize)
}

/// `{ ...value }` for a JSON value.
pub fn spread(value: &Value) -> serde_json::Map<String, Value> {
    match value {
        Value::Object(map) => map.clone(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .encode_utf16()
            .enumerate()
            .map(|(i, unit)| {
                (
                    i.to_string(),
                    Value::String(String::from_utf16_lossy(&[unit])),
                )
            })
            .collect(),
        _ => serde_json::Map::new(),
    }
}

/// `Object.entries(value)` for a JSON value.
pub fn entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(map) => emit_rs::js::ordered_entries(map)
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        Value::Array(_) | Value::String(_) => spread(value).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// `a === b` for a truthy value from one parse and a value from another:
/// objects from different parses are never `===`.
pub fn strict_equal_primitives(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => false,
    }
}

/// `String(value)`.
pub fn to_string(value: &Value) -> String {
    emit_rs::js::to_string(value)
}

/// JavaScript truthiness, with `undefined` as `None`.
pub fn truthy(value: Option<&Value>) -> bool {
    value.is_some_and(emit_rs::js::truthy)
}

//! `JSON.parse(text)` as V8 runs it: the values it builds and the `SyntaxError`
//! messages it throws, word for word (V8's `json-parser.cc`).
//!
//! The parser walks the text in UTF-16 code units, as V8 does, so positions, columns
//! and the ten-unit context around an unexpected token match. A lone surrogate (from a
//! `\u` escape, or a context cut through a pair) comes out as U+FFFD, what
//! `toWellFormed()` and `Buffer.from(s, "utf8")` make of it.

#![forbid(unsafe_code)]

use serde_json::Value;

/// A value `JSON.parse` builds. Objects keep their members in the order they first
/// appear, a repeated key taking the last value; `Object.keys` order (array-index keys
/// first) is the reader's to apply, as with `serde_json` maps.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    /// The member named `key`, if any.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(members) => members.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value as `serde_json` holds it (numbers through `emit_rs::js::number_value`),
    /// or `None` when a number is not finite, which JSON cannot hold.
    pub fn to_value(&self) -> Option<Value> {
        Some(match self {
            JsonValue::Null => Value::Null,
            JsonValue::Bool(b) => Value::Bool(*b),
            JsonValue::Number(n) if n.is_finite() => emit_rs::js::number_value(*n),
            JsonValue::Number(_) => return None,
            JsonValue::String(s) => Value::String(s.clone()),
            JsonValue::Array(items) => Value::Array(
                items
                    .iter()
                    .map(JsonValue::to_value)
                    .collect::<Option<_>>()?,
            ),
            JsonValue::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(k, v)| Some((k.clone(), v.to_value()?)))
                    .collect::<Option<_>>()?,
            ),
        })
    }
}

/// A `SyntaxError` from `JSON.parse`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonSyntaxError {
    pub message: String,
}

impl std::fmt::Display for JsonSyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for JsonSyntaxError {}

/// V8's `JsonToken` for a character.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    Eos,
    Number,
    String,
    Other,
}

fn token_of(c: Option<u16>) -> Token {
    match c {
        None => Token::Eos,
        Some(c) if c == u16::from(b'"') => Token::String,
        Some(c) if c == u16::from(b'-') || (u16::from(b'0')..=u16::from(b'9')).contains(&c) => {
            Token::Number
        }
        Some(_) => Token::Other,
    }
}

const MAX_CONTEXT: usize = 10;
const MIN_LENGTH_FOR_CONTEXT: usize = MAX_CONTEXT * 2 + 1;
const SPECIAL_SOURCES: [&str; 4] = ["[object Object]", "undefined", "Infinity", "NaN"];

fn is_ws(c: u16) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0a | 0x0d)
}

fn is_digit(c: Option<u16>) -> bool {
    c.is_some_and(|c| (u16::from(b'0')..=u16::from(b'9')).contains(&c))
}

fn hex(c: u16) -> Option<u16> {
    char::from_u32(u32::from(c))
        .and_then(|ch| ch.to_digit(16))
        .map(|d| d as u16)
}

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
}

enum Frame {
    Array(Vec<JsonValue>),
    /// Members keyed by their UTF-16 units: V8 compares keys before any lone surrogate
    /// becomes U+FFFD, so `"\uD800"` and `"\uDBFF"` stay two members.
    Object(Vec<(Vec<u16>, JsonValue)>, Vec<u16>),
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
    }

    /// `CalculateFileLocation`: `\r\n`, `\r` and `\n` each end a line.
    fn line_column(&self) -> (usize, usize) {
        let (mut line, mut line_start, mut i) = (1, 0, 0);
        while i < self.pos {
            if self.src[i] == 0x0d && i + 1 < self.pos && self.src[i + 1] == 0x0a {
                i += 1;
            }
            if self.src[i] == 0x0d || self.src[i] == 0x0a {
                line += 1;
                line_start = i + 1;
            }
            i += 1;
        }
        (line, 1 + i - line_start)
    }

    fn located(&self, what: &str) -> JsonSyntaxError {
        let (line, column) = self.line_column();
        JsonSyntaxError {
            message: format!(
                "{what} in JSON at position {} (line {line} column {column})",
                self.pos
            ),
        }
    }

    /// `ReportUnexpectedToken(token)` with no message of its own:
    /// `LookUpErrorMessageForJsonToken`.
    fn unexpected(&self) -> JsonSyntaxError {
        match token_of(self.peek()) {
            Token::Eos => JsonSyntaxError {
                message: "Unexpected end of JSON input".into(),
            },
            Token::Number => self.located("Unexpected number"),
            Token::String => self.located("Unexpected string"),
            Token::Other => {
                let source = String::from_utf16_lossy(self.src);
                if SPECIAL_SOURCES.contains(&source.as_str()) {
                    return JsonSyntaxError {
                        message: format!("\"{source}\" is not valid JSON"),
                    };
                }
                let token = String::from_utf16_lossy(&self.src[self.pos..=self.pos]);
                let len = self.src.len();
                let message = if len < MIN_LENGTH_FOR_CONTEXT {
                    format!("Unexpected token '{token}', \"{source}\" is not valid JSON")
                } else if self.pos < MAX_CONTEXT {
                    let context = String::from_utf16_lossy(&self.src[..self.pos + MAX_CONTEXT]);
                    format!("Unexpected token '{token}', \"{context}\"... is not valid JSON")
                } else if self.pos < len - MAX_CONTEXT {
                    let context = String::from_utf16_lossy(
                        &self.src[self.pos - MAX_CONTEXT..self.pos + MAX_CONTEXT],
                    );
                    format!("Unexpected token '{token}', ...\"{context}\"... is not valid JSON")
                } else {
                    let context = String::from_utf16_lossy(&self.src[self.pos - MAX_CONTEXT..]);
                    format!("Unexpected token '{token}', ...\"{context}\" is not valid JSON")
                };
                JsonSyntaxError { message }
            }
        }
    }

    /// `ExpectNext(token, message)`: skip whitespace, then require `c`.
    fn expect_next(&mut self, c: u8, message: &str) -> Result<(), JsonSyntaxError> {
        self.skip_ws();
        if self.peek() == Some(u16::from(c)) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.located(message))
        }
    }

    /// `Check(token)`: skip whitespace, then take `c` if it is next.
    fn check(&mut self, c: u8) -> bool {
        self.skip_ws();
        if self.peek() == Some(u16::from(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// `ScanJsonString`, after the opening quote.
    fn string(&mut self) -> Result<String, JsonSyntaxError> {
        self.string_units()
            .map(|units| String::from_utf16_lossy(&units))
    }

    fn string_units(&mut self) -> Result<Vec<u16>, JsonSyntaxError> {
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.located("Unterminated string"));
            };
            if c == u16::from(b'"') {
                self.pos += 1;
                return Ok(out);
            }
            if c < 0x20 {
                return Err(self.located("Bad control character in string literal"));
            }
            if c != u16::from(b'\\') {
                out.push(c);
                self.pos += 1;
                continue;
            }
            self.pos += 1;
            let Some(e) = self.peek() else {
                return Err(self.unexpected());
            };
            let simple = match e {
                0x22 => Some(0x22),
                0x5c => Some(0x5c),
                0x2f => Some(0x2f),
                0x62 => Some(0x08),
                0x66 => Some(0x0c),
                0x6e => Some(0x0a),
                0x72 => Some(0x0d),
                0x74 => Some(0x09),
                _ => None,
            };
            if let Some(s) = simple {
                out.push(s);
                self.pos += 1;
                continue;
            }
            if e > 0xff {
                // V8's escape table covers one-byte units; past it, the unit is an
                // unexpected token.
                return Err(self.unexpected());
            }
            if e != u16::from(b'u') {
                return Err(self.located("Bad escaped character"));
            }
            let mut unit = 0u16;
            for _ in 0..4 {
                self.pos += 1;
                match self.peek().and_then(hex) {
                    Some(d) => unit = unit * 16 + d,
                    None => return Err(self.located("Bad Unicode escape")),
                }
            }
            out.push(unit);
            self.pos += 1;
        }
    }

    /// `ParseJsonNumber`.
    fn number(&mut self) -> Result<f64, JsonSyntaxError> {
        let start = self.pos;
        if self.peek() == Some(u16::from(b'-')) {
            self.pos += 1;
        }
        if self.peek() == Some(u16::from(b'0')) {
            self.pos += 1;
            if is_digit(self.peek()) {
                return Err(self.located("Unexpected number"));
            }
        } else {
            if !is_digit(self.peek()) {
                return Err(self.located("No number after minus sign"));
            }
            while is_digit(self.peek()) {
                self.pos += 1;
            }
        }
        if self.peek() == Some(u16::from(b'.')) {
            self.pos += 1;
            if !is_digit(self.peek()) {
                return Err(self.located("Unterminated fractional number"));
            }
            while is_digit(self.peek()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.pos += 1;
            if matches!(self.peek(), Some(0x2b | 0x2d)) {
                self.pos += 1;
            }
            if !is_digit(self.peek()) {
                return Err(self.located("Exponent part is missing a number"));
            }
            while is_digit(self.peek()) {
                self.pos += 1;
            }
        }
        let text = String::from_utf16_lossy(&self.src[start..self.pos]);
        Ok(text.parse::<f64>().expect("a JSON number parses"))
    }

    /// `ScanLiteral`: the first character is already matched.
    fn literal(&mut self, word: &str) -> Result<(), JsonSyntaxError> {
        for expected in word.bytes().skip(1) {
            self.pos += 1;
            if self.peek() != Some(u16::from(expected)) {
                return Err(self.unexpected());
            }
        }
        self.pos += 1;
        Ok(())
    }

    fn parse(&mut self) -> Result<JsonValue, JsonSyntaxError> {
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            // Produce a value.
            self.skip_ws();
            let mut value = match self.peek().map(|c| c as u32).and_then(char::from_u32) {
                Some('"') => {
                    self.pos += 1;
                    JsonValue::String(self.string()?)
                }
                Some('-' | '0'..='9') => JsonValue::Number(self.number()?),
                Some('{') => {
                    self.pos += 1;
                    if self.check(b'}') {
                        JsonValue::Object(Vec::new())
                    } else {
                        self.expect_next(b'"', "Expected property name or '}'")?;
                        let key = self.string_units()?;
                        self.expect_next(b':', "Expected ':' after property name")?;
                        stack.push(Frame::Object(Vec::new(), key));
                        continue;
                    }
                }
                Some('[') => {
                    self.pos += 1;
                    if self.check(b']') {
                        JsonValue::Array(Vec::new())
                    } else {
                        stack.push(Frame::Array(Vec::new()));
                        continue;
                    }
                }
                Some('t') => {
                    self.literal("true")?;
                    JsonValue::Bool(true)
                }
                Some('f') => {
                    self.literal("false")?;
                    JsonValue::Bool(false)
                }
                Some('n') => {
                    self.literal("null")?;
                    JsonValue::Null
                }
                _ => return Err(self.unexpected()),
            };
            // Consume continuations.
            loop {
                match stack.pop() {
                    None => {
                        self.skip_ws();
                        if self.peek().is_some() {
                            // This template alone says "after JSON at position", not "in JSON".
                            let (line, column) = self.line_column();
                            return Err(JsonSyntaxError {
                                message: format!(
                                    "Unexpected non-whitespace character after JSON at position {} (line {line} column {column})",
                                    self.pos
                                ),
                            });
                        }
                        return Ok(value);
                    }
                    Some(Frame::Object(mut members, key)) => {
                        match members.iter_mut().find(|(k, _)| *k == key) {
                            Some(slot) => slot.1 = value,
                            None => members.push((key, value)),
                        }
                        if self.check(b',') {
                            self.expect_next(b'"', "Expected double-quoted property name")?;
                            let key = self.string_units()?;
                            self.expect_next(b':', "Expected ':' after property name")?;
                            stack.push(Frame::Object(members, key));
                            break;
                        }
                        if self.peek() != Some(u16::from(b'}')) {
                            return Err(self.located("Expected ',' or '}' after property value"));
                        }
                        self.pos += 1;
                        value = JsonValue::Object(
                            members
                                .into_iter()
                                .map(|(k, v)| (String::from_utf16_lossy(&k), v))
                                .collect(),
                        );
                    }
                    Some(Frame::Array(mut items)) => {
                        items.push(value);
                        if self.check(b',') {
                            stack.push(Frame::Array(items));
                            break;
                        }
                        if self.peek() != Some(u16::from(b']')) {
                            return Err(self.located("Expected ',' or ']' after array element"));
                        }
                        self.pos += 1;
                        value = JsonValue::Array(items);
                    }
                }
            }
        }
    }
}

/// `JSON.parse(text)`.
pub fn parse(text: &str) -> Result<JsonValue, JsonSyntaxError> {
    let units: Vec<u16> = text.encode_utf16().collect();
    parse_units(&units)
}

/// The deepest nesting [`parse_bounded`] reads: 128 arrays or objects open at once, about
/// where `serde_json` stops (it refuses the 128th). Deeper, a value overflows the stack when
/// dropped or converted (both recurse), where `JSON.parse` reads it.
pub const MAX_DEPTH: usize = 128;

/// `JSON.parse(text)` for text a user wrote, or `None` (the caller holds, so the original
/// answers) when it opens more than [`MAX_DEPTH`] arrays or objects at once. Brackets inside
/// strings do not count; text that is not JSON may give `None` where it would throw.
pub fn parse_bounded(text: &str) -> Option<Result<JsonValue, JsonSyntaxError>> {
    (!nested_too_deep(text.as_bytes())).then(|| parse(text))
}

/// Whether `serde_json` refuses `text` where `JSON.parse` reads it (a lone surrogate escape, a
/// number past `f64`) or may (nesting past [`MAX_DEPTH`]). A reader that takes a throw as no
/// file holds instead, so it does not read the user's file as absent.
pub fn only_json_parse_reads(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_err() && !matches!(parse_bounded(text), Some(Err(_)))
}

/// Whether `text` opens more than [`MAX_DEPTH`] arrays or objects at once, brackets inside
/// strings aside.
pub fn nested_too_deep(text: &[u8]) -> bool {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in text {
        match b {
            _ if escaped => escaped = false,
            b'\\' if in_string => escaped = true,
            b'"' => in_string = !in_string,
            _ if in_string => {}
            b'[' | b'{' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return true;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// `JSON.parse` on a JavaScript string given as UTF-16 code units, lone surrogates and all.
pub fn parse_units(units: &[u16]) -> Result<JsonValue, JsonSyntaxError> {
    Parser { src: units, pos: 0 }.parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_too_deep_is_none() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        assert!(parse_bounded(&nest(MAX_DEPTH)).unwrap().is_ok());
        assert!(parse_bounded(&nest(MAX_DEPTH + 1)).is_none());
        assert!(parse_bounded(&format!(r#"{{"a":"\ud800","b":{}}}"#, nest(200_000))).is_none());
        let quoted = format!(r#"["\"{}\\"]"#, "[".repeat(200_000));
        assert!(parse_bounded(&quoted).unwrap().is_ok());
        assert!(parse_bounded("{").unwrap().is_err());
    }

    #[test]
    fn only_json_parse_reads_what_serde_refuses() {
        let nest = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
        let big = format!("[{}]", "9".repeat(400));
        for text in [r#"{"a":"\ud800"}"#, "[1e400]", &big, &nest(MAX_DEPTH + 1)] {
            assert!(only_json_parse_reads(text), "{text}");
        }
        for text in ["{}", "{", "", "// c\n{}", r#"{"a":"😀"}"#] {
            assert!(!only_json_parse_reads(text), "{text}");
        }
    }
}

//! `stringify` from the `yaml` package (2.8), for JSON-like values, with two
//! sets of options:
//! - [`stringify`]: `{ indent: 2, lineWidth: 0, defaultKeyType: "PLAIN" }`, which
//!   never folds;
//! - [`stringify_default`]: the default options (`lineWidth: 80`,
//!   `minContentWidth: 20`), which fold long scalars (`foldFlowLines`). Its
//!   `defaultKeyType: null` writes keys as `"PLAIN"` does.
//!
//! This follows `yaml/dist/stringify/*.js` step by step. Values never carry
//! comments, tags or flow style, so those branches are left out. Anchors come only from
//! [`stringify_default_shared`], for a value whose collections are the same object at
//! several paths, as `createNode` (`aliasDuplicateObjects`) writes them.
//! Folding counts and splits UTF-16 code units, as the original does.

use crate::js;
use regex::Regex;
use serde_json::Value;
use std::cell::RefCell;
use std::sync::LazyLock;

/// One step of a path into a value: a mapping key or a sequence position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathStep {
    Key(String),
    Index(usize),
}

/// What `createNode` made of each path of the value: the anchored first node of a
/// collection met again later, or an alias to one.
#[derive(Default)]
struct Shared {
    anchored: Vec<(Vec<PathStep>, String)>,
    aliases: Vec<(Vec<PathStep>, String)>,
    /// The path of the node being written.
    path: RefCell<Vec<PathStep>>,
}

impl Shared {
    /// `new Document(value)` with `aliasDuplicateObjects`: walking the value in key order,
    /// a collection in `groups` met again becomes an alias (its nodes are not walked), and
    /// its first node gets the next anchor `a1`, `a2`, ... when first met again.
    fn new(value: &Value, groups: &[Vec<Vec<PathStep>>]) -> Self {
        let mut shared = Shared::default();
        let mut first: Vec<Option<Vec<PathStep>>> = vec![None; groups.len()];
        let mut anchors: Vec<Option<String>> = vec![None; groups.len()];
        let mut count = 0;
        let mut path = Vec::new();
        shared.walk(
            value,
            groups,
            &mut first,
            &mut anchors,
            &mut count,
            &mut path,
        );
        for (g, anchor) in anchors.into_iter().enumerate() {
            if let (Some(anchor), Some(path)) = (anchor, first[g].take()) {
                shared.anchored.push((path, anchor));
            }
        }
        shared
    }

    fn walk(
        &mut self,
        value: &Value,
        groups: &[Vec<Vec<PathStep>>],
        first: &mut [Option<Vec<PathStep>>],
        anchors: &mut [Option<String>],
        count: &mut usize,
        path: &mut Vec<PathStep>,
    ) {
        if is_collection(value).is_some()
            && let Some(g) = groups.iter().position(|group| group.contains(path))
        {
            if first[g].is_some() {
                let anchor = anchors[g].get_or_insert_with(|| {
                    *count += 1;
                    format!("a{count}")
                });
                self.aliases.push((path.clone(), anchor.clone()));
                return;
            }
            first[g] = Some(path.clone());
        }
        match value {
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(PathStep::Index(i));
                    self.walk(item, groups, first, anchors, count, path);
                    path.pop();
                }
            }
            Value::Object(map) => {
                for (k, v) in js::ordered_entries(map) {
                    path.push(PathStep::Key(k.clone()));
                    self.walk(v, groups, first, anchors, count, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    fn find<'a>(list: &'a [(Vec<PathStep>, String)], path: &[PathStep]) -> Option<&'a str> {
        list.iter()
            .find(|(p, _)| p.as_slice() == path)
            .map(|(_, a)| a.as_str())
    }

    fn alias(&self) -> Option<String> {
        Self::find(&self.aliases, &self.path.borrow()).map(|a| format!("*{a}"))
    }

    fn anchor(&self) -> Option<String> {
        Self::find(&self.anchored, &self.path.borrow()).map(|a| format!("&{a}"))
    }

    fn enter(&self, step: PathStep) {
        self.path.borrow_mut().push(step);
    }

    fn leave(&self) {
        self.path.borrow_mut().pop();
    }
}

thread_local! {
    static NO_SHARED: Shared = Shared::default();
}

const INDENT_STEP: &str = "  ";
const DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH: usize = 40;
const MAX_IMPLICIT_KEY_LENGTH: usize = 1024;
const DEFAULT_LINE_WIDTH: usize = 80;
const MIN_CONTENT_WIDTH: usize = 20;

#[derive(Clone)]
struct Ctx<'a> {
    shared: &'a Shared,
    indent: String,
    implicit_key: bool,
    /// `options.lineWidth`; 0 never folds.
    line_width: usize,
    /// `ctx.indentAtStart`: the column a pair's scalar value starts at.
    indent_at_start: Option<usize>,
    /// Every string scalar holding white space (`/\s/`) is a `QUOTE_DOUBLE` node.
    quote_whitespace: bool,
}

/// The YAML text the original writes for `value` with `lineWidth: 0`, trailing
/// newline included.
pub fn stringify(value: &Value) -> String {
    NO_SHARED.with(|shared| document(value, 0, false, shared))
}

/// [`stringify`] where the collections at the paths of each group are one object, as
/// [`stringify_default_shared`] writes them.
pub fn stringify_shared(value: &Value, groups: &[Vec<Vec<PathStep>>]) -> String {
    let shared = Shared::new(value, groups);
    document(value, 0, false, &shared)
}

/// The YAML text `stringify(value)` writes with the default options, trailing
/// newline included.
pub fn stringify_default(value: &Value) -> String {
    NO_SHARED.with(|shared| document(value, DEFAULT_LINE_WIDTH, false, shared))
}

/// `stringify(value)` with the default options where the collections at the paths of each
/// group are one object: the first written gets an anchor and the others are aliases.
pub fn stringify_default_shared(value: &Value, groups: &[Vec<Vec<PathStep>>]) -> String {
    let shared = Shared::new(value, groups);
    document(value, DEFAULT_LINE_WIDTH, false, &shared)
}

/// `new Document(value)` with every string scalar (keys too) that holds white space
/// (`/\s/`) set to `Scalar.QUOTE_DOUBLE` by a `visit`, then `toString()` with the default
/// options: the `stringifyYaml` of `deepseek-harness-home.ts`.
pub fn stringify_default_quoting_whitespace(value: &Value) -> String {
    NO_SHARED.with(|shared| document(value, DEFAULT_LINE_WIDTH, true, shared))
}

/// [`stringify_default_quoting_whitespace`] where the collections at the paths of each group
/// are one object, as [`stringify_default_shared`] writes them.
pub fn stringify_default_quoting_whitespace_shared(
    value: &Value,
    groups: &[Vec<Vec<PathStep>>],
) -> String {
    let shared = Shared::new(value, groups);
    document(value, DEFAULT_LINE_WIDTH, true, &shared)
}

fn document(value: &Value, line_width: usize, quote_whitespace: bool, shared: &Shared) -> String {
    let mut ctx = Ctx {
        shared,
        indent: String::new(),
        implicit_key: false,
        line_width,
        indent_at_start: None,
        quote_whitespace,
    };
    let mut out = node(value, &mut ctx);
    out.push('\n');
    out
}

/// `stringify(item, ctx)`: an alias, or the node with its anchor (`stringifyProps`), which
/// moves `ctx.indentAtStart` on by its length and a space.
fn node(value: &Value, ctx: &mut Ctx) -> String {
    if let Some(alias) = ctx.shared.alias() {
        return alias;
    }
    let Some(anchor) = ctx.shared.anchor() else {
        return content(value, ctx);
    };
    ctx.indent_at_start = Some(ctx.indent_at_start.unwrap_or(0) + js::utf16_len(&anchor) + 1);
    let text = content(value, ctx);
    if text.starts_with('{') || text.starts_with('[') {
        format!("{anchor} {text}")
    } else {
        format!("{anchor}\n{}{text}", ctx.indent)
    }
}

fn content(value: &Value, ctx: &Ctx) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => (if *b { "true" } else { "false" }).to_owned(),
        Value::Number(n) => {
            if js::is_negative_zero(n) {
                "-0".to_owned()
            } else {
                js::number_to_string(n)
            }
        }
        Value::String(s) => string(s, ctx),
        Value::Array(items) => {
            if items.is_empty() {
                return "[]".to_owned();
            }
            // One `itemCtx` for every item, as `stringifyBlockCollection` makes it.
            let mut item_ctx = Ctx {
                indent: format!("{}{INDENT_STEP}", ctx.indent),
                ..ctx.clone()
            };
            let lines: Vec<String> = items
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    ctx.shared.enter(PathStep::Index(i));
                    let line = format!("- {}", node(item, &mut item_ctx));
                    ctx.shared.leave();
                    line
                })
                .collect();
            join_lines(&lines, &ctx.indent)
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_owned();
            }
            let lines: Vec<String> = js::ordered_entries(map)
                .into_iter()
                .map(|(k, v)| {
                    ctx.shared.enter(PathStep::Key(k.clone()));
                    let line = pair(k, v, ctx);
                    ctx.shared.leave();
                    line
                })
                .collect();
            join_lines(&lines, &ctx.indent)
        }
    }
}

fn join_lines(lines: &[String], indent: &str) -> String {
    let mut out = lines[0].clone();
    for line in &lines[1..] {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

fn is_collection(value: &Value) -> Option<usize> {
    match value {
        Value::Array(items) => Some(items.len()),
        Value::Object(map) => Some(map.len()),
        _ => None,
    }
}

fn pair(key: &str, value: &Value, parent: &Ctx) -> String {
    let indent = &parent.indent;
    let mut ctx = Ctx {
        indent: format!("{indent}{INDENT_STEP}"),
        implicit_key: true,
        ..parent.clone()
    };
    let key_str = string(key, &ctx);
    let explicit_key = js::utf16_len(&key_str) > MAX_IMPLICIT_KEY_LENGTH;
    let mut out = if explicit_key {
        format!("? {key_str}\n{indent}:")
    } else {
        format!("{key_str}:")
    };
    ctx.implicit_key = false;
    // An alias is neither a scalar nor a collection.
    let alias = ctx.shared.alias().is_some();
    let collection = if alias { None } else { is_collection(value) };
    if !explicit_key && !alias && collection.is_none() {
        ctx.indent_at_start = Some(js::utf16_len(&out) + 1);
    }
    let value_str = node(value, &mut ctx);
    let mut ws = " ".to_owned();
    match collection {
        Some(len) if !explicit_key => {
            let flow = len == 0;
            let nl0 = value_str.find('\n');
            if nl0.is_some() || !flow {
                // An anchor alone on the first line stays after the key.
                let mut props_line = false;
                if let Some(nl0) = nl0
                    && value_str.starts_with('&')
                {
                    props_line = value_str.find(' ').is_none_or(|sp0| nl0 < sp0);
                }
                if !props_line {
                    ws = format!("\n{}", ctx.indent);
                }
            }
        }
        _ => {
            if value_str.is_empty() || value_str.starts_with('\n') {
                ws.clear();
            }
        }
    }
    out.push_str(&ws);
    out.push_str(&value_str);
    out
}

/// `/^(%|---|\.\.\.)/m`: JavaScript's `^` also matches after `\r`, U+2028 and U+2029.
fn contains_document_marker(s: &str) -> bool {
    let at =
        |rest: &str| rest.starts_with('%') || rest.starts_with("---") || rest.starts_with("...");
    if at(s) {
        return true;
    }
    s.char_indices()
        .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
        .any(|(i, c)| at(&s[i + c.len_utf8()..]))
}

fn needs_double_quotes(s: &str) -> bool {
    // /[\x00-\x08\x0b-\x1f\x7f-\x9f\u{D800}-\u{DFFF}]/u; Rust strings hold no lone surrogates.
    s.chars().any(|c| {
        let n = c as u32;
        n <= 0x08 || (0x0b..=0x1f).contains(&n) || (0x7f..=0x9f).contains(&n)
    })
}

/// JavaScript's `\s`.
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn string(value: &str, ctx: &Ctx) -> String {
    if needs_double_quotes(value) || (ctx.quote_whitespace && value.chars().any(is_js_whitespace)) {
        double_quoted(value, ctx)
    } else {
        plain(value, ctx)
    }
}

/// The first regex in `plainString`: text that cannot be a plain scalar.
fn not_plain(s: &str) -> bool {
    let b = s.as_bytes();
    if let Some(&first) = b.first()
        && b"\n\t ,[]{}#&*!|>'\"%@`".contains(&first)
    {
        return true;
    }
    if s == "?" || s == "-" {
        return true;
    }
    if b.len() >= 2 && (b[0] == b'?' || b[0] == b'-') && (b[1] == b' ' || b[1] == b'\t') {
        return true;
    }
    for w in b.windows(2) {
        let (x, y) = (w[0], w[1]);
        if (x == b'\n' || x == b':') && (y == b' ' || y == b'\t') {
            return true;
        }
        if (x == b' ' || x == b'\t') && y == b'\n' {
            return true;
        }
        if (x == b'\n' || x == b'\t' || x == b' ') && y == b'#' {
            return true;
        }
    }
    matches!(b.last(), Some(b'\n' | b'\t' | b' ' | b':'))
}

static CORE_TAG_TESTS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^(?:~|[Nn]ull|NULL)?$",
        r"^(?:[Tt]rue|TRUE|[Ff]alse|FALSE)$",
        r"^0o[0-7]+$",
        r"^[-+]?[0-9]+$",
        r"^0x[0-9a-fA-F]+$",
        r"^(?:[-+]?\.(?:inf|Inf|INF)|\.nan|\.NaN|\.NAN)$",
        r"^[-+]?(?:\.[0-9]+|[0-9]+(?:\.[0-9]*)?)[eE][-+]?[0-9]+$",
        r"^[-+]?(?:\.[0-9]+|[0-9]+\.[0-9]*)$",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("valid pattern"))
    .collect()
});

fn plain(value: &str, ctx: &Ctx) -> String {
    if ctx.implicit_key && value.contains('\n') {
        return quoted(value, ctx);
    }
    if not_plain(value) {
        return if ctx.implicit_key || !value.contains('\n') {
            quoted(value, ctx)
        } else {
            block(value, ctx, false)
        };
    }
    if !ctx.implicit_key && value.contains('\n') {
        return block(value, ctx, false);
    }
    if contains_document_marker(value) {
        if ctx.indent.is_empty() {
            return block(value, ctx, true);
        } else if ctx.implicit_key && ctx.indent == INDENT_STEP {
            return quoted(value, ctx);
        }
    }
    if CORE_TAG_TESTS.iter().any(|re| re.is_match(value)) {
        return quoted(value, ctx);
    }
    if ctx.implicit_key {
        value.to_owned()
    } else {
        fold_flow_lines(
            value,
            &ctx.indent,
            FoldMode::Flow,
            ctx.indent_at_start,
            ctx,
            None,
        )
    }
}

fn quoted(value: &str, ctx: &Ctx) -> String {
    if value.contains('"') && !value.contains('\'') {
        single_quoted(value, ctx)
    } else {
        double_quoted(value, ctx)
    }
}

fn marker_indent(value: &str, ctx: &Ctx) -> String {
    if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if contains_document_marker(value) {
        INDENT_STEP.to_owned()
    } else {
        String::new()
    }
}

/// `value.replace(/\n+/g, "$&" + suffix)`.
fn after_newline_runs(value: &str, suffix: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\n' && chars.peek() != Some(&'\n') {
            out.push_str(suffix);
        }
    }
    out
}

fn single_quoted(value: &str, ctx: &Ctx) -> String {
    let b = value.as_bytes();
    let ws_by_newline = b.windows(2).any(|w| {
        (matches!(w[0], b' ' | b'\t') && w[1] == b'\n')
            || (w[0] == b'\n' && matches!(w[1], b' ' | b'\t'))
    });
    if (ctx.implicit_key && value.contains('\n')) || ws_by_newline {
        return double_quoted(value, ctx);
    }
    let indent = marker_indent(value, ctx);
    let escaped = value.replace('\'', "''");
    let res = format!("'{}'", after_newline_runs(&escaped, &format!("\n{indent}")));
    if ctx.implicit_key {
        res
    } else {
        fold_flow_lines(
            &res,
            &indent,
            FoldMode::Flow,
            ctx.indent_at_start,
            ctx,
            None,
        )
    }
}

fn double_quoted(value: &str, ctx: &Ctx) -> String {
    let json: Vec<char> = js::quote(value).chars().collect();
    let json_len = js::utf16_len(&js::quote(value));
    let indent = marker_indent(value, ctx);
    let at = |i: usize| json.get(i).copied();
    let slice = |a: usize, b: usize| json[a..b].iter().collect::<String>();
    let mut out = String::new();
    let mut start = 0;
    let mut i = 0;
    while i < json.len() {
        let mut ch = json[i];
        if ch == ' ' && at(i + 1) == Some('\\') && at(i + 2) == Some('n') {
            // a space before a newline is escaped so that it is not folded
            out.push_str(&slice(start, i));
            out.push_str("\\ ");
            i += 1;
            start = i;
            ch = '\\';
        }
        if ch == '\\' {
            match at(i + 1) {
                Some('u') => {
                    out.push_str(&slice(start, i));
                    let code = slice(i + 2, (i + 6).min(json.len()));
                    match code.as_str() {
                        "0000" => out.push_str("\\0"),
                        "0007" => out.push_str("\\a"),
                        "000b" => out.push_str("\\v"),
                        "001b" => out.push_str("\\e"),
                        "0085" => out.push_str("\\N"),
                        "00a0" => out.push_str("\\_"),
                        "2028" => out.push_str("\\L"),
                        "2029" => out.push_str("\\P"),
                        c if c.starts_with("00") => {
                            out.push_str("\\x");
                            out.push_str(&c[2..]);
                        }
                        _ => out.push_str(&slice(i, (i + 6).min(json.len()))),
                    }
                    i += 5;
                    start = i + 1;
                }
                Some('n') => {
                    if ctx.implicit_key
                        || at(i + 2) == Some('"')
                        || json_len < DOUBLE_QUOTED_MIN_MULTI_LINE_LENGTH
                    {
                        i += 1;
                    } else {
                        // folding eats the first newline
                        out.push_str(&slice(start, i));
                        out.push_str("\n\n");
                        while at(i + 2) == Some('\\')
                            && at(i + 3) == Some('n')
                            && at(i + 4) != Some('"')
                        {
                            out.push('\n');
                            i += 2;
                        }
                        out.push_str(&indent);
                        // a space after a newline is escaped so that it is not folded
                        if at(i + 2) == Some(' ') {
                            out.push('\\');
                        }
                        i += 1;
                        start = i + 1;
                    }
                }
                _ => i += 1,
            }
        }
        i += 1;
    }
    let str = if start > 0 {
        out.push_str(&slice(start.min(json.len()), json.len()));
        out
    } else {
        json.into_iter().collect()
    };
    if ctx.implicit_key {
        str
    } else {
        fold_flow_lines(
            &str,
            &indent,
            FoldMode::Quoted,
            ctx.indent_at_start,
            ctx,
            None,
        )
    }
}

/// `blockString` for a literal block (`lineWidth: 0` never folds).
fn block(value: &str, ctx: &Ctx, force_block_indent: bool) -> String {
    // a block cannot end in whitespace unless the last line is non-empty
    let trimmed = value.trim_end_matches([' ', '\t']);
    if trimmed.len() < value.len() && trimmed.ends_with('\n') {
        return quoted(value, ctx);
    }
    let indent = if !ctx.indent.is_empty() {
        ctx.indent.clone()
    } else if force_block_indent || contains_document_marker(value) {
        INDENT_STEP.to_owned()
    } else {
        String::new()
    };
    if value.is_empty() {
        return "|\n".to_owned();
    }
    let end_start = value.trim_end_matches(['\n', '\t', ' ']).len();
    let mut body = &value[..end_start];
    let end_raw = &value[end_start..];
    let chomp = match end_raw.find('\n') {
        None => "-",
        Some(pos) if value == end_raw || pos != end_raw.len() - 1 => "+",
        Some(_) => "",
    };
    let mut end = String::new();
    if !end_raw.is_empty() {
        let e = end_raw.strip_suffix('\n').unwrap_or(end_raw);
        end = indent_inner_newline_runs(e, &indent);
    }
    // the indentation indicator comes from whitespace at the start
    let mut start_with_space = false;
    let mut start_nl_pos: Option<usize> = None;
    for (i, c) in body.char_indices() {
        match c {
            ' ' => start_with_space = true,
            '\n' => start_nl_pos = Some(i),
            _ => break,
        }
    }
    let mut start = String::new();
    if let Some(pos) = start_nl_pos {
        start = after_newline_runs(&body[..=pos], &indent);
        body = &body[pos + 1..];
    }
    let indent_size = if indent.is_empty() { "1" } else { "2" };
    let header = format!("{}{chomp}", if start_with_space { indent_size } else { "" });
    if line_length_over_limit(value, ctx.line_width, js::utf16_len(&indent)) {
        // `>`: a folded block, unless a line cannot be folded within the width
        let folded =
            indent_newline_runs(&unfold_more_indented(&double_newline_runs(body)), &indent);
        let mut overflow = false;
        let text = format!("{start}{folded}{end}");
        let at_start = Some(js::utf16_len(&ctx.indent));
        let folded = fold_flow_lines(
            &text,
            &indent,
            FoldMode::Block,
            at_start,
            ctx,
            Some(&mut overflow),
        );
        if !overflow {
            return format!(">{header}\n{indent}{folded}");
        }
    }
    let body = after_newline_runs(body, &indent);
    format!("|{header}\n{indent}{start}{body}{end}")
}

/// `lineLengthOverLimit(str, lineWidth, indentLength)`.
fn line_length_over_limit(s: &str, line_width: usize, indent_len: usize) -> bool {
    if line_width == 0 {
        return false;
    }
    let limit = line_width as i64 - indent_len as i64;
    let units: Vec<u16> = s.encode_utf16().collect();
    let len = units.len() as i64;
    if len <= limit {
        return false;
    }
    let mut start = 0i64;
    for (i, &u) in units.iter().enumerate() {
        let i = i as i64;
        if u == u16::from(b'\n') {
            if i - start > limit {
                return true;
            }
            start = i + 1;
            if len - start <= limit {
                return false;
            }
        }
    }
    true
}

/// `value.replace(/\n+/g, "\n$&")`.
fn double_newline_runs(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 8);
    let mut prev_newline = false;
    for c in value.chars() {
        if c == '\n' && !prev_newline {
            out.push('\n');
        }
        prev_newline = c == '\n';
        out.push(c);
    }
    out
}

/// `value.replace(/\n+/g, "$&" + indent)`.
fn indent_newline_runs(value: &str, indent: &str) -> String {
    after_newline_runs(value, indent)
}

/// `value.replace(/(?:^|\n)([\t ].*)(?:([\n\t ]*)\n(?![\n\t ]))?/g, "$1$2")`:
/// a more-indented line loses the newline before it and the one closing the
/// blank run after it, so that folding leaves it as it is.
fn unfold_more_indented(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let is_space = |c: char| c == '\t' || c == ' ';
    let is_line_end = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        // `^` (only at 0) is tried before `\n`
        let line_start = if i == 0 && is_space(chars[0]) {
            Some(0)
        } else if chars[i] == '\n' && chars.get(i + 1).copied().is_some_and(is_space) {
            Some(i + 1)
        } else {
            None
        };
        let Some(line_start) = line_start else {
            out.push(chars[i]);
            i += 1;
            continue;
        };
        let mut j = line_start;
        while j < chars.len() && !is_line_end(chars[j]) {
            j += 1;
        }
        out.extend(&chars[line_start..j]);
        // the optional group: a run of `[\n\t ]` that ends in `\n`
        let mut k = j;
        while k < chars.len() && (chars[k] == '\n' || is_space(chars[k])) {
            k += 1;
        }
        if k > j && chars[k - 1] == '\n' {
            out.extend(&chars[j..k - 1]);
            i = k;
        } else {
            i = j;
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum FoldMode {
    Flow,
    Block,
    Quoted,
}

/// `foldFlowLines(text, indent, mode, { indentAtStart, lineWidth, minContentWidth,
/// onOverflow })`: lines kept within the width by splitting at single spaces
/// (and, in quoted mode, with escaped line breaks). Indexes are UTF-16 code units.
fn fold_flow_lines(
    text: &str,
    indent: &str,
    mode: FoldMode,
    indent_at_start: Option<usize>,
    ctx: &Ctx,
    on_overflow: Option<&mut bool>,
) -> String {
    let line_width = ctx.line_width as i64;
    if line_width == 0 {
        return text.to_owned();
    }
    let mut min_content_width = MIN_CONTENT_WIDTH as i64;
    if line_width < min_content_width {
        min_content_width = 0;
    }
    let t: Vec<u16> = text.encode_utf16().collect();
    let len = t.len() as i64;
    let indent_len = js::utf16_len(indent) as i64;
    let end_step = (1 + min_content_width).max(1 + line_width - indent_len);
    if len <= end_step {
        return text.to_owned();
    }
    let at = |i: i64| -> Option<u16> { usize::try_from(i).ok().and_then(|i| t.get(i).copied()) };
    let unit = |c: char| Some(c as u16);
    let mut folds: Vec<i64> = Vec::new();
    let mut escaped_folds: Vec<i64> = Vec::new();
    let mut end = line_width - indent_len;
    if let Some(at_start) = indent_at_start {
        let at_start = at_start as i64;
        if at_start > line_width - 2.max(min_content_width) {
            folds.push(0);
        } else {
            end = line_width - at_start;
        }
    }
    let mut split: Option<i64> = None;
    let mut prev: Option<u16> = None;
    let mut overflow = false;
    let mut i: i64 = -1;
    let mut esc_start: i64 = -1;
    let mut esc_end: i64 = -1;
    if mode == FoldMode::Block {
        i = consume_more_indented_lines(&t, i, indent_len);
        if i != -1 {
            end = i + end_step;
        }
    }
    loop {
        i += 1;
        let Some(c) = at(i) else { break };
        let mut ch = Some(c);
        if mode == FoldMode::Quoted && ch == unit('\\') {
            esc_start = i;
            match at(i + 1) {
                Some(n) if n == u16::from(b'x') => i += 3,
                Some(n) if n == u16::from(b'u') => i += 5,
                Some(n) if n == u16::from(b'U') => i += 9,
                _ => i += 1,
            }
            esc_end = i;
        }
        if ch == unit('\n') {
            if mode == FoldMode::Block {
                i = consume_more_indented_lines(&t, i, indent_len);
            }
            end = i + indent_len + end_step;
            split = None;
        } else {
            let not_space = |c: Option<u16>| {
                c.is_some_and(|c| {
                    c != u16::from(b' ') && c != u16::from(b'\n') && c != u16::from(b'\t')
                })
            };
            if ch == unit(' ') && not_space(prev) && not_space(at(i + 1)) {
                // a space between two non-space characters can become a line break
                split = Some(i);
            }
            if i >= end {
                if let Some(at_split) = split.filter(|&s| s != 0) {
                    folds.push(at_split);
                    end = at_split + end_step;
                    split = None;
                } else if mode == FoldMode::Quoted {
                    // white space collected at the end may run past the width
                    while prev == unit(' ') || prev == unit('\t') {
                        prev = ch;
                        i += 1;
                        ch = at(i);
                        overflow = true;
                    }
                    // fold before an escape, never inside one
                    let j = if i > esc_end + 1 {
                        i - 2
                    } else {
                        esc_start - 1
                    };
                    if escaped_folds.contains(&j) {
                        return text.to_owned();
                    }
                    folds.push(j);
                    escaped_folds.push(j);
                    end = j + end_step;
                    split = None;
                } else {
                    overflow = true;
                }
            }
        }
        prev = ch;
    }
    if overflow && let Some(flag) = on_overflow {
        *flag = true;
    }
    if folds.is_empty() {
        return text.to_owned();
    }
    let slice = |a: i64, b: i64| -> Vec<u16> {
        let clamp = |x: i64| if x < 0 { (len + x).max(0) } else { x.min(len) };
        let (a, b) = (clamp(a), clamp(b));
        if a >= b {
            Vec::new()
        } else {
            t[a as usize..b as usize].to_vec()
        }
    };
    let indent16: Vec<u16> = indent.encode_utf16().collect();
    let mut res: Vec<u16> = slice(0, folds[0]);
    for (k, &fold) in folds.iter().enumerate() {
        let next = folds.get(k + 1).copied().filter(|&f| f != 0).unwrap_or(len);
        if fold == 0 {
            res = vec![u16::from(b'\n')];
            res.extend(&indent16);
            res.extend(slice(0, next));
        } else {
            if mode == FoldMode::Quoted && escaped_folds.contains(&fold) {
                match at(fold) {
                    Some(c) => res.push(c),
                    None => res.extend("undefined".encode_utf16()),
                }
                res.push(u16::from(b'\\'));
            }
            res.push(u16::from(b'\n'));
            res.extend(&indent16);
            res.extend(slice(fold + 1, next));
        }
    }
    String::from_utf16_lossy(&res)
}

/// `consumeMoreIndentedLines(text, i, indent)`: the index of the last newline of
/// the more-indented lines starting after `i`.
fn consume_more_indented_lines(t: &[u16], mut i: i64, indent: i64) -> i64 {
    let at = |i: i64| -> Option<u16> { usize::try_from(i).ok().and_then(|i| t.get(i).copied()) };
    let is_space = |c: Option<u16>| c == Some(u16::from(b' ')) || c == Some(u16::from(b'\t'));
    let mut end = i;
    let mut start = i + 1;
    let mut ch = at(start);
    while is_space(ch) {
        if i < start + indent {
            i += 1;
            ch = at(i);
        } else {
            loop {
                i += 1;
                ch = at(i);
                if ch.is_none_or(|c| c == u16::from(b'\n')) {
                    break;
                }
            }
            end = i;
            start = i + 1;
            ch = at(start);
        }
    }
    end
}

/// `end.replace(/(^|(?<!\n))\n+(?!\n|$)/g, "$&" + indent)`: every run of
/// newlines that does not reach the end of the string.
fn indent_inner_newline_runs(s: &str, indent: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\n' {
            let run_start = i;
            while i < b.len() && b[i] == b'\n' {
                i += 1;
            }
            out.push_str(&s[run_start..i]);
            if i < b.len() {
                out.push_str(indent);
            }
        } else {
            let c = s[i..].chars().next().unwrap_or(' ');
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writes_a_manifest_like_the_original() {
        let v = json!({"name": "demo", "version": "1.0", "dependencies": {"apm": ["a/b", "c"]}, "empty": [], "n": null});
        assert_eq!(
            stringify(&v),
            "name: demo\nversion: \"1.0\"\ndependencies:\n  apm:\n    - a/b\n    - c\nempty: []\nn: null\n"
        );
    }
}

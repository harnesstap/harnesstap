//! string-width 4 (strip-ansi 6, is-fullwidth-code-point 3, emoji-regex 8) and the
//! JavaScript string helpers (UTF-16 lengths and slices) the original measures with.

use regex::Regex;
use std::sync::LazyLock;

/// ansi-regex 5, which strip-ansi 6 removes.
static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[\x1b\x{9b}][\[\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z0-9/#&.:=?%@~_]+)*|[a-zA-Z0-9]+(?:;[-a-zA-Z0-9/#&.:=?%@~_]*)*)?\x07)|(?:(?:[0-9]{1,4}(?:;[0-9]{0,4})*)?[0-9A-PR-TZcf-ntqry=><~]))",
    )
    .unwrap()
});

/// emoji-regex 8 (its `es2015` build), written by `tests/make-fixtures.mjs`.
static EMOJI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(include_str!("emoji.regex").trim_end()).unwrap());

/// cli-table3's `codeRegex()`: SGR codes only.
pub(crate) static SGR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[((?:[0-9]*;){0,5}[0-9]*)m").unwrap());

/// JavaScript's `\s` and `String.prototype.trim` set.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `is-fullwidth-code-point` 3.
fn is_fullwidth(c: u32) -> bool {
    c >= 0x1100
        && (c <= 0x115f
            || c == 0x2329
            || c == 0x232a
            || ((0x2e80..=0x3247).contains(&c) && c != 0x303f)
            || (0x3250..=0x4dbf).contains(&c)
            || (0x4e00..=0xa4c6).contains(&c)
            || (0xa960..=0xa97c).contains(&c)
            || (0xac00..=0xd7a3).contains(&c)
            || (0xf900..=0xfaff).contains(&c)
            || (0xfe10..=0xfe19).contains(&c)
            || (0xfe30..=0xfe6b).contains(&c)
            || (0xff01..=0xff60).contains(&c)
            || (0xffe0..=0xffe6).contains(&c)
            || (0x1b000..=0x1b001).contains(&c)
            || (0x1f200..=0x1f251).contains(&c)
            || (0x20000..=0x3fffd).contains(&c))
}

/// `string-width` 4. U+FFFD stands for a lone surrogate, which also counts 1.
pub fn string_width(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    let stripped = ANSI.replace_all(s, "");
    EMOJI
        .replace_all(&stripped, "  ")
        .chars()
        .map(|c| match c as u32 {
            0..=0x1f | 0x7f..=0x9f | 0x300..=0x36f => 0,
            c if is_fullwidth(c) => 2,
            _ => 1,
        })
        .sum()
}

/// cli-table3's `strlen`: the widest line once SGR codes are removed.
pub fn strlen(s: &str) -> usize {
    SGR.replace_all(s, "")
        .split('\n')
        .map(string_width)
        .max()
        .unwrap_or(0)
}

/// `String.prototype.length`.
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `slice(start, end)` over UTF-16 code units. A surrogate pair cut in half becomes U+FFFD,
/// which is what the lone half turns into on stdout and measures the same until then.
pub fn js_slice(s: &str, start: usize, end: usize) -> String {
    let units: Vec<u16> = s.encode_utf16().collect();
    let end = end.min(units.len());
    String::from_utf16_lossy(&units[start.min(end)..end])
}

/// `padEnd(width)` with spaces, by UTF-16 length.
pub fn js_pad_end(s: &str, width: usize) -> String {
    let mut out = s.to_string();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(js_len(s))));
    out
}

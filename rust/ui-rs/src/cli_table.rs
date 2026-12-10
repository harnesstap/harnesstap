//! The cli-table3 0.6.5 subset `renderTable` uses: one cell per column, fixed `colWidths`,
//! padding 1, no table colors, `truncate: "..."`, `wordWrap` and `wrapOnWordBoundary`
//! (`table.js`, `cell.js`, `layout-manager.js`, `utils.js`).

use crate::theme::TableChars;
use crate::width::{SGR, is_js_space, js_len, js_slice, strlen};

pub struct Cell {
    pub content: String,
    pub wrap_on_word_boundary: Option<bool>,
}

const TRUNCATE: &str = "...";
const HREF_TAG: &str = "\x1b]8;;\x07";

/// The style codes `colorizeLines` carries from line to line, in insertion order.
#[derive(Clone, Default)]
struct State {
    fg: Option<String>,
    bg: Option<String>,
    flags: Vec<(usize, bool)>,
}

/// `codeCache`: name order, on and off codes.
const CODES: [(&str, &str); 5] = [
    ("\x1b[1m", "\x1b[22m"),
    ("\x1b[3m", "\x1b[23m"),
    ("\x1b[4m", "\x1b[24m"),
    ("\x1b[7m", "\x1b[27m"),
    ("\x1b[9m", "\x1b[29m"),
];

fn update_state(state: &mut State, whole: &str, params: &str) {
    // parseInt(params.split(';')[0]), 0 without params, None for NaN
    let code = if params.is_empty() {
        Some(0)
    } else {
        let first = params.split(';').next().unwrap_or("");
        (!first.is_empty()).then(|| first.parse::<u64>().unwrap_or(u64::MAX))
    };
    match code {
        Some(30..=39 | 90..=97) => state.fg = Some(whole.to_string()),
        Some(40..=49 | 100..=107) => state.bg = Some(whole.to_string()),
        Some(0) => *state = State::default(),
        _ => {
            for (i, (on, off)) in CODES.iter().enumerate() {
                if whole == *on || whole == *off {
                    let to = whole == *on;
                    match state.flags.iter_mut().find(|(k, _)| *k == i) {
                        Some(flag) => flag.1 = to,
                        None => state.flags.push((i, to)),
                    }
                }
            }
        }
    }
}

fn read_state(line: &str) -> State {
    let mut state = State::default();
    for m in SGR.captures_iter(line) {
        update_state(&mut state, &m[0], &m[1]);
    }
    state
}

fn unwind_state(state: &State, mut ret: String) -> String {
    for &(i, on) in &state.flags {
        if on {
            ret.push_str(CODES[i].1);
        }
    }
    if state.bg.as_deref().is_some_and(|b| b != "\x1b[49m") {
        ret.push_str("\x1b[49m");
    }
    if state.fg.as_deref().is_some_and(|f| f != "\x1b[39m") {
        ret.push_str("\x1b[39m");
    }
    ret
}

fn rewind_state(state: &State, line: &str) -> String {
    let mut prefix = String::new();
    if let Some(fg) = state.fg.as_deref().filter(|f| *f != "\x1b[39m") {
        prefix.push_str(fg);
    }
    if let Some(bg) = state.bg.as_deref().filter(|b| *b != "\x1b[49m") {
        prefix.push_str(bg);
    }
    for &(i, on) in state.flags.iter().rev() {
        if on {
            prefix.push_str(CODES[i].0);
        }
    }
    prefix + line
}

/// `colorizeLines`.
pub fn colorize_lines(input: &[String]) -> Vec<String> {
    let mut state = State::default();
    input
        .iter()
        .map(|line| {
            let line = rewind_state(&state, line);
            state = read_state(&line);
            unwind_state(&state, line)
        })
        .collect()
}

/// Drops the last UTF-16 code unit (`str.slice(0, -1)`).
fn pop_unit(s: &mut String) {
    if let Some(c) = s.pop()
        && c.len_utf16() == 2
    {
        s.push('\u{fffd}');
    }
}

fn truncate_width(s: &str, desired: i64) -> String {
    if js_len(s) == strlen(s) {
        return js_slice(s, 0, desired.max(0) as usize);
    }
    let mut s = s.to_string();
    while strlen(&s) as i64 > desired {
        pop_unit(&mut s);
    }
    s
}

fn truncate_width_with_ansi(s: &str, desired: i64) -> String {
    let pieces: Vec<&str> = SGR.split(s).collect();
    let mut codes = SGR.captures_iter(s);
    let mut state = State::default();
    let (mut ret, mut ret_len, mut index) = (String::new(), 0i64, 0);
    while ret_len < desired {
        let code = codes.next();
        let mut to_add = pieces.get(index).copied().unwrap_or("").to_string();
        index += 1;
        if ret_len + strlen(&to_add) as i64 > desired {
            to_add = truncate_width(&to_add, desired - ret_len);
        }
        ret_len += strlen(&to_add) as i64;
        ret.push_str(&to_add);
        if ret_len < desired {
            let Some(code) = code else { break };
            ret.push_str(&code[0]);
            update_state(&mut state, &code[0], &code[1]);
        }
    }
    unwind_state(&state, ret)
}

/// `utils.truncate(str, desiredLength, "...")`.
pub fn truncate(s: &str, desired: i64) -> String {
    if strlen(s) as i64 <= desired {
        return s.to_string();
    }
    let mut ret = truncate_width_with_ansi(s, desired - 3) + TRUNCATE;
    if s.contains(HREF_TAG) && !ret.contains(HREF_TAG) {
        ret.push_str(HREF_TAG);
    }
    ret
}

/// `input.split(/(\s+)/)`: words at even indexes, whitespace runs at odd ones.
fn split_ws(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_ws = false;
    for (i, c) in input.char_indices() {
        if is_js_space(c) != in_ws {
            parts.push(&input[start..i]);
            start = i;
            in_ws = !in_ws;
        }
    }
    parts.push(&input[start..]);
    if in_ws {
        parts.push("");
    }
    parts
}

fn word_wrap(max: i64, input: &str) -> Vec<String> {
    let split = split_ws(input);
    let mut lines = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let mut line_len = 0i64;
    let mut ws: Option<&str> = None;
    for i in (0..split.len()).step_by(2) {
        let word = split[i];
        let mut new_len = line_len + strlen(word) as i64;
        if line_len > 0
            && let Some(w) = ws
        {
            new_len += js_len(w) as i64;
        }
        if new_len > max {
            if line_len != 0 {
                lines.push(line.concat());
            }
            line = vec![word];
            line_len = strlen(word) as i64;
        } else {
            line.push(ws.unwrap_or(""));
            line.push(word);
            line_len = new_len;
        }
        ws = split.get(i + 1).copied();
    }
    if line_len != 0 {
        lines.push(line.concat());
    }
    lines
}

/// `textWrap`. ponytail: the original never returns under a width of 1; this wraps at 1.
fn text_wrap(max: i64, input: &str) -> Vec<String> {
    let max = max.max(1) as usize;
    let split = split_ws(input);
    let mut lines = Vec::new();
    let mut line: Vec<u16> = Vec::new();
    for i in (0..split.len()).step_by(2) {
        if !line.is_empty() && i > 0 {
            line.extend(split[i - 1].encode_utf16());
        }
        line.extend(split[i].encode_utf16());
        while line.len() > max {
            lines.push(String::from_utf16_lossy(&line[..max]));
            line.drain(..max);
        }
    }
    if !line.is_empty() {
        lines.push(String::from_utf16_lossy(&line));
    }
    lines
}

/// `utils.wordWrap` (`multiLineWordWrap`).
pub fn multi_line_word_wrap(max: i64, input: &str, wrap_on_word_boundary: bool) -> Vec<String> {
    input
        .split('\n')
        .flat_map(|l| {
            if wrap_on_word_boundary {
                word_wrap(max, l)
            } else {
                text_wrap(max, l)
            }
        })
        .collect()
}

/// `utils.pad(str, len, " ")`, aligned left.
fn pad(s: String, len: i64) -> String {
    let length = strlen(&s) as i64;
    if len + 1 >= length {
        s + &" ".repeat((len - length).max(0) as usize)
    } else {
        s
    }
}

/// `new Table({ head, colWidths, chars, truncate: "...", style: { head: [], border: [] },
/// wordWrap, wrapOnWordBoundary })`, `push(rows)`, `toString()`.
pub fn render(
    chars: &TableChars,
    col_widths: &[i64],
    word_wrap: bool,
    wrap_on_word_boundary: Option<bool>,
    grid: &[Vec<Cell>],
) -> String {
    let widths: Vec<i64> = col_widths.iter().map(|w| (*w).max(1)).collect();
    let lines: Vec<Vec<Vec<String>>> = grid
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(x, cell)| {
                    let fixed = col_widths.get(x).copied().unwrap_or(0);
                    let raw = if fixed != 0 && word_wrap {
                        let wob = cell
                            .wrap_on_word_boundary
                            .or(wrap_on_word_boundary)
                            .unwrap_or(true);
                        multi_line_word_wrap(fixed - 2, &cell.content, wob)
                    } else {
                        cell.content.split('\n').map(String::from).collect()
                    };
                    colorize_lines(&raw)
                })
                .collect()
        })
        .collect();

    let mut result: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() {
            result.push(s);
        }
    };
    for (y, row) in lines.iter().enumerate() {
        let n = row.len();
        let width = |x: usize| widths.get(x).copied().unwrap_or(1);
        let mut top = String::new();
        for x in 0..n {
            top.push_str(match (y, x) {
                (0, 0) => chars.top_left,
                (0, _) => chars.top_mid,
                (_, 0) => chars.left_mid,
                _ => chars.mid_mid,
            });
            top.push_str(&(if y == 0 { chars.top } else { chars.mid }).repeat(width(x) as usize));
            if x + 1 == n {
                top.push_str(if y == 0 {
                    chars.top_right
                } else {
                    chars.right_mid
                });
            }
        }
        push(top);
        let height = row.iter().map(Vec::len).max().unwrap_or(0).max(1);
        for line_num in 0..height {
            let mut out = String::new();
            for (x, cell_lines) in row.iter().enumerate() {
                out.push_str(if x == 0 { chars.left } else { chars.middle });
                let w = width(x);
                match cell_lines.get(line_num) {
                    Some(line) => {
                        let len = w - 2;
                        out.push(' ');
                        out.push_str(&pad(truncate(line, len), len));
                        out.push(' ');
                    }
                    None => out.push_str(&" ".repeat(w as usize)),
                }
                if x + 1 == n {
                    out.push_str(chars.right);
                }
            }
            push(out);
        }
        if y + 1 == lines.len() {
            let mut bottom = String::new();
            for x in 0..n {
                bottom.push_str(if x == 0 {
                    chars.bottom_left
                } else {
                    chars.bottom_mid
                });
                bottom.push_str(&chars.bottom.repeat(width(x) as usize));
                if x + 1 == n {
                    bottom.push_str(chars.bottom_right);
                }
            }
            push(bottom);
        }
    }
    result.join("\n")
}

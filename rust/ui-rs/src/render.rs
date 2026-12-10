//! `section.ts`, `status.ts`, `kv.ts`, `panel.ts`, `diff.ts` and the pure part of
//! `format.ts`. Each returns the text the original prints with `console.log` (or
//! `console.error` for `status.danger`), without the newline. `progress.ts` off a TTY prints
//! `render_success` / `render_danger` lines without hints.

use crate::theme::{Theme, Token, icons};
use crate::width::{js_len, js_pad_end, js_slice};

/// `renderHeader`.
pub fn render_header(theme: &Theme, title: &str) -> String {
    theme.style(Token::Heading, title)
}

/// `renderSubheader`.
pub fn render_subheader(theme: &Theme, title: &str) -> String {
    theme.style(Token::Label, title)
}

/// `renderRule`.
pub fn render_rule(theme: &Theme) -> String {
    theme.style(
        Token::Border,
        &"─".repeat(theme.terminal_columns() as usize),
    )
}

/// `status.hint` (and the hint lines under a status).
pub fn render_hint(theme: &Theme, hint: &str) -> String {
    format!(
        "  {}",
        theme.style(Token::Info, &format!("{} {hint}", icons::HINT))
    )
}

fn with_hints(base: String, theme: &Theme, hints: &[&str]) -> String {
    hints
        .iter()
        .fold(base, |out, h| format!("{out}\n{}", render_hint(theme, h)))
}

fn opt_hint(hint: Option<&str>) -> Vec<&str> {
    hint.filter(|h| !h.is_empty()).into_iter().collect()
}

/// `renderSuccess(message, { hint })`.
pub fn render_success(theme: &Theme, message: &str, hint: Option<&str>) -> String {
    let base = theme.style(Token::Success, &format!("{} {message}", icons::SUCCESS));
    with_hints(base, theme, &opt_hint(hint))
}

/// `renderWarn(message, { hint })`.
pub fn render_warn(theme: &Theme, message: &str, hint: Option<&str>) -> String {
    let base = theme.style(Token::Warn, &format!("{} {message}", icons::WARN));
    with_hints(base, theme, &opt_hint(hint))
}

/// `renderDanger(message, { hint, hints })`: `hints` wins over `hint` when given.
pub fn render_danger(
    theme: &Theme,
    message: &str,
    hint: Option<&str>,
    hints: Option<&[&str]>,
) -> String {
    let base = theme.style(Token::Danger, &format!("{} {message}", icons::DANGER));
    match hints {
        Some(hints) => with_hints(base, theme, hints),
        None => with_hints(base, theme, &opt_hint(hint)),
    }
}

/// `renderKv(key, value, keyWidth = 20, indent = 2)`.
pub fn render_kv(theme: &Theme, key: &str, value: &str, key_width: usize, indent: usize) -> String {
    format!(
        "{}{}  {value}",
        " ".repeat(indent),
        theme.style(Token::Muted, &js_pad_end(key, key_width))
    )
}

/// `renderPanel({ title, rows })`.
pub fn render_panel(theme: &Theme, title: &[&str], rows: &[(&str, &str)]) -> String {
    let head = theme.style(Token::Primary, title.first().copied().unwrap_or(""));
    let mut lines = vec![if title.len() <= 1 {
        head
    } else {
        let rest: Vec<String> = title[1..]
            .iter()
            .map(|p| theme.style(Token::Muted, p))
            .collect();
        format!("{head}  {}", rest.join("  "))
    }];
    lines.extend(rows.iter().map(|(k, v)| render_kv(theme, k, v, 20, 2)));
    lines.join("\n")
}

pub struct DiffRow<'a> {
    pub key: &'a str,
    pub before: &'a str,
    pub after: &'a str,
}

/// `renderDiffTable({ rows, title })`.
pub fn render_diff_table(theme: &Theme, rows: &[DiffRow], title: Option<&str>) -> String {
    let mut lines = Vec::new();
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        lines.push(theme.style(Token::Primary, title));
    }
    for row in rows {
        lines.push(format!("  {}", theme.style(Token::Muted, row.key)));
        lines.push(format!(
            "    {}",
            theme.style(Token::Danger, &format!("{} {}", icons::REMOVED, row.before))
        ));
        lines.push(format!(
            "    {}",
            theme.style(Token::Success, &format!("{} {}", icons::ADDED, row.after))
        ));
    }
    lines.join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Modified,
}

pub struct ChangeEntry<'a> {
    pub kind: ChangeKind,
    pub scope: &'a str,
    pub key: &'a str,
    pub detail: &'a str,
}

/// `renderChangeList(changes)`.
pub fn render_change_list(theme: &Theme, changes: &[ChangeEntry]) -> String {
    changes
        .iter()
        .map(|c| {
            let (glyph, token) = match c.kind {
                ChangeKind::Added => (icons::ADDED, Token::Success),
                ChangeKind::Removed => (icons::REMOVED, Token::Danger),
                ChangeKind::Modified => (icons::MODIFIED, Token::Warn),
            };
            format!(
                "  {} {} {} {}",
                theme.style(token, glyph),
                js_pad_end(c.scope, 10),
                js_pad_end(c.key, 28),
                c.detail
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `format.truncate(value, width)`, over UTF-16 code units.
pub fn truncate(value: &str, width: i64) -> String {
    let len = js_len(value) as i64;
    if len <= width {
        return value.to_string();
    }
    if width <= 3 {
        return ".".repeat(width.max(1) as usize);
    }
    format!("{}...", js_slice(value, 0, (width - 3) as usize))
}

/// `format.shortenId(value)`.
pub fn shorten_id(value: &str) -> String {
    let len = js_len(value);
    if len <= 10 {
        return value.to_string();
    }
    format!(
        "{}...{}",
        js_slice(value, 0, 4),
        js_slice(value, len - 4, len)
    )
}

//! `src/ui/table.ts`. Rows are given by column index (the original's `row[col.key]`, as
//! `String(value ?? "")`).

use crate::cli_table::{self, Cell};
use crate::theme::{Theme, Token};
use crate::width::js_len;

/// Off-TTY default so piped output does not expand to unbounded description columns.
pub const OFF_TTY_TABLE_WIDTH: i64 = 100;

type Transform<'a> = &'a dyn Fn(&str) -> String;

#[derive(Default)]
pub struct Column<'a> {
    pub header: &'a str,
    pub width: i64,
    /// Floor used when distributing `width_share` under `max_width`.
    pub min_width: Option<i64>,
    /// Fraction of available width when max_width is set (0-1).
    pub width_share: Option<f64>,
    /// Size to header/content and do not shrink when distributing leftover width.
    pub fit_content: bool,
    /// Truncate with "..." instead of wrapping when the cell exceeds the column width.
    pub truncate: bool,
    /// When `Some(false)`, hyphenated tokens may break mid-token during word wrap.
    pub wrap_on_word_boundary: Option<bool>,
    /// Transform the raw value before display (affects content and width measurement).
    pub transform: Option<Transform<'a>>,
    /// Apply styling to the displayed value without affecting width.
    pub style: Option<Transform<'a>>,
}

#[derive(Default)]
pub struct TableOptions<'a> {
    pub columns: Vec<Column<'a>>,
    pub rows: Vec<Vec<String>>,
    pub summary: Option<&'a str>,
    /// Message to show when rows is empty (instead of an empty table).
    pub empty: Option<&'a str>,
    /// Cap total table width (including borders) to this value.
    pub max_width: Option<i64>,
    pub word_wrap: Option<bool>,
    pub wrap_on_word_boundary: Option<bool>,
}

/// `resolveTableMaxWidth(explicit)`.
pub fn resolve_table_max_width(theme: &Theme, explicit: Option<i64>) -> i64 {
    if let Some(w) = explicit {
        return w;
    }
    if theme.stdout_tty {
        return i64::from(theme.terminal_columns());
    }
    OFF_TTY_TABLE_WIDTH
}

fn starts_with_sgr(units: &[u16]) -> Option<usize> {
    if units.first() != Some(&0x1b) || units.get(1) != Some(&u16::from(b'[')) {
        return None;
    }
    let rest = units[2..]
        .iter()
        .take_while(|u| (u16::from(b'0')..=u16::from(b'9')).contains(u) || **u == u16::from(b';'))
        .count();
    (units.get(2 + rest) == Some(&u16::from(b'm'))).then_some(3 + rest)
}

/// Truncate by visible characters so color codes do not eat the column.
pub fn truncate_table_cell(value: &str, width: i64) -> String {
    if width <= 0 {
        return String::new();
    }
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut visible_len = 0;
    let mut i = 0;
    while i < units.len() {
        match starts_with_sgr(&units[i..]) {
            Some(n) => i += n,
            None => {
                visible_len += 1;
                i += 1;
            }
        }
    }
    if visible_len <= width {
        return value.to_string();
    }
    let budget = if width <= 3 { width } else { width - 3 };
    let (mut visible, mut index) = (0, 0);
    while index < units.len() && visible < budget {
        match starts_with_sgr(&units[index..]) {
            Some(n) => index += n,
            None => {
                visible += 1;
                index += 1;
            }
        }
    }
    let sliced = String::from_utf16_lossy(&units[..index]);
    if width <= 3 {
        return sliced;
    }
    let reset = if sliced.contains('\x1b') {
        "\x1b[0m"
    } else {
        ""
    };
    format!("{sliced}...{reset}")
}

fn displayed(col: &Column, raw: &str) -> String {
    match col.transform {
        Some(t) => t(raw),
        None => raw.to_string(),
    }
}

fn content_width(col: &Column, index: usize, rows: &[Vec<String>]) -> i64 {
    rows.iter()
        .map(|row| js_len(&displayed(col, cell_value(row, index))) as i64)
        .fold(col.width.max(js_len(col.header) as i64), i64::max)
}

fn cell_value(row: &[String], index: usize) -> &str {
    row.get(index).map_or("", String::as_str)
}

/// `computeColumnWidths(columns, rows, maxWidth)`.
pub fn compute_column_widths(
    columns: &[Column],
    rows: &[Vec<String>],
    max_width: Option<i64>,
) -> Vec<i64> {
    let content: Vec<i64> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| content_width(c, i, rows) + 2)
        .collect();
    let Some(max_width) = max_width else {
        return content;
    };
    let n = columns.len() as i64;
    let available = n.max(max_width - (n + 1));
    let fit_total: i64 = columns
        .iter()
        .zip(&content)
        .filter(|(c, _)| c.fit_content)
        .map(|(_, w)| w)
        .sum();
    let flexible: Vec<usize> = (0..columns.len())
        .filter(|i| !columns[*i].fit_content)
        .collect();
    let mut widths = content.clone();
    if !flexible.is_empty() {
        let budget = (flexible.len() as i64).max(available - fit_total);
        let flex_cols: Vec<&Column> = flexible.iter().map(|i| &columns[*i]).collect();
        let flex_content: Vec<i64> = flexible.iter().map(|i| content[*i]).collect();
        for (i, w) in flexible
            .iter()
            .zip(allocate_flexible(&flex_cols, &flex_content, budget))
        {
            widths[*i] = w;
        }
    }
    shrink_to_available(widths, columns, available)
}

fn take_overflow(widths: &mut [i64], overflow: &mut i64, floor: impl Fn(usize) -> Option<i64>) {
    for i in (0..widths.len()).rev() {
        if *overflow <= 0 {
            break;
        }
        let Some(floor) = floor(i) else { continue };
        let reducible = widths[i] - floor;
        if reducible <= 0 {
            continue;
        }
        let take = reducible.min(*overflow);
        widths[i] -= take;
        *overflow -= take;
    }
}

fn shrink_to_available(mut widths: Vec<i64>, columns: &[Column], available: i64) -> Vec<i64> {
    let allocated: i64 = widths.iter().sum();
    if allocated <= available {
        return widths;
    }
    let mut overflow = allocated - available;
    take_overflow(&mut widths, &mut overflow, |i| {
        (!columns[i].fit_content).then(|| columns[i].min_width.unwrap_or(1))
    });
    take_overflow(&mut widths, &mut overflow, |_| Some(1));
    widths
}

fn allocate_flexible(columns: &[&Column], content: &[i64], available: i64) -> Vec<i64> {
    if columns.iter().any(|c| c.width_share.is_some()) {
        let floors: Vec<i64> = columns.iter().map(|c| c.min_width.unwrap_or(0)).collect();
        let share_sum: f64 = columns.iter().map(|c| c.width_share.unwrap_or(0.0)).sum();
        let mut widths: Vec<i64> = columns
            .iter()
            .zip(&floors)
            .map(|(c, floor)| {
                let share = if share_sum > 0.0 {
                    c.width_share.unwrap_or(0.0) / share_sum
                } else {
                    1.0 / columns.len() as f64
                };
                (*floor).max((available as f64 * share).floor() as i64)
            })
            .collect();
        let mut allocated: i64 = widths.iter().sum();
        if allocated > available {
            let mut overflow = allocated - available;
            take_overflow(&mut widths, &mut overflow, |i| Some(floors[i]));
            allocated = widths.iter().sum();
        }
        if allocated < available {
            widths[0] += available - allocated;
        }
        return widths;
    }

    if content.iter().sum::<i64>() <= available {
        return content.to_vec();
    }
    let mins: Vec<i64> = columns
        .iter()
        .zip(content)
        .map(|(c, w)| (c.width + 2).min(*w))
        .collect();
    let min_total: i64 = mins.iter().sum();
    if min_total >= available {
        let mut remaining = available;
        let last = mins.len() - 1;
        return mins
            .iter()
            .enumerate()
            .map(|(i, w)| {
                if i == last {
                    return remaining;
                }
                let capped = (*w).min(remaining);
                remaining -= capped;
                capped
            })
            .collect();
    }
    let extra: Vec<i64> = content.iter().zip(&mins).map(|(w, m)| w - m).collect();
    let extra_total: i64 = extra.iter().sum();
    let budget = available - min_total;
    let mut widths: Vec<i64> = mins
        .iter()
        .zip(&extra)
        .map(|(min, e)| {
            if extra_total == 0 {
                *min
            } else {
                min + ((budget * e) as f64 / extra_total as f64).floor() as i64
            }
        })
        .collect();
    let allocated: i64 = widths.iter().sum();
    widths[0] += available - allocated;
    widths
}

/// `renderTable(options)`.
pub fn render_table(theme: &Theme, opts: &TableOptions) -> String {
    if opts.rows.is_empty()
        && let Some(empty) = opts.empty.filter(|e| !e.is_empty())
    {
        return empty.to_string();
    }
    let max_width = resolve_table_max_width(theme, opts.max_width);
    let widths = compute_column_widths(&opts.columns, &opts.rows, Some(max_width));
    let word_wrap = opts.word_wrap.unwrap_or(false);

    let mut grid: Vec<Vec<Cell>> = Vec::new();
    if !opts.columns.is_empty() {
        grid.push(
            opts.columns
                .iter()
                .map(|c| Cell {
                    content: theme.style(Token::Heading, c.header),
                    wrap_on_word_boundary: None,
                })
                .collect(),
        );
    }
    for row in &opts.rows {
        grid.push(
            opts.columns
                .iter()
                .enumerate()
                .map(|(i, col)| {
                    let transformed = displayed(col, cell_value(row, i));
                    let inner = (widths[i] - 2).max(0);
                    let clipped = if col.truncate || col.fit_content || !word_wrap {
                        truncate_table_cell(&transformed, inner)
                    } else {
                        transformed
                    };
                    Cell {
                        content: match col.style {
                            Some(style) => style(&clipped),
                            None => clipped,
                        },
                        wrap_on_word_boundary: (col.wrap_on_word_boundary == Some(false))
                            .then_some(false),
                    }
                })
                .collect(),
        );
    }
    let mut out = cli_table::render(
        theme.table_chars(),
        &widths,
        word_wrap,
        opts.wrap_on_word_boundary,
        &grid,
    );
    if let Some(summary) = opts.summary.filter(|s| !s.is_empty()) {
        out.push_str("\n\n");
        out.push_str(&theme.style(Token::Info, summary));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_by_visible_units() {
        assert_eq!(
            truncate_table_cell("\x1b[1mabcdef\x1b[22m", 5),
            "\x1b[1mab...\x1b[0m"
        );
        assert_eq!(truncate_table_cell("abcdef", 2), "ab");
        assert_eq!(crate::width::js_slice("a😀", 0, 2), "a\u{fffd}");
    }
}

//! `renderTable` (`src/ui/table.ts`) with `wordWrap: true` off a TTY: 100 columns, ASCII
//! borders, widths from `width`, `minWidth`, `widthShare` and `fitContent`, then
//! cli-table3 0.6.5's word wrap, row heights and drawing. Widths count bytes, so callers
//! hand back for text other than printable ASCII ([`printable`]), which cli-table3
//! measures with string-width.

/// `OFF_TTY_TABLE_WIDTH`.
const MAX_WIDTH: usize = 100;

/// A `Column`; `transform` is applied by the caller, `style` is plain without colors.
pub(super) struct Column {
    pub header: &'static str,
    pub width: usize,
    pub min_width: Option<usize>,
    pub width_share: Option<f64>,
    pub fit_content: bool,
    /// `wrapOnWordBoundary` (cli-table3's default is true).
    pub word_boundary: bool,
}

/// Printable ASCII, the text whose width this port measures like cli-table3.
pub(super) fn printable(s: &str) -> bool {
    s.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// `renderTable({ columns, rows, summary, wordWrap: true })` for cells already transformed.
/// `None` when a column is too narrow for cli-table3 to wrap (it loops forever).
pub(super) fn render_wrapped(
    columns: &[Column],
    rows: &[Vec<String>],
    summary: Option<&str>,
) -> Option<String> {
    let widths = column_widths(columns, rows);
    if widths.iter().any(|w| *w < 3) {
        return None;
    }
    let header: Vec<Vec<String>> = columns
        .iter()
        .zip(&widths)
        .map(|(c, w)| word_wrap(w - 2, c.header))
        .collect();
    let mut cells = vec![header];
    for row in rows {
        cells.push(
            columns
                .iter()
                .zip(&widths)
                .zip(row)
                .map(|((c, w), value)| {
                    // clipOverflow: fitContent columns are cut to the column first.
                    let clipped = if c.fit_content {
                        truncate_cell(value, w - 2)
                    } else {
                        value.clone()
                    };
                    if c.word_boundary {
                        word_wrap(w - 2, &clipped)
                    } else {
                        text_wrap(w - 2, &clipped)
                    }
                })
                .collect(),
        );
    }
    let rule = format!(
        "+{}+",
        widths
            .iter()
            .map(|w| "-".repeat(*w))
            .collect::<Vec<_>>()
            .join("+")
    );
    let mut out: Vec<String> = Vec::new();
    for row in &cells {
        out.push(rule.clone());
        let height = row.iter().map(Vec::len).max().unwrap_or(0).max(1);
        for n in 0..height {
            let mut line = String::new();
            for (lines, w) in row.iter().zip(&widths) {
                let inner = w - 2;
                let text = lines.get(n).map_or(String::new(), |l| truncate(l, inner));
                line.push_str(&format!("| {text:<inner$} "));
            }
            line.push('|');
            out.push(line);
        }
    }
    out.push(rule);
    if let Some(summary) = summary {
        out.push(String::new());
        out.push(summary.to_owned());
    }
    Some(out.join("\n"))
}

/// `computeColumnWidths` with the off-TTY `maxWidth`.
fn column_widths(columns: &[Column], rows: &[Vec<String>]) -> Vec<usize> {
    let content: Vec<usize> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            rows.iter()
                .map(|r| r[i].len())
                .chain([c.width, c.header.len()])
                .max()
                .unwrap_or(0)
                + 2
        })
        .collect();
    let n = columns.len();
    let available = n.max(MAX_WIDTH.saturating_sub(n + 1));
    let mut widths = content.clone();
    let flexible: Vec<usize> = (0..n).filter(|i| !columns[*i].fit_content).collect();
    let fit_total: usize = (0..n)
        .filter(|i| columns[*i].fit_content)
        .map(|i| content[i])
        .sum();
    if !flexible.is_empty() {
        let budget = flexible.len().max(available.saturating_sub(fit_total));
        let cols: Vec<&Column> = flexible.iter().map(|i| &columns[*i]).collect();
        let cont: Vec<usize> = flexible.iter().map(|i| content[*i]).collect();
        for (i, w) in flexible.iter().zip(allocate(&cols, &cont, budget)) {
            widths[*i] = w;
        }
    }
    shrink(&mut widths, columns, available);
    widths
}

/// `allocateFlexibleColumnWidths`.
fn allocate(columns: &[&Column], content: &[usize], available: usize) -> Vec<usize> {
    if columns.iter().any(|c| c.width_share.is_some()) {
        let floors: Vec<usize> = columns.iter().map(|c| c.min_width.unwrap_or(0)).collect();
        let share_sum = columns
            .iter()
            .fold(0.0, |sum, c| sum + c.width_share.unwrap_or(0.0));
        let mut widths: Vec<usize> = columns
            .iter()
            .zip(&floors)
            .map(|(c, floor)| {
                let share = if share_sum > 0.0 {
                    c.width_share.unwrap_or(0.0) / share_sum
                } else {
                    1.0 / columns.len() as f64
                };
                (*floor).max((available as f64 * share).floor() as usize)
            })
            .collect();
        let mut allocated: usize = widths.iter().sum();
        if allocated > available {
            let mut overflow = allocated - available;
            for i in (0..widths.len()).rev() {
                let take = widths[i].saturating_sub(floors[i]).min(overflow);
                widths[i] -= take;
                overflow -= take;
            }
            allocated = widths.iter().sum();
        }
        if allocated < available {
            widths[0] += available - allocated;
        }
        return widths;
    }
    if content.iter().sum::<usize>() <= available {
        return content.to_vec();
    }
    let mins: Vec<usize> = columns
        .iter()
        .zip(content)
        .map(|(c, w)| (c.width + 2).min(*w))
        .collect();
    let min_total: usize = mins.iter().sum();
    if min_total >= available {
        let mut remaining = available;
        let last = mins.len() - 1;
        return mins
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let take = if i == last {
                    remaining
                } else {
                    (*w).min(remaining)
                };
                remaining -= take;
                take
            })
            .collect();
    }
    let extra: Vec<usize> = content.iter().zip(&mins).map(|(c, m)| c - m).collect();
    let extra_total: usize = extra.iter().sum();
    let budget = available - min_total;
    let mut widths: Vec<usize> = mins
        .iter()
        .zip(&extra)
        .map(|(m, e)| m + (budget * e).checked_div(extra_total).unwrap_or(0))
        .collect();
    widths[0] += available - widths.iter().sum::<usize>();
    widths
}

/// `shrinkToAvailable`.
fn shrink(widths: &mut [usize], columns: &[Column], available: usize) {
    let mut overflow = widths.iter().sum::<usize>().saturating_sub(available);
    for i in (0..widths.len()).rev() {
        if columns[i].fit_content {
            continue;
        }
        let floor = columns[i].min_width.unwrap_or(1);
        let take = widths[i].saturating_sub(floor).min(overflow);
        widths[i] -= take;
        overflow -= take;
    }
    for w in widths.iter_mut().rev() {
        let take = w.saturating_sub(1).min(overflow);
        *w -= take;
        overflow -= take;
    }
}

/// `truncateTableCell`.
fn truncate_cell(value: &str, width: usize) -> String {
    if value.len() <= width {
        return value.to_owned();
    }
    if width <= 3 {
        return value[..width].to_owned();
    }
    format!("{}...", &value[..width - 3])
}

/// cli-table3's `truncate` with `"..."` at draw time.
fn truncate(line: &str, len: usize) -> String {
    if line.len() <= len {
        return line.to_owned();
    }
    format!("{}...", &line[..len.saturating_sub(3)])
}

/// `input.split(/(\s+)/g)` on printable ASCII: words at even indexes, spaces between.
fn split_spaces(input: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            let run = i;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            parts.push(&input[start..run]);
            parts.push(&input[run..i]);
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&input[start..]);
    parts
}

/// cli-table3's `wordWrap` (`wrapOnWordBoundary`).
fn word_wrap(max: usize, input: &str) -> Vec<String> {
    let split = split_spaces(input);
    let mut lines = Vec::new();
    let mut line: Vec<&str> = Vec::new();
    let mut line_len = 0;
    let mut whitespace: Option<&str> = None;
    for i in (0..split.len()).step_by(2) {
        let word = split[i];
        let mut new_len = line_len + word.len();
        if let Some(ws) = whitespace.filter(|ws| line_len > 0 && !ws.is_empty()) {
            new_len += ws.len();
        }
        if new_len > max {
            if line_len != 0 {
                lines.push(line.concat());
            }
            line = vec![word];
            line_len = word.len();
        } else {
            line.push(whitespace.unwrap_or(""));
            line.push(word);
            line_len = new_len;
        }
        whitespace = split.get(i + 1).copied();
    }
    if line_len > 0 {
        lines.push(line.concat());
    }
    lines
}

/// cli-table3's `textWrap` (`wrapOnWordBoundary: false`).
fn text_wrap(max: usize, input: &str) -> Vec<String> {
    let split = split_spaces(input);
    let mut lines = Vec::new();
    let mut line = String::new();
    for i in (0..split.len()).step_by(2) {
        if !line.is_empty() && i > 0 {
            line.push_str(split[i - 1]);
        }
        line.push_str(split[i]);
        while line.len() > max {
            lines.push(line[..max].to_owned());
            line = line[max..].to_owned();
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_like_cli_table3() {
        // textWrap drops the spaces before the first word.
        assert_eq!(text_wrap(10, "  name"), ["name"]);
        assert_eq!(text_wrap(4, "abcdefghij"), ["abcd", "efgh", "ij"]);
        assert_eq!(text_wrap(5, "ab cd ef"), ["ab cd", " ef"]);
        assert!(text_wrap(5, "").is_empty());
        assert_eq!(word_wrap(5, "ab cd ef"), ["ab cd", "ef"]);
        assert_eq!(word_wrap(3, "abcdef x"), ["abcdef", "x"]);
        assert_eq!(word_wrap(10, "  lead"), ["  lead"]);
        assert!(word_wrap(5, "").is_empty());
    }
}

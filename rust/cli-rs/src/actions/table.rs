//! `ui.table.print` and `console.log(renderTable(...))` (`src/ui/table.ts`) off a TTY on
//! `ui_rs::render_table`, styled with the run's theme. Callers hand back on a TTY (the table
//! takes the terminal's width and box borders there) and, where the original's width is not
//! measured like cli-table3 here, for text other than printable ASCII ([`printable`]).

use ui_rs::{Column, TableOptions};

/// Printable ASCII.
pub(super) fn printable(s: &str) -> bool {
    s.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// `renderTable` with plain `(header, width)` columns, then `console.log`.
pub(super) fn render_table<const N: usize>(
    columns: [(&str, usize); N],
    rows: &[[String; N]],
    summary: Option<&str>,
    empty: &str,
) -> String {
    render_styled(columns.map(|(h, w)| (h, w, None)), rows, summary, empty)
}

/// A column's `style` (`(value) => string`).
pub(super) type Style<'a> = Option<&'a dyn Fn(&str) -> String>;

/// [`render_table`] with a `style` per column.
pub(super) fn render_styled<const N: usize>(
    columns: [(&str, usize, Style); N],
    rows: &[[String; N]],
    summary: Option<&str>,
    empty: &str,
) -> String {
    let columns = columns
        .into_iter()
        .map(|(header, width, style)| Column {
            header,
            width: width as i64,
            style,
            ..Default::default()
        })
        .collect();
    let rows = rows.iter().map(|r| r.to_vec()).collect();
    print(&TableOptions {
        columns,
        rows,
        summary,
        empty: Some(empty),
        ..Default::default()
    })
}

/// `console.log(renderTable(opts))` with the run's theme.
pub(super) fn print(opts: &TableOptions) -> String {
    format!("{}\n", ui_rs::render_table(&super::theme(), opts))
}

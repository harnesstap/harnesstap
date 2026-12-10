//! The shared core of `src/ui`: `theme.ts` with chalk 5's color level and escape codes,
//! `table.ts` on a port of the cli-table3 0.6.5 subset it uses, and the pure renderers of
//! `section.ts`, `status.ts`, `kv.ts`, `panel.ts`, `diff.ts` and `format.ts`. What the
//! original reads from the process (env, argv, stdout's TTY and size) is a [`Theme`] field.

pub mod cli_table;
pub mod color;
mod render;
pub mod table;
pub mod theme;
pub mod width;

pub use render::*;
pub use table::{Column, TableOptions, compute_column_widths, render_table, truncate_table_cell};
pub use theme::{TableChars, Theme, Token, icons};

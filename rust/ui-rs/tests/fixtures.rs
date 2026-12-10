//! Replays what `make-fixtures.mjs` recorded from `src/ui`, chalk and cli-table3.

use serde_json::Value;
use ui_rs::table::resolve_table_max_width;
use ui_rs::width::{string_width, strlen};
use ui_rs::*;

fn load(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn strs(v: &Value) -> Vec<&str> {
    v.as_array().unwrap().iter().map(s).collect()
}

fn theme_of(state: &Value) -> Theme {
    Theme {
        level: state["level"].as_u64().unwrap() as u8,
        no_color: state["noColor"].as_str().is_some_and(|v| !v.is_empty()),
        stdout_tty: state["tty"] == Value::Bool(true),
        columns: state["columns"].as_u64().map(|c| c as u32),
        rows: state["rows"].as_u64().map(|r| r as u32),
    }
}

fn check(failures: &mut Vec<String>, what: impl std::fmt::Display, got: &str, want: &str) {
    if got != want {
        failures.push(format!("{what}\n    got  {got:?}\n    want {want:?}"));
    }
}

fn finish(failures: Vec<String>, total: usize, min: usize) {
    assert!(
        failures.is_empty(),
        "{} of {total} differ\n{}",
        failures.len(),
        failures
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(total >= min, "{total} cases");
}

#[test]
fn theme_tokens_match_chalk() {
    let f = load("theme.json");
    let strings = strs(&f["strings"]);
    let types = strs(&f["resourceTypes"]);
    let (mut failures, mut total) = (Vec::new(), 0);
    for case in f["cases"].as_array().unwrap() {
        let theme =
            theme_of(&serde_json::json!({ "level": case["level"], "noColor": case["noColor"] }));
        for token in Token::ALL {
            for (i, want) in strs(&case["tokens"][token.name()]).iter().enumerate() {
                total += 1;
                check(
                    &mut failures,
                    format_args!("{theme:?} {} {:?}", token.name(), strings[i]),
                    &theme.style(token, strings[i]),
                    want,
                );
            }
        }
        for (t, want) in types.iter().zip(strs(&case["tokens"]["resourceType"])) {
            total += 1;
            check(
                &mut failures,
                format_args!("{theme:?} resourceType {t:?}"),
                &theme.style_resource_type(t),
                want,
            );
        }
    }
    // `recolor`: the level 3 output, brought to each other level, gives that level's output.
    let cases = f["cases"].as_array().unwrap();
    let truecolor = cases
        .iter()
        .find(|c| c["level"] == 3 && c["noColor"].is_null())
        .unwrap();
    for case in cases {
        let theme =
            theme_of(&serde_json::json!({ "level": case["level"], "noColor": case["noColor"] }));
        for token in Token::ALL.iter().filter(|t| **t != Token::Badge) {
            let from = strs(&truecolor["tokens"][token.name()]);
            for (i, want) in strs(&case["tokens"][token.name()]).iter().enumerate() {
                if !strings[i].contains('\x1b') {
                    total += 1;
                    check(
                        &mut failures,
                        format_args!("recolor {theme:?} {}", token.name()),
                        &theme.recolor(from[i]),
                        want,
                    );
                }
            }
        }
    }
    let token = |name: &str| *Token::ALL.iter().find(|t| t.name() == name).unwrap();
    for case in f["nested"].as_array().unwrap() {
        let theme = theme_of(&case["state"]);
        let pre = theme.style(token(s(&case["b"])), s(&case["s"]));
        total += 1;
        check(
            &mut failures,
            format_args!("nested {case}"),
            &pre,
            s(&case["pre"]),
        );
        let input = format!("{}{pre}{}", s(&case["p"]), s(&case["q"]));
        total += 1;
        check(
            &mut failures,
            format_args!("nested {case}"),
            &theme.style(token(s(&case["a"])), &input),
            s(&case["out"]),
        );
    }
    finish(failures, total, 30_000);
}

#[test]
fn color_level_matches_supports_color() {
    let cases = load("color.json");
    let mut failures = Vec::new();
    let cases = cases.as_array().unwrap();
    for case in cases {
        let env = case["env"].as_object().unwrap();
        let var = |k: &str| env.get(k).map(|v| s(v).to_string());
        let args: Vec<String> = strs(&case["args"]).iter().map(|a| a.to_string()).collect();
        let got = ui_rs::color::supports_color(
            &var,
            &args,
            case["tty"] == Value::Bool(true),
            case["windows"].as_str(),
        );
        let want = case["level"].as_i64().unwrap();
        check(&mut failures, case, &got.to_string(), &want.to_string());
        let depth = ui_rs::color::node_color_depth(&var, case["windows"].as_str());
        check(
            &mut failures,
            format_args!("depth {case}"),
            &depth.to_string(),
            &case["depth"].to_string(),
        );
        let theme = Theme::detect(
            &var,
            &args,
            case["tty"] == Value::Bool(true),
            case["windows"].as_str(),
        );
        check(
            &mut failures,
            case,
            &theme.level.to_string(),
            &want.clamp(0, 3).to_string(),
        );
    }
    finish(failures, cases.len(), 3000);
}

#[test]
fn widths_and_table_helpers_match_cli_table3() {
    let f = load("width.json");
    let mut failures = Vec::new();
    let mut total = 0;
    for c in f["width"].as_array().unwrap() {
        total += 1;
        let got = format!("{} {}", string_width(s(&c["s"])), strlen(s(&c["s"])));
        check(
            &mut failures,
            format_args!("width {:?}", c["s"]),
            &got,
            &format!("{} {}", c["w"], c["strlen"]),
        );
    }
    for c in f["wrap"].as_array().unwrap() {
        total += 1;
        let got = ui_rs::cli_table::multi_line_word_wrap(
            c["max"].as_i64().unwrap(),
            s(&c["s"]),
            c["wob"] == Value::Bool(true),
        );
        check(
            &mut failures,
            format_args!("wrap {c}"),
            &format!("{got:?}"),
            &format!("{:?}", strs(&c["lines"])),
        );
    }
    for c in f["trunc"].as_array().unwrap() {
        total += 1;
        let got = ui_rs::cli_table::truncate(s(&c["s"]), c["n"].as_i64().unwrap());
        check(
            &mut failures,
            format_args!("truncate {c}"),
            &got,
            s(&c["out"]),
        );
    }
    for c in f["colorize"].as_array().unwrap() {
        total += 1;
        let lines: Vec<String> = strs(&c["lines"]).iter().map(|l| l.to_string()).collect();
        let got = ui_rs::cli_table::colorize_lines(&lines);
        check(
            &mut failures,
            format_args!("colorize {c}"),
            &format!("{got:?}"),
            &format!("{:?}", strs(&c["out"])),
        );
    }
    finish(failures, total, 10_000);
}

fn shorten(v: &str) -> String {
    shorten_id(v)
}

#[test]
fn tables_match_render_table() {
    let f = load("table.json");
    let mut failures = Vec::new();
    let tables = f["tables"].as_array().unwrap();
    for t in tables {
        let theme = theme_of(&t["state"]);
        let accent = |v: &str| theme.style(Token::Accent, v);
        let twice = |v: &str| format!("{v}\n{v}");
        let resource = |v: &str| theme.style_resource_type(v);
        let muted = |v: &str| theme.style(Token::Muted, v);
        let caret = |v: &str| {
            if v.starts_with('>') {
                theme.style(Token::Accent, v)
            } else {
                v.to_string()
            }
        };
        let badge = |v: &str| theme.style(Token::Badge, v);
        let columns: Vec<Column> = t["columns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| Column {
                header: s(&c["header"]),
                width: c["width"].as_i64().unwrap(),
                min_width: c["minWidth"].as_i64(),
                width_share: c["widthShare"].as_f64(),
                fit_content: c["fitContent"] == Value::Bool(true),
                truncate: c["truncate"] == Value::Bool(true),
                wrap_on_word_boundary: c["wrapOnWordBoundary"].as_bool(),
                transform: match s(&c["transformName"]) {
                    "shortenId" => Some(&shorten as &dyn Fn(&str) -> String),
                    "accent" => Some(&accent),
                    "twice" => Some(&twice),
                    _ => None,
                },
                style: match s(&c["styleName"]) {
                    "resourceType" => Some(&resource as &dyn Fn(&str) -> String),
                    "muted" => Some(&muted),
                    "caret" => Some(&caret),
                    "badge" => Some(&badge),
                    _ => None,
                },
            })
            .collect();
        let rows: Vec<Vec<String>> = t["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| strs(r).iter().map(|v| v.to_string()).collect())
            .collect();
        let widths = compute_column_widths(
            &columns,
            &rows,
            Some(resolve_table_max_width(&theme, t["maxWidth"].as_i64())),
        );
        check(
            &mut failures,
            format_args!("widths {t}"),
            &format!("{widths:?}"),
            &t["widths"].to_string().replace(',', ", "),
        );
        let opts = TableOptions {
            columns,
            rows,
            summary: t["summary"].as_str(),
            empty: t["empty"].as_str(),
            max_width: t["maxWidth"].as_i64(),
            word_wrap: t["wordWrap"].as_bool(),
            wrap_on_word_boundary: t["wrapOnWordBoundary"].as_bool(),
        };
        check(
            &mut failures,
            format_args!("table {t}"),
            &render_table(&theme, &opts),
            s(&t["out"]),
        );
    }
    let cells = f["truncCells"].as_array().unwrap();
    for c in cells {
        check(
            &mut failures,
            format_args!("truncateTableCell {c}"),
            &truncate_table_cell(s(&c["s"]), c["w"].as_i64().unwrap()),
            s(&c["out"]),
        );
    }
    finish(failures, tables.len() + cells.len(), 5000);
}

#[test]
fn status_and_sections_match() {
    let cases = load("status.json");
    let mut failures = Vec::new();
    let cases = cases.as_array().unwrap();
    for c in cases {
        let theme = theme_of(&c["state"]);
        let m = s(&c["m"]);
        let hint = c["hint"].as_str();
        let hints: Option<Vec<&str>> = c["hints"].as_array().map(|_| strs(&c["hints"]));
        let mut check = |what: &str, got: String, key: &str| {
            let want = c[key]
                .as_str()
                .map_or_else(|| c[key].to_string(), str::to_string);
            check(&mut failures, format_args!("{what} {c}"), &got, &want)
        };
        check("success", render_success(&theme, m, hint), "success");
        check("warn", render_warn(&theme, m, hint), "warn");
        check(
            "danger",
            render_danger(&theme, m, hint, hints.as_deref()),
            "danger",
        );
        check("header", render_header(&theme, m), "header");
        check("subheader", render_subheader(&theme, m), "subheader");
        check("rule", render_rule(&theme), "rule");
        let kv = &c["kv"];
        check(
            "kv",
            render_kv(
                &theme,
                s(&kv[0]),
                s(&kv[1]),
                kv[2].as_u64().map_or(20, |v| v as usize),
                kv[3].as_u64().map_or(2, |v| v as usize),
            ),
            "kvOut",
        );
        let title = strs(&c["title"]);
        let prows: Vec<(&str, &str)> = c["prows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (s(&r[0]), s(&r[1])))
            .collect();
        check("panel", render_panel(&theme, &title, &prows), "panel");
        let drows: Vec<DiffRow> = c["drows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| DiffRow {
                key: s(&r["key"]),
                before: s(&r["before"]),
                after: s(&r["after"]),
            })
            .collect();
        check(
            "diff",
            render_diff_table(&theme, &drows, c["dtitle"].as_str()),
            "diff",
        );
        let changes: Vec<ChangeEntry> = c["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| ChangeEntry {
                kind: match s(&r["kind"]) {
                    "added" => ChangeKind::Added,
                    "removed" => ChangeKind::Removed,
                    _ => ChangeKind::Modified,
                },
                scope: s(&r["scope"]),
                key: s(&r["key"]),
                detail: s(&r["detail"]),
            })
            .collect();
        check(
            "changes",
            render_change_list(&theme, &changes),
            "changeList",
        );
        check(
            "truncate",
            truncate(m, c["tw"].as_i64().unwrap()),
            "truncate",
        );
        check("shortenId", shorten_id(m), "shortenId");
        let chars = theme.table_chars();
        let top = c["chars"]["top"].as_str().unwrap_or("─");
        check(
            "chars",
            format!(
                "{} {} {}",
                chars.top == top,
                theme.terminal_columns(),
                theme.terminal_rows()
            ),
            "dims",
        );
        let max = resolve_table_max_width(&theme, None);
        check("maxWidth", max.to_string(), "maxWidth");
    }
    finish(failures, cases.len(), 1200);
}

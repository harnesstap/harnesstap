//! `resource directories list|add|remove|rescan` (`src/cli/commands/resource-directories.ts`).

use serde_json::{Value, json};
use ui_rs::render_success;

use super::mcp::undriven;
use super::plugin::{count, first_arg};
use super::sidecar::{Reply, call as request};
use super::table::render_table;
use super::{Ctx, Format, Printed, fail, output_format, print_json, theme, uncolored};
use crate::commander::ActionCall;

const ROUTE: &str = "/v1/library/resource-directories";

/// Runs the command on its route and prints the answer with `human`.
fn run(
    call: &ActionCall,
    ctx: &Ctx,
    (method, target, body): (&str, &str, Option<Value>),
    json: impl FnOnce(&Value) -> Value,
    human: impl FnOnce(&Value) -> Printed,
) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let as_json = matches!(format, Format::Json);
    if !ctx.answers(!as_json && uncolored()) {
        return None;
    }
    Some(match request(ctx, method, target, body.as_ref())? {
        Reply::Refused { message, .. } => fail(&undriven(&message), &[]),
        Reply::Ok(answer) if as_json => print_json(&json(&answer)),
        Reply::Ok(answer) => human(&answer),
    })
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn imported(answer: &Value) -> String {
    let n = answer["imported_count"].as_u64().unwrap_or_default();
    format!("{} imported", count(n as usize, "resource"))
}

fn directories(n: usize) -> String {
    format!("{n} director{}", if n == 1 { "y" } else { "ies" })
}

pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let human = |answer: &Value| {
        let entries = answer["directories"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let len = |v: &Value| v.as_array().map_or(0, Vec::len).to_string();
        let rows: Vec<[String; 5]> = entries
            .iter()
            .map(|entry| {
                let shown = entry["display_path"].as_str();
                let platforms: Vec<&str> = entry["platform_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                [
                    undriven(shown.unwrap_or_else(|| text(entry, "path"))),
                    entry["resource_count"].to_string(),
                    len(&entry["folders"]),
                    match text(entry, "kind") {
                        "home_default" => "home".to_owned(),
                        kind => kind.to_owned(),
                    },
                    match platforms.is_empty() {
                        true => ": ".to_owned(),
                        false => platforms.join(", "),
                    },
                ]
            })
            .collect();
        let summary = format!(
            "{} tracked director{}",
            rows.len(),
            if rows.len() == 1 { "y" } else { "ies" }
        );
        let mut out = Printed::styled();
        out.stdout.push_str(&render_table(
            [
                ("PATH", 40),
                ("RESOURCES", 11),
                ("FOLDERS", 9),
                ("KIND", 8),
                ("PLATFORMS", 24),
            ],
            &rows,
            Some(&summary),
            "",
        ));
        out
    };
    let json = |answer: &Value| answer["directories"].clone();
    run(call, ctx, ("GET", ROUTE, None), json, human)
}

pub(super) fn add(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let path = ctx.resolve(first_arg(call)?)?;
    let human = |answer: &Value| {
        let mut out = Printed::styled();
        let tracked = undriven(text(&answer["directory"], "path"));
        out.log(&render_success(
            &theme(),
            &format!("Tracking {tracked} · {}", imported(answer)),
            Some("Rescan later with ht resource directories rescan."),
        ));
        out
    };
    let body = Some(json!({ "path": path }));
    run(call, ctx, ("POST", ROUTE, body), Value::clone, human)
}

pub(super) fn remove(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let path = ctx.resolve(first_arg(call)?)?;
    let human = |_: &Value| {
        let mut out = Printed::styled();
        out.log(&render_success(
            &theme(),
            &format!("Stopped tracking {}", undriven(&path)),
            Some("Library resources from this path were not deleted."),
        ));
        out
    };
    let json = |_: &Value| json!({ "removed": true, "path": path });
    let body = Some(json!({ "path": path }));
    run(call, ctx, ("DELETE", ROUTE, body), json, human)
}

pub(super) fn rescan(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let human = |answer: &Value| {
        let mut out = Printed::styled();
        for row in answer["rescanned"].as_array().into_iter().flatten() {
            if row["skipped"] == true {
                let reason = row["error"].as_str().unwrap_or("skipped");
                out.warn(&undriven(&format!("{}: {reason}", text(row, "path"))));
            }
        }
        let n = answer["directories"].as_array().map_or(0, Vec::len);
        out.success(&format!(
            "Rescanned {} · {}",
            directories(n),
            imported(answer)
        ));
        out
    };
    let target = format!("{ROUTE}/rescan");
    let body = Some(json!({}));
    run(call, ctx, ("POST", &target, body), Value::clone, human)
}

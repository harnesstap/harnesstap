//! `notifications`, `notifications list`, `read` and `prune`
//! (`src/cli/handlers/notifications.ts` over `src/services/notifications.ts`).
//! A time [`local_time`] does not know is shown as it is stored, and a payload that cannot be read
//! counts as empty.

use std::path::Path;

use db_rs::connection::Db;
use emit_rs::js::string_to_number;
use js_json_rs::JsonValue;
use models_rs::{Clock, SystemClock, iso_from_millis};
use serde_json::{Map, Value, json};

use super::harness::open;
use super::mcp::visible;
use super::{Ctx, Format, Noted, Printed, output_format, print_json, thrown, uncolored};
use crate::commander::ActionCall;

/// The table's columns, in the order `SELECT *` gives them.
const COLUMNS: [&str; 8] = [
    "id",
    "kind",
    "title",
    "body",
    "plugin_name",
    "payload",
    "created_at",
    "read_at",
];

/// The call with the group's options over the subcommand's (`merged`).
fn merged(call: &ActionCall) -> ActionCall {
    ActionCall {
        opts: vec![call.opts_with_globals()],
        ..call.clone()
    }
}

fn is_set(call: &ActionCall, key: &str) -> bool {
    call.opts().get(key) == Some(&Value::Bool(true))
}

/// `formatCount`.
fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// `decode`'s payload: an object, or `{}` for anything else.
fn payload(text: &str) -> Value {
    match js_json_rs::parse_bounded(text) {
        Some(Ok(object @ JsonValue::Object(_))) => object.to_value(),
        _ => None,
    }
    .unwrap_or_else(|| json!({}))
}

/// The rows of `SELECT * FROM notifications <clause>`, decoded.
fn rows(db: &Db, clause: &str, param: &str) -> Result<Vec<Map<String, Value>>, Printed> {
    let sql = format!("SELECT * FROM notifications {clause}");
    let mut statement = db.conn.prepare(&sql).map_err(|e| failed(&e))?;
    let rows = statement
        .query_map([param], |row| {
            COLUMNS
                .iter()
                .map(|column| {
                    let cell: Option<String> = row.get(*column)?;
                    let value = match *column {
                        "payload" => payload(cell.as_deref().unwrap_or_default()),
                        _ => json!(cell),
                    };
                    Ok(((*column).to_owned(), value))
                })
                .collect()
        })
        .map_err(|e| failed(&e))?;
    rows.collect::<Result<_, _>>().map_err(|e| failed(&e))
}

fn failed(error: &dyn std::fmt::Display) -> Printed {
    thrown(&format!("The notifications could not be used: {error}"))
}

/// `unreadNotificationCount`: 0 on any error.
fn unread_count(db: &Db) -> usize {
    let sql = "SELECT COUNT(*) FROM notifications WHERE read_at IS NULL";
    db.conn.query_row(sql, [], |row| row.get(0)).unwrap_or(0)
}

/// `localTime` of a `toISOString()` time, through SQLite's `localtime` (the C library's). `None`
/// is any other text, and what the C library may read otherwise than V8 (a `TZ` that is
/// not a zone file here, a year SQLite maps to another).
fn local_time(db: &Db, ctx: &Ctx, iso: &str) -> Option<String> {
    let utc = match ctx.host.var("TZ") {
        None => false,
        Some(tz) if tz == "UTC" => true,
        Some(tz) => {
            let zone = !tz.is_empty()
                && tz.starts_with(|c: char| c.is_ascii_alphabetic())
                && !tz.contains("..")
                && Path::new("/usr/share/zoneinfo").join(&tz).is_file();
            if !zone {
                return None;
            }
            false
        }
    };
    let year: u32 = iso.get(..4)?.parse().noted()?;
    if !utc && !(1971..2037).contains(&year) {
        return None;
    }
    let sql = format!(
        "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', ?1), strftime('%Y-%m-%d %H:%M', ?1{})",
        if utc { "" } else { ", 'localtime'" }
    );
    let (back, shown): (String, String) = db
        .conn
        .query_row(&sql, [iso], |row| Ok((row.get(0)?, row.get(1)?)))
        .noted()?;
    (back == iso).then_some(shown)
}

/// `notifications` and `notifications list`.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let call = &merged(call);
    let db = open(ctx.host)?;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let limit = match call.opts().get("limit") {
        None => 50.0,
        Some(limit) => string_to_number(limit.as_str()?),
    };
    // `!Number.isInteger(limit) || limit < 1`; `fract` is NaN for NaN and the infinities.
    if limit.fract() != 0.0 || limit < 1.0 {
        return Some(thrown("--limit must be a positive number."));
    }
    let all = is_set(call, "all");
    let clause = format!(
        "WHERE ?1 = 'all' OR read_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT {}",
        limit.min(500.0)
    );
    let items = match rows(&db, &clause, if all { "all" } else { "unread" }) {
        Ok(items) => items,
        Err(failed) => return Some(failed),
    };
    let unread = unread_count(&db);
    if matches!(format, Format::Json) {
        return Some(print_json(
            &json!({ "items": items, "unread_count": unread }),
        ));
    }
    let mut out = Printed::styled();
    if items.is_empty() {
        out.info(match all {
            true => "No notifications.",
            false => "No unread notifications.",
        });
        return Some(out);
    }
    for row in &items {
        let text = |key: &str| row[key].as_str();
        // `row.read_at ? " " : "*"`.
        let marker = match text("read_at") {
            None | Some("") => "*",
            Some(_) => " ",
        };
        let shown = |key: &str| text(key).unwrap_or_default();
        let stored = shown("created_at");
        let at = local_time(&db, ctx, stored).unwrap_or_else(|| visible(stored));
        out.log(&format!(
            "{marker} {}  {at}  {}",
            shown("id"),
            shown("title")
        ));
        if let Some(body) = text("body").filter(|b| !b.is_empty()) {
            out.log(&format!("  {body}"));
        }
    }
    out.log("");
    out.info(&format!(
        "{}. Mark as read with ht notifications read <id> or --all.",
        count(unread, "unread notification")
    ));
    Some(out)
}

/// `notifications read [id]`.
pub(super) fn read(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let call = &merged(call);
    let db = open(ctx.host)?;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    let id = call.args.first().and_then(Value::as_str);
    let id = id.filter(|id| !id.is_empty());
    let answers = || ctx.answers(!json && uncolored());
    let mut out = Printed::styled();
    let id = match (is_set(call, "all"), id) {
        (true, Some(_)) => {
            return Some(thrown("Pass a notification id or --all, not both."));
        }
        (false, None) => {
            return Some(thrown(
                "Pass a notification id, or --all to mark every one as read.",
            ));
        }
        (false, Some(id)) => id,
        (true, None) => {
            if !answers() {
                return None;
            }
            let sql = "UPDATE notifications SET read_at = ? WHERE read_at IS NULL";
            let marked = match db.run(sql, [SystemClock.now_iso()]) {
                Ok(marked) => marked,
                Err(e) => return Some(failed(&e)),
            };
            if json {
                return Some(print_json(&json!({ "marked": marked, "unread_count": 0 })));
            }
            out.success(&format!(
                "Marked {} as read.",
                count(marked, "notification")
            ));
            return Some(out);
        }
    };
    let mut found = match rows(&db, "WHERE id = ?1", id) {
        Ok(found) => found,
        Err(failed) => return Some(failed),
    };
    let Some(mut item) = found.pop() else {
        return Some(thrown(&format!("No notification {id}.")));
    };
    if !answers() {
        return None;
    }
    if item["read_at"].is_null() {
        let now = SystemClock.now_iso();
        let sql = "UPDATE notifications SET read_at = ? WHERE id = ? AND read_at IS NULL";
        if let Err(e) = db.run(sql, (&now, id)) {
            return Some(failed(&e));
        }
        item.insert("read_at".into(), now.into());
    }
    if json {
        return Some(print_json(
            &json!({ "item": item, "unread_count": unread_count(&db) }),
        ));
    }
    out.success(&format!("Marked {id} as read."));
    Some(out)
}

/// `parseAge`: `^(\d+)\s*([hdw])$` in milliseconds, above 0.
fn parse_age(value: &str) -> Option<f64> {
    let value = emit_rs::js::trim(value);
    let unit = value.chars().last()?;
    let hours = match unit.to_ascii_lowercase() {
        'h' => 1.0,
        'd' => 24.0,
        'w' => 7.0 * 24.0,
        _ => return None,
    };
    let amount = emit_rs::js::trim(&value[..value.len() - 1]);
    if amount.is_empty() || !amount.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let amount: f64 = amount.parse().noted()?;
    (amount.is_finite() && amount > 0.0).then_some(amount * hours * 3_600_000.0)
}

/// `canPromptInteractively` (`src/cli/handlers/plugin-auto-update.ts`).
fn can_prompt(ctx: &Ctx) -> bool {
    let host = ctx.host;
    host.stdin_is_tty()
        && host.stdout_is_tty()
        && !ctx.args.iter().any(|a| a == "--no-interactive")
        && host.var("HARNESSTAP_NO_INTERACTIVE").as_deref() != Some("1")
}

/// `notifications prune --older-than <age>`.
pub(super) fn prune(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    const PRUNABLE: &str = "read_at IS NOT NULL AND created_at < ?1";
    let call = &merged(call);
    let db = open(ctx.host)?;
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    let json = matches!(format, Format::Json);
    let Some(older_than) = super::opt_str(call, "olderThan").filter(|s| !s.is_empty()) else {
        return Some(thrown("Pass --older-than, for example --older-than 90d."));
    };
    let Some(age) = parse_age(older_than) else {
        return Some(thrown(&format!(
            "--older-than takes hours, days or weeks, such as 12h, 90d or 2w; got {older_than}."
        )));
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .noted()?
        .as_millis() as f64;
    // What `Date` holds; past it `toISOString` throws.
    if now - age < -8.64e15 {
        return Some(thrown("Invalid time value"));
    }
    // Before year 0 `toISOString` starts with "-", which sorts before every written time.
    let cutoff = match now - age < -62_167_219_200_000.0 {
        true => "-".to_owned(),
        false => iso_from_millis((now - age) as i64),
    };
    let sql = format!("SELECT COUNT(*) FROM notifications WHERE {PRUNABLE}");
    let candidates: usize = match db.conn.query_row(&sql, [&cutoff], |row| row.get(0)) {
        Ok(candidates) => candidates,
        Err(e) => return Some(failed(&e)),
    };
    let mut out = Printed::styled();
    if candidates == 0 {
        if json {
            return Some(print_json(&json!({ "deleted": 0 })));
        }
        out.info(&format!("No read notifications older than {older_than}."));
        return Some(out);
    }
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    if !is_set(call, "yes") {
        let what = format!(
            "{} older than {older_than}",
            count(candidates, "read notification")
        );
        if !can_prompt(ctx) {
            return Some(thrown(&format!(
                "This deletes {what}. Pass --yes to confirm."
            )));
        }
        let typed = ctx.host.ask(&format!("Delete {what}? [y/N] "));
        if !typed.is_some_and(|t| matches!(t.to_lowercase().as_str(), "y" | "yes")) {
            out.info("Nothing deleted.");
            return Some(out);
        }
    }
    let sql = format!("DELETE FROM notifications WHERE {PRUNABLE}");
    let deleted = match db.run(&sql, [&cutoff]) {
        Ok(deleted) => deleted,
        Err(e) => return Some(failed(&e)),
    };
    if json {
        return Some(print_json(&json!({ "deleted": deleted })));
    }
    out.success(&format!(
        "Deleted {} older than {older_than}.",
        count(deleted, "read notification")
    ));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::parse_age;

    #[test]
    fn ages() {
        let hour = 3_600_000.0;
        assert_eq!(parse_age("12h"), Some(12.0 * hour));
        assert_eq!(parse_age(" 90 D "), Some(90.0 * 24.0 * hour));
        assert_eq!(parse_age("2w"), Some(14.0 * 24.0 * hour));
        for bad in ["", "d", "0d", "-1d", "1.5d", "1m", "1 2d", "9\u{e9}"] {
            assert_eq!(parse_age(bad), None, "{bad}");
        }
    }
}

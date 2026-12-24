//! `/v1/notifications` (`src/agent/parity-handlers/notifications.ts`, with `listNotifications`,
//! `markNotificationRead`, `markAllNotificationsRead` and `unreadNotificationCount` of
//! `src/services/notifications.ts`): the list, the two mark-as-read routes, and the 404 and 405
//! of every other path and method under it.
//!
//! An id that does not decode is unknown (404), and a library that cannot be read or written a
//! 500. Columns are read leniently, so one odd row never hides the others.

use db_rs::connection::Db;
use js_json_rs::JsonValue;
use models_rs::{Clock, SystemClock};
use rusqlite::types::ValueRef;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::boot::open_library;
use crate::library_resource_files::decode_uri_component;
use crate::profile_detail::unreadable_library;
use crate::{Ctx, Request, Response, Target};

const ROOT: &str = "/v1/notifications";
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

/// Whether the route group answers `pathname`.
pub(crate) fn owns(pathname: &str) -> bool {
    pathname
        .strip_prefix(ROOT)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// `^/v1/notifications/([^/]+)/read$`: the still-encoded id.
fn read_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/notifications/")?
        .strip_suffix("/read")
        .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// `decode`'s payload: an object, or `{}` for anything else.
fn payload(text: &str) -> Value {
    let object = match js_json_rs::only_json_parse_reads(text) {
        true => None,
        false => match js_json_rs::parse(text) {
            Ok(object @ JsonValue::Object(_)) => object.to_value(),
            _ => None,
        },
    };
    object.unwrap_or_else(|| json!({}))
}

/// A column's text, whatever its storage class.
fn cell_text(cell: ValueRef) -> Option<String> {
    match cell {
        ValueRef::Null => None,
        ValueRef::Integer(n) => Some(n.to_string()),
        ValueRef::Real(n) => Some(n.to_string()),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    }
}

/// The rows of `SELECT * FROM notifications <clause>` as the original answers them.
fn items(db: &Db, clause: &str, param: &str) -> Option<Vec<Value>> {
    let mut statement = db
        .conn
        .prepare(&format!("SELECT * FROM notifications {clause}"))
        .ok()?;
    let rows = statement
        .query_map([param], |row| {
            let mut cells = Vec::with_capacity(COLUMNS.len());
            for column in COLUMNS {
                cells.push((column, cell_text(row.get_ref(column)?)));
            }
            Ok(cells)
        })
        .ok()?;
    rows.map(|cells| {
        let mut item = Map::new();
        for (column, cell) in cells.ok()? {
            let value = if column == "payload" {
                payload(&cell.unwrap_or_default())
            } else {
                json!(cell)
            };
            item.insert(column.to_owned(), value);
        }
        Some(Value::Object(item))
    })
    .collect()
}

fn item(db: &Db, id: &str) -> Option<Option<Value>> {
    Some(items(db, "WHERE id = ?1", id)?.pop())
}

/// `unreadNotificationCount`: 0 on any error.
fn unread_count(db: &Db) -> i64 {
    db.conn
        .query_row(
            "SELECT COUNT(*) AS n FROM notifications WHERE read_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0)
}

fn invalid(error: &str, message: &str) -> Option<Response> {
    Some(Response::json(
        400,
        &json!({ "error": error, "message": message }),
    ))
}

fn list(target: &Target, ctx: &Ctx) -> Option<Response> {
    let filter = target.param("filter").unwrap_or_else(|| "unread".into());
    if filter != "unread" && filter != "all" {
        return invalid("invalid_filter", "filter must be unread or all");
    }
    let limit = target
        .param("limit")
        .map_or(50.0, |raw| emit_rs::js::string_to_number(&raw));
    // `!Number.isInteger(limit) || limit < 1`; `fract` is NaN for NaN and the infinities.
    if limit.fract() != 0.0 || limit < 1.0 {
        return invalid("invalid_limit", "limit must be a positive integer");
    }
    let db = open_library(ctx.env).ok()?;
    let clause = format!(
        "WHERE ?1 = 'all' OR read_at IS NULL ORDER BY created_at DESC, rowid DESC LIMIT {}",
        limit.min(500.0)
    );
    let items = items(&db, &clause, &filter)?;
    Some(Response::js(
        &json!({ "items": items, "unread_count": unread_count(&db) }),
    ))
}

fn read_all(ctx: &Ctx) -> Option<Response> {
    let db = open_library(ctx.env).ok()?;
    let marked = db
        .run(
            "UPDATE notifications SET read_at = ? WHERE read_at IS NULL",
            [SystemClock.now_iso()],
        )
        .ok()?;
    Some(Response::js(
        &json!({ "marked": marked, "unread_count": unread_count(&db) }),
    ))
}

fn read_one(segment: &str, ctx: &Ctx) -> Option<Response> {
    let not_found = || Some(Response::json(404, &json!({ "error": "not_found" })));
    let Some(id) = decode_uri_component(segment) else {
        return not_found();
    };
    let db = open_library(ctx.env).ok()?;
    if item(&db, &id)?.is_none() {
        return not_found();
    }
    db.run(
        "UPDATE notifications SET read_at = ? WHERE id = ? AND read_at IS NULL",
        (SystemClock.now_iso(), &id),
    )
    .ok()?;
    Some(Response::js(
        &json!({ "item": item(&db, &id)?, "unread_count": unread_count(&db) }),
    ))
}

/// `tryHandle`.
pub(crate) fn handle_notifications(request: &Request, target: &Target, ctx: &Ctx) -> Response {
    answer(request, target, ctx).unwrap_or_else(unreadable_library)
}

/// `None` where the library cannot be read or written.
fn answer(request: &Request, target: &Target, ctx: &Ctx) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let not_allowed = || {
        Some(Response::json(
            405,
            &json!({ "error": "method_not_allowed" }),
        ))
    };
    match (request.method.as_str(), target.pathname.as_str()) {
        ("GET", ROOT) => list(target, ctx),
        (_, ROOT) => not_allowed(),
        ("POST", "/v1/notifications/read-all") => read_all(ctx),
        (_, "/v1/notifications/read-all") => not_allowed(),
        (method, path) => match read_segment(path) {
            Some(segment) if method == "POST" => read_one(segment, ctx),
            Some(_) => not_allowed(),
            None => Some(Response::json(404, &json!({ "error": "not_found" }))),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn paths() {
        assert!(owns("/v1/notifications") && owns("/v1/notifications/"));
        assert!(!owns("/v1/notifications2"));
        assert_eq!(read_segment("/v1/notifications/a%2Fb/read"), Some("a%2Fb"));
        assert_eq!(read_segment("/v1/notifications//read"), None);
        assert_eq!(read_segment("/v1/notifications/a/b/read"), None);
        assert_eq!(read_segment("/v1/notifications/read"), None);
    }

    /// The replay compares bodies as trees, so the bytes are checked here.
    #[test]
    fn payloads_print_as_javascript_prints_them() {
        let body = Response::js(&payload(r#"{"b":1.0,"10":1e21,"2":-0,"b":0.10}"#)).body;
        assert_eq!(body, br#"{"2":0,"10":1e+21,"b":0.1}"#);
        for text in [
            "[1]",
            "null",
            "{version:'x'}",
            r#"{"x":"\ud800"}"#,
            r#"{"x":1e999}"#,
        ] {
            assert_eq!(payload(text), json!({}), "{text}");
        }
    }

    /// `toISOString`: the recordings blank times, so the format is checked here.
    #[test]
    fn read_times_are_iso_milliseconds() {
        let home = Home::new("notifications-time");
        home.sql("INSERT INTO notifications (id, kind, title, created_at) VALUES ('a', 'k', '', ''), ('b', 'l', '', '');");
        assert_eq!(home.call("POST", "/v1/notifications/a/read", ""), Some(200));
        assert_eq!(
            home.call("POST", "/v1/notifications/read-all", ""),
            Some(200)
        );
        let db = rusqlite::Connection::open(home.library()).unwrap();
        for id in ["a", "b"] {
            let at: String = db
                .query_row(
                    "SELECT read_at FROM notifications WHERE id = ?",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            let shape = at.replace(|c: char| c.is_ascii_digit(), "0");
            assert_eq!(shape, "0000-00-00T00:00:00.000Z", "{at}");
        }
    }

    #[test]
    fn odd_ids_and_odd_rows_are_answered() {
        let home = Home::new("notifications");
        // An id `decodeURIComponent` rejects, before the library is opened.
        for id in ["%zz", "%", "%+1", "%ff"] {
            let path = format!("/v1/notifications/{id}/read");
            assert_eq!(home.call("POST", &path, ""), Some(404), "{id}");
            // The method is checked first.
            assert_eq!(home.call("GET", &path, ""), Some(405), "{id}");
        }
        assert!(!home.library().exists());

        home.sql(
            r#"INSERT INTO notifications (id, kind, title, payload, created_at) VALUES
               ('surrogate', 'a', 'A', '{"x":"\ud800"}', '2026-01-03'),
               ('huge', 'b', 'B', '{"x":1e999}', '2026-01-02'),
               ('blob', 'c', x'ff', '{}', '2026-01-01');"#,
        );
        for id in ["surrogate", "huge", "blob"] {
            let path = format!("/v1/notifications/{id}/read");
            assert_eq!(home.call("POST", &path, ""), Some(200), "{id}");
        }
        let (status, answer) = home.json("GET", "/v1/notifications?filter=all", "");
        assert_eq!((status, &answer["unread_count"]), (200, &json!(0)));
        assert_eq!(answer["items"].as_array().unwrap().len(), 3);
        assert_eq!(answer["items"][0]["payload"], json!({}));
        assert_eq!(home.held("HEAD", "/v1/notifications", ""), Some(404));
        assert_eq!(home.held("get", "/v1/notifications", ""), Some(404));
        std::fs::write(home.library(), "not a library").unwrap();
        assert_eq!(home.call("GET", "/v1/notifications", ""), Some(500));
    }
}

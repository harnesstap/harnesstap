//! Replays the calls `make-revert-fixtures.ts` recorded against the
//! original's snapshot-revert.ts and the modules it leans on
//! (revert-plugin-registry, claude-plugin-record-owner,
//! claude-marketplace-plugin-trees, the marketplace registration paths), and
//! compares every result, every error, the whole tree under HOME (files,
//! folders and links with modes, link counts and bytes, the trash included)
//! and the backup, ownership and preexisting rows after each call that can
//! touch the disk.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::capture::{Encoding, SerializedFile, as_restore_file};
use fs_layer_rs::claude_enabled_keys as keys;
use fs_layer_rs::claude_marketplace_registration as reg;
use fs_layer_rs::claude_marketplaces as mkts;
use fs_layer_rs::claude_record_owner as owner;
use fs_layer_rs::host_plugin_views as views;
use fs_layer_rs::js_bytes::to_base64;
use fs_layer_rs::marketplace_plugin_trees::{
    PruneManifestOptions, TreeReconcileOptions, prune_kept_marketplace_manifest,
    reconcile_marketplace_plugin_trees,
};
use fs_layer_rs::removed_ownership as owned;
use fs_layer_rs::revert_plugin_registry as registry;
use fs_layer_rs::safe_removal::SafeRemovalSkip;
use fs_layer_rs::snapshot_revert::{
    ResolvedRevert, RevertKind, RevertOptions, RevertPlan, RevertResult, execute_revert,
    resolve_revert_plan,
};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

struct StepClock(Cell<i64>);
impl Clock for StepClock {
    fn now_iso(&self) -> String {
        iso_from_millis(self.0.get())
    }
}

struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        let n = u128::from(self.0.get()).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), n).to_string()
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn opt_s(v: &Value) -> Option<&str> {
    v.as_str()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().map(|x| s(x).to_owned()).collect())
        .unwrap_or_default()
}

fn skips_value(list: &[SafeRemovalSkip]) -> Value {
    Value::Array(list.iter().map(SafeRemovalSkip::to_value).collect())
}

fn result_value(r: &RevertResult) -> Value {
    json!({
        "restored": r.restored,
        "removed": r.removed,
        "skipped": skips_value(&r.skipped),
        "warnings": r.warnings,
    })
}

fn plan_value(ctx: &Ctx, p: &RevertPlan) -> Value {
    let files: Vec<Value> = p
        .restore_files
        .iter()
        .map(|f| {
            let mut o = Map::new();
            o.insert("path".into(), json!(f.path));
            if let Some(mode) = f.mode {
                o.insert("mode".into(), json!(mode));
            }
            match f.bytes(ctx) {
                Ok(b) => o.insert("bytes".into(), json!(to_base64(&b))),
                Err(e) => o.insert("error".into(), json!(e)),
            };
            Value::Object(o)
        })
        .collect();
    let links: Vec<Value> = p
        .restore_links
        .iter()
        .map(|l| json!({ "path": l.path, "target": l.target }))
        .collect();
    json!({
        "kind": p.kind.as_str(),
        "id": p.id,
        "rootPath": p.root_path,
        "label": p.label,
        "createdAt": p.created_at,
        "restoreFiles": files,
        "restoreLinks": links,
        "absentPaths": p.absent_paths,
        "hasCapturedState": p.has_captured_state,
    })
}

fn revert_options(v: Option<&Value>) -> RevertOptions {
    let v = v.cloned().unwrap_or(Value::Null);
    RevertOptions {
        dry_run: v["dryRun"].as_bool().unwrap_or(false),
        force_remove: v["forceRemove"].as_bool().unwrap_or(false),
        apply_id: opt_s(&v["applyId"]).map(str::to_owned),
    }
}

fn plan_from_spec(spec: &Value) -> RevertPlan {
    RevertPlan {
        kind: if s(&spec["kind"]) == "global" {
            RevertKind::Global
        } else {
            RevertKind::Project
        },
        id: s(&spec["id"]).to_owned(),
        root_path: s(&spec["rootPath"]).to_owned(),
        label: "l".into(),
        created_at: "t".into(),
        restore_files: spec["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let mut file = as_restore_file(&SerializedFile {
                    path: s(&f["path"]).to_owned(),
                    content: s(&f["b64"]).to_owned(),
                    encoding: Some(Encoding::Base64),
                    managed_keys: None,
                    managed_entries: None,
                });
                file.mode = f["mode"].as_u64().map(|m| m as u32);
                file
            })
            .collect(),
        restore_links: spec["links"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|l| fs_layer_rs::capture::SnapshotLink {
                        path: s(&l["path"]).to_owned(),
                        target: s(&l["target"]).to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        absent_paths: strings(&spec["absent"]),
        has_captured_state: spec["captured"].as_bool().unwrap(),
    }
}

fn held_value(h: Option<registry::HeldBack>) -> Value {
    match h {
        None => Value::Null,
        Some(h) => json!({
            "prefixes": h.prefixes,
            "enabledKeys": h.enabled_keys,
            "recordKeys": h.record_keys,
            "skips": skips_value(&h.skips),
        }),
    }
}

fn opt_str_value(v: Option<String>) -> Value {
    v.map(Value::String).unwrap_or(Value::Null)
}

fn chmod(p: &str, mode: u32) {
    fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
}

fn parent(p: &str) -> String {
    p.rsplit_once('/')
        .map(|(d, _)| d.to_owned())
        .unwrap_or_default()
}

fn call(ctx: &Ctx, f: &str, a: &[Value]) -> Result<Value, String> {
    let arg = |i: usize| a.get(i).cloned().unwrap_or(Value::Null);
    let text = |i: usize| s(&a[i]).to_owned();
    Ok(match f {
        "resolve" => match resolve_revert_plan(ctx, s(&a[0]))? {
            ResolvedRevert::Plan(p) => plan_value(ctx, &p),
            ResolvedRevert::Error(e) => json!({ "error": e }),
        },
        "revert" => match resolve_revert_plan(ctx, s(&a[0]))? {
            ResolvedRevert::Plan(p) => {
                result_value(&execute_revert(ctx, &p, &revert_options(a.get(1)))?)
            }
            ResolvedRevert::Error(e) => json!({ "error": e }),
        },
        "execPlan" => result_value(&execute_revert(
            ctx,
            &plan_from_spec(&a[0]),
            &revert_options(a.get(1)),
        )?),
        "reconcile" => {
            let o = a.get(1).cloned().unwrap_or(Value::Null);
            let opt = |k: &str| o.get(k).and_then(Value::as_str).map(str::to_string);
            reconcile_marketplace_plugin_trees(
                ctx,
                s(&a[0]),
                &TreeReconcileOptions {
                    apply_id: opt("applyId"),
                    snapshot_id: opt("snapshotId"),
                },
            )?;
            Value::Null
        }
        "pruneManifest" => {
            let o = &a[2];
            json!(prune_kept_marketplace_manifest(
                ctx,
                s(&a[0]),
                s(&a[1]),
                &PruneManifestOptions {
                    apply_id: s(&o["applyId"]).to_owned(),
                    snapshot_id: opt_s(&o["snapshotId"]).map(str::to_owned),
                    dry_run: o["dryRun"].as_bool().unwrap_or(false),
                },
            )?)
        }
        "heldBack" => {
            let files: Vec<(String, String)> = a[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| (s(&f["path"]).to_owned(), s(&f["content"]).to_owned()))
                .collect();
            let mut kept: Vec<String> = Vec::new();
            for k in strings(&a[1]) {
                if !kept.contains(&k) {
                    kept.push(k);
                }
            }
            held_value(registry::held_back_by_registry(&files, &kept))
        }
        "withoutEnabled" => json!(registry::without_enabled_keys(
            &text(0),
            &strings(&a[1]),
            opt_s(&a[2])
        )),
        "withSnapshotKeys" => {
            opt_str_value(registry::with_snapshot_settings_keys(&text(0), &text(1)))
        }
        "withoutRecords" => json!(registry::without_installed_records(
            &text(0),
            &strings(&a[1]),
            opt_s(&a[2])
        )),
        "registersNone" => json!(registry::registers_no_plugin(&text(0))),
        "recInstallPath" => opt_str_value(owner::claude_record_install_path(&text(0), &arg(1))),
        "recIsHT" => json!(owner::is_harness_tap_claude_record(ctx, &text(0), &arg(1))),
        "recShape" => json!(owner::has_harness_tap_record_shape(&arg(0))),
        "recClaudeShape" => json!(owner::has_claude_written_record_shape(&arg(0))),
        "recUserFolder" => json!(owner::is_user_claude_install_folder(
            ctx,
            &text(0),
            &text(1)
        )),
        "mktSource" => json!(reg::marketplace_plugin_source(&text(0))),
        "mktDir" => json!(reg::harness_tap_claude_marketplace_dir(&text(0))),
        "mktManifestPath" => json!(reg::harness_tap_claude_marketplace_manifest_path(&text(0))),
        "mktHas" => json!(reg::has_harness_tap_marketplace_manifest(
            &text(0),
            &text(1)
        )),
        "ownSave" => {
            owned::save_removed_ownership(ctx, opt_s(&a[0]), s(&a[1]), &strings(&a[2]));
            Value::Null
        }
        "viewsSave" => {
            owned::save_removed_host_plugin_views(ctx, opt_s(&a[0]), s(&a[1]), &strings(&a[2]));
            Value::Null
        }
        "viewRecordFiles" => {
            views::record_host_plugin_view_files(
                ctx,
                s(&a[0]),
                a[1].as_bool().unwrap(),
                a[2].as_object().unwrap(),
                &[],
            );
            Value::Null
        }
        "keysRecordAdded" => {
            keys::record_added_enabled_keys(ctx, s(&a[0]), opt_s(&a[1]), s(&a[2]));
            Value::Null
        }
        "keysForget" => {
            keys::forget_missing_enabled_keys(ctx, s(&a[0]), opt_s(&arg(1)));
            Value::Null
        }
        "mktRecordAdded" => {
            mkts::record_added_settings_marketplaces(ctx, s(&a[0]), opt_s(&a[1]), s(&a[2]));
            Value::Null
        }
        "mktForget" => {
            mkts::forget_missing_settings_marketplaces(ctx, s(&a[0]), opt_s(&arg(1)));
            Value::Null
        }
        "__sql" => {
            ctx.db
                .conn
                .execute_batch(s(&a[0]))
                .map_err(|e| e.to_string())?;
            Value::Null
        }
        "__mkdir" => {
            fs::create_dir_all(s(&a[0])).unwrap();
            Value::Null
        }
        "__write" => {
            let p = s(&a[0]);
            fs::create_dir_all(parent(p)).unwrap();
            fs::write(p, s(&a[1])).unwrap();
            if let Some(m) = a.get(2).and_then(Value::as_u64) {
                chmod(p, m as u32);
            }
            Value::Null
        }
        "__symlink" => {
            let p = s(&a[1]);
            fs::create_dir_all(parent(p)).unwrap();
            symlink(s(&a[0]), p).unwrap();
            Value::Null
        }
        "__link" => {
            let p = s(&a[1]);
            fs::create_dir_all(parent(p)).unwrap();
            fs::hard_link(s(&a[0]), p).unwrap();
            Value::Null
        }
        "__rm" => {
            let p = s(&a[0]);
            match fs::symlink_metadata(p) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(p).unwrap(),
                Ok(_) => fs::remove_file(p).unwrap(),
                Err(_) => {}
            }
            Value::Null
        }
        "__chmod" => {
            chmod(s(&a[0]), a[1].as_u64().unwrap() as u32);
            Value::Null
        }
        other => panic!("unknown call {other}"),
    })
}

const PURE: &[&str] = &[
    "resolve",
    "heldBack",
    "withoutEnabled",
    "withSnapshotKeys",
    "withoutRecords",
    "registersNone",
    "recInstallPath",
    "recIsHT",
    "recShape",
    "recClaudeShape",
    "recUserFolder",
    "mktSource",
    "mktDir",
    "mktManifestPath",
    "mktHas",
];

fn tree(home: &str) -> Value {
    fn walk(dir: &str, prefix: &str, out: &mut Vec<Value>) {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        for name in names {
            let full = format!("{dir}/{name}");
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let md = fs::symlink_metadata(&full).unwrap();
            let mode = md.mode() & 0o7777;
            if md.file_type().is_symlink() {
                let target = fs::read_link(&full).unwrap();
                out.push(json!({ "path": rel, "link": target.to_str().unwrap() }));
            } else if md.is_dir() {
                out.push(json!({ "path": rel, "dir": true, "mode": mode }));
                walk(&full, &rel, out);
            } else if md.is_file() {
                out.push(json!({ "path": rel, "mode": mode, "nlink": md.nlink(), "bytes": to_base64(&fs::read(&full).unwrap()) }));
            } else {
                out.push(json!({ "path": rel, "other": true }));
            }
        }
    }
    let mut out = Vec::new();
    walk(home, "", &mut out);
    Value::Array(out)
}

fn query(conn: &Connection, sql: &str) -> Value {
    let mut stmt = conn.prepare(sql).unwrap();
    let names: Vec<String> = stmt
        .column_names()
        .iter()
        .map(|n| (*n).to_owned())
        .collect();
    let rows = stmt
        .query_map([], |row| {
            let mut o = Map::new();
            for (i, n) in names.iter().enumerate() {
                let v = match row.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => json!(n),
                    rusqlite::types::ValueRef::Real(f) => json!(f),
                    rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                    rusqlite::types::ValueRef::Blob(_) => panic!("blob column"),
                };
                o.insert(n.clone(), v);
            }
            Ok(Value::Object(o))
        })
        .unwrap();
    Value::Array(rows.map(Result::unwrap).collect())
}

fn rows(ctx: &Ctx) -> Value {
    let conn = &ctx.db.conn;
    json!({
        "backups": query(conn, "SELECT id, apply_id, snapshot_id, relative_path, hex(content) AS content, mode, in_trash, created_at FROM apply_removal_backups ORDER BY rowid"),
        "owned": query(conn, "SELECT * FROM resource_materializations ORDER BY rowid"),
        "preexisting": query(conn, "SELECT * FROM preexisting_paths ORDER BY rowid"),
    })
}

/// Renames each ULID to its order of first appearance, so ids from different
/// generators compare.
fn rename_ulids(text: &str, seen: &mut HashMap<String, usize>) -> String {
    const CROCKFORD: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let b = text.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    let mut last = 0;
    while i + 26 <= b.len() {
        let boundary_before = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        let boundary_after = i + 26 == b.len() || !b[i + 26].is_ascii_alphanumeric();
        if boundary_before
            && boundary_after
            && b[i..i + 26].iter().all(|c| CROCKFORD.contains(c))
            && b[i..i + 26].iter().any(u8::is_ascii_digit)
        {
            let id = &text[i..i + 26];
            let n = seen.len();
            let n = *seen.entry(id.to_owned()).or_insert(n);
            out.push_str(&text[last..i]);
            out.push_str(&format!("<ulid{n}>"));
            i += 26;
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// What bun says where Node, which HarnessTap ships on and the port follows,
/// says something else.
fn as_node(recorded: &str) -> String {
    recorded
        .replace(", statx '", ", lstat '")
        .replace(
            "Object.entries requires that input parameter not be null or undefined",
            "Cannot convert undefined or null to object",
        )
        .replace(
            "undefined is not an object (evaluating 'Object.keys(state.platform_files)')",
            "Cannot convert undefined or null to object",
        )
        .replace(
            "null is not an object (evaluating 'Object.keys(state.platform_files)')",
            "Cannot convert undefined or null to object",
        )
        .replace(
            "null is not an object (evaluating 'Object.keys(state.disk_files)')",
            "Cannot convert undefined or null to object",
        )
        .replace(
            "Object.values requires that input parameter not be null or undefined",
            "Cannot convert undefined or null to object",
        )
}

#[test]
fn snapshot_revert_matches_the_original() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/revert.json")).unwrap();
    let home = s(&fixture["home"]).to_owned();
    let ht = format!("{home}/.ht");
    let base = 1_767_225_600_000;
    let mut failures = Vec::new();
    let mut count = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&ht).unwrap();
        let env = {
            let (home, ht) = (home.clone(), ht.clone());
            move |k: &str| match k {
                "HARNESSTAP_HOME" => Some(ht.clone()),
                "HOME" => Some(home.clone()),
                _ => None,
            }
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let clock = StepClock(Cell::new(base));
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &clock,
            ids: &ids,
        };
        let (mut seen_got, mut seen_want) = (HashMap::new(), HashMap::new());
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            clock.0.set(base + i as i64 * 1000);
            count += 1;
            let f = s(&c["fn"]);
            let mut got = Map::new();
            got.insert("fn".into(), json!(f));
            got.insert("args".into(), c["args"].clone());
            match call(&ctx, f, c["args"].as_array().unwrap()) {
                Ok(v) => {
                    got.insert("result".into(), v);
                }
                Err(e) => {
                    got.insert("error".into(), json!(e));
                }
            }
            if !f.starts_with("__") && !PURE.contains(&f) {
                got.insert("tree".into(), tree(&home));
                got.insert("rows".into(), rows(&ctx));
            }
            let g = rename_ulids(
                &emit_rs::json::stringify(&Value::Object(got), ""),
                &mut seen_got,
            );
            let w = rename_ulids(&as_node(&emit_rs::json::stringify(c, "")), &mut seen_want);
            if g != w {
                failures.push(format!(
                    "{} #{i} {f} {}\n  want {w}\n  got  {g}",
                    scenario["name"], c["args"]
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert!(
        failures.is_empty(),
        "{} of {count} calls differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(count, 571);
}

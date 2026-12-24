//! Replays the calls `make-safe-fixtures.ts` recorded against the original's
//! safe-file-removal.ts and the modules it leans on, and compares every
//! result, every error, the whole tree under HOME (files, folders and links
//! with modes and bytes, the trash included) and the backup, ownership and
//! preexisting rows after each call that can touch the disk.

#[path = "../../serializers-rs/tests/macos/mod.rs"]
mod macos;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::capture::{Encoding, SerializedFile};
use fs_layer_rs::claude_enabled_keys as keys;
use fs_layer_rs::claude_marketplaces as mkts;
use fs_layer_rs::hash::{hash_file_content_streaming_chunks, hash_generated_content};
use fs_layer_rs::host_plugin_views::{self as views, WrittenHash};
use fs_layer_rs::js_bytes::{from_base64, to_base64};
use fs_layer_rs::materialization_ownership::{
    OwnedFile, PlatformWriteResult, ResourceOwnership, ResourcePathSerializer,
    attach_resource_ownership, persist_written_materializations,
};
use fs_layer_rs::merged_host_config as merged;
use fs_layer_rs::removed_ownership as owned;
use fs_layer_rs::safe_removal::{
    self as safe, PlannedRemovals, RemovalMode, SafeFileRemovalOptions, SafeFileRemovalResult,
    SafeRemovalForced, SafeRemovalPlan, SafeRemovalSkip, SkipReason,
};
use macos::on_this_system;
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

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

fn skip_from(v: &Value) -> SafeRemovalSkip {
    SafeRemovalSkip {
        path: s(&v["path"]).to_owned(),
        reason: SkipReason::parse(s(&v["reason"])).unwrap(),
        blocked_by: opt_s(&v["blockedBy"]).map(str::to_owned),
        message: s(&v["message"]).to_owned(),
        forceable: v["forceable"].as_bool(),
    }
}

fn skips_from(v: &Value) -> Vec<SafeRemovalSkip> {
    v.as_array()
        .map(|a| a.iter().map(skip_from).collect())
        .unwrap_or_default()
}

fn skips_value(list: &[SafeRemovalSkip]) -> Value {
    Value::Array(list.iter().map(SafeRemovalSkip::to_value).collect())
}

fn forced_value(list: &[SafeRemovalForced]) -> Value {
    Value::Array(
        list.iter()
            .map(|f| json!({ "path": f.path, "reason": f.reason.as_str() }))
            .collect(),
    )
}

fn plan_value(p: &SafeRemovalPlan) -> Value {
    let mut o = json!({ "remove": p.remove, "skip": skips_value(&p.skip) });
    if let Some(f) = &p.forced {
        o["forced"] = forced_value(f);
    }
    o
}

fn result_value(r: &SafeFileRemovalResult) -> Value {
    let mut o = json!({
        "applyId": r.apply_id,
        "backupDir": r.backup_dir,
        "removed": r.removed,
        "skipped": skips_value(&r.skipped),
        "warnings": r.warnings,
    });
    if let Some(f) = &r.forced {
        o["forced"] = forced_value(f);
    }
    o
}

fn result_from(v: &Value) -> SafeFileRemovalResult {
    SafeFileRemovalResult {
        apply_id: s(&v["applyId"]).to_owned(),
        backup_dir: s(&v["backupDir"]).to_owned(),
        removed: strings(&v["removed"]),
        skipped: skips_from(&v["skipped"]),
        warnings: strings(&v["warnings"]),
        forced: v["forced"].as_array().map(|a| {
            a.iter()
                .map(|f| SafeRemovalForced {
                    path: s(&f["path"]).to_owned(),
                    reason: SkipReason::parse(s(&f["reason"])).unwrap(),
                })
                .collect()
        }),
    }
}

fn groups_value(g: &PlannedRemovals) -> Value {
    json!({
        "owned_unmodified": g.owned_unmodified,
        "owned_modified": g.owned_modified,
        "unmanaged": g.unmanaged,
    })
}

fn options(v: &Value) -> SafeFileRemovalOptions {
    SafeFileRemovalOptions {
        apply_id: opt_s(&v["applyId"]).map(str::to_owned),
        snapshot_id: opt_s(&v["snapshotId"]).map(str::to_owned),
        force_remove: v["forceRemove"].as_bool().unwrap_or(false),
        dry_run: v["dryRun"].as_bool().unwrap_or(false),
        mode: match s(&v["mode"]) {
            "listed" => RemovalMode::Listed,
            _ => RemovalMode::Owned,
        },
    }
}

/// The serializer answers the recorder got from the original's platform
/// serializers, one per resource in order, replayed through the trait.
struct RecordedSerializer<'a> {
    paths: &'a [Value],
    next: Cell<usize>,
}
impl ResourcePathSerializer for RecordedSerializer<'_> {
    fn serialized_paths(
        &self,
        _resource: &models_rs::resource::Resource,
    ) -> Result<Vec<String>, String> {
        let i = self.next.get();
        self.next.set(i + 1);
        Ok(strings(&self.paths[i]))
    }
}

fn owned_file_from(v: &Value) -> OwnedFile {
    OwnedFile {
        file: SerializedFile {
            path: s(&v["path"]).to_owned(),
            content: s(&v["content"]).to_owned(),
            encoding: match s(&v["encoding"]) {
                "base64" => Some(Encoding::Base64),
                "utf8" => Some(Encoding::Utf8),
                _ => None,
            },
            managed_keys: v.get("managedKeys").cloned(),
            managed_entries: v.get("managedEntries").and_then(Value::as_object).cloned(),
        },
        ownership: v["ownership"].as_array().map(|a| {
            a.iter()
                .map(|o| ResourceOwnership {
                    resource_id: s(&o["resource_id"]).to_owned(),
                    action: match s(&o["action"]) {
                        "edit-file" => "edit-file",
                        "delete-directory" => "delete-directory",
                        _ => "delete-file",
                    },
                    ownership_key: s(&o["ownership_key"]).to_owned(),
                    managed_container: o["managed_container"].as_bool().unwrap(),
                })
                .collect()
        }),
    }
}

fn owned_file_value(f: &OwnedFile) -> Value {
    let mut o = json!({ "path": f.file.path, "content": f.file.content });
    match f.file.encoding {
        Some(Encoding::Base64) => o["encoding"] = json!("base64"),
        Some(Encoding::Utf8) => o["encoding"] = json!("utf8"),
        None => {}
    }
    if let Some(keys) = &f.file.managed_keys {
        o["managedKeys"] = keys.clone();
    }
    if let Some(entries) = &f.file.managed_entries {
        o["managedEntries"] = Value::Object(entries.clone());
    }
    if let Some(list) = &f.ownership {
        o["ownership"] = Value::Array(
            list.iter()
                .map(|x| {
                    json!({
                        "resource_id": x.resource_id,
                        "action": x.action,
                        "ownership_key": x.ownership_key,
                        "managed_container": x.managed_container,
                    })
                })
                .collect(),
        );
    }
    o
}

fn chmod(path: &str, mode: u32) {
    // chmod(1), like the recorder: keeps setuid, setgid and sticky.
    std::process::Command::new("chmod")
        .arg(format!("{mode:o}"))
        .arg(path)
        .status()
        .unwrap();
}

fn mkdir_parent(p: &str) {
    fs::create_dir_all(std::path::Path::new(p).parent().unwrap()).unwrap();
}

fn unit<E>(r: Result<(), E>) -> Result<Value, E> {
    r.map(|()| Value::Null)
}

fn call(ctx: &Ctx, f: &str, a: &[Value], recorded: &Value) -> Result<Value, String> {
    let arg = |i: usize| a.get(i).unwrap_or(&Value::Null);
    let st = |i: usize| s(arg(i));
    let list = |i: usize| strings(arg(i));
    Ok(match f {
        "plan" => plan_value(&safe::plan_safe_file_removals(
            ctx,
            st(0),
            &list(1),
            &options(arg(2)),
        )),
        "execute" => result_value(&safe::execute_safe_file_removals(
            ctx,
            st(0),
            &list(1),
            &options(arg(2)),
        )?),
        "classify" => json!(safe::classify_managed_path_ownership(ctx, st(0), st(1)).as_str()),
        "hasMaterialization" => json!(safe::has_harness_tap_materialization(ctx, st(0), st(1))),
        "hasCurrentMaterialization" => {
            json!(safe::has_current_harness_tap_materialization(
                ctx,
                st(0),
                st(1)
            ))
        }
        "isOwned" => json!(safe::is_harness_tap_owned_path(ctx, st(0), st(1))),
        "isShared" => json!(safe::is_shared_merged_config_path(st(0))),
        "isMergeable" => json!(merged::is_mergeable_host_config_path(st(0))),
        "isClaudeSettings" => json!(merged::is_claude_settings_path(st(0))),
        "isClaudeUserJson" => json!(merged::is_claude_user_json_path(st(0))),
        "isMuseSettings" => json!(merged::is_muse_settings_path(st(0))),
        "isMinimaxMcp" => json!(merged::is_minimax_mcp_path(st(0))),
        "normalizeHostConfigPath" => json!(merged::normalize_host_config_path(st(0))),
        "keysIsSettingsPath" => json!(keys::is_claude_settings_path(st(0))),
        "skippedKeeps" => skips_value(&safe::skipped_write_keeps_for_ownership(
            ctx,
            st(0),
            &list(1),
        )),
        "mergeSkips" => {
            let lists: Vec<Vec<SafeRemovalSkip>> =
                arg(0).as_array().unwrap().iter().map(skips_from).collect();
            let refs: Vec<&[SafeRemovalSkip]> = lists.iter().map(Vec::as_slice).collect();
            skips_value(&safe::merge_safe_removal_skips(&refs))
        }
        "rewrite" => unit(safe::backup_and_rewrite_file(
            ctx,
            st(0),
            st(1),
            opt_s(arg(2)).map(from_base64).as_deref(),
            st(3),
            opt_s(arg(4)),
            arg(5).as_u64().map(|m| m as u32),
        ))?,
        "restore" => {
            let mut skips = Vec::new();
            let restored = safe::restore_safe_removal_backup(
                ctx,
                opt_s(arg(0)),
                opt_s(arg(1)),
                st(2),
                &mut |s| skips.push(s),
            )?;
            json!({ "restored": restored, "skips": skips_value(&skips) })
        }
        "pruneTrash" => {
            safe::prune_apply_trash(
                ctx,
                arg(0)
                    .as_u64()
                    .map_or(safe::APPLY_TRASH_KEEP, |n| n as usize),
            );
            Value::Null
        }
        "pruneAncestors" => {
            safe::prune_empty_ancestors(st(0), st(1));
            Value::Null
        }
        "removeFileOrLink" => json!(safe::remove_file_or_link(st(0))?),
        "hashOnDisk" => json!(safe::hash_on_disk_file(st(0))),
        "hashFileOrLink" => json!(safe::hash_file_or_link(st(0))),
        "isSymlink" => json!(safe::is_symlink_path(st(0))),
        "leafLeaves" => json!(safe::leaf_link_leaves_root(st(0), st(1))),
        "streamHash" => json!(hash_file_content_streaming_chunks(
            st(0),
            arg(1).as_u64().unwrap() as usize
        )),
        "hashGenerated" => json!(hash_generated_content(st(0))),
        "trashTarget" => json!(safe::is_apply_trash_target(ctx, st(0))),
        "trashRoot" => json!(safe::apply_trash_root(ctx)),
        "group" => groups_value(&safe::group_planned_removals(&SafeRemovalPlan {
            remove: strings(&arg(0)["remove"]),
            skip: skips_from(&arg(0)["skip"]),
            forced: None,
        })),
        "fromApplyFields" => groups_value(&safe::planned_removals_from_apply_fields(
            &strings(&arg(0)["removed_files"]),
            &skips_from(&arg(0)["skipped_removals"]),
        )),
        "risky" => json!(safe::risky_removal_paths(&PlannedRemovals {
            owned_unmodified: strings(&arg(0)["owned_unmodified"]),
            owned_modified: strings(&arg(0)["owned_modified"]),
            unmanaged: strings(&arg(0)["unmanaged"]),
        })),
        "notice" => json!(safe::format_removal_backup_notice(
            &result_from(arg(0)),
            st(1)
        )),
        "shorten" => json!(safe::shorten_home_path(st(0), st(1))),
        "mergeClaudeSettings" => {
            let mut recorded = serde_json::Map::new();
            let text = merged::merge_claude_settings_content(
                opt_s(arg(0)),
                st(1),
                arg(2).as_object(),
                Some(&mut recorded),
            )?;
            json!({ "text": text, "recorded": recorded })
        }
        "mergeClaudeUserJson" => json!(merged::merge_claude_user_json_content(
            opt_s(arg(0)),
            st(1)
        )?),
        "mergeMuse" => json!(merged::merge_muse_settings_content(opt_s(arg(0)), st(1))?),
        "mergeMinimax" => json!(merged::merge_minimax_mcp_content(opt_s(arg(0)), st(1))?),
        "keysRecordAdded" => {
            keys::record_added_enabled_keys(ctx, st(0), opt_s(arg(1)), st(2));
            Value::Null
        }
        "keysForget" => {
            keys::forget_missing_enabled_keys(ctx, st(0), opt_s(arg(1)));
            Value::Null
        }
        "keysRestore" => {
            keys::restore_forgotten_enabled_keys(ctx, st(0), st(1));
            Value::Null
        }
        "keysIs" => json!(keys::is_harness_tap_enabled_key(ctx, st(0), st(1))),
        "mktRecordAdded" => {
            mkts::record_added_settings_marketplaces(ctx, st(0), opt_s(arg(1)), st(2));
            Value::Null
        }
        "mktForget" => {
            mkts::forget_missing_settings_marketplaces(ctx, st(0), opt_s(arg(1)));
            Value::Null
        }
        "mktRestore" => {
            mkts::restore_forgotten_settings_marketplaces(ctx, st(0), st(1));
            Value::Null
        }
        "mktIs" => json!(mkts::is_harness_tap_settings_marketplace(
            ctx,
            st(0),
            st(1),
            arg(2)
        )),
        "ownSave" => {
            owned::save_removed_ownership(ctx, opt_s(arg(0)), st(1), &list(2));
            Value::Null
        }
        "ownRestore" => {
            let merged_config: &dyn Fn(&str) -> bool = &safe::is_shared_merged_config_path;
            json!(owned::restore_removed_ownership(
                ctx,
                st(0),
                st(1),
                &list(2),
                &safe::hash_file_or_link,
                arg(3).as_bool().unwrap().then_some(merged_config),
            ))
        }
        "viewsSave" => {
            owned::save_removed_host_plugin_views(ctx, opt_s(arg(0)), st(1), &list(2));
            Value::Null
        }
        "viewsRestore" => json!(owned::restore_removed_host_plugin_views(
            ctx,
            st(0),
            st(1),
            &list(2),
            &safe::hash_file_or_link,
        )),
        "viewWritten" => match views::host_plugin_view_written_hash(ctx, st(0)) {
            WrittenHash::Hash(h) => json!(h),
            WrittenHash::NotWritten => Value::Null,
            WrittenHash::Unknown => json!("undefined"),
        },
        "viewRecord" => {
            views::read_host_plugin_view_record(ctx, st(0)).map_or(Value::Null, |r| r.to_value())
        }
        "viewRecordFiles" => {
            let files: Map<String, Value> = arg(2).as_object().cloned().unwrap_or_default();
            views::record_host_plugin_view_files(
                ctx,
                st(0),
                arg(1).as_bool().unwrap(),
                &files,
                &list(3),
            );
            Value::Null
        }
        "viewsPrune" => {
            views::prune_created_host_plugin_views(ctx, &list(0));
            Value::Null
        }
        "removeEmptyDirsUnder" => {
            views::remove_empty_dirs_under(st(0));
            Value::Null
        }
        "isHostPluginCacheFile" => json!(views::is_host_plugin_cache_file_path(st(0))),
        "attach" => {
            let input = &recorded["result"]["input"];
            let files = input["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(owned_file_from)
                .collect();
            let resources: Vec<models_rs::resource::Resource> =
                serde_json::from_value(arg(3).clone()).unwrap();
            let owned = attach_resource_ownership(
                files,
                &resources,
                &RecordedSerializer {
                    paths: input["paths"].as_array().unwrap(),
                    next: Cell::new(0),
                },
            )?;
            json!({
                "input": input,
                "owned": owned.iter().map(owned_file_value).collect::<Vec<_>>(),
            })
        }
        "persist" => {
            let results: Vec<PlatformWriteResult> = arg(3)
                .as_array()
                .unwrap()
                .iter()
                .map(|r| PlatformWriteResult {
                    platform_id: s(&r["platformId"]).to_owned(),
                    files: r["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(owned_file_from)
                        .collect(),
                    written_paths: strings(&r["writtenPaths"]),
                    unchanged_paths: strings(&r["unchangedPaths"]),
                })
                .collect();
            unit(persist_written_materializations(
                ctx,
                st(0),
                opt_s(arg(1)),
                st(2),
                &results,
            ))?
        }
        "__sql" => {
            ctx.db.conn.execute_batch(st(0)).unwrap();
            Value::Null
        }
        "__mkdir" => {
            fs::create_dir_all(st(0)).unwrap();
            Value::Null
        }
        "__write" => {
            mkdir_parent(st(0));
            fs::write(st(0), st(1)).unwrap();
            if let Some(m) = arg(2).as_u64() {
                chmod(st(0), m as u32);
            }
            Value::Null
        }
        "__writeB64" => {
            mkdir_parent(st(0));
            fs::write(st(0), from_base64(st(1))).unwrap();
            Value::Null
        }
        "__symlink" => {
            mkdir_parent(st(1));
            symlink(st(0), st(1)).unwrap();
            Value::Null
        }
        "__chmod" => {
            chmod(st(0), arg(1).as_u64().unwrap() as u32);
            Value::Null
        }
        "__utimes" => {
            let t =
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(arg(1).as_u64().unwrap());
            let times = fs::FileTimes::new().set_accessed(t).set_modified(t);
            fs::File::open(st(0)).unwrap().set_times(times).unwrap();
            Value::Null
        }
        other => panic!("unknown call {other}"),
    })
}

const PURE: &[&str] = &[
    "classify",
    "hasMaterialization",
    "hasCurrentMaterialization",
    "isOwned",
    "isShared",
    "isMergeable",
    "isClaudeSettings",
    "isClaudeUserJson",
    "isMuseSettings",
    "isMinimaxMcp",
    "normalizeHostConfigPath",
    "keysIsSettingsPath",
    "mergeSkips",
    "hashOnDisk",
    "hashFileOrLink",
    "isSymlink",
    "leafLeaves",
    "streamHash",
    "hashGenerated",
    "trashTarget",
    "trashRoot",
    "group",
    "fromApplyFields",
    "risky",
    "notice",
    "shorten",
    "mergeClaudeSettings",
    "mergeClaudeUserJson",
    "mergeMuse",
    "mergeMinimax",
    "keysIs",
    "mktIs",
    "viewWritten",
    "viewRecord",
    "isHostPluginCacheFile",
    "plan",
    "skippedKeeps",
    "attach",
];

/// The recorder's root on another filesystem than the trash (tmpfs).
const XDEV: &str = "/dev/shm/ht-fs-safe-xdev";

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
                out.push(json!({ "path": rel, "mode": mode, "bytes": to_base64(&fs::read(&full).unwrap()) }));
            } else {
                out.push(json!({ "path": rel, "other": true }));
            }
        }
    }
    let mut out = Vec::new();
    walk(home, "", &mut out);
    if fs::metadata(XDEV).is_ok() {
        out.push(json!({ "path": "<xdev>", "dir": true }));
        walk(XDEV, "<xdev>", &mut out);
    }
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

#[test]
fn safe_removal_matches_the_original() {
    let fixture = on_this_system(
        serde_json::from_str(include_str!("fixtures/safe-removal.json")).unwrap(),
        "safe-removal",
    );
    let home = s(&fixture["home"]).to_owned();
    let ht = format!("{home}/.ht");
    let base = 1_767_225_600_000;
    let mut failures = Vec::new();
    let mut count = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        // Its second disk is `/dev/shm`, which macOS does not have.
        if cfg!(target_os = "macos") && scenario["name"] == "another filesystem" {
            eprintln!("skipped on macOS: {}", scenario["name"]);
            continue;
        }
        let _ = fs::remove_dir_all(&home);
        let _ = fs::remove_dir_all(XDEV);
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
            match call(&ctx, f, c["args"].as_array().unwrap(), c) {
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
            // Bun on Linux names lstat `statx` in its errors; Node, which
            // HarnessTap ships on and the port follows, says `lstat`.
            let w = rename_ulids(
                &emit_rs::json::stringify(c, "").replace(", statx '", ", lstat '"),
                &mut seen_want,
            );
            if g != w {
                failures.push(format!(
                    "{} #{i} {f} {}\n  want {w}\n  got  {g}",
                    scenario["name"], c["args"]
                ));
            }
        }
    }
    let _ = fs::remove_dir_all(&home);
    let _ = fs::remove_dir_all(XDEV);
    assert!(
        failures.is_empty(),
        "{} of {count} calls differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let skipped = if cfg!(target_os = "macos") { 10 } else { 0 };
    assert_eq!(count + skipped, 1350);
}

//! Replays the calls `make-fixtures.ts` recorded against the original's
//! snapshot-capture.ts, file-mode.ts and restore-blocker.ts and compares
//! every result as `JSON.stringify` prints it. Both use the same fixed HOME,
//! so paths compare as is.

#[path = "../../serializers-rs/tests/macos/mod.rs"]
mod macos;

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::capture::{
    self, CaptureInput, Encoding, GeneratedFile, GeneratedPlatform, RestoreFile, SerializedFile,
};
use fs_layer_rs::file_mode::{backup_file_mode, permission_bits, restore_file_mode};
use fs_layer_rs::js_bytes::{from_base64, to_base64};
use fs_layer_rs::restore_blocker::{
    RestoreKind, restore_blocked_group_message, restore_blocked_message, restore_blocker,
};
use macos::on_this_system;
use models_rs::apply_removal_backup::{
    record_apply_removal_backup, record_trashed_apply_removal_backup,
};
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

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

fn strings(v: &Value) -> Option<Vec<String>> {
    v.as_array()
        .map(|a| a.iter().map(|x| s(x).to_owned()).collect())
}

fn encoding(v: &Value) -> Option<Encoding> {
    match v.get("encoding").and_then(Value::as_str) {
        Some("base64") => Some(Encoding::Base64),
        Some("utf8") => Some(Encoding::Utf8),
        _ => None,
    }
}

fn serialized(v: &Value) -> SerializedFile {
    SerializedFile {
        path: s(&v["path"]).to_owned(),
        content: s(&v["content"]).to_owned(),
        encoding: encoding(v),
        managed_keys: v.get("managedKeys").cloned(),
        managed_entries: v.get("managedEntries").and_then(Value::as_object).cloned(),
    }
}

fn serialized_value(f: &SerializedFile) -> Value {
    let mut o = json!({ "path": f.path, "content": f.content });
    if f.encoding == Some(Encoding::Base64) {
        o["encoding"] = json!("base64");
    }
    if let Some(keys) = &f.managed_keys {
        o["managedKeys"] = keys.clone();
    }
    o
}

fn restore_view(ctx: &Ctx, files: &[RestoreFile]) -> Value {
    Value::Array(
        files
            .iter()
            .map(|f| {
                let mut o = json!({ "path": f.path, "mode": f.mode });
                match f.bytes(ctx) {
                    Ok(b) => {
                        o["bytes"] = json!(to_base64(&b));
                        o["content"] = json!(f.content(ctx).unwrap());
                    }
                    Err(e) => o["error"] = json!(e),
                }
                o
            })
            .collect(),
    )
}

fn mkparent(p: &str) {
    fs::create_dir_all(std::path::Path::new(p).parent().unwrap()).unwrap();
}

fn chmod(p: &str, mode: &Value) {
    if let Some(m) = mode.as_u64() {
        fs::set_permissions(p, fs::Permissions::from_mode(m as u32)).unwrap();
    }
}

fn call(ctx: &Ctx, home: &str, f: &str, a: &[Value]) -> Value {
    let arg = |i: usize| a.get(i).unwrap_or(&Value::Null);
    let at = |p: &Value| format!("{home}/{}", s(p));
    match f {
        "capture" => {
            let input = &a[0];
            let generated: Vec<GeneratedPlatform> = input["generated"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| GeneratedPlatform {
                    platform_id: s(&g["platformId"]).to_owned(),
                    files: g["files"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|f| GeneratedFile {
                            path: s(&f["path"]).to_owned(),
                            content: f.get("content").map(|c| s(c).to_owned()),
                            encoding: encoding(f),
                        })
                        .collect(),
                })
                .collect();
            let extra = strings(&input["extraPaths"]);
            let removal = strings(&input["removalBackedPaths"]);
            let created = strings(&input["createdForApply"]);
            let root = at(&input["rootPath"]);
            capture::capture_managed_snapshot_state(&CaptureInput {
                root_path: &root,
                plugins: input["plugins"].as_array().cloned(),
                resources: input["resources"].as_array().cloned(),
                generated: &generated,
                extra_paths: extra.as_deref(),
                removal_backed_paths: removal.as_deref(),
                created_for_apply: created.as_deref(),
            })
        }
        "empty" => capture::empty_snapshot_state(),
        "flatten" => Value::Array(
            capture::flatten_snapshot_files(&a[0])
                .iter()
                .map(serialized_value)
                .collect(),
        ),
        "liveRestore" => {
            let files = capture::flatten_live_restore_files(ctx, &a[0], a.get(1).map(s)).unwrap();
            restore_view(ctx, &files)
        }
        "asRestore" => restore_view(ctx, &[capture::as_restore_file(&serialized(&a[0]))]),
        "toBytes" => {
            let file = serialized(&a[0]);
            json!(to_base64(&capture::serialized_file_to_bytes(
                &file.content,
                file.encoding
            )))
        }
        "absent" => json!(capture::snapshot_absent_paths(&a[0])),
        "links" => Value::Array(
            capture::snapshot_links(&a[0])
                .into_iter()
                .map(|l| json!({ "path": l.path, "target": l.target }))
                .collect(),
        ),
        "permissionBits" => json!(permission_bits(a[0].as_u64().unwrap() as u32)),
        "backupFileMode" => {
            let b = &a[0];
            json!(backup_file_mode(
                ctx,
                b["mode"].as_i64().unwrap(),
                s(&b["apply_id"]),
                s(&b["relative_path"])
            ))
        }
        "restoreFileMode" => {
            let p = at(&a[0]);
            restore_file_mode(&p, arg(1).as_u64().map(|m| m as u32));
            json!(fs::metadata(&p).unwrap().permissions().mode() & 0o7777)
        }
        "restoreBlocker" => {
            let root = s(&a[0]);
            let root = if root.starts_with('/') {
                root.to_owned()
            } else {
                format!("{home}/{root}")
            };
            json!(restore_blocker(&root, s(&a[1])))
        }
        "blockedMessage" => {
            let kind = if s(arg(2)) == "link" {
                RestoreKind::Link
            } else {
                RestoreKind::File
            };
            json!(restore_blocked_message(s(&a[0]), s(&a[1]), kind))
        }
        "blockedGroupMessage" => {
            json!(restore_blocked_group_message(
                s(&a[0]),
                &strings(&a[1]).unwrap()
            ))
        }
        "backup" => {
            record_apply_removal_backup(
                ctx,
                s(&a[0]),
                a[1].as_str(),
                s(&a[2]),
                &from_base64(s(&a[3])),
                a[4].as_i64().unwrap(),
            )
            .unwrap();
            Value::Null
        }
        "trashedBackup" => {
            record_trashed_apply_removal_backup(
                ctx,
                s(&a[0]),
                a[1].as_str(),
                s(&a[2]),
                a[3].as_i64().unwrap(),
            )
            .unwrap();
            Value::Null
        }
        "__mkdir" => {
            fs::create_dir_all(at(&a[0])).unwrap();
            Value::Null
        }
        "__writeFile" | "__writeB64" => {
            let p = at(&a[0]);
            mkparent(&p);
            let bytes = if f == "__writeB64" {
                from_base64(s(&a[1]))
            } else {
                s(&a[1]).as_bytes().to_vec()
            };
            fs::write(&p, bytes).unwrap();
            chmod(&p, arg(2));
            Value::Null
        }
        "__symlink" => {
            let p = at(&a[1]);
            mkparent(&p);
            symlink(s(&a[0]), &p).unwrap();
            Value::Null
        }
        "__mkfifo" => {
            let p = at(&a[0]);
            mkparent(&p);
            std::process::Command::new("mkfifo")
                .arg(&p)
                .status()
                .unwrap();
            Value::Null
        }
        other => panic!("no replay for {other}"),
    }
}

#[test]
fn fs_layer_matches_the_original() {
    let fixture = on_this_system(
        serde_json::from_str(include_str!("fixtures/fs-layer.json")).unwrap(),
        "fs-layer",
    );
    let home = s(&fixture["home"]).to_owned();
    let base = 1_767_225_600_000;
    let mut failures = Vec::new();
    let mut count = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let env = {
            let home = home.clone();
            move |k: &str| (k == "HARNESSTAP_HOME" || k == "HOME").then(|| home.clone())
        };
        let conn = Connection::open_in_memory().unwrap();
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
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            clock.0.set(base + i as i64 * 1000);
            count += 1;
            let f = s(&c["fn"]);
            let got = call(&ctx, &home, f, c["args"].as_array().unwrap());
            let want = &c["result"];
            let (g, w) = (
                emit_rs::json::stringify(&got, ""),
                emit_rs::json::stringify(want, ""),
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
    assert!(
        failures.is_empty(),
        "{} of {count} calls differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(count, 186);
}

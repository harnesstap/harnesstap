//! The port of `src/services/package-cache/host-plugin-views.ts` (the parts
//! removal and revert use): the records of the host plugin cache folders
//! HarnessTap wrote, in `<harnesstap>/cache/host-plugin-views.json`.
//!
//! The original keeps the parse while the file is unchanged; this port always
//! reads the file, which gives the same records.

use crate::{
    as_record, basename, dirname, js_assign, js_sort, parse_json, read_dir_names, relative,
    resolve, write_json_file,
};
use db_rs::paths::harnesstap_dir;
use emit_rs::js::ordered_entries;
use models_rs::Ctx;
use serde_json::{Map, Value, json};
use std::fs;

/// `HostPluginViewRecord`. `files` maps a path inside the folder to the hash
/// HarnessTap wrote there.
#[derive(Debug, Clone, PartialEq)]
pub struct HostPluginViewRecord {
    pub created: bool,
    pub files: Map<String, Value>,
    pub legacy: bool,
}

impl HostPluginViewRecord {
    /// The record as the original's object (`legacy` only when set).
    pub fn to_value(&self) -> Value {
        let mut o = json!({ "created": self.created, "files": self.files });
        if self.legacy {
            o["legacy"] = json!(true);
        }
        o
    }

    /// A record saved as JSON (the shape [`Self::to_value`] gives).
    pub fn from_value(value: &Value) -> Self {
        HostPluginViewRecord {
            created: value.get("created").and_then(Value::as_bool) == Some(true),
            files: value
                .get("files")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default(),
            legacy: value.get("legacy").and_then(Value::as_bool) == Some(true),
        }
    }

    fn file_keys(&self) -> Vec<String> {
        ordered_entries(&self.files)
            .into_iter()
            .map(|(k, _)| k.clone())
            .collect()
    }
}

/// The records, in `Object.keys` order, keyed by resolved folder path.
pub type HostPluginViewRecords = Vec<(String, HostPluginViewRecord)>;

/// `hostPluginViewsPath`.
pub fn host_plugin_views_path(ctx: &Ctx) -> String {
    format!("{}/cache/host-plugin-views.json", harnesstap_dir(ctx.env))
}

fn put(records: &mut HostPluginViewRecords, view: String, record: HostPluginViewRecord) {
    match records.iter_mut().find(|(v, _)| *v == view) {
        Some(slot) => slot.1 = record,
        None => records.push((view, record)),
    }
}

fn get<'a>(records: &'a HostPluginViewRecords, view: &str) -> Option<&'a HostPluginViewRecord> {
    records.iter().find(|(v, _)| v == view).map(|(_, r)| r)
}

/// `readHostPluginViewRecords`: the records as parsed from disk.
pub fn read_host_plugin_view_records(ctx: &Ctx) -> HostPluginViewRecords {
    let mut records = Vec::new();
    let Some(parsed) = fs::read_to_string(host_plugin_views_path(ctx))
        .ok()
        .and_then(|t| parse_json(&t))
    else {
        return records;
    };
    if let Some(list) = parsed.as_array() {
        for view in list {
            if let Some(view) = view.as_str() {
                put(
                    &mut records,
                    resolve(&[view]),
                    HostPluginViewRecord {
                        created: true,
                        files: Map::new(),
                        legacy: true,
                    },
                );
            }
        }
        return records;
    }
    let Some(views) = as_record(&parsed)
        .and_then(|p| p.get("views"))
        .and_then(as_record)
    else {
        return records;
    };
    for (view, raw) in ordered_entries(views) {
        let Some(raw) = as_record(raw) else { continue };
        let mut files = Map::new();
        if let Some(raw_files) = raw.get("files").and_then(as_record) {
            for (path, hash) in ordered_entries(raw_files) {
                if hash.is_string() {
                    js_assign(&mut files, path, hash.clone());
                }
            }
        }
        let legacy = raw.get("legacy") == Some(&Value::Bool(true)) && files.is_empty();
        put(
            &mut records,
            resolve(&[view]),
            HostPluginViewRecord {
                created: raw.get("created") == Some(&Value::Bool(true)),
                files,
                legacy,
            },
        );
    }
    records
}

fn write_records(ctx: &Ctx, records: &HostPluginViewRecords) {
    let mut views: Vec<String> = records.iter().map(|(v, _)| v.clone()).collect();
    js_sort(&mut views);
    let mut sorted = Map::new();
    for view in views {
        let Some(record) = get(records, &view) else {
            continue;
        };
        let mut paths = record.file_keys();
        js_sort(&mut paths);
        let mut files = Map::new();
        for path in paths {
            if let Some(hash) = record.files.get(&path)
                && emit_rs::js::truthy(hash)
            {
                js_assign(&mut files, &path, hash.clone());
            }
        }
        let legacy = record.legacy && files.is_empty();
        let mut o = json!({ "created": record.created, "files": files });
        if legacy {
            o["legacy"] = json!(true);
        }
        js_assign(&mut sorted, &view, o);
    }
    write_json_file(
        &host_plugin_views_path(ctx),
        &json!({ "version": 2, "views": sorted }),
    );
}

/// `readHostPluginViewRecord`.
pub fn read_host_plugin_view_record(ctx: &Ctx, host_view: &str) -> Option<HostPluginViewRecord> {
    get(&read_host_plugin_view_records(ctx), &resolve(&[host_view])).cloned()
}

/// `recordHostPluginViewFiles`: record the files HarnessTap wrote into a folder.
pub fn record_host_plugin_view_files(
    ctx: &Ctx,
    host_view: &str,
    created: bool,
    new_files: &Map<String, Value>,
    drop_files: &[String],
) {
    let mut records = read_host_plugin_view_records(ctx);
    let view = resolve(&[host_view]);
    let current = get(&records, &view)
        .cloned()
        .unwrap_or(HostPluginViewRecord {
            created: false,
            files: Map::new(),
            legacy: false,
        });
    let mut files = current.files.clone();
    for path in drop_files {
        files.shift_remove(path);
    }
    for (path, hash) in ordered_entries(new_files) {
        js_assign(&mut files, path, hash.clone());
    }
    let created = current.created || created;
    if !created && files.is_empty() {
        records.retain(|(v, _)| *v != view);
    } else {
        let legacy = current.legacy && files.is_empty();
        put(
            &mut records,
            view,
            HostPluginViewRecord {
                created,
                files,
                legacy,
            },
        );
    }
    write_records(ctx, &records);
}

/// `recordHostPluginViewWrite`: an apply wrote `absolute_path` inside a recorded host plugin
/// folder; record its bytes too.
pub fn record_host_plugin_view_write(ctx: &Ctx, absolute_path: &str, hash: &str) {
    let mut records = read_host_plugin_view_records(ctx);
    let Some(view) = view_containing(&records, absolute_path) else {
        return;
    };
    let Some(mut record) = get(&records, &view).cloned() else {
        return;
    };
    js_assign(
        &mut record.files,
        &path_in_view(&view, absolute_path),
        Value::String(hash.to_owned()),
    );
    put(&mut records, view, record);
    write_records(ctx, &records);
}

fn view_containing(records: &HostPluginViewRecords, absolute_path: &str) -> Option<String> {
    let target = resolve(&[absolute_path]);
    records
        .iter()
        .map(|(v, _)| v)
        .find(|v| target.starts_with(&format!("{v}/")))
        .cloned()
}

fn path_in_view(view: &str, absolute_path: &str) -> String {
    relative(view, &resolve(&[absolute_path]))
}

/// What a folder's record says HarnessTap wrote at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WrittenHash {
    /// HarnessTap wrote the file with these bytes.
    Hash(String),
    /// HarnessTap did not write it (`null`).
    NotWritten,
    /// No record covers the path, or only a version 1 record (`undefined`).
    Unknown,
}

/// `isInHostPluginViewCreatedByHarnessTap`: the path is inside a host plugin folder a HarnessTap
/// install created.
pub fn is_in_host_plugin_view_created_by_harness_tap(ctx: &Ctx, absolute_path: &str) -> bool {
    let records = read_host_plugin_view_records(ctx);
    view_containing(&records, absolute_path)
        .and_then(|view| get(&records, &view).map(|record| record.created))
        .unwrap_or(false)
}

/// `hostPluginViewWrittenHash`.
pub fn host_plugin_view_written_hash(ctx: &Ctx, absolute_path: &str) -> WrittenHash {
    let records = read_host_plugin_view_records(ctx);
    let Some(view) = view_containing(&records, absolute_path) else {
        return WrittenHash::Unknown;
    };
    let Some(record) = get(&records, &view) else {
        return WrittenHash::Unknown;
    };
    if record.legacy {
        return WrittenHash::Unknown;
    }
    match record.files.get(&path_in_view(&view, absolute_path)) {
        Some(Value::String(h)) => WrittenHash::Hash(h.clone()),
        _ => WrittenHash::NotWritten,
    }
}

/// `removeEmptyDirsUnder`: the empty folders under `dir`, then `dir` itself
/// when it is empty. Links are never followed.
pub fn remove_empty_dirs_under(dir: &str) {
    let Ok(entries) = read_dir_names(dir) else {
        return;
    };
    for entry in entries {
        let child = format!("{dir}/{entry}");
        if fs::symlink_metadata(&child).is_ok_and(|m| m.is_dir()) {
            remove_empty_dirs_under(&child);
        }
    }
    if read_dir_names(dir).is_ok_and(|n| n.is_empty()) {
        let _ = fs::remove_dir(dir);
    }
}

/// `pruneCreatedHostPluginViews`: forget the removed files' hashes; in a
/// folder HarnessTap created, or once its last file of HarnessTap's is gone,
/// remove the folders left empty (up to `plugins/cache`) and forget the folder.
pub fn prune_created_host_plugin_views(ctx: &Ctx, removed_files: &[String]) {
    if removed_files.is_empty() {
        return;
    }
    let mut records = read_host_plugin_view_records(ctx);
    let mut touched: Vec<String> = Vec::new();
    for removed in removed_files {
        let Some(view) = view_containing(&records, removed) else {
            continue;
        };
        let key = relative(&view, &resolve(&[removed]));
        if let Some((_, record)) = records.iter_mut().find(|(v, _)| *v == view) {
            record.files.shift_remove(&key);
        }
        if !touched.contains(&view) {
            touched.push(view);
        }
    }
    if touched.is_empty() {
        return;
    }
    for view in touched {
        let Some(record) = get(&records, &view).cloned() else {
            continue;
        };
        if !record.created && !record.files.is_empty() {
            continue;
        }
        remove_empty_dirs_under(&view);
        if fs::metadata(&view).is_ok() {
            if !record.created && record.files.is_empty() {
                records.retain(|(v, _)| *v != view);
            }
            continue;
        }
        let mut parent = dirname(&view);
        while basename(&parent) != "cache" && parent != dirname(&parent) {
            match read_dir_names(&parent) {
                Ok(names) if names.is_empty() => {
                    if fs::remove_dir(&parent).is_err() {
                        break;
                    }
                }
                _ => break,
            }
            parent = dirname(&parent);
        }
        records.retain(|(v, _)| *v != view);
    }
    write_records(ctx, &records);
}

/// `forgetHostPluginView`: the folder is the user's from now on.
pub fn forget_host_plugin_view(ctx: &Ctx, host_view: &str) {
    let mut records = read_host_plugin_view_records(ctx);
    let view = resolve(&[host_view]);
    let before = records.len();
    records.retain(|(v, _)| *v != view);
    if records.len() != before {
        write_records(ctx, &records);
    }
}

/// `isHostPluginCacheFilePath`: a file inside a host plugin cache folder.
pub fn is_host_plugin_cache_file_path(path: &str) -> bool {
    let p = path.replace('\\', "/");
    let segments: Vec<&str> = p.split('/').collect();
    // `(?:^|/)plugins/cache/[^/]+/[^/]+/[^/]+/`
    segments.windows(6).any(|w| {
        w[0] == "plugins"
            && w[1] == "cache"
            && !w[2].is_empty()
            && !w[3].is_empty()
            && !w[4].is_empty()
    })
}

/// `recordedHostPluginViewPaths`: every file the records say HarnessTap wrote into the host
/// plugin folders holding any of `relative_paths`, links included, as paths under `root_path`.
pub fn recorded_host_plugin_view_paths(
    ctx: &Ctx,
    root_path: &str,
    relative_paths: &[String],
) -> Vec<String> {
    let mut cache_paths = relative_paths
        .iter()
        .filter(|p| is_host_plugin_cache_file_path(p))
        .peekable();
    if cache_paths.peek().is_none() {
        return Vec::new();
    }
    let records = read_host_plugin_view_records(ctx);
    let root = resolve(&[root_path]);
    let mut views: Vec<String> = Vec::new();
    for path in cache_paths {
        if let Some(view) = view_containing(&records, &resolve(&[&root, path]))
            && !views.contains(&view)
        {
            views.push(view);
        }
    }
    let mut out: Vec<String> = Vec::new();
    for view in &views {
        let Some(record) = get(&records, view).filter(|r| !r.legacy) else {
            continue;
        };
        let folder = relative(&root, view);
        if folder.starts_with("..") {
            continue;
        }
        for file in record.file_keys() {
            out.push(format!("{folder}/{file}"));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|path| seen.insert(path.clone()));
    out
}

//! The writes a harness sync makes after `materializeFiles`: `applyInstructionLinks`,
//! `materializeSkillHubPlan` and `writeHarnessSyncPluginTranslationMarkers`.
//!
//! A link or skill folder replaces only what HarnessTap wrote and nobody changed since, after a
//! backup; anything else stays and is reported. A translation marker goes only where none exists
//! or the one there is a HarnessTap marker, and never into a host plugin's own folder.
//! [`plan_material`] decides every hold before anything is written; [`write_material`] looks at
//! each destination as it gets to it, as the original does.

use std::fs;
use std::path::Path;

use fs_layer_rs::safe_removal::{
    Ownership, classify_managed_path_ownership, leaf_link_leaves_root,
};
use harness_rs::instruction_links::{InstructionLink, LinkMode};
use harness_rs::resource_union::{resource_identity, to_portable_emit_resources};
use js_json_rs::JsonValue;
use models_rs::Ctx;
use models_rs::plugin_pin_materialization::{
    MaterializationInput, find_plugin_pin_resource_id_by_origin_ref,
    matches_plugin_pin_materialization, upsert_plugin_pin_materialization,
};
use serde_json::{Map, Value, json};

use crate::HELD_PREFIX;
use crate::applier::ApplyResult;
use crate::base::{SerializeOptions, SerializerTarget};
use crate::host_plugin_extract::Extracted;
use crate::host_plugin_material::SkillHubPlan;
use crate::js::{basename, dirname, join, relative, resolve};
use crate::materialize::assert_materialized_path_is_safe;
use crate::platform_serializers::get_platform_serializer;
use crate::scanner::PLUGIN_TRANSLATION_SCHEMA as MARKER_SCHEMA;
use crate::support::node_fs_error;
use crate::sync_replace_guard::{
    LeftAlone, LeftAloneReason, clear_for_replace, hash_folder, lstat_or_none,
};

fn held(what: &str) -> String {
    format!("{HELD_PREFIX}harness sync {what}")
}

/// What one sync run plans to write beside its files.
pub struct MaterialInput<'a> {
    pub root_path: &'a str,
    pub mode: LinkMode,
    pub links: &'a [InstructionLink],
    pub skill_hub_plans: &'a [SkillHubPlan],
    pub extracted: &'a Extracted,
    pub extra_results: &'a [ApplyResult],
    pub portable_platforms: &'a [String],
    pub target: SerializerTarget,
    pub skill_cursor_mode: Option<&'a str>,
    /// Every path `materializeFiles` may write, relative with `/`.
    pub planned_paths: &'a [String],
}

/// A file translated from a plugin for another harness: its marker entry and provenance.
#[derive(Debug, PartialEq)]
struct Translated {
    relative_path: String,
    entry: Entry,
}

/// What [`write_material`] needs that is settled before the writes.
#[derive(Debug, Default, PartialEq)]
pub struct MaterialPlan {
    translated: Vec<Translated>,
}

/// What [`write_material`] did.
#[derive(Debug, Default, PartialEq)]
pub struct MaterialResult {
    /// The links this sync made, new or in place of a file HarnessTap wrote.
    pub linked: Vec<String>,
    /// The links, then the skill folders, left as they were.
    pub left: Vec<LeftAlone>,
}

fn under(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

/// A tree `cpSync` and `cloneTree` copy the same way: folders and regular files only.
fn plain_tree(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_file() {
        return true;
    }
    if !meta.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return false;
    };
    entries
        .map(|entry| entry.map(|e| plain_tree(&e.path())))
        .all(|ok| matches!(ok, Ok(true)))
}

type Entry = Map<String, Value>;

/// What is at a marker's path (`readPluginTranslationMarker`).
enum Marker {
    Missing,
    /// Something that is not a HarnessTap marker: never written over.
    Foreign,
    Ours(Vec<Entry>),
}

/// `Err` for a marker this port cannot read or print as `JSON.parse` and `JSON.stringify` do.
fn read_marker(path: &str) -> Result<Marker, String> {
    let Some(meta) = lstat_or_none(path)? else {
        return Ok(Marker::Missing);
    };
    if !meta.is_file() {
        return Ok(Marker::Foreign);
    }
    let Ok(bytes) = fs::read(path) else {
        return Ok(Marker::Foreign);
    };
    let unported = || held("over a translation marker it cannot rewrite");
    let parsed =
        js_json_rs::parse_bounded(&String::from_utf8_lossy(&bytes)).ok_or_else(unported)?;
    let Ok(JsonValue::Object(top)) = parsed else {
        return Ok(Marker::Foreign);
    };
    let schema = top.iter().find(|(k, _)| k == "schema").map(|(_, v)| v);
    if !matches!(schema, Some(JsonValue::String(s)) if s == MARKER_SCHEMA) {
        return Ok(Marker::Foreign);
    }
    let Some((_, JsonValue::Array(entries))) = top.iter().find(|(k, _)| k == "entries") else {
        return Ok(Marker::Foreign);
    };
    let mut kept = Vec::new();
    for entry in entries {
        let JsonValue::Object(fields) = entry else {
            continue;
        };
        let is_str = |k: &str| {
            fields
                .iter()
                .any(|(key, v)| key == k && matches!(v, JsonValue::String(_)))
        };
        if !["type", "name", "plugin", "marketplace", "origin_ref"]
            .iter()
            .all(|k| is_str(k))
        {
            continue;
        }
        // Only string members in insertion order print the same through `serde_json`
        // (`js_json_rs` already keeps a repeated key where `JSON.parse` does).
        if fields.iter().any(|(k, _)| integer_like(k)) {
            return Err(unported());
        }
        let mut out = Map::new();
        for (key, value) in fields {
            let JsonValue::String(s) = value else {
                return Err(unported());
            };
            out.insert(key.clone(), Value::String(s.clone()));
        }
        kept.push(out);
    }
    Ok(Marker::Ours(kept))
}

/// A key a JS object lists before the others (an array index).
fn integer_like(key: &str) -> bool {
    key == "0"
        || (!key.starts_with('0')
            && key.bytes().all(|b| b.is_ascii_digit())
            && key.parse::<u64>().is_ok_and(|n| n < u64::from(u32::MAX)))
}

fn entry_key(entry: &Entry) -> (String, String) {
    let s = |k: &str| {
        entry
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    (s("type"), s("name"))
}

fn marker_text(entries: &[Entry]) -> String {
    let file = json!({ "schema": MARKER_SCHEMA, "entries": entries });
    format!(
        "{}\n",
        serde_json::to_string_pretty(&file).expect("a marker always serializes")
    )
}

/// Whether the folder is, or a link leads it into, a host plugin's own folder.
fn in_plugin_source(marker_dir: &str) -> bool {
    os_rs::canonicalize(marker_dir).is_ok_and(|real| {
        let real = format!("{}/", real.to_string_lossy().replace('\\', "/"));
        ["/plugins/cache/", "/plugins/marketplaces/"]
            .iter()
            .any(|segment| real.contains(segment))
    })
}

/// `writePluginTranslationMarker`: a skill folder's own marker holds one entry (`exclusive`), one
/// in a shared folder gains or replaces it.
fn write_marker(marker_dir: &str, entry: &Entry, exclusive: bool) -> Result<(), String> {
    if in_plugin_source(marker_dir) {
        return Ok(());
    }
    let marker_path = join(&[marker_dir, ".harnesstap"]);
    let mut entries = match read_marker(&marker_path)? {
        Marker::Foreign => return Ok(()),
        Marker::Missing => Vec::new(),
        Marker::Ours(entries) => entries,
    };
    if exclusive {
        entries.clear();
    }
    let key = entry_key(entry);
    match entries.iter_mut().find(|prior| entry_key(prior) == key) {
        Some(prior) => *prior = entry.clone(),
        None => entries.push(entry.clone()),
    }
    fs::create_dir_all(marker_dir).map_err(|e| node_fs_error(&e, "mkdir", marker_dir))?;
    fs::write(&marker_path, marker_text(&entries))
        .map_err(|e| node_fs_error(&e, "open", &marker_path))
}

fn marker_entry(plugin: &Value, resource_type: &str, name: &str) -> Entry {
    let mut entry = plugin.as_object().cloned().unwrap_or_default();
    entry.insert("type".into(), json!(resource_type));
    entry.insert("name".into(), json!(name));
    entry
}

/// `recordTranslationProvenance`.
fn record_provenance(
    ctx: &Ctx,
    scope: &str,
    root_path: &str,
    relative_path: &str,
    entry: &Entry,
) -> Result<(), String> {
    let s = |k: &str| entry.get(k).and_then(Value::as_str).unwrap_or_default();
    let pin_id = find_plugin_pin_resource_id_by_origin_ref(ctx, s("origin_ref"))
        .map_err(|e| e.to_string())?;
    upsert_plugin_pin_materialization(
        ctx,
        &MaterializationInput {
            scope,
            root_path,
            relative_path: &relative_path.replace('\\', "/"),
            origin_ref: s("origin_ref"),
            resource_type: s("type"),
            resource_name: s("name"),
            plugin_pin_resource_id: pin_id.as_deref(),
        },
    )
    .map_err(|e| e.to_string())
}

/// `skillNameOf`.
fn skill_name(plan: &SkillHubPlan) -> String {
    let dir = plan.dest_dir.replace('\\', "/");
    dir.rsplit('/').next().unwrap_or_default().to_owned()
}

/// A project's instruction links are written inside the project.
pub fn check_project_links(input: &MaterialInput) -> Result<(), String> {
    if input.target != SerializerTarget::Project || input.mode == LinkMode::Copy {
        return Ok(());
    }
    for link in input.links {
        assert_materialized_path_is_safe(input.root_path, &link.path)?;
    }
    Ok(())
}

fn check_links(input: &MaterialInput) -> Result<(), String> {
    let root = input.root_path;
    if input.mode == LinkMode::Copy {
        return Ok(());
    }
    for link in input.links {
        if input.planned_paths.contains(&link.path) {
            return Err(held("that would link over a file it also writes"));
        }
        assert_materialized_path_is_safe(root, &link.path)
            .map_err(|_| held("that would link an instruction file outside the root"))?;
        let canonical = join(&[root, &link.target]);
        let copyable = match fs::metadata(&canonical) {
            Ok(meta) => meta.is_file(),
            Err(_) => input.planned_paths.contains(&link.target),
        };
        if input.mode == LinkMode::Clone && !copyable {
            return Err(held("that would clone an instruction file it cannot copy"));
        }
    }
    Ok(())
}

fn check_hub(input: &MaterialInput) -> Result<(), String> {
    let root = input.root_path;
    for plan in input.skill_hub_plans {
        assert_materialized_path_is_safe(root, &plan.dest_dir)
            .map_err(|_| held("that would put a skill folder outside the root"))?;
        read_marker(&join(&[root, &plan.dest_dir, ".harnesstap"]))?;
        if input.mode == LinkMode::Symlink {
            continue;
        }
        if !fs::symlink_metadata(&plan.source_dir).is_ok_and(|m| m.is_dir())
            || !plain_tree(Path::new(&plan.source_dir))
        {
            return Err(held(
                "that would copy a plugin skill folder with links in it",
            ));
        }
        read_marker(&join(&[&plan.source_dir, ".harnesstap"]))?;
    }
    Ok(())
}

/// Every hold, decided before anything is written.
pub fn plan_material(input: &MaterialInput) -> Result<MaterialPlan, String> {
    let root = input.root_path;
    check_links(input)?;
    check_hub(input)?;

    let serialized: Vec<String> = input
        .extra_results
        .iter()
        .flat_map(|r| r.files.iter())
        .filter_map(|f| f.get("path").and_then(Value::as_str))
        .map(|p| p.replace('\\', "/"))
        .collect();
    // As the original passes them; only Cursor reads `skill_cursor_mode`, and Cursor loads host
    // plugin trees, so it is never among the portable harnesses here.
    let options = SerializeOptions {
        target: Some(input.target),
        skill_cursor_mode: input.skill_cursor_mode,
        ..SerializeOptions::default()
    };
    let mut translated = Vec::new();
    for resource in &input.extracted.resources {
        let identity = resource_identity(resource);
        let Some((_, plugin)) = input
            .extracted
            .resource_plugins
            .iter()
            .find(|(id, _)| *id == identity)
        else {
            continue;
        };
        let portable = to_portable_emit_resources(std::slice::from_ref(resource))
            .map_err(|_| held("where the portable form would throw"))?;
        for platform_id in input.portable_platforms {
            let files = get_platform_serializer(platform_id)
                .and_then(|s| s.serialize(&portable, root, &options))
                .map_err(|_| held("where serializing plugin material would throw"))?;
            for file in files {
                let Some(path) = file.get("path").and_then(Value::as_str) else {
                    return Err(held("with a file whose path is not a string"));
                };
                let relative_path = path.replace('\\', "/");
                if !serialized.contains(&relative_path) {
                    continue;
                }
                let resource_type = resource.get("type").and_then(Value::as_str);
                let name = resource.get("name").and_then(Value::as_str);
                let (Some(resource_type), Some(name)) = (resource_type, name) else {
                    return Err(held("with plugin material that has no type or name"));
                };
                let marker_dir = dirname(&join(&[root, &relative_path]));
                if input
                    .skill_hub_plans
                    .iter()
                    .any(|plan| under(&marker_dir, &join(&[root, &plan.dest_dir])))
                {
                    return Err(held(
                        "that would write a translation marker inside a skill folder",
                    ));
                }
                read_marker(&join(&[&marker_dir, ".harnesstap"]))?;
                translated.push(Translated {
                    relative_path,
                    entry: marker_entry(&plugin.to_value(), resource_type, name),
                });
            }
        }
    }
    Ok(MaterialPlan { translated })
}

/// `cpSync(source, dest, { recursive: true })` or `cloneTree` over a plain tree: folders, then
/// each file copied with its mode.
fn copy_tree(source: &Path, dest: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(source)?.is_dir() {
        fs::create_dir_all(dest)?;
        let mut names: Vec<_> = fs::read_dir(source)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<Result<_, _>>()?;
        names.sort();
        for name in names {
            copy_tree(&source.join(&name), &dest.join(&name))?;
        }
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, dest).map(|_| ())
}

fn make_symlink(target: &str, dest: &str) -> Result<(), String> {
    os_rs::symlink(target, dest)
        .map_err(|e| node_fs_error(&e, "symlink", &format!("{target}' -> '{dest}")))
}

/// `materializeFromSource`.
fn materialize_from_source(dest: &str, source: &str, mode: LinkMode) -> Result<(), String> {
    let folder = dirname(dest);
    fs::create_dir_all(&folder).map_err(|e| node_fs_error(&e, "mkdir", &folder))?;
    match mode {
        LinkMode::Symlink => make_symlink(&resolve(&[source]), dest),
        LinkMode::Copy | LinkMode::Clone => copy_tree(Path::new(source), Path::new(dest))
            .map_err(|e| node_fs_error(&e, "copyfile", &format!("{source}' -> '{dest}"))),
    }
}

/// What a sync does with a destination.
enum Place {
    Free,
    Replace,
    /// Already as planned, and HarnessTap's.
    Identical,
    /// Already as planned, and the user's.
    IdenticalUntracked,
    Left(LeftAloneReason),
}

fn at_link(
    ctx: &Ctx,
    root: &str,
    link: &InstructionLink,
    mode: LinkMode,
    relative_target: &str,
) -> Result<Place, String> {
    let dest = join(&[root, &link.path]);
    let Some(meta) = lstat_or_none(&dest)? else {
        return Ok(Place::Free);
    };
    if mode == LinkMode::Symlink
        && meta.file_type().is_symlink()
        && os_rs::read_link(&dest).is_ok_and(|t| t.to_str() == Some(relative_target))
    {
        return Ok(Place::Identical);
    }
    if meta.is_dir() || leaf_link_leaves_root(root, &dest) {
        return Ok(Place::Left(LeftAloneReason::Unowned));
    }
    let same_bytes = meta.is_file()
        && matches!(
            (fs::read(&dest), fs::read(join(&[root, &link.target]))),
            (Ok(a), Ok(b)) if a == b
        );
    Ok(
        match classify_managed_path_ownership(ctx, root, &link.path) {
            Ownership::Owned if mode == LinkMode::Clone && same_bytes => Place::Identical,
            Ownership::Owned => Place::Replace,
            Ownership::Unowned if same_bytes => Place::Identical,
            Ownership::Unowned => Place::Left(LeftAloneReason::Unowned),
            Ownership::Modified => Place::Left(LeftAloneReason::Modified),
        },
    )
}

/// `applyInstructionLinks`.
fn apply_links(
    ctx: &Ctx,
    input: &MaterialInput,
    apply_id: &str,
    result: &mut MaterialResult,
) -> Result<(), String> {
    let root = input.root_path;
    if input.mode == LinkMode::Copy {
        return Ok(());
    }
    for link in input.links {
        let dest = join(&[root, &link.path]);
        let canonical = join(&[root, &link.target]);
        let folder = dirname(&dest);
        let target = match relative(&folder, &canonical) {
            rel if rel.is_empty() => basename(&canonical).to_owned(),
            rel => rel,
        };
        fs::create_dir_all(&folder).map_err(|e| node_fs_error(&e, "mkdir", &folder))?;
        let mut leave = |reason| {
            result.left.push(LeftAlone {
                path: link.path.clone(),
                reason,
            });
        };
        match at_link(ctx, root, link, input.mode, &target)? {
            Place::Identical | Place::IdenticalUntracked => continue,
            Place::Left(reason) => {
                leave(reason);
                continue;
            }
            Place::Replace if !clear_for_replace(ctx, root, &link.path, apply_id)? => {
                leave(LeftAloneReason::Modified);
                continue;
            }
            Place::Replace | Place::Free => {}
        }
        if input.mode == LinkMode::Symlink {
            make_symlink(&target, &dest)?;
        } else {
            materialize_from_source(&dest, &canonical, LinkMode::Clone)?;
        }
        result.linked.push(link.path.clone());
    }
    Ok(())
}

fn at_hub_dest(ctx: &Ctx, input: &MaterialInput, plan: &SkillHubPlan) -> Result<Place, String> {
    let root = input.root_path;
    let dest = join(&[root, &plan.dest_dir]);
    let Some(meta) = lstat_or_none(&dest)? else {
        return Ok(Place::Free);
    };
    let name = skill_name(plan);
    let unowned = Place::Left(LeftAloneReason::Unowned);
    if meta.file_type().is_symlink() {
        let link = os_rs::read_link(&dest).map_err(|e| node_fs_error(&e, "readlink", &dest))?;
        let target = resolve(&[&dirname(&dest), &link.to_string_lossy()]);
        if input.mode == LinkMode::Symlink && target == resolve(&[&plan.source_dir]) {
            return Ok(Place::Identical);
        }
        // A link HarnessTap made: recorded, and still into a host plugin folder.
        let recorded =
            matches_plugin_pin_materialization(ctx, root, "skill", &name, Some(&plan.dest_dir));
        let into_plugins = format!("{}/", target.replace('\\', "/")).contains("/plugins/");
        return Ok(if recorded && into_plugins {
            Place::Replace
        } else {
            unowned
        });
    }
    if !meta.is_dir() {
        return Ok(unowned);
    }
    let entry = match read_marker(&join(&[&dest, ".harnesstap"]))? {
        Marker::Ours(entries) => entries
            .into_iter()
            .find(|e| entry_key(e) == ("skill".to_owned(), name.clone())),
        Marker::Missing | Marker::Foreign => None,
    };
    let on_disk = hash_folder(&dest)?;
    if input.mode != LinkMode::Symlink && on_disk == hash_folder(&plan.source_dir)? {
        return Ok(if entry.is_some() {
            Place::Identical
        } else {
            Place::IdenticalUntracked
        });
    }
    let Some(entry) = entry else {
        return Ok(unowned);
    };
    Ok(match entry.get("content_hash").and_then(Value::as_str) {
        None | Some("") => Place::Left(LeftAloneReason::Unverified),
        Some(hash) if hash == on_disk => Place::Replace,
        Some(_) => Place::Left(LeftAloneReason::Modified),
    })
}

/// `materializeSkillHubPlan`: the plans whose folder or link is now HarnessTap's.
fn apply_hub<'a>(
    ctx: &Ctx,
    input: &MaterialInput<'a>,
    apply_id: &str,
    result: &mut MaterialResult,
) -> Result<Vec<&'a SkillHubPlan>, String> {
    let root = input.root_path;
    let mut materialized = Vec::new();
    for plan in input.skill_hub_plans {
        let mut leave = |reason| {
            result.left.push(LeftAlone {
                path: plan.dest_dir.clone(),
                reason,
            });
        };
        match at_hub_dest(ctx, input, plan)? {
            Place::Identical => {
                materialized.push(plan);
                continue;
            }
            Place::IdenticalUntracked => continue,
            Place::Left(reason) => {
                leave(reason);
                continue;
            }
            Place::Replace if !clear_for_replace(ctx, root, &plan.dest_dir, apply_id)? => {
                leave(LeftAloneReason::Modified);
                continue;
            }
            Place::Replace | Place::Free => {}
        }
        materialize_from_source(&join(&[root, &plan.dest_dir]), &plan.source_dir, input.mode)?;
        materialized.push(plan);
    }
    Ok(materialized)
}

/// The links, the skill folders, then the markers and provenance of what was translated.
pub fn write_material(
    ctx: &Ctx,
    scope: &str,
    input: &MaterialInput,
    plan: &MaterialPlan,
    apply_id: &str,
) -> Result<MaterialResult, String> {
    let root = input.root_path;
    let mut result = MaterialResult::default();
    apply_links(ctx, input, apply_id, &mut result)?;
    let materialized = apply_hub(ctx, input, apply_id, &mut result)?;

    for hub in materialized {
        let name = skill_name(hub);
        // The last skill of a name, as a `Map` built from the list keeps.
        let Some(skill) = input.extracted.skills.iter().rfind(|s| s.name == name) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let entry = marker_entry(&skill.plugin.to_value(), "skill", &name);
        let dest = join(&[root, &hub.dest_dir]);
        let meta = fs::symlink_metadata(&dest).map_err(|e| node_fs_error(&e, "lstat", &dest))?;
        // A link leads into the plugin's own folder, which is never written to.
        if !meta.file_type().is_symlink() {
            let mut hashed = entry.clone();
            hashed.insert("content_hash".into(), json!(hash_folder(&dest)?));
            write_marker(&dest, &hashed, true)?;
        }
        for path in [&hub.dest_dir, &hub.skill_md_path] {
            record_provenance(ctx, scope, root, path, &entry)?;
        }
    }
    for file in &plan.translated {
        write_marker(
            &dirname(&join(&[root, &file.relative_path])),
            &file.entry,
            file.relative_path.ends_with("/SKILL.md"),
        )?;
        record_provenance(ctx, scope, root, &file.relative_path, &file.entry)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_plugin_extract::{ExtractedPluginSkill, PluginTranslationSource};

    struct Dir(String);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("ht-material-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir.to_string_lossy().into_owned())
    }

    fn write(root: &str, path: &str, text: &str) {
        let full = join(&[root, path]);
        fs::create_dir_all(dirname(&full)).unwrap();
        fs::write(full, text).unwrap();
    }

    fn input<'a>(
        root: &'a str,
        mode: LinkMode,
        links: &'a [InstructionLink],
        hub: &'a [SkillHubPlan],
        extracted: &'a Extracted,
        planned: &'a [String],
    ) -> MaterialInput<'a> {
        MaterialInput {
            root_path: root,
            mode,
            links,
            skill_hub_plans: hub,
            extracted,
            extra_results: &[],
            portable_platforms: &[],
            target: SerializerTarget::Global,
            skill_cursor_mode: None,
            planned_paths: planned,
        }
    }

    fn source() -> PluginTranslationSource {
        PluginTranslationSource {
            plugin: "p".into(),
            marketplace: "m".into(),
            origin_ref: "p@m".into(),
            version: None,
        }
    }

    fn entry(name: &str, origin: &str) -> Entry {
        let mut entry = marker_entry(&source().to_value(), "command", name);
        entry.insert("origin_ref".into(), json!(origin));
        entry
    }

    fn with_ctx(f: impl FnOnce(&Ctx)) {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        db_rs::schema::initialize_schema(&conn, Default::default()).unwrap();
        let db = db_rs::connection::Db::from_connection(conn, ":memory:");
        let home = std::env::temp_dir().join(format!("ht-material-home-{}", std::process::id()));
        let home = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home.clone());
        f(&Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        });
        let _ = fs::remove_dir_all(&home);
    }

    fn run(ctx: &Ctx, input: &MaterialInput) -> Result<MaterialResult, String> {
        let plan = plan_material(input)?;
        write_material(ctx, "global", input, &plan, "apply")
    }

    fn left(path: &str, reason: LeftAloneReason) -> Vec<LeftAlone> {
        vec![LeftAlone {
            path: path.into(),
            reason,
        }]
    }

    #[test]
    fn links_leave_what_harnesstap_did_not_write() {
        let dir = temp("links");
        let root = dir.0.as_str();
        let none = Extracted::default();
        let links = vec![InstructionLink {
            path: ".claude/CLAUDE.md".into(),
            target: ".codex/AGENTS.md".into(),
        }];
        let dest = join(&[root, ".claude/CLAUDE.md"]);
        write(root, ".codex/AGENTS.md", "A");
        with_ctx(|ctx| {
            let sync = |mode| run(ctx, &input(root, mode, &links, &[], &none, &[])).unwrap();
            assert_eq!(sync(LinkMode::Copy), MaterialResult::default());
            assert_eq!(sync(LinkMode::Symlink).linked, [".claude/CLAUDE.md"]);
            assert_eq!(
                os_rs::read_link(&dest).unwrap().to_str(),
                Some("../.codex/AGENTS.md")
            );
            // The same link again: nothing to do, nothing to report.
            assert_eq!(sync(LinkMode::Symlink), MaterialResult::default());

            fs::remove_file(&dest).unwrap();
            write(root, ".claude/CLAUDE.md", "Mine.");
            assert_eq!(
                sync(LinkMode::Symlink).left,
                left(".claude/CLAUDE.md", LeftAloneReason::Unowned)
            );
            assert_eq!(fs::read_to_string(&dest).unwrap(), "Mine.");
            // The user's own file with the bytes of the shared one needs no link.
            write(root, ".claude/CLAUDE.md", "A");
            assert_eq!(sync(LinkMode::Symlink), MaterialResult::default());
            assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());

            fs::remove_file(&dest).unwrap();
            assert_eq!(sync(LinkMode::Clone).linked, [".claude/CLAUDE.md"]);
            assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&dest).unwrap(), "A");
        });
    }

    #[test]
    fn links_that_land_outside_a_project_are_refused() {
        let dir = temp("outside");
        let root = join(&[&dir.0, "project"]);
        let other = join(&[&dir.0, "other"]);
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&other).unwrap();
        os_rs::symlink(&other, join(&[&root, ".claude"])).unwrap();
        let none = Extracted::default();
        let links = vec![InstructionLink {
            path: ".claude/CLAUDE.md".into(),
            target: "AGENTS.md".into(),
        }];
        let mut project = input(&root, LinkMode::Symlink, &links, &[], &none, &[]);
        assert_eq!(check_project_links(&project), Ok(()));
        project.target = SerializerTarget::Project;
        assert_eq!(
            check_project_links(&project),
            Err(
                "Error: Refusing to materialize path outside root via symlink: .claude/CLAUDE.md"
                    .to_owned()
            )
        );
        project.mode = LinkMode::Copy;
        assert_eq!(check_project_links(&project), Ok(()));
        let global = input(&root, LinkMode::Symlink, &links, &[], &none, &[]);
        assert!(plan_material(&global).unwrap_err().starts_with(HELD_PREFIX));
    }

    #[test]
    fn skill_folders_are_replaced_only_when_unchanged_and_backed_up() {
        let dir = temp("hub");
        let root = dir.0.as_str();
        let source_dir = join(&[root, ".claude/plugins/cache/m/p/1/skills/s"]);
        write(&source_dir, "SKILL.md", "S");
        write(&source_dir, "deep/x.md", "X");
        let extracted = Extracted {
            skills: vec![ExtractedPluginSkill {
                name: "s".into(),
                source_dir: source_dir.clone(),
                plugin: source(),
            }],
            ..Extracted::default()
        };
        let hub = vec![SkillHubPlan {
            dest_dir: ".agents/skills/s".into(),
            source_dir: source_dir.clone(),
            skill_md_path: ".agents/skills/s/SKILL.md".into(),
        }];
        let dest = join(&[root, ".agents/skills/s"]);
        let marker = join(&[&dest, ".harnesstap"]);
        with_ctx(|ctx| {
            let sync = |mode| run(ctx, &input(root, mode, &[], &hub, &extracted, &[]));
            let backups = || {
                ctx.db
                    .conn
                    .query_row("SELECT count(*) FROM apply_removal_backups", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .unwrap()
            };
            let none = MaterialResult::default();
            assert_eq!(sync(LinkMode::Copy).unwrap(), none);
            assert_eq!(
                fs::read_to_string(join(&[&dest, "deep/x.md"])).unwrap(),
                "X"
            );
            let Marker::Ours(entries) = read_marker(&marker).unwrap() else {
                panic!("no marker");
            };
            assert_eq!(
                entries[0]["content_hash"],
                json!(hash_folder(&source_dir).unwrap())
            );

            // The plugin changed, the copy did not: replaced, each file backed up.
            write(&source_dir, "SKILL.md", "S2");
            assert_eq!(sync(LinkMode::Copy).unwrap(), none);
            assert_eq!(
                fs::read_to_string(join(&[&dest, "SKILL.md"])).unwrap(),
                "S2"
            );
            assert_eq!(backups(), 3);

            // The copy changed: left.
            write(&dest, "SKILL.md", "Mine.");
            for mode in [LinkMode::Copy, LinkMode::Symlink] {
                assert_eq!(
                    sync(mode).unwrap().left,
                    left(".agents/skills/s", LeftAloneReason::Modified)
                );
            }
            // A marker with no hash says nothing about changes.
            fs::write(
                &marker,
                marker_text(&[marker_entry(&source().to_value(), "skill", "s")]),
            )
            .unwrap();
            assert_eq!(
                sync(LinkMode::Copy).unwrap().left,
                left(".agents/skills/s", LeftAloneReason::Unverified)
            );
            fs::write(&marker, "not a marker").unwrap();
            assert_eq!(
                sync(LinkMode::Copy).unwrap().left,
                left(".agents/skills/s", LeftAloneReason::Unowned)
            );
            assert_eq!(backups(), 3);

            // A link leads into the plugin's folder, where no marker is written.
            fs::remove_dir_all(&dest).unwrap();
            for _ in 0..2 {
                assert_eq!(sync(LinkMode::Symlink).unwrap(), none);
            }
            assert_eq!(
                os_rs::read_link(&dest).unwrap().to_str(),
                Some(&*source_dir)
            );
            assert!(lstat_or_none(&marker).unwrap().is_none());
            // Recorded as HarnessTap's, so a copy may take its place.
            assert_eq!(sync(LinkMode::Copy).unwrap(), none);
            assert!(!fs::symlink_metadata(&dest).unwrap().is_symlink());

            // Nothing is copied from a folder with links in it.
            os_rs::symlink("SKILL.md", join(&[&source_dir, "link.md"])).unwrap();
            assert!(sync(LinkMode::Copy).unwrap_err().starts_with(HELD_PREFIX));
        });
    }

    #[test]
    fn markers_merge_and_never_replace_a_file_of_the_user() {
        let dir = temp("markers");
        let root = dir.0.as_str();
        let agents = join(&[root, ".codex/agents"]);
        let marker = join(&[&agents, ".harnesstap"]);
        let entries = || match read_marker(&marker).unwrap() {
            Marker::Ours(entries) => entries,
            _ => panic!("no marker"),
        };
        write(
            &agents,
            ".harnesstap",
            &marker_text(&[entry("old", "o@m"), entry("a", "x@m")]),
        );
        write_marker(&agents, &entry("a", "p@m"), false).unwrap();
        write_marker(&agents, &entry("b", "p@m"), false).unwrap();
        assert_eq!(
            entries(),
            [entry("old", "o@m"), entry("a", "p@m"), entry("b", "p@m")]
        );
        write_marker(&agents, &entry("c", "p@m"), true).unwrap();
        assert_eq!(entries(), [entry("c", "p@m")]);
        write(&agents, ".harnesstap", "Mine.");
        write_marker(&agents, &entry("a", "p@m"), false).unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(), "Mine.");

        let cache = join(&[root, ".claude/plugins/cache/m/p/1"]);
        fs::create_dir_all(&cache).unwrap();
        write_marker(&cache, &entry("a", "p@m"), true).unwrap();
        assert!(
            lstat_or_none(&join(&[&cache, ".harnesstap"]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn markers_are_read_as_json_parse_reads_them() {
        let dir = temp("read");
        let root = dir.0.as_str();
        let path = join(&[root, ".harnesstap"]);
        // `Ok(None)` for a file that is not ours, `Err` for one this port cannot print again.
        let read = |text: &str| {
            fs::write(&path, text).unwrap();
            read_marker(&path)
                .map(|marker| match marker {
                    Marker::Ours(entries) => Some(entries),
                    _ => None,
                })
                .map_err(|_| ())
        };
        assert_eq!(read("{}"), Ok(None));
        assert_eq!(read(r#"{"schema":"other","entries":[]}"#), Ok(None));
        assert_eq!(
            read(&format!(r#"{{"schema":"{MARKER_SCHEMA}"}}"#)),
            Ok(None)
        );
        let with = |entry: &str| {
            read(&format!(
                r#"{{"schema":"{MARKER_SCHEMA}","entries":[{entry}]}}"#
            ))
        };
        let count = |entry: &str| with(entry).map(|e| e.map(|e| e.len()));
        let base = r#""type":"c","name":"n","plugin":"p","marketplace":"m","origin_ref":"p@m""#;
        assert_eq!(with(&format!("{{{base},\"n\":1}}")), Err(()));
        assert_eq!(with(&format!("{{{base},\"7\":\"x\"}}")), Err(()));
        // The largest array index is 2^32 - 2.
        assert_eq!(with(&format!("{{{base},\"4294967294\":\"x\"}}")), Err(()));
        assert_eq!(
            count(&format!("{{{base},\"4294967295\":\"x\"}}")),
            Ok(Some(1))
        );
        assert_eq!(count(&format!("{{{base},\"07\":\"x\"}}")), Ok(Some(1)));
        assert_eq!(count(r#"{"type":"c","name":"n","n":1}"#), Ok(Some(0)));
        let repeated = with(&format!("{{{base},\"name\":\"z\"}}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            repeated[0].keys().collect::<Vec<_>>(),
            ["type", "name", "plugin", "marketplace", "origin_ref"]
        );
        assert_eq!(repeated[0]["name"], json!("z"));
        fs::remove_file(&path).unwrap();
        assert!(matches!(read_marker(&path), Ok(Marker::Missing)));
        os_rs::symlink("elsewhere", &path).unwrap();
        assert!(matches!(read_marker(&path), Ok(Marker::Foreign)));
    }
}

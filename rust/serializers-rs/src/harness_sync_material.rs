//! The writes a harness sync makes after `materializeFiles`: `applyInstructionLinks`,
//! `materializeSkillHubPlan` and `writeHarnessSyncPluginTranslationMarkers`.
//!
//! The original replaces whatever is at a link or skill folder destination (`rmSync` with
//! `recursive` and `force`), without an ownership check or a backup. Only the cases where that
//! removes nothing are ported: the destination is missing, or a link is already the identical
//! symlink. A translation marker is written only where none exists or the existing one is a
//! valid HarnessTap marker, and never inside a plugin cache. Everything else is held, so the
//! original answers. [`plan_material`] decides all of it before anything is written.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use harness_rs::instruction_links::{InstructionLink, LinkMode};
use harness_rs::resource_union::{resource_identity, to_portable_emit_resources};
use js_json_rs::JsonValue;
use models_rs::Ctx;
use models_rs::plugin_pin_materialization::{
    MaterializationInput, find_plugin_pin_resource_id_by_origin_ref,
    upsert_plugin_pin_materialization,
};
use serde_json::{Map, Value, json};

use crate::HELD_PREFIX;
use crate::applier::ApplyResult;
use crate::base::{SerializeOptions, SerializerTarget};
use crate::host_plugin_extract::Extracted;
use crate::host_plugin_material::SkillHubPlan;
use crate::js::{basename, dirname, join, relative, resolve};
use crate::platform_serializers::get_platform_serializer;

use crate::scanner::PLUGIN_TRANSLATION_SCHEMA as MARKER_SCHEMA;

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

#[derive(Debug, PartialEq)]
enum LinkWrite {
    Symlink { dest: String, target: String },
    Clone { dest: String, source: String },
}

#[derive(Debug, PartialEq)]
struct Provenance {
    relative_path: String,
    origin_ref: String,
    resource_type: String,
    resource_name: String,
}

/// The writes [`write_material`] makes, in the original's order.
#[derive(Debug, Default, PartialEq)]
pub struct MaterialPlan {
    links: Vec<LinkWrite>,
    hub: Vec<(String, String)>,
    /// Each marker path with the text it ends with.
    markers: Vec<(String, String)>,
    provenance: Vec<Provenance>,
}

fn in_plugin_cache(relative_path: &str) -> bool {
    relative_path.starts_with("plugins/cache/")
        || relative_path.contains("/plugins/cache/")
        || relative_path.starts_with(".harnesstap/cache/")
}

fn under(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

fn missing(path: &str) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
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

/// `readPluginTranslationMarker` when the file is a HarnessTap marker whose entries this port
/// rewrites exactly as `JSON.stringify` would; `Err` for anything else that exists.
fn read_marker(path: &str) -> Result<Option<Vec<Entry>>, ()> {
    if missing(path) {
        return Ok(None);
    }
    if !fs::symlink_metadata(path).map_err(|_| ())?.is_file() {
        return Err(());
    }
    let text = fs::read_to_string(path).map_err(|_| ())?;
    let JsonValue::Object(top) = js_json_rs::parse_bounded(&text)
        .ok_or(())?
        .map_err(|_| ())?
    else {
        return Err(());
    };
    let schema = top.iter().find(|(k, _)| k == "schema").map(|(_, v)| v);
    if !matches!(schema, Some(JsonValue::String(s)) if s == MARKER_SCHEMA) {
        return Err(());
    }
    let Some((_, JsonValue::Array(entries))) = top.iter().find(|(k, _)| k == "entries") else {
        return Err(());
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
            return Err(());
        }
        let mut out = Map::new();
        for (key, value) in fields {
            let JsonValue::String(s) = value else {
                return Err(());
            };
            out.insert(key.clone(), Value::String(s.clone()));
        }
        kept.push(out);
    }
    Ok(Some(kept))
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

/// The marker files in the order the original first writes them, each with its entries.
struct Markers<'a> {
    input: &'a MaterialInput<'a>,
    order: Vec<String>,
    entries: HashMap<String, Vec<Entry>>,
}

impl<'a> Markers<'a> {
    fn write(
        &mut self,
        marker_dir: &str,
        entry: Entry,
        exclusive: bool,
        hub_source: Option<&str>,
    ) -> Result<(), String> {
        let root = self.input.root_path;
        let marker_path = join(&[marker_dir, ".harnesstap"]);
        let relative_marker = relative(root, &marker_path);
        if in_plugin_cache(&relative_marker) || self.input.planned_paths.contains(&relative_marker)
        {
            return Err(held(
                "that would write a translation marker it does not own",
            ));
        }
        if hub_source.is_none()
            && self
                .input
                .skill_hub_plans
                .iter()
                .any(|plan| under(&marker_path, &join(&[root, &plan.dest_dir])))
        {
            return Err(held(
                "that would write a translation marker inside a skill folder copy",
            ));
        }
        if !self.entries.contains_key(&marker_path) {
            // After `materializeSkillHubPlan`, a skill folder's marker is the copied source's.
            let on_disk = match hub_source {
                Some(source) => join(&[source, ".harnesstap"]),
                None => marker_path.clone(),
            };
            let existing = read_marker(&on_disk)
                .map_err(|()| held("that would replace a file that is not a HarnessTap marker"))?;
            self.order.push(marker_path.clone());
            self.entries
                .insert(marker_path.clone(), existing.unwrap_or_default());
        }
        let current = self.entries.get_mut(&marker_path).expect("inserted above");
        if exclusive {
            *current = vec![entry];
            return Ok(());
        }
        let key = entry_key(&entry);
        match current.iter_mut().find(|prior| entry_key(prior) == key) {
            Some(prior) => *prior = entry,
            None => current.push(entry),
        }
        Ok(())
    }
}

fn marker_entry(plugin: &Value, resource_type: &str, name: &str) -> Entry {
    let mut entry = plugin.as_object().cloned().unwrap_or_default();
    entry.insert("type".into(), json!(resource_type));
    entry.insert("name".into(), json!(name));
    entry
}

fn provenance(relative_path: &str, entry: &Entry) -> Provenance {
    let s = |k: &str| {
        entry
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Provenance {
        relative_path: relative_path.replace('\\', "/"),
        origin_ref: s("origin_ref"),
        resource_type: s("type"),
        resource_name: s("name"),
    }
}

fn plan_links(input: &MaterialInput) -> Result<Vec<LinkWrite>, String> {
    let root = input.root_path;
    let mut writes = Vec::new();
    if input.mode == LinkMode::Copy {
        return Ok(writes);
    }
    for link in input.links {
        let dest = join(&[root, &link.path]);
        let canonical = join(&[root, &link.target]);
        if input.planned_paths.contains(&link.path) {
            return Err(held("that would link over a file it also writes"));
        }
        match input.mode {
            LinkMode::Symlink => {
                let target = match relative(&dirname(&dest), &canonical) {
                    rel if rel.is_empty() => basename(&canonical).to_owned(),
                    rel => rel,
                };
                let identical = fs::symlink_metadata(&dest)
                    .is_ok_and(|m| m.file_type().is_symlink())
                    && fs::read_link(&dest).is_ok_and(|t| t.to_str() == Some(target.as_str()));
                if identical {
                    continue;
                }
                if !missing(&dest) {
                    return Err(held("that would replace an instruction file with a link"));
                }
                writes.push(LinkWrite::Symlink { dest, target });
            }
            LinkMode::Clone => {
                if !missing(&dest) {
                    return Err(held("that would replace an instruction file with a clone"));
                }
                let canonical_ok = match fs::symlink_metadata(&canonical) {
                    Ok(meta) => meta.is_file(),
                    Err(_) => input.planned_paths.contains(&link.target),
                };
                if !canonical_ok {
                    return Err(held("that would clone an instruction file it cannot copy"));
                }
                writes.push(LinkWrite::Clone {
                    dest,
                    source: canonical,
                });
            }
            LinkMode::Copy => unreachable!("returned above"),
        }
    }
    Ok(writes)
}

/// Every hold and every write, decided before anything is written.
pub fn plan_material(input: &MaterialInput) -> Result<MaterialPlan, String> {
    let root = input.root_path;
    let links = plan_links(input)?;

    let mut hub = Vec::new();
    for plan in input.skill_hub_plans {
        if input.mode == LinkMode::Symlink {
            return Err(held(
                "that would link a plugin skill folder into the plugin cache",
            ));
        }
        let dest = join(&[root, &plan.dest_dir]);
        if !missing(&dest) {
            return Err(held("that would replace a skill folder"));
        }
        if !fs::symlink_metadata(&plan.source_dir).is_ok_and(|m| m.is_dir())
            || !plain_tree(Path::new(&plan.source_dir))
        {
            return Err(held(
                "that would copy a plugin skill folder with links in it",
            ));
        }
        if input
            .planned_paths
            .iter()
            .any(|p| under(p, &plan.dest_dir.replace('\\', "/")))
        {
            return Err(held("that would write files inside a skill folder copy"));
        }
        hub.push((dest, plan.source_dir.clone()));
    }

    let mut markers = Markers {
        input,
        order: Vec::new(),
        entries: HashMap::new(),
    };
    let mut provenances = Vec::new();
    for plan in input.skill_hub_plans {
        let skill_name = plan
            .dest_dir
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        let Some(skill) = input.extracted.skills.iter().find(|s| s.name == skill_name) else {
            continue;
        };
        if skill_name.is_empty() {
            continue;
        }
        let entry = marker_entry(&skill.plugin.to_value(), "skill", &skill_name);
        markers.write(
            &join(&[root, &plan.dest_dir]),
            entry.clone(),
            true,
            Some(&plan.source_dir),
        )?;
        provenances.push(provenance(&plan.dest_dir, &entry));
        provenances.push(provenance(&plan.skill_md_path, &entry));
    }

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
                let entry = marker_entry(&plugin.to_value(), resource_type, name);
                let marker_dir = dirname(&join(&[root, &relative_path]));
                markers.write(
                    &marker_dir,
                    entry.clone(),
                    relative_path.ends_with("/SKILL.md"),
                    None,
                )?;
                provenances.push(provenance(&relative_path, &entry));
            }
        }
    }
    let marker_files = markers
        .order
        .iter()
        .map(|path| (path.clone(), marker_text(&markers.entries[path])))
        .collect();
    Ok(MaterialPlan {
        links,
        hub,
        markers: marker_files,
        provenance: provenances,
    })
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

/// Make the writes [`plan_material`] decided, then record each translated file's provenance.
pub fn write_material(
    ctx: &Ctx,
    scope: &str,
    root_path: &str,
    plan: &MaterialPlan,
) -> Result<(), String> {
    for link in &plan.links {
        match link {
            LinkWrite::Symlink { dest, target } => {
                fs::create_dir_all(dirname(dest)).map_err(|e| e.to_string())?;
                std::os::unix::fs::symlink(target, dest).map_err(|e| e.to_string())?;
            }
            LinkWrite::Clone { dest, source } => {
                copy_tree(Path::new(source), Path::new(dest)).map_err(|e| e.to_string())?;
            }
        }
    }
    for (dest, source) in &plan.hub {
        fs::create_dir_all(dirname(dest)).map_err(|e| e.to_string())?;
        copy_tree(Path::new(&resolve(&[source])), Path::new(dest)).map_err(|e| e.to_string())?;
    }
    for (path, text) in &plan.markers {
        fs::create_dir_all(dirname(path)).map_err(|e| e.to_string())?;
        fs::write(path, text).map_err(|e| e.to_string())?;
    }
    for record in &plan.provenance {
        let pin_id = find_plugin_pin_resource_id_by_origin_ref(ctx, &record.origin_ref)
            .map_err(|e| e.to_string())?;
        upsert_plugin_pin_materialization(
            ctx,
            &MaterializationInput {
                scope,
                root_path,
                relative_path: &record.relative_path,
                origin_ref: &record.origin_ref,
                resource_type: &record.resource_type,
                resource_name: &record.resource_name,
                plugin_pin_resource_id: pin_id.as_deref(),
            },
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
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

    fn reason(result: Result<MaterialPlan, String>) -> String {
        result
            .unwrap_err()
            .strip_prefix(&format!("{HELD_PREFIX}harness sync "))
            .unwrap()
            .to_owned()
    }

    fn link() -> Vec<InstructionLink> {
        vec![InstructionLink {
            path: ".claude/CLAUDE.md".into(),
            target: ".codex/AGENTS.md".into(),
        }]
    }

    #[test]
    fn links_are_written_only_over_nothing_or_the_same_link() {
        let dir = temp("links");
        let root = dir.0.as_str();
        let none = Extracted::default();
        let links = link();
        let plan = |mode, planned: &[String]| {
            plan_material(&input(root, mode, &links, &[], &none, planned))
        };
        assert_eq!(plan(LinkMode::Copy, &[]), Ok(MaterialPlan::default()));
        assert_eq!(
            plan(LinkMode::Symlink, &[]).unwrap().links,
            vec![LinkWrite::Symlink {
                dest: join(&[root, ".claude/CLAUDE.md"]),
                target: "../.codex/AGENTS.md".into(),
            }]
        );
        assert_eq!(
            reason(plan(LinkMode::Clone, &[])),
            "that would clone an instruction file it cannot copy"
        );
        let planned = vec![".codex/AGENTS.md".to_owned()];
        assert_eq!(
            plan(LinkMode::Clone, &planned).unwrap().links,
            vec![LinkWrite::Clone {
                dest: join(&[root, ".claude/CLAUDE.md"]),
                source: join(&[root, ".codex/AGENTS.md"]),
            }]
        );
        let over_own = vec![".claude/CLAUDE.md".to_owned()];
        assert_eq!(
            reason(plan(LinkMode::Symlink, &over_own)),
            "that would link over a file it also writes"
        );

        fs::create_dir_all(join(&[root, ".claude"])).unwrap();
        let dest = join(&[root, ".claude/CLAUDE.md"]);
        std::os::unix::fs::symlink("../.codex/AGENTS.md", &dest).unwrap();
        assert_eq!(plan(LinkMode::Symlink, &[]), Ok(MaterialPlan::default()));
        fs::remove_file(&dest).unwrap();
        std::os::unix::fs::symlink("../elsewhere.md", &dest).unwrap();
        assert_eq!(
            reason(plan(LinkMode::Symlink, &[])),
            "that would replace an instruction file with a link"
        );
        fs::remove_file(&dest).unwrap();
        write(root, ".claude/CLAUDE.md", "Mine.");
        assert_eq!(
            reason(plan(LinkMode::Symlink, &[])),
            "that would replace an instruction file with a link"
        );
        write(root, ".codex/AGENTS.md", "Shared.");
        assert_eq!(
            reason(plan(LinkMode::Clone, &[])),
            "that would replace an instruction file with a clone"
        );
        fs::remove_file(&dest).unwrap();
        assert_eq!(plan(LinkMode::Clone, &[]).unwrap().links.len(), 1);
        // A target that is the link's own folder links to its name (`|| basename(canonical)`).
        let parent = vec![InstructionLink {
            path: "a/CLAUDE.md".into(),
            target: "a".into(),
        }];
        assert_eq!(
            plan_material(&input(root, LinkMode::Symlink, &parent, &[], &none, &[]))
                .unwrap()
                .links,
            vec![LinkWrite::Symlink {
                dest: join(&[root, "a/CLAUDE.md"]),
                target: "a".into(),
            }]
        );
        fs::remove_file(join(&[root, ".codex/AGENTS.md"])).unwrap();
        std::os::unix::fs::symlink("elsewhere.md", join(&[root, ".codex/AGENTS.md"])).unwrap();
        assert_eq!(
            reason(plan(LinkMode::Clone, &planned)),
            "that would clone an instruction file it cannot copy"
        );
    }

    fn source() -> PluginTranslationSource {
        PluginTranslationSource {
            plugin: "p".into(),
            marketplace: "m".into(),
            origin_ref: "p@m".into(),
            version: None,
        }
    }

    #[test]
    fn skill_folders_are_copied_only_over_nothing_and_never_linked() {
        let dir = temp("hub");
        let root = dir.0.as_str();
        let cache = join(&[root, ".claude/plugins/cache/m/p/1/skills/s"]);
        write(root, ".claude/plugins/cache/m/p/1/skills/s/SKILL.md", "S");
        let extracted = Extracted {
            skills: vec![ExtractedPluginSkill {
                name: "s".into(),
                source_dir: cache.clone(),
                plugin: source(),
            }],
            ..Extracted::default()
        };
        let hub = vec![SkillHubPlan {
            dest_dir: ".agents/skills/s".into(),
            source_dir: cache.clone(),
            skill_md_path: ".agents/skills/s/SKILL.md".into(),
        }];
        let plan = |mode, planned: &[String]| {
            plan_material(&input(root, mode, &[], &hub, &extracted, planned))
        };
        let marker = join(&[root, ".agents/skills/s/.harnesstap"]);
        let planned = plan(LinkMode::Copy, &[]).unwrap();
        assert_eq!(
            planned.hub,
            vec![(join(&[root, ".agents/skills/s"]), cache.clone())]
        );
        assert_eq!(planned.markers.len(), 1);
        assert_eq!(planned.markers[0].0, marker);
        assert!(planned.markers[0].1.contains("\"origin_ref\": \"p@m\""));
        assert_eq!(
            planned
                .provenance
                .iter()
                .map(|p| p.relative_path.as_str())
                .collect::<Vec<_>>(),
            [".agents/skills/s", ".agents/skills/s/SKILL.md"]
        );
        assert_eq!(plan(LinkMode::Clone, &[]).unwrap().hub.len(), 1);
        assert_eq!(
            reason(plan(LinkMode::Symlink, &[])),
            "that would link a plugin skill folder into the plugin cache"
        );
        let inside = vec![".agents/skills/s/extra.md".to_owned()];
        assert_eq!(
            reason(plan(LinkMode::Copy, &inside)),
            "that would write files inside a skill folder copy"
        );

        write(&cache, ".harnesstap", "not json");
        assert_eq!(
            reason(plan(LinkMode::Copy, &[])),
            "that would replace a file that is not a HarnessTap marker"
        );
        fs::remove_file(join(&[&cache, ".harnesstap"])).unwrap();
        std::os::unix::fs::symlink("SKILL.md", join(&[&cache, "link.md"])).unwrap();
        assert_eq!(
            reason(plan(LinkMode::Copy, &[])),
            "that would copy a plugin skill folder with links in it"
        );
        fs::remove_file(join(&[&cache, "link.md"])).unwrap();
        write(root, ".agents/skills/s/SKILL.md", "Mine.");
        assert_eq!(
            reason(plan(LinkMode::Copy, &[])),
            "that would replace a skill folder"
        );
    }

    fn entry(name: &str, origin: &str) -> Entry {
        let mut entry = marker_entry(&source().to_value(), "command", name);
        entry.insert("origin_ref".into(), json!(origin));
        entry
    }

    #[test]
    fn markers_merge_into_valid_markers_only_and_never_inside_a_cache() {
        let dir = temp("markers");
        let root = dir.0.as_str();
        let none = Extracted::default();
        let planned = vec![".codex/prompts/.harnesstap".to_owned()];
        let input = input(root, LinkMode::Copy, &[], &[], &none, &planned);
        let mut markers = Markers {
            input: &input,
            order: Vec::new(),
            entries: HashMap::new(),
        };
        let prompts = join(&[root, ".codex/prompts"]);
        assert_eq!(
            markers
                .write(&prompts, entry("a", "p@m"), false, None)
                .map_err(|e| reason(Err(e))),
            Err("that would write a translation marker it does not own".to_owned())
        );
        let cache = join(&[root, ".claude/plugins/cache/m/p/1"]);
        assert!(
            markers
                .write(&cache, entry("a", "p@m"), false, None)
                .is_err()
        );

        let agents = join(&[root, ".codex/agents"]);
        write(
            root,
            ".codex/agents/.harnesstap",
            &marker_text(&[entry("old", "o@m"), entry("a", "x@m")]),
        );
        markers
            .write(&agents, entry("a", "p@m"), false, None)
            .unwrap();
        markers
            .write(&agents, entry("b", "p@m"), false, None)
            .unwrap();
        assert_eq!(
            markers.entries[&join(&[&agents, ".harnesstap"])],
            vec![entry("old", "o@m"), entry("a", "p@m"), entry("b", "p@m")]
        );
        markers
            .write(&agents, entry("c", "p@m"), true, None)
            .unwrap();
        assert_eq!(
            markers.entries[&join(&[&agents, ".harnesstap"])],
            vec![entry("c", "p@m")]
        );
        assert_eq!(markers.order, vec![join(&[&agents, ".harnesstap"])]);

        let held = |text: &str| {
            write(root, "x/.harnesstap", text);
            read_marker(&join(&[root, "x/.harnesstap"]))
        };
        assert_eq!(held("{}"), Err(()));
        assert_eq!(held(r#"{"schema":"other","entries":[]}"#), Err(()));
        assert_eq!(held(&format!(r#"{{"schema":"{MARKER_SCHEMA}"}}"#)), Err(()));
        let with = |entry: &str| {
            held(&format!(
                r#"{{"schema":"{MARKER_SCHEMA}","entries":[{entry}]}}"#
            ))
        };
        let base = r#""type":"c","name":"n","plugin":"p","marketplace":"m","origin_ref":"p@m""#;
        assert_eq!(with(&format!("{{{base},\"n\":1}}")), Err(()));
        assert_eq!(with(&format!("{{{base},\"7\":\"x\"}}")), Err(()));
        // The largest array index is 2^32 - 2.
        assert_eq!(with(&format!("{{{base},\"4294967294\":\"x\"}}")), Err(()));
        let not_index = with(&format!("{{{base},\"4294967295\":\"x\"}}"));
        assert_eq!(not_index.map(|e| e.map(|e| e.len())), Ok(Some(1)));
        let repeated = with(&format!("{{{base},\"name\":\"z\"}}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            repeated[0]
                .iter()
                .map(|(k, v)| format!("{k}={}", v.as_str().unwrap()))
                .collect::<Vec<_>>(),
            [
                "type=c",
                "name=z",
                "plugin=p",
                "marketplace=m",
                "origin_ref=p@m"
            ]
        );
        assert_eq!(
            with(r#"{"type":"c","name":"n","n":1}"#),
            Ok(Some(Vec::new()))
        );
        assert_eq!(
            with(&format!("{{{base},\"07\":\"x\"}}")).map(|e| e.map(|e| e.len())),
            Ok(Some(1))
        );
        fs::remove_file(join(&[root, "x/.harnesstap"])).unwrap();
        assert_eq!(read_marker(&join(&[root, "x/.harnesstap"])), Ok(None));
        std::os::unix::fs::symlink("elsewhere", join(&[root, "x/.harnesstap"])).unwrap();
        assert_eq!(read_marker(&join(&[root, "x/.harnesstap"])), Err(()));
    }

    #[test]
    fn writes_make_links_copies_and_markers() {
        let dir = temp("write");
        let root = dir.0.as_str();
        write(root, "src/s/SKILL.md", "S");
        write(root, "src/s/deep/x.md", "X");
        write(root, ".codex/AGENTS.md", "A");
        let plan = MaterialPlan {
            links: vec![
                LinkWrite::Symlink {
                    dest: join(&[root, ".claude/CLAUDE.md"]),
                    target: "../.codex/AGENTS.md".into(),
                },
                LinkWrite::Clone {
                    dest: join(&[root, "GEMINI.md"]),
                    source: join(&[root, ".codex/AGENTS.md"]),
                },
            ],
            hub: vec![(join(&[root, ".agents/skills/s"]), join(&[root, "src/s"]))],
            markers: vec![(join(&[root, ".agents/skills/s/.harnesstap"]), "M\n".into())],
            provenance: Vec::new(),
        };
        let db = db_rs::connection::Db::from_connection(
            {
                let conn = rusqlite::Connection::open_in_memory().unwrap();
                db_rs::schema::initialize_schema(&conn, Default::default()).unwrap();
                conn
            },
            ":memory:",
        );
        let env = |_: &str| None;
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &models_rs::SystemClock,
            ids: &models_rs::UlidIds,
        };
        write_material(&ctx, "global", root, &plan).unwrap();
        let read = |p: &str| fs::read_to_string(join(&[root, p])).unwrap();
        assert_eq!(
            fs::read_link(join(&[root, ".claude/CLAUDE.md"]))
                .unwrap()
                .to_str(),
            Some("../.codex/AGENTS.md")
        );
        assert_eq!(read(".claude/CLAUDE.md"), "A");
        assert!(
            !fs::symlink_metadata(join(&[root, "GEMINI.md"]))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(read("GEMINI.md"), "A");
        assert_eq!(read(".agents/skills/s/SKILL.md"), "S");
        assert_eq!(read(".agents/skills/s/deep/x.md"), "X");
        assert_eq!(read(".agents/skills/s/.harnesstap"), "M\n");

        // An error once the writes have started is the file system's, as the original throws it.
        let again = MaterialPlan {
            links: vec![LinkWrite::Symlink {
                dest: join(&[root, "GEMINI.md"]),
                target: ".codex/AGENTS.md".into(),
            }],
            ..MaterialPlan::default()
        };
        assert_eq!(
            write_material(&ctx, "global", root, &again),
            Err("File exists (os error 17)".to_owned())
        );
    }
}

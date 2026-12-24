//! `POST /v1/import/preview` and `POST /v1/import` (`src/agent/parity-handlers/import.ts`): the
//! resources of a project folder, a skill package (`resolveSkillPackageCheckout`), or a project
//! as a new plugin (`src/services/plugin-from-project.ts`).
//!
//! An import is one transaction. A plugin source that leads outside its folder and a package
//! whose skills hold links are refused (ADR-028).

use std::path::Path;

use db_rs::paths::{harnesstap_dir, posix_join, posix_resolve};
use emit_rs::js::trim;
use harness_rs::project_identity::{
    Identity, ensure_project_for_root, move_to_origin, project_name_from_url,
    resolve_project_identity,
};
use harness_rs::scanner::detect_platforms;
use js_json_rs::JsonValue;
use models_rs::Ctx as Model;
use models_rs::resource::{ConflictPolicy, find_resource_by_key};
use plugin_model_rs::composition::{AddAttachment, add_plugin_attachment};
use plugin_model_rs::profile::is_profile_plugin;
use plugin_model_rs::{
    CreatePluginInput, Plugin, add_resource_to_plugin, create_plugin, delete_plugin, get_plugin,
    get_plugin_resources,
};
use serde_json::{Value, json};
use serializers_rs::HELD_PREFIX;
use serializers_rs::plugin_source::{scan_plugin_source, take_refusal};
use serializers_rs::scan_persist::{
    PersistScanOptions, persist_merged_project_scan, persist_plugin_source_scan_results,
};
use serializers_rs::scanner::{
    drop_harness_skills_duplicating_plugin_source, has_plugin_source_layout,
    has_shared_project_resource_files, is_plugin_source_path, scan_project_with_plugin_source,
};

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::git::{self, Staged};
use crate::host_plugin_source::Host;
use crate::library_plugins::library_unavailable;
use crate::resource_sync::SidecarHost;
use crate::skill_discovery::{Skill, Within, discover, has_link};
use crate::skill_package::{Import, Package, read_import};
use crate::{Ctx, Request, Response, Target};

const NOTHING_FOUND: &str = "No harness resources found in this directory.";

enum Kind {
    Scan {
        root: String,
    },
    Add {
        source: String,
    },
    FromProject {
        root: String,
        name: String,
        description: Option<String>,
    },
}

struct Input {
    kind: Kind,
    overwrite: bool,
    attach_profile: Option<String>,
}

fn invalid(message: &str) -> Response {
    Response::json(400, &json!({ "error": "invalid_body", "message": message }))
}

/// `parseBody`, with `requireExistingDir`.
fn parse(request: &Request) -> Result<Input, Response> {
    let body = match request_json(request) {
        Some(body @ JsonValue::Object(_)) => body,
        _ => return Err(Response::json(400, &json!({ "error": "invalid_body" }))),
    };
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(text)) if !trim(text).is_empty() => Some(trim(text).to_owned()),
        _ => None,
    };
    let required = |key: &str| text(key).ok_or_else(|| invalid(&format!("{key} is required")));
    let folder = || {
        let asked = required("projectPath")?;
        let root = posix_resolve(&crate::process::cwd(), &asked);
        if !Path::new(&root).is_dir() {
            return Err(invalid(&format!("No such directory: {asked}")));
        }
        Ok(root)
    };
    let kind = match body.get("kind") {
        Some(JsonValue::String(kind)) => kind.clone(),
        _ => String::new(),
    };
    if !matches!(kind.as_str(), "scan" | "add" | "from_project") {
        return Err(invalid("kind must be scan, add, or from_project"));
    }
    let overwrite = match body.get("conflictPolicy") {
        None => false,
        Some(JsonValue::String(policy)) if policy == "skip" => false,
        Some(JsonValue::String(policy)) if policy == "overwrite" => true,
        Some(_) => return Err(invalid("conflictPolicy must be skip or overwrite")),
    };
    let attach_profile = text("attachProfile");
    if attach_profile.is_none() && body.get("attachProfile").is_some() {
        return Err(invalid("attachProfile must be a non-empty string"));
    }
    let kind = match kind.as_str() {
        "scan" => Kind::Scan { root: folder()? },
        "add" => Kind::Add {
            source: required("source")?,
        },
        _ => {
            required("projectPath")?;
            let name = required("name")?;
            let description = match body.get("description") {
                None => None,
                Some(JsonValue::String(text)) => Some(text.clone()),
                Some(_) => return Err(invalid("description must be a string")),
            };
            Kind::FromProject {
                root: folder()?,
                name,
                description,
            }
        }
    };
    Ok(Input {
        kind,
        overwrite,
        attach_profile,
    })
}

pub(crate) fn handle_import(request: &Request, target: &Target, ctx: &Ctx) -> Response {
    let preview = target.pathname.ends_with("/preview");
    if !preview && crate::switch::in_progress(ctx) {
        return crate::switch::busy();
    }
    let input = match parse(request) {
        Ok(input) => input,
        Err(answer) => return answer,
    };
    let Ok(db) = open_library(ctx.env) else {
        return library_unavailable();
    };
    let mctx = model(&db, ctx.env);
    let done = if preview {
        refusing(|| preview_import(ctx, &mctx, &input.kind)).map(|answer| (200, answer))
    } else {
        commit(ctx, &mctx, &input).map(|answer| (201, answer))
    };
    match done {
        Ok((status, answer)) => Response::json(status, &answer),
        Err(message) => failed(&message, preview),
    }
}

/// `mapImportError`.
fn failed(message: &str, preview: bool) -> Response {
    let message = message.strip_prefix("Error: ").unwrap_or(message);
    let (status, code) = if message.starts_with("Resource conflict:") {
        (409, "resource_conflict")
    } else if message.starts_with("Plugin already exists:") {
        (409, "plugin_exists")
    } else if message.starts_with("Profile not found:") {
        (404, "not_found")
    } else if preview {
        (400, "preview_failed")
    } else {
        (400, "import_failed")
    };
    let message = if message.starts_with(HELD_PREFIX) {
        "The folder holds a resource that HarnessTap cannot read."
    } else {
        message
    };
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// `work`, whose result does not count when it met a plugin source that leads outside its folder.
fn refusing<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    take_refusal();
    let done = work();
    match take_refusal() {
        Some(message) => Err(message),
        None => done,
    }
}

/// What a folder is scanned as.
enum Folder {
    PluginSource,
    Project,
    Nothing,
}

fn folder(root: &str) -> Result<Folder, String> {
    let source = is_plugin_source_path(root);
    Ok(
        if !detect_platforms(root).is_empty() || has_shared_project_resource_files(root)? {
            Folder::Project
        } else if source {
            Folder::PluginSource
        } else {
            Folder::Nothing
        },
    )
}

fn answer(kind: &str, items: Vec<Value>, warning: &str, conflicts: Vec<Value>) -> Value {
    json!({
        "kind": kind,
        "totalImports": items.len(),
        "warnings": if items.is_empty() { vec![warning] } else { vec![] },
        "conflicts": conflicts,
        "items": items,
        "pluginExists": false,
    })
}

fn rows(result: &Value) -> impl Iterator<Item = &Value> {
    result["resources"].as_array().into_iter().flatten()
}

/// `ImportPreviewItem`, from the plugin or the harness `owner` names.
fn item(resource: &Value, owner: Option<(&str, &Value)>) -> Value {
    let mut item = json!({ "type": resource["type"], "name": resource["name"] });
    if resource["description"].is_string() {
        item["description"] = resource["description"].clone();
    }
    if let Some((key, owner)) = owner {
        item[key] = owner.clone();
    }
    item
}

fn preview_import(ctx: &Ctx, mctx: &Model, kind: &Kind) -> Result<Value, String> {
    match kind {
        Kind::Scan { root } => preview_scan(mctx, root),
        Kind::Add { source } => {
            let package = SkillSource::open(ctx, source)?;
            let items = package
                .skills
                .iter()
                .map(|skill| {
                    json!({
                        "type": "skill",
                        "name": skill.name,
                        "description": skill.description,
                        "category": skill.category,
                    })
                })
                .collect();
            let mut found = answer("add", items, "", Vec::new());
            found["namespace"] = json!(package.label);
            Ok(found)
        }
        Kind::FromProject { root, name, .. } => preview_from_project(mctx, root, name),
    }
}

fn preview_scan(mctx: &Model, root: &str) -> Result<Value, String> {
    let of_plugin = |plugin: &Value| -> Vec<Value> {
        rows(plugin)
            .map(|r| item(r, Some(("pluginName", &plugin["plugin_name"]))))
            .collect()
    };
    match folder(root)? {
        Folder::Nothing => {
            let warning = format!("No harness resources found in this directory ({root}).");
            Ok(answer("scan", Vec::new(), &warning, Vec::new()))
        }
        Folder::PluginSource => {
            let imports = scan_plugin_source(root, mctx.clock)?;
            let items = imports.iter().flat_map(of_plugin).collect();
            Ok(answer("scan", items, NOTHING_FOUND, Vec::new()))
        }
        Folder::Project => {
            let (raw, plugin) = scan_project_with_plugin_source(mctx, root, None)?;
            let harness = drop_harness_skills_duplicating_plugin_source(raw, &plugin)?;
            let mut items = Vec::new();
            for result in &harness {
                let platform = json!(result.platform_id);
                let owner = Some(("platformId", &platform));
                items.extend(result.resources.iter().map(|r| item(r, owner)));
            }
            items.extend(plugin.iter().flat_map(of_plugin));
            let mut conflicts = Vec::new();
            let incoming = harness.iter().flat_map(|result| &result.resources);
            for resource in incoming.chain(plugin.iter().flat_map(rows)) {
                let text = |key: &str| resource[key].as_str().unwrap_or("");
                let (kind, name) = (text("type"), text("name"));
                let held = find_resource_by_key(mctx, kind, name, text("namespace"))?;
                if held.is_some_and(|h| !h.content.is_empty() && h.content != text("content")) {
                    conflicts.push(json!({ "type": kind, "name": name }));
                }
            }
            Ok(answer("scan", items, NOTHING_FOUND, conflicts))
        }
    }
}

/// `previewPluginFromProject`.
fn preview_from_project(mctx: &Model, root: &str, name: &str) -> Result<Value, String> {
    let existing = get_plugin(mctx, name)?;
    let (harness, plugin) = scan_project_with_plugin_source(mctx, root, None)?;
    let scanned: Vec<&Value> = harness
        .iter()
        .flat_map(|result| &result.resources)
        .chain(plugin.iter().flat_map(rows))
        .collect();
    let attached = match &existing {
        Some(plugin) => get_plugin_resources(mctx, &plugin.id)?,
        None => Vec::new(),
    };
    let (mut items, mut conflicts, mut held) = (Vec::new(), Vec::new(), Vec::new());
    for resource in &scanned {
        let same = attached.iter().map(|a| &a.resource).find(|row| {
            resource["name"] == row.name.as_str() && resource["type"] == row.resource_type.as_str()
        });
        match same {
            None => items.push(item(resource, None)),
            Some(row) if resource["content"] != row.content.as_str() => {
                conflicts.push(json!({ "type": row.resource_type, "name": row.name }));
                held.push(json!({
                    "type": row.resource_type,
                    "name": row.name,
                    "description": row.description,
                }));
            }
            Some(_) => {}
        }
    }
    items.extend(held);
    let mut found = answer("from_project", items, NOTHING_FOUND, conflicts);
    found["totalImports"] = json!(scanned.len());
    if !scanned.is_empty() {
        found["warnings"] = json!([]);
    }
    found["pluginExists"] = json!(existing.is_some());
    Ok(found)
}

/// `resolveSkillPackageCheckout`: a skill package, read before it replaces its cache folder.
struct SkillSource {
    label: String,
    git: Option<(String, Staged)>,
    /// The folder the package has once it is in place.
    root: String,
    skills: Vec<Skill>,
}

/// `resolveRemoteSource` of a source that is no folder: its label and URL.
fn remote(source: &str) -> Option<(String, String)> {
    let word = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    if let Some((owner, repo)) = source.split_once('/')
        && word(owner)
        && word(repo)
    {
        let url = format!("https://github.com/{owner}/{repo}.git");
        return Some((source.to_owned(), url));
    }
    let known = ["git@", "http://", "https://"];
    if !known.iter().any(|start| source.starts_with(start)) {
        return None;
    }
    let label = project_name_from_url(source);
    let mut parts = label.split('/');
    if !(parts.next().is_some_and(word) && parts.next().is_some_and(word)) {
        return None;
    }
    let url = if source.ends_with(".git") {
        source.to_owned()
    } else {
        format!("{}.git", source.strip_suffix('/').unwrap_or(source))
    };
    Some((label, url))
}

/// The folder the package of a clone URL is cached in: `owner/repo` for GitHub. Any other names its
/// host and its whole path, so that no two repositories share one.
fn cache_folder(url: &str) -> Option<String> {
    let (host, path) = match url.strip_prefix("git@") {
        Some(rest) => rest.split_once(':')?,
        None => {
            let (authority, path) = url.split_once("://")?.1.split_once('/')?;
            (authority.rsplit('@').next()?, path)
        }
    };
    let path = path.trim_start_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let word = |b: u8| b.is_ascii_alphanumeric() || b"_.-".contains(&b);
    let host_name = |b: u8| word(b) || b":[]".contains(&b);
    let parts: Vec<&str> = path.split('/').collect();
    // The folders of a refresh end so.
    let reserved = [".incoming", ".previous"].iter().any(|e| path.ends_with(e));
    let known = |part: &&str| !matches!(*part, "" | "." | "..") && part.bytes().all(word);
    if reserved || host.is_empty() || !host.bytes().all(host_name) || !parts.iter().all(known) {
        return None;
    }
    if matches!(host, "github.com" | "www.github.com") {
        return (parts.len() == 2).then(|| path.to_owned());
    }
    Some(format!("@{host}/{}", path.replace('/', "%2F")))
}

impl SkillSource {
    fn open(ctx: &Ctx, source: &str) -> Result<SkillSource, String> {
        if Path::new(source).exists() {
            let root = posix_resolve(&crate::process::cwd(), source);
            let label = root.rsplit('/').next().unwrap_or("").to_owned();
            let skills = package_skills(&root, &root)?;
            return Ok(SkillSource {
                label,
                git: None,
                root,
                skills,
            });
        }
        let (label, url) = remote(source).ok_or_else(|| {
            format!("Unrecognized source \"{source}\". Use owner/repo, a Git URL, or a local path.")
        })?;
        let folder = cache_folder(&url)
            .ok_or_else(|| format!("Invalid source: {}", crate::clone::without_user(&url)))?;
        SkillSource::fetch(ctx, label, &folder, url)
    }

    fn fetch(ctx: &Ctx, label: String, folder: &str, url: String) -> Result<SkillSource, String> {
        let dir = harnesstap_dir(ctx.env);
        let root = posix_join(&[&dir, "cache", "sources", folder]);
        let staged = git::stage(ctx.env, &url, None, &dir, &root)?;
        let skills = package_skills(&staged.root(), &root)?;
        Ok(SkillSource {
            label,
            git: Some((url, staged)),
            root,
            skills,
        })
    }

    /// What the import stores, read whole before the first write.
    fn read(&self) -> Result<Import<'_>, String> {
        let staged = self.git.as_ref().map(|(_, staged)| staged.root());
        let package = Package {
            read_from: staged.as_deref().unwrap_or(&self.root),
            root: self.root.clone(),
            git_url: self.git.as_ref().map(|(url, _)| git::shown(url)),
            sha: self.git.as_ref().map(|(_, staged)| staged.sha.as_str()),
        };
        read_import(&package, &self.skills, &self.label)
    }
}

/// The skills of the package in `folder`, which messages call `root`.
fn package_skills(folder: &str, root: &str) -> Result<Vec<Skill>, String> {
    let unreadable = || format!("{root} cannot be read, or leads outside its folder.");
    let real = std::fs::canonicalize(folder).map_err(|_| unreadable())?;
    let skills = discover(folder, &Within::new(real)).ok_or_else(unreadable)?;
    if skills.is_empty() {
        let detected = if has_plugin_source_layout(folder) {
            "plugin-source"
        } else if Path::new(folder).join("apm.yml").exists() {
            "project-config"
        } else if !detect_platforms(folder).is_empty() {
            "harness-project"
        } else {
            "unknown"
        };
        return Err(format!(
            "Source is not a skill package (detected: {detected}). Use a repo with skills/ or .agents/skills/ containing SKILL.md files."
        ));
    }
    for skill in &skills {
        if has_link(&posix_join(&[folder, &skill.dir]), 0) != Some(false) {
            return Err(format!(
                "The skill {} holds a link or cannot be read, so it is not imported.",
                skill.name
            ));
        }
    }
    Ok(skills)
}

/// The identity of the project at `root`, whose folder history moved to its git origin.
fn project(mctx: &Model, root: &str) -> Result<Identity, String> {
    let identity = resolve_project_identity(&crate::process::cwd(), root);
    move_to_origin(mctx, &identity)?;
    Ok(identity)
}

fn commit(ctx: &Ctx, mctx: &Model, input: &Input) -> Result<Value, String> {
    let profile = match &input.attach_profile {
        None => None,
        Some(name) => Some(
            get_plugin(mctx, name)?
                .filter(is_profile_plugin)
                .ok_or_else(|| format!("Profile not found: {name}"))?,
        ),
    };
    let sources = Host::of(ctx);
    let host = SidecarHost {
        host: &sources,
        mctx,
        fetched: Default::default(),
    };
    let attach = |selector: &str, kind: &str| match &profile {
        None => Ok(()),
        Some(profile) => {
            let input = AddAttachment {
                selector,
                resource_type: Some(kind),
                version: None,
                embed: false,
                sync: false,
            };
            add_plugin_attachment(mctx, &host, profile, &input).map(|_| ())
        }
    };
    // What needs the network or runs outside a transaction comes first.
    let package = match &input.kind {
        Kind::Add { source } => Some(SkillSource::open(ctx, source)?),
        _ => None,
    };
    let import = package.as_ref().map(SkillSource::read).transpose()?;
    let identity = match &input.kind {
        Kind::Scan { root } if !matches!(folder(root)?, Folder::Nothing) => {
            Some(project(mctx, root)?)
        }
        _ => None,
    };

    // Dropped without a commit, it rolls back.
    let tx = mctx
        .db
        .conn
        .unchecked_transaction()
        .map_err(|e| e.to_string())?;
    let mut done = refusing(|| match &input.kind {
        Kind::Scan { root } => {
            let ids = scan(mctx, root, input.overwrite)?;
            if let Some(identity) = &identity {
                ensure_project_for_root(mctx, identity)?;
            }
            if let Some(profile) = &profile {
                for id in &ids {
                    add_resource_to_plugin(mctx, &profile.id, id, None)?;
                }
            }
            Ok(json!({ "kind": "scan", "totalImports": ids.len(), "resourceIds": ids }))
        }
        Kind::Add { .. } => {
            let (Some(package), Some(import)) = (&package, &import) else {
                return Err("The source cannot be read.".into());
            };
            let snapshot = import.write(mctx)?;
            for name in import.names() {
                attach(&format!("skill:{name}@{}", package.label), "skill")?;
            }
            let ids = &snapshot.resource_ids;
            Ok(json!({
                "kind": "add",
                "totalImports": ids.as_array().map_or(0, Vec::len),
                "resourceIds": ids,
                "namespace": package.label,
                "snapshotId": snapshot.id,
            }))
        }
        Kind::FromProject {
            root,
            name,
            description,
        } => {
            let (plugin, ids) =
                from_project(mctx, root, name, description.as_deref(), input.overwrite)?;
            attach(&plugin.name, "plugin")?;
            Ok(json!({
                "kind": "from_project",
                "totalImports": ids.len(),
                "resourceIds": ids,
                "plugin": { "id": plugin.id, "name": plugin.name },
            }))
        }
    })?;
    if let Some((_, staged)) = package.and_then(|package| package.git) {
        staged.swap()?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    if let Some(profile) = profile {
        done["attachedProfile"] = json!(profile.name);
    }
    Ok(done)
}

/// `commitScan`: the ids of the rows.
fn scan(mctx: &Model, root: &str, overwrite: bool) -> Result<Vec<String>, String> {
    let resources = match folder(root)? {
        Folder::Nothing => Vec::new(),
        Folder::PluginSource => {
            let imports = scan_plugin_source(root, mctx.clock)?;
            persist_plugin_source_scan_results(mctx, &imports)?.resources
        }
        Folder::Project => persist(mctx, root, "", overwrite)?,
    };
    Ok(resources.into_iter().map(|row| row.id).collect())
}

/// `persistMergedProjectScan`.
fn persist(
    mctx: &Model,
    root: &str,
    namespace: &str,
    overwrite: bool,
) -> Result<Vec<models_rs::resource::Resource>, String> {
    let options = PersistScanOptions {
        conflict_policy: Some(if overwrite {
            ConflictPolicy::Overwrite
        } else {
            ConflictPolicy::Skip
        }),
        namespace: Some(namespace),
        origin_ref: Some(root),
    };
    let merged = persist_merged_project_scan(mctx, root, None, options)?;
    match merged.harness.conflicts.len() {
        0 => Ok(merged.resources),
        n => Err(format!("Resource conflict: {n} resource(s)")),
    }
}

/// `createPluginFromProject`: the plugin, and the ids of its resources. A profile is never
/// replaced.
fn from_project(
    mctx: &Model,
    root: &str,
    name: &str,
    description: Option<&str>,
    overwrite: bool,
) -> Result<(Plugin, Vec<String>), String> {
    let existing = get_plugin(mctx, name)?;
    if existing
        .as_ref()
        .is_some_and(|plugin| !overwrite || is_profile_plugin(plugin))
    {
        return Err(format!("Plugin already exists: {name}"));
    }
    let namespace = if existing.is_some() { "" } else { name };
    let resources = persist(mctx, root, namespace, overwrite)?;
    let description = match (description, &existing) {
        (Some(text), _) => text.to_owned(),
        (None, Some(plugin)) => plugin.description.clone(),
        (None, None) => format!("Inferred from {root}"),
    };
    if let Some(plugin) = &existing {
        delete_plugin(mctx, &plugin.id)?;
    }
    let input = CreatePluginInput {
        name: name.to_owned(),
        description: Some(description),
        ..Default::default()
    };
    let plugin = create_plugin(mctx, &input)?;
    for row in &resources {
        add_resource_to_plugin(mctx, &plugin.id, &row.id, None)?;
    }
    Ok((plugin, resources.into_iter().map(|row| row.id).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::repository;
    use crate::test_support::Home;

    const SKILL: &str = "---\nname: one\ndescription: First\n---\nOne\n";

    fn send(home: &Home, path: &str, body: Value) -> (u16, Value) {
        home.json("POST", &format!("/v1/import{path}"), &body.to_string())
    }

    fn text(home: &Home, relative: &str) -> String {
        home.at(relative).to_string_lossy().into_owned()
    }

    #[test]
    fn no_two_repositories_share_a_cache_folder() {
        for (url, folder) in [
            ("https://github.com/acme/tools.git", Some("acme/tools")),
            ("git@github.com:acme/tools.git", Some("acme/tools")),
            (
                "https://git.example/a/b/c.git",
                Some("@git.example/a%2Fb%2Fc"),
            ),
            (
                "https://me:pw@git.example:8443/a/b.git",
                Some("@git.example:8443/a%2Fb"),
            ),
            ("git@git.example:a/b.git", Some("@git.example/a%2Fb")),
            ("https://git.example/a/../b.git", None),
            ("https://git.example/a/b.incoming", None),
            ("https://github.com/acme/tools/tree.git", None),
            ("https://../a/b.git", Some("@../a%2Fb")),
        ] {
            assert_eq!(cache_folder(url).as_deref(), folder, "{url}");
        }
    }

    #[test]
    fn a_folder_is_previewed_then_imported_into_a_profile() {
        let home = Home::new("import-scan");
        home.profile("p1", "work", false);
        home.write("project/.claude/skills/one/SKILL.md", SKILL);
        let body =
            json!({"kind": "scan", "projectPath": text(&home, "project"), "attachProfile": "work"});
        let (status, seen) = send(&home, "/preview", body.clone());
        assert_eq!(status, 200, "{seen}");
        assert_eq!(seen["items"][0]["platformId"], "claude-code", "{seen}");
        assert_eq!(home.count("SELECT COUNT(*) FROM resources"), 0);

        let (status, done) = send(&home, "", body.clone());
        assert_eq!(status, 201, "{done}");
        assert_eq!(done["totalImports"], 1);
        assert_eq!(done["attachedProfile"], "work");
        assert_eq!(home.count("SELECT COUNT(*) FROM projects"), 1);
        assert_eq!(
            home.count("SELECT COUNT(*) FROM plugin_resources WHERE plugin_id = 'p1'"),
            1
        );

        home.write(
            "project/.claude/skills/one/SKILL.md",
            &SKILL.replace("One", "Two"),
        );
        let (_, seen) = send(&home, "/preview", body);
        assert_eq!(seen["conflicts"], json!([{"type": "skill", "name": "one"}]));
    }

    #[test]
    fn a_folder_history_moves_to_the_git_origin() {
        let home = Home::new("import-origin");
        home.write("project/.claude/skills/one/SKILL.md", SKILL);
        let body = json!({"kind": "scan", "projectPath": text(&home, "project")});
        assert_eq!(send(&home, "", body.clone()).0, 201);
        home.sql(
            "INSERT INTO snapshots (id, project_id, created_at) SELECT 's', id, 't' FROM projects",
        );
        let dir = home.at("project");
        crate::git::tests::run(&dir, &["init", "--quiet"]);
        crate::git::tests::run(
            &dir,
            &["remote", "add", "origin", "https://example.test/o/r.git"],
        );
        let (status, answer) = send(&home, "", body);
        assert_eq!(status, 201, "{answer}");
        let moved = "SELECT COUNT(*) FROM snapshots s JOIN projects p ON p.id = s.project_id WHERE p.git_origin != '' AND p.local_id = ''";
        assert_eq!(home.count(moved), 1);
        assert_eq!(home.count("SELECT COUNT(*) FROM projects"), 1);
        let copies = std::fs::read_dir(home.at(".harnesstap/backups")).unwrap();
        assert_eq!(copies.count(), 1);
    }

    #[test]
    fn a_skill_package_is_imported_from_a_folder_or_a_clone() {
        let home = Home::new("import-add");
        repository(&home.at("pack"), &[("skills/one/SKILL.md", SKILL)]);
        let body = json!({"kind": "add", "source": text(&home, "pack")});
        let (status, seen) = send(&home, "/preview", body.clone());
        assert_eq!(status, 200, "{seen}");
        assert_eq!(seen["namespace"], "pack");
        let (status, done) = send(&home, "", body);
        assert_eq!(status, 201, "{done}");
        assert_eq!(done["resourceIds"].as_array().unwrap().len(), 1);

        home.with(&Default::default(), |ctx| {
            let url = text(&home, "pack");
            let fetched = SkillSource::fetch(ctx, "o/r".into(), "o/r", url).unwrap();
            assert!(fetched.read().is_ok());
            // Not in place until an import is stored.
            assert!(!home.at(".harnesstap/cache/sources/o/r").exists());
        });
    }

    #[test]
    fn a_project_becomes_a_plugin_and_a_profile_is_never_replaced() {
        let home = Home::new("import-from-project");
        home.profile("p1", "work", false);
        home.write("project/.claude/skills/one/SKILL.md", SKILL);
        let body = |name: &str, policy: &str| json!({"kind": "from_project", "projectPath": text(&home, "project"), "name": name, "conflictPolicy": policy});
        let (status, done) = send(&home, "", body("kit", "skip"));
        assert_eq!(status, 201, "{done}");
        assert_eq!(done["plugin"]["name"], "kit");
        for (name, policy) in [("kit", "skip"), ("work", "overwrite")] {
            let (status, answer) = send(&home, "", body(name, policy));
            assert_eq!((status, &answer["error"]), (409, &json!("plugin_exists")));
        }
        let (status, done) = send(&home, "", body("kit", "overwrite"));
        assert_eq!(status, 201, "{done}");
        assert_eq!(home.count("SELECT COUNT(*) FROM plugins"), 2);
    }

    #[test]
    fn a_source_that_leads_out_is_refused_and_nothing_is_stored() {
        let home = Home::new("import-refused");
        home.write("secret/SKILL.md", SKILL);
        home.write("source/.claude-plugin/plugin.json", r#"{"name":"tool"}"#);
        home.write("source/skills/one/SKILL.md", SKILL);
        home.write("pack/skills/one/SKILL.md", SKILL);
        for link in ["source/skills/two", "pack/skills/one/more"] {
            std::os::unix::fs::symlink(home.at("secret"), home.at(link)).unwrap();
        }
        for body in [
            json!({"kind": "scan", "projectPath": text(&home, "source")}),
            json!({"kind": "from_project", "projectPath": text(&home, "source"), "name": "kit"}),
            json!({"kind": "add", "source": text(&home, "pack")}),
        ] {
            let (status, answer) = send(&home, "/preview", body.clone());
            assert!(status == 400 || body["kind"] == "add", "{body} {answer}");
            let (status, answer) = send(&home, "", body.clone());
            assert_eq!(status, 400, "{body} {answer}");
        }
        assert_eq!(home.count("SELECT COUNT(*) FROM resources"), 0);
        assert_eq!(home.count("SELECT COUNT(*) FROM plugins"), 0);
    }

    #[test]
    fn requests_that_are_refused() {
        let home = Home::new("import-requests");
        let here = text(&home, "");
        for (body, status, code) in [
            (json!([]), 400, "invalid_body"),
            (json!({"kind": "x"}), 400, "invalid_body"),
            (json!({"kind": "scan"}), 400, "invalid_body"),
            (
                json!({"kind": "scan", "projectPath": "/none/here"}),
                400,
                "invalid_body",
            ),
            (
                json!({"kind": "add", "source": "a", "conflictPolicy": null}),
                400,
                "invalid_body",
            ),
            (
                json!({"kind": "add", "source": "no-such-owner/.."}),
                400,
                "import_failed",
            ),
            (
                json!({"kind": "add", "source": "https://h.test/../x"}),
                400,
                "import_failed",
            ),
            (
                json!({"kind": "add", "source": "http://h.test/o/r"}),
                400,
                "import_failed",
            ),
            (
                json!({"kind": "scan", "projectPath": here, "attachProfile": "no"}),
                404,
                "not_found",
            ),
        ] {
            let (got, answer) = send(&home, "", body.clone());
            assert_eq!(
                (got, &answer["error"]),
                (status, &json!(code)),
                "{body} {answer}"
            );
        }
    }
}

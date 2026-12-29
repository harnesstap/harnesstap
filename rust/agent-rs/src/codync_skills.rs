//! Codync skills on disk: detect, show in the Library, import into a profile.
//!
//! Codync is a bot app, not a harness. It keeps skills in
//! `$CODYNC_HOME/skills/<id>/SKILL.md`, or `~/.codync/skills/<id>/SKILL.md` when
//! `CODYNC_HOME` is unset. HarnessTap reads those folders and never writes them.
//! Import copies the skill into the library. Apply writes harness paths only.

use std::fs;
use std::path::{Path, PathBuf};

use apm_rs::skill_auxiliary::skill_metadata_from_dir;
use emit_rs::js::trim;
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter};
use models_rs::resource::{
    ListFilters, UpsertResourceInput, create_resource, find_resource_by_key, list_resources,
};
use plugin_model_rs::profile::is_profile_plugin;
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::library_resource_files::not_found;
use crate::{Ctx, Request, Response};

/// Library selector prefix for a skill that is still only on disk in Codync.
pub(crate) const SELECTOR_PREFIX: &str = "codync:";
/// `origin_kind` of a detected or imported Codync skill.
pub(crate) const ORIGIN_KIND: &str = "codync";

/// One skill folder Codync can load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CodyncSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub skill_md: String,
    pub dir: String,
    pub content: String,
}

/// Skills folder: `$CODYNC_HOME/skills` when that variable is set and not blank,
/// otherwise `<home>/.codync/skills`.
pub(crate) fn skills_dir(env: &dyn db_rs::paths::Env, home: &str) -> PathBuf {
    match env.var("CODYNC_HOME").map(|v| v.trim().to_owned()) {
        Some(root) if !root.is_empty() => PathBuf::from(root).join("skills"),
        _ => PathBuf::from(home).join(".codync").join("skills"),
    }
}

/// Detect skills under the Codync skills folder. A missing folder is empty.
/// Unreadable folders, links that leave the folder, and malformed `SKILL.md`
/// files are skipped.
pub(crate) fn detect(env: &dyn db_rs::paths::Env, home: &str) -> Vec<CodyncSkill> {
    let root = skills_dir(env, home);
    let Ok(entries) = fs::read_dir(&root) else {
        return Vec::new();
    };
    let Ok(root_real) = fs::canonicalize(&root) else {
        return Vec::new();
    };
    let mut skills = Vec::new();
    for entry in entries.flatten() {
        let Some(skill) = read_skill(&root, &root_real, &entry.path()) else {
            continue;
        };
        skills.push(skill);
    }
    skills.sort_by(|a, b| a.id.cmp(&b.id));
    skills
}

fn read_skill(_root: &Path, root_real: &Path, path: &Path) -> Option<CodyncSkill> {
    let id = path.file_name()?.to_str()?.to_owned();
    if id.is_empty() || id.starts_with('.') || id.contains(['/', '\\']) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        let real = fs::canonicalize(path).ok()?;
        if !real.starts_with(root_real) {
            return None;
        }
    } else if !meta.is_dir() {
        return None;
    }
    if !path.is_dir() {
        return None;
    }
    let skill_md = path.join("SKILL.md");
    let skill_meta = fs::symlink_metadata(&skill_md).ok()?;
    if skill_meta.file_type().is_symlink() {
        let real = fs::canonicalize(&skill_md).ok()?;
        if !real.starts_with(root_real) {
            return None;
        }
    } else if !skill_meta.is_file() {
        return None;
    }
    let content = fs::read_to_string(&skill_md).ok()?;
    if content.is_empty() {
        return None;
    }
    let (name, description) = parse_skill_frontmatter(&content, &id)?;
    Some(CodyncSkill {
        id,
        name,
        description,
        skill_md: skill_md.to_string_lossy().into_owned(),
        dir: path.to_string_lossy().into_owned(),
        content,
    })
}

/// Name and description from `SKILL.md`. `None` when the frontmatter is malformed.
/// A file without frontmatter uses the folder id as the name.
fn parse_skill_frontmatter(content: &str, folder_id: &str) -> Option<(String, String)> {
    if content.starts_with("---") {
        match parse_frontmatter(content) {
            Ok(file) if file.content == content => return None,
            Ok(file) => {
                let name =
                    yaml_string(file.data.get("name")).unwrap_or_else(|| folder_id.to_owned());
                let description = yaml_string(file.data.get("description")).unwrap_or_default();
                let name = if name.trim().is_empty() {
                    folder_id.to_owned()
                } else {
                    name
                };
                return Some((name, description));
            }
            Err(FrontmatterError::Unsupported(_)) | Err(_) => return None,
        }
    }
    Some((folder_id.to_owned(), String::new()))
}

fn yaml_string(value: Option<&JsValue>) -> Option<String> {
    match value? {
        JsValue::String(text) => Some(text.clone()),
        JsValue::Number(n) if n.is_finite() => Some(n.to_string()),
        JsValue::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(crate) fn selector_for(id: &str) -> String {
    format!("{SELECTOR_PREFIX}{id}")
}

pub(crate) fn parse_selector(selector: &str) -> Option<&str> {
    selector
        .strip_prefix(SELECTOR_PREFIX)
        .filter(|id| !id.is_empty() && !id.contains(['/', '\\']))
}

pub(crate) fn is_codync_path(path: &str, env: &dyn db_rs::paths::Env, home: &str) -> bool {
    let root = skills_dir(env, home);
    let path = Path::new(path);
    path.starts_with(&root)
        || fs::canonicalize(path)
            .ok()
            .zip(fs::canonicalize(&root).ok())
            .is_some_and(|(real, root_real)| real.starts_with(root_real))
}

/// `SKILL.md` paths of library skills imported from Codync.
pub(crate) fn imported_origin_refs(
    mctx: &models_rs::Ctx,
    env: &dyn db_rs::paths::Env,
    home: &str,
) -> Option<Vec<String>> {
    let resources = list_resources(mctx, &ListFilters::default()).ok()?;
    Some(
        resources
            .into_iter()
            .filter(|r| r.resource_type == "skill")
            .filter(|r| {
                is_codync_path(&r.origin_ref, env, home) || is_codync_path(&r.source, env, home)
            })
            .map(|r| {
                if !r.origin_ref.is_empty() {
                    r.origin_ref
                } else {
                    r.source
                }
            })
            .collect(),
    )
}

/// Wire `origin_kind`: `codync` when the stored path is a Codync skill, else the stored kind.
pub(crate) fn wire_origin_kind(
    stored: &str,
    origin_ref: &str,
    source: &str,
    env: &dyn db_rs::paths::Env,
    home: &str,
) -> String {
    if is_codync_path(origin_ref, env, home) || is_codync_path(source, env, home) {
        ORIGIN_KIND.to_owned()
    } else {
        stored.to_owned()
    }
}

pub(crate) fn find_detected<'a>(skills: &'a [CodyncSkill], id: &str) -> Option<&'a CodyncSkill> {
    skills.iter().find(|s| s.id == id)
}

/// Inventory wire row for a skill that is not in the library yet.
pub(crate) fn inventory_wire(skill: &CodyncSkill, registered: &[String]) -> Value {
    json!({
        "listKind": "resource",
        "id": selector_for(&skill.id),
        "name": skill.name,
        "type": "skill",
        "namespace": null,
        "description": skill.description,
        "source": skill.skill_md,
        "updated_at": file_mtime(&skill.skill_md),
        "origin_kind": ORIGIN_KIND,
        "origin_ref": skill.skill_md,
        "apply_harnesses": registered,
        "apply_not_set_up": registered.is_empty(),
    })
}

fn file_mtime(path: &str) -> String {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| {
            let secs = d.as_secs();
            // Keep a sortable ISO-like stamp without pulling in a date crate.
            format!("{secs}")
        })
        .unwrap_or_default()
}

/// `GET` detail for a live `codync:<id>` selector.
pub(crate) fn live_detail(selector: &str, ctx: &Ctx) -> Option<Response> {
    let id = parse_selector(selector)?;
    let home = resolve_home_root_in(ctx.env);
    let skills = detect(ctx.env, &home);
    let Some(skill) = find_detected(&skills, id) else {
        return Some(not_found(&format!("Resource not found: {selector}")));
    };
    Some(Response::json(
        200,
        &json!({
            "resource": {
                "id": selector_for(&skill.id),
                "type": "skill",
                "name": skill.name,
                "namespace": null,
                "description": if skill.description.is_empty() { Value::Null } else { json!(skill.description) },
                "source": skill.skill_md,
                "origin_kind": ORIGIN_KIND,
                "origin_ref": skill.skill_md,
                "filesystem_path": skill.skill_md,
                "updated_at": file_mtime(&skill.skill_md),
                "content": skill.content,
                "content_truncated": false,
                "attached_profiles": [],
                "attached_plugins": [],
                "active_profile": null,
                "in_active_profile": false,
            }
        }),
    ))
}

/// Files of a live Codync skill folder.
pub(crate) fn live_files(selector: &str, ctx: &Ctx) -> Option<Response> {
    let id = parse_selector(selector)?;
    let home = resolve_home_root_in(ctx.env);
    let skills = detect(ctx.env, &home);
    let Some(skill) = find_detected(&skills, id) else {
        return Some(not_found(&format!("Resource not found: {selector}")));
    };
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(&skill.dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            files.push(json!({
                "type": if name.eq_ignore_ascii_case("SKILL.md") { "skill" } else { "file" },
                "name": name,
                "path": path.to_string_lossy(),
                "relative_path": name,
            }));
        }
    }
    files.sort_by(|a, b| {
        a["relative_path"]
            .as_str()
            .unwrap_or("")
            .cmp(b["relative_path"].as_str().unwrap_or(""))
    });
    Some(Response::json(
        200,
        &json!({ "files": files, "has_more": false }),
    ))
}

/// `POST /v1/library/codync/import`: copy a detected skill into the library and
/// optionally attach it to a profile. Never writes the Codync folder.
pub(crate) fn handle_import(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let Some(body) = request_json(request) else {
        return bad_request("Request body must be a JSON object");
    };
    let id = json_string(body.get("id")).unwrap_or_default();
    if id.is_empty() {
        return bad_request("id is required");
    }
    let profile = json_string(body.get("profile"));

    let home = resolve_home_root_in(ctx.env);
    let skills = detect(ctx.env, &home);
    let Some(skill) = find_detected(&skills, &id).cloned() else {
        return Response::json(
            404,
            &json!({"error": "not_found", "message": format!("Codync skill not found: {id}")}),
        );
    };

    let db = match open_library(ctx.env) {
        Ok(db) => db,
        Err(_) => {
            return Response::json(
                500,
                &json!({"error": "library_unavailable", "message": "The library cannot be read"}),
            );
        }
    };
    let mctx = model(&db, ctx.env);
    let tx = match db.conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(_) => {
            return Response::json(
                500,
                &json!({"error": "library_unavailable", "message": "The library cannot be read"}),
            );
        }
    };

    let resource = match import_skill(&mctx, &skill) {
        Ok(resource) => resource,
        Err(ImportError::NameTaken(name)) => {
            return Response::json(
                409,
                &json!({
                    "error": "resource_exists",
                    "message": format!("A skill named {name} is already in the library"),
                }),
            );
        }
        Err(ImportError::Library) => {
            return Response::json(
                500,
                &json!({"error": "library_unavailable", "message": "The library cannot be written"}),
            );
        }
    };

    if let Some(profile_name) = profile.as_deref() {
        match attach_to_profile(&mctx, profile_name, &resource.id) {
            Ok(()) => {}
            Err(message) => {
                return Response::json(400, &json!({"error": "import_failed", "message": message}));
            }
        }
    }

    if tx.commit().is_err() {
        return Response::json(
            500,
            &json!({"error": "library_unavailable", "message": "The library cannot be written"}),
        );
    }

    Response::json(
        200,
        &json!({
            "resource": {
                "id": resource.id,
                "type": resource.resource_type,
                "name": resource.name,
                "description": resource.description,
                "origin_kind": ORIGIN_KIND,
                "origin_ref": resource.origin_ref,
                "source": resource.source,
            },
            "profile": profile,
        }),
    )
}

enum ImportError {
    NameTaken(String),
    Library,
}

fn import_skill(
    mctx: &models_rs::Ctx,
    skill: &CodyncSkill,
) -> Result<models_rs::resource::Resource, ImportError> {
    if let Ok(resources) = list_resources(mctx, &ListFilters::default())
        && let Some(existing) = resources
            .into_iter()
            .find(|r| r.origin_ref == skill.skill_md || r.source == skill.skill_md)
    {
        return Ok(existing);
    }
    if find_resource_by_key(mctx, "skill", &skill.name, "")
        .map_err(|_| ImportError::Library)?
        .is_some()
    {
        return Err(ImportError::NameTaken(skill.name.clone()));
    }
    let metadata = skill_metadata_json(Path::new(&skill.dir));
    let input = UpsertResourceInput {
        resource_type: "skill".into(),
        name: skill.name.clone(),
        namespace: String::new(),
        description: skill.description.clone(),
        content: skill.content.clone(),
        metadata,
        source: skill.skill_md.clone(),
        origin_kind: "local_snapshot".into(),
        origin_ref: skill.skill_md.clone(),
    };
    create_resource(mctx, &input).map_err(|_| ImportError::Library)
}

fn skill_metadata_json(dir: &Path) -> Value {
    let meta = skill_metadata_from_dir(dir);
    let mut map = serde_json::Map::new();
    if let Some(scripts) = meta.scripts {
        map.insert("scripts".into(), json!(scripts));
    }
    if let Some(references) = meta.references {
        map.insert("references".into(), json!(references));
    }
    if let Some(companions) = meta.companions {
        map.insert("companions".into(), json!(companions));
    }
    Value::Object(map)
}

fn attach_to_profile(
    mctx: &models_rs::Ctx,
    profile_name: &str,
    resource_id: &str,
) -> Result<(), String> {
    let Some(plugin) = plugin_model_rs::resolve_plugin_selector(mctx, profile_name)
        .map_err(|_| "The library cannot be read".to_owned())?
    else {
        return Err(format!("Profile not found: {profile_name}"));
    };
    if !is_profile_plugin(&plugin) {
        return Err(format!("Profile not found: {profile_name}"));
    }
    plugin_model_rs::add_resource_to_plugin(mctx, &plugin.id, resource_id, None)
        .map_err(|_| "Could not add the skill to the profile".to_owned())?;
    plugin_model_rs::touch_plugin_updated_at(mctx, &plugin.id)
        .map_err(|_| "Could not add the skill to the profile".to_owned())?;
    Ok(())
}

fn json_string(value: Option<&js_json_rs::JsonValue>) -> Option<String> {
    match value {
        Some(js_json_rs::JsonValue::String(text)) => {
            let trimmed = trim(text);
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        _ => None,
    }
}

fn bad_request(message: &str) -> Response {
    Response::json(400, &json!({ "error": "invalid_body", "message": message }))
}

/// True when a disk delete would touch Codync's skills folder.
pub(crate) fn protects_disk_delete(path: &str, ctx: &Ctx) -> bool {
    let home = resolve_home_root_in(ctx.env);
    is_codync_path(path, ctx.env, &home)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    const SKILL: &str = "---\nname: pdf\ndescription: Work with PDFs\n---\n\n# PDF\n";

    fn write_skill(home: &Home, root: &str, id: &str, body: &str) {
        home.write(&format!("{root}/{id}/SKILL.md"), body);
    }

    #[test]
    fn detects_skills_under_home_codync_when_codync_home_is_unset() {
        let home = Home::new("codync-default");
        write_skill(&home, ".codync/skills", "pdf", SKILL);
        home.write(".codync/skills/notes/readme.txt", "no skill file");
        let found = home.with(&Default::default(), |ctx| {
            detect(ctx.env, home.path().to_str().unwrap())
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "pdf");
        assert_eq!(found[0].name, "pdf");
        assert_eq!(found[0].description, "Work with PDFs");
    }

    #[test]
    fn detects_skills_under_codync_home_when_set() {
        let home = Home::new("codync-home-env");
        let custom = home.at("custom-codync");
        home.set_var("CODYNC_HOME", custom.to_str().unwrap());
        write_skill(&home, "custom-codync/skills", "guide", SKILL);
        write_skill(&home, ".codync/skills", "ignored", SKILL);
        let found = home.with(&Default::default(), |ctx| {
            detect(ctx.env, home.path().to_str().unwrap())
        });
        assert_eq!(
            found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["guide"]
        );
    }

    #[test]
    fn missing_folder_detects_nothing() {
        let home = Home::new("codync-missing");
        let found = home.with(&Default::default(), |ctx| {
            detect(ctx.env, home.path().to_str().unwrap())
        });
        assert!(found.is_empty());
        let (status, body) = home.json("GET", "/v1/library/inventory", "");
        assert_eq!(status, 200);
        let rows = body["rows"].as_array().cloned().unwrap_or_default();
        assert!(rows.iter().all(|r| r["origin_kind"] != ORIGIN_KIND));
    }

    #[test]
    fn malformed_skill_md_is_skipped() {
        let home = Home::new("codync-malformed");
        write_skill(
            &home,
            ".codync/skills",
            "broken",
            "---\nname: [unterminated\n---\nbody\n",
        );
        write_skill(&home, ".codync/skills", "empty", "");
        write_skill(&home, ".codync/skills", "good", SKILL);
        home.write(".codync/skills/nofile/readme.txt", "x");
        let found = home.with(&Default::default(), |ctx| {
            detect(ctx.env, home.path().to_str().unwrap())
        });
        assert_eq!(
            found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            ["good"]
        );
    }

    #[test]
    fn inventory_lists_detected_skills_as_codync() {
        let home = Home::new("codync-inventory");
        write_skill(&home, ".codync/skills", "pdf", SKILL);
        let (status, body) = home.json("GET", "/v1/library/inventory", "");
        assert_eq!(status, 200);
        let row = body["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "codync:pdf")
            .expect("detected skill");
        assert_eq!(row["origin_kind"], ORIGIN_KIND);
        assert_eq!(row["name"], "pdf");
        assert_eq!(row["type"], "skill");
    }

    #[test]
    fn import_copies_into_a_profile_and_leaves_codync_files() {
        let home = Home::new("codync-import");
        home.profile("p1", "work", true);
        write_skill(&home, ".codync/skills", "pdf", SKILL);
        home.write(".codync/skills/pdf/notes.txt", "keep me");
        let before = home.read(".codync/skills/pdf/SKILL.md");
        let notes_before = home.read(".codync/skills/pdf/notes.txt");
        let (status, body) = home.json(
            "POST",
            "/v1/library/codync/import",
            r#"{"id":"pdf","profile":"work"}"#,
        );
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["resource"]["name"], "pdf");
        assert_eq!(body["resource"]["origin_kind"], ORIGIN_KIND);
        assert_eq!(home.read(".codync/skills/pdf/SKILL.md"), before);
        assert_eq!(home.read(".codync/skills/pdf/notes.txt"), notes_before);
        let attached = home.count(
            "SELECT COUNT(*) FROM plugin_resources pr JOIN resources r ON r.id = pr.resource_id WHERE pr.plugin_id = 'p1' AND r.name = 'pdf'",
        );
        assert_eq!(attached, 1);
        let (status, inventory) = home.json("GET", "/v1/library/inventory", "");
        assert_eq!(status, 200);
        let ids: Vec<_> = inventory["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["id"].as_str())
            .collect();
        assert!(
            !ids.contains(&"codync:pdf"),
            "imported skill is the library row"
        );
        assert!(
            inventory["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["name"] == "pdf"
                    && r["origin_kind"] == ORIGIN_KIND
                    && r["id"] != "codync:pdf")
        );
    }

    #[test]
    fn live_detail_and_import_do_not_write_the_codync_folder() {
        let home = Home::new("codync-readonly");
        write_skill(&home, ".codync/skills", "pdf", SKILL);
        let before = tree_bytes(home.at(".codync"));
        let (status, detail) = home.json("GET", "/v1/library/resources/codync:pdf", "");
        assert_eq!(status, 200, "{detail}");
        assert_eq!(detail["resource"]["origin_kind"], ORIGIN_KIND);
        let (status, _) = home.json("POST", "/v1/library/codync/import", r#"{"id":"pdf"}"#);
        assert_eq!(status, 200);
        assert_eq!(tree_bytes(home.at(".codync")), before);
    }

    fn tree_bytes(dir: PathBuf) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if let Ok(bytes) = fs::read(&path) {
                    out.push((path, bytes));
                }
            }
        }
        walk(&dir, &mut out);
        out.sort();
        out
    }
}

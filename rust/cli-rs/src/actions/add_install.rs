//! The install of `add` (`addSkillPackage` in `src/services/add-package.ts`):
//! `resolveSelectedSkills`, `--dry-run`, `importSkillPackage`
//! (`src/services/skill-package-import.ts`), the harness targets, `installSkillsToGlobal` or
//! `installSkillsToProject` (`src/services/skill-install.ts`), the
//! `imported_snapshot_installs` record, `installed_skill_names`, and the `--plugin` or
//! `--create-plugin` attach.
//!
//! The original clones twice (`addSkillPackage` resolves the checkout again); Rust clones once.
//! Everything is decided before the first write, the library's writes run in one transaction,
//! and the links and copies are made before it commits: a run that fails there takes away what
//! it made. A file or folder where a link would go is kept, and the run refused.

use std::fs;
use std::path::{Path, PathBuf};

use apm_rs::targets::{assert_supported_harness_targets, unique_harness_targets};
use collate_rs::locale_compare;
use db_rs::connection::Db;
use db_rs::paths::posix_join;
use emit_rs::js::trim;
use frontmatter_rs::JsValue;
use models_rs::harness::{get_harness_preference, normalize_registered_harnesses};
use models_rs::imported_snapshot::{
    ImportedSnapshot, NewImportedSnapshot, create_imported_snapshot,
    record_imported_snapshot_install,
};
use models_rs::resource::{
    ConflictPolicy, Resource, UpsertResourceInput, UpsertResult, upsert_resource,
};
use models_rs::{Clock, SystemClock};
use plugin_model_rs::composition::{AddAttachment, CompositionHost, add_plugin_attachment};
use plugin_model_rs::{CreatePluginInput, Plugin, create_plugin, get_plugin, get_plugin_by_name};
use serde_json::{Map, Value, json};

use super::mcp::undriven;
use super::skill_source::{self, Package};
use super::{Ctx, Printed, print_json, thrown};
use agent_rs::skill_discovery::{Skill, Within, real_within};

/// What `add` was asked to do.
pub(super) struct Request {
    /// The source, as shown.
    pub(super) source: String,
    pub(super) names: Option<Vec<String>>,
    pub(super) all: bool,
    pub(super) global: bool,
    pub(super) project: Option<String>,
    pub(super) harnesses: Option<Vec<String>>,
    pub(super) copy: bool,
    pub(super) create: Option<String>,
    pub(super) plugin: Option<String>,
    pub(super) dry_run: bool,
}

/// `addSkillPackage` and what the command prints. An error comes before any write but the ones
/// it says.
pub(super) fn install(
    ctx: &Ctx,
    db: &Db,
    package: &Package,
    request: &Request,
    json: bool,
) -> Result<Printed, String> {
    let selected = select(&package.skills, request.names.as_deref(), request.all, &[])?;
    let namespace = package.namespace.as_str();
    let installed: Vec<&str> = selected.iter().map(|s| s.name.as_str()).collect();
    let discovered: Vec<&str> = package.skills.iter().map(|s| s.name.as_str()).collect();
    let mut payload = json!({
        "source": request.source,
        "namespace": namespace,
        "discovered": discovered,
        "imported": discovered,
        "installed": installed,
        "snapshot_id": "",
    });
    if request.dry_run {
        if json {
            return Ok(print_json(&payload));
        }
        let mut out = Printed::ui();
        out.success(&format!(
            "Dry run → would install {} from {}",
            undriven(&installed.join(", ")),
            undriven(namespace)
        ));
        return Ok(out);
    }

    let import = read_import(package)?;
    let model = super::harness::ctx(db, ctx);
    let (plan, base) = plan_install(
        ctx,
        &model,
        request.harnesses.as_deref(),
        request.project.as_deref(),
        package,
        &selected,
        request.copy,
    )?;
    // `options.createPlugin ?? options.plugin`: `createPlugin` when `--create-plugin` names
    // one, else `getPlugin`.
    let name = |name: &Option<String>| name.clone().filter(|n| !n.is_empty());
    let existing = match (&request.create, name(&request.plugin)) {
        (None, Some(name)) => {
            Some(get_plugin(&model, &name)?.ok_or(format!("Plugin not found: {name}")))
        }
        _ => None,
    };
    if let Some(name) = name(&request.create)
        && get_plugin_by_name(&model, &name, Some("1.0.0"))?.is_some()
    {
        return Ok(super::fail(
            "A plugin with that name already exists.",
            &["Attach the skills to it with --plugin, or choose another name."],
        ));
    }

    let tx = db.conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let snapshot = import.write(&model)?;
    let plan = match plan {
        Ok(plan) => plan,
        // The original imports before it looks for the harnesses: the import stays.
        Err(message) => {
            tx.commit().map_err(|e| e.to_string())?;
            return Err(message);
        }
    };
    record_install(&model, &snapshot, request.global, &plan.files, &installed)?;
    // The same for a plugin that is not there: the skills are installed by then.
    let (target, missing) = match (name(&request.create), existing) {
        (Some(name), _) => {
            let input = CreatePluginInput {
                name,
                ..Default::default()
            };
            (Some(create_plugin(&model, &input)?), None)
        }
        (None, Some(Ok(found))) => (Some(found), None),
        (None, Some(Err(message))) => (None, Some(message)),
        (None, None) => (None, None),
    };
    if let Some(target) = &target {
        for name in &installed {
            attach(&model, target, name, namespace)?;
        }
    }
    let made = plan.make()?;
    if let Err(message) = tx.commit().map_err(|e| e.to_string()) {
        made.undo();
        return Err(message);
    }
    if let Some(message) = missing {
        return Ok(thrown(&message));
    }
    payload["snapshot_id"] = json!(snapshot.id);
    if let Some(target) = target {
        payload["plugin"] = json!(target.name);
    }
    if json {
        return Ok(print_json(&payload));
    }
    let mut out = Printed::ui();
    out.success(&format!(
        "Installed {} from {}",
        super::audit::count(installed.len(), "skill"),
        undriven(namespace)
    ));
    out.log("");
    out.kv("Skills", &undriven(&installed.join(", ")));
    out.kv("Scope", if request.global { "global" } else { "project" });
    if !request.global {
        out.kv("Project", &base);
    }
    out.kv("Snapshot", &snapshot.id);
    Ok(out)
}

/// `addPluginAttachment` of an imported skill.
pub(super) fn attach(
    model: &models_rs::Ctx,
    plugin: &Plugin,
    skill: &str,
    namespace: &str,
) -> Result<(), String> {
    let input = AddAttachment {
        selector: &format!("skill:{skill}@{namespace}"),
        resource_type: Some("skill"),
        ..Default::default()
    };
    add_plugin_attachment(model, &NoHost, plugin, &input).map(|_| ())
}

/// `addPluginAttachment` of a skill selector never reaches the host.
struct NoHost;

impl CompositionHost for NoHost {
    fn marketplace_catalog_warnings(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err("A skill is attached without a marketplace.".into())
    }
    fn catalog_plugin_names(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err("A skill is attached without a marketplace.".into())
    }
    fn install_marketplace_pin_into_cache(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Err("A skill is attached without a marketplace.".into())
    }
    fn sync_plugin_resource(&self, _: &models_rs::Ctx, _: &Resource) -> Result<(), String> {
        Err("A skill is attached without a marketplace.".into())
    }
}

/// `resolveSelectedSkills`: what it selects or throws.
pub(super) fn select<'a>(
    skills: &'a [Skill],
    names: Option<&[String]>,
    all: bool,
    excluded: &[String],
) -> Result<Vec<&'a Skill>, String> {
    let names = names.filter(|_| !all);
    if !all && names.is_none() {
        return Err("No skills selected. Pass --skill <names>, --all, or use the wizard.".into());
    }
    let missing: Vec<&str> = names
        .unwrap_or_default()
        .iter()
        .filter(|n| !skills.iter().any(|s| &s.name == *n))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("Skill(s) not found: {}", missing.join(", ")));
    }
    let selected: Vec<&Skill> = skills
        .iter()
        .filter(|s| names.is_none_or(|names| names.contains(&s.name)))
        .filter(|s| !excluded.contains(&s.category))
        .collect();
    if selected.is_empty() {
        return Err("No skills selected after applying category exclusions.".into());
    }
    Ok(selected)
}

/// `resolveScanGlobalHarnessTargets(undefined, homeRoot)`: the targets, or what it throws.
fn global_targets(model: &models_rs::Ctx, home: &str) -> Result<Vec<String>, String> {
    if let Some(preference) = get_harness_preference(model)? {
        let preferred = normalize_registered_harnesses(&preference.registered_harnesses);
        return assert_supported_harness_targets(&preferred)
            .map(|()| preferred)
            .map_err(|e| e.message().to_owned());
    }
    let detected: Vec<String> = serializers_rs::scanner::detect_home_platforms(home)?
        .into_iter()
        .map(|p| p.platform_id)
        .collect();
    let detected = unique_harness_targets(&detected);
    if detected.is_empty() {
        return Err(
            "No global harness targets configured. Run ht harness set or pass --harness <slugs>."
                .into(),
        );
    }
    Ok(detected)
}

/// `importSkillPackage`, read before anything is written.
pub(super) struct Import<'a> {
    namespace: &'a str,
    plugin_display: &'a str,
    inputs: Vec<UpsertResourceInput>,
    /// The snapshot's `git_url`, `git_sha` and `categories`.
    metadata: Value,
}

/// `importSkillPackage` of a source: what it writes, or what it throws.
pub(super) fn read_import(package: &Package) -> Result<Import<'_>, String> {
    let namespace = package.namespace.as_str();
    let plugin_display = match namespace.rsplit('/').next().map(trim) {
        Some(segment) if !segment.is_empty() => segment,
        _ => namespace,
    };
    let imported_at = SystemClock.now_iso();
    let within = package.within()?;
    let mut inputs = Vec::new();
    for skill in &package.skills {
        let mut input = skill_resource(package, &within, skill, plugin_display, &imported_at)?;
        input.origin_ref = package.origin_ref();
        inputs.push(input);
    }
    let mut categories: Vec<(&str, Vec<&str>)> = Vec::new();
    for skill in &package.skills {
        match categories.iter_mut().find(|(c, _)| *c == skill.category) {
            Some((_, names)) => names.push(&skill.name),
            None => categories.push((&skill.category, vec![&skill.name])),
        }
    }
    let mut named = Map::new();
    for (category, mut names) in categories {
        names.sort_by(|a, b| locale_compare(a, b));
        named.insert(category.to_owned(), json!(names));
    }
    let mut metadata = Map::new();
    if let Some((url, sha)) = &package.git {
        metadata.insert("git_url".into(), json!(url));
        metadata.insert("git_sha".into(), json!(sha));
    }
    metadata.insert("categories".into(), Value::Object(named));
    Ok(Import {
        namespace,
        plugin_display,
        inputs,
        metadata: Value::Object(metadata),
    })
}

impl Import<'_> {
    /// The resource upserts and the imported snapshot.
    pub(super) fn write(&self, model: &models_rs::Ctx) -> Result<ImportedSnapshot, String> {
        let mut ids = Vec::new();
        for input in &self.inputs {
            let saved: Resource =
                match upsert_resource(model, input, Some(ConflictPolicy::Overwrite), None)? {
                    UpsertResult::Skipped { existing } => existing,
                    UpsertResult::Created { resource }
                    | UpsertResult::Unchanged { resource }
                    | UpsertResult::Updated { resource } => resource,
                };
            ids.push(json!(saved.id));
        }
        create_imported_snapshot(
            model,
            &NewImportedSnapshot {
                source_kind: "skill-package",
                source_label: self.namespace,
                plugin_name: self.plugin_display,
                plugin_version: None,
                resource_ids: &json!(ids),
                metadata: &self.metadata,
            },
        )
    }
}

/// The harness targets (`--harness`, else `resolveScanGlobalHarnessTargets`) and what
/// `installSkillsToGlobal` (no `project`) or `installSkillsToProject` makes: the plan or what
/// the targets throw, and the folder installed into. Fails as [`link_plan`].
#[allow(clippy::type_complexity)]
pub(super) fn plan_install<'a>(
    ctx: &Ctx,
    model: &models_rs::Ctx,
    harnesses: Option<&[String]>,
    project: Option<&str>,
    package: &'a Package,
    selected: &[&Skill],
    copy: bool,
) -> Result<(Result<Plan<'a>, String>, String), String> {
    let home = plugin_model_rs::claude_pins::resolve_home_root(ctx);
    let targets = match harnesses {
        Some(h) => Ok(h.to_vec()),
        None => global_targets(model, &home),
    };
    let base = match project {
        Some(p) => ctx.resolve(p).ok_or("Couldn't read the current folder.")?,
        None => home,
    };
    if !base.starts_with('/') || !package.root.starts_with('/') {
        return Err("Skills can only be installed from and into an absolute path.".into());
    }
    let plan = match targets {
        Ok(targets) => Ok(link_plan(
            &base,
            package,
            selected,
            &targets,
            project.is_none(),
            copy,
        )?),
        Err(message) => Err(message),
    };
    Ok((plan, base))
}

/// `recordImportedSnapshotInstall`, then the snapshot's `installed_skill_names`.
pub(super) fn record_install(
    model: &models_rs::Ctx,
    snapshot: &ImportedSnapshot,
    global: bool,
    files: &[String],
    installed: &[&str],
) -> Result<(), String> {
    let platform = if global { "hub" } else { "project" };
    record_imported_snapshot_install(model, &snapshot.id, platform, &json!(files))?;
    let mut metadata = snapshot.metadata.clone();
    metadata["installed_skill_names"] = json!(installed);
    let text = emit_rs::json::stringify(&metadata, "");
    model
        .db
        .run(
            "UPDATE imported_snapshots SET metadata = ? WHERE id = ?",
            [text.as_str(), snapshot.id.as_str()],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// `buildSkillResource` (without its `origin_ref`): the input, or what it throws.
fn skill_resource(
    package: &Package,
    within: &Within,
    skill: &Skill,
    plugin_name: &str,
    imported_at: &str,
) -> Result<UpsertResourceInput, String> {
    let relative = format!("{}/SKILL.md", skill.dir);
    let path = posix_join(&[&package.root, &relative]);
    let bytes = real_within(&path, &within.real)
        .and_then(|real| fs::read(real).ok())
        .ok_or_else(|| format!("Couldn't read {path}."))?;
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let malformed = || format!("Malformed resource frontmatter: {path}");
    let parsed = frontmatter_rs::parse_frontmatter(&raw).map_err(|_| malformed())?;
    if raw.starts_with("---") && parsed.content == raw {
        return Err(malformed());
    }
    let field = |key| match parsed.data.get(key) {
        Some(JsValue::String(s)) => Some(s.clone()),
        _ => None,
    };
    // `assertSafeResourceName`.
    let name = field("name")
        .filter(|n| !trim(n).is_empty())
        .unwrap_or_else(|| skill.name.clone());
    let safe = trim(&name);
    if safe.is_empty() || safe == "." || safe == ".." || safe.contains(['/', '\\']) {
        return Err(format!("Invalid imported resource name in {path}: {name}"));
    }
    let listed = apm_rs::skill_auxiliary::skill_metadata_from_dir(Path::new(&posix_join(&[
        &package.root,
        &skill.dir,
    ])));
    let mut metadata = Map::new();
    for (key, list) in [
        ("scripts", listed.scripts),
        ("references", listed.references),
        ("companions", listed.companions),
    ] {
        if let Some(list) = list {
            metadata.insert(key.into(), json!(list));
        }
    }
    metadata.insert(
        "imported_from".into(),
        json!({
            "source_kind": "skill-package",
            "source_label": package.namespace,
            "plugin_name": plugin_name,
            "source_plugin_kind": "skill-package",
            "relative_path": relative,
            "imported_at": imported_at,
        }),
    );
    Ok(UpsertResourceInput {
        resource_type: "skill".into(),
        name: safe.to_owned(),
        namespace: package.namespace.clone(),
        description: field("description").unwrap_or_default(),
        content: trim(&parsed.content).to_owned(),
        metadata: Value::Object(metadata),
        source: relative,
        origin_kind: "local_snapshot".into(),
        origin_ref: String::new(),
    })
}

/// What `installSkillsTo*` makes.
pub(super) struct Plan<'a> {
    package: &'a Package,
    copy: bool,
    /// Each link and what it points at, or each copy and what it copies, in order.
    links: Vec<(PathBuf, String)>,
    /// The paths it records.
    pub(super) files: Vec<String>,
}

/// The real path of `path`, whose end may not be there yet.
fn real_path(path: &Path) -> Result<PathBuf, String> {
    let unreadable = || format!("Couldn't install into {}.", path.display());
    for dir in path.ancestors() {
        match fs::symlink_metadata(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(unreadable()),
            Ok(_) => {
                let real = fs::canonicalize(dir).map_err(|_| unreadable())?;
                let rest = path.strip_prefix(dir).map_err(|_| unreadable())?;
                if !real.is_dir() {
                    return Err(unreadable());
                }
                // Not `join("")`, which ends the path with a slash.
                return Ok(match rest.as_os_str().is_empty() {
                    true => real,
                    false => real.join(rest),
                });
            }
        }
    }
    Err(unreadable())
}

/// `installSkillsToGlobal` or `installSkillsToProject`, planned. An error for a skill that has
/// no folder name, a project folder a link takes out of the project, two skills at one path,
/// and a file or folder where a link would go.
fn link_plan<'a>(
    base: &str,
    package: &'a Package,
    skills: &[&Skill],
    harnesses: &[String],
    global: bool,
    copy: bool,
) -> Result<Plan<'a>, String> {
    let real_base = real_path(Path::new(base))?;
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let mut files = Vec::new();
    for skill in skills {
        let name = skill.name.as_str();
        // The import already refused these; a link can never land outside its folder.
        if !agent_rs::marketplace_refresh::folder_name(name) || name.contains('\\') {
            return Err(format!("Invalid skill name: {name}"));
        }
        let source = posix_join(&[&package.root, &skill.dir]);
        let hub = posix_join(&[base, ".agents/skills", name]);
        let mut paths = vec![(hub.clone(), source.clone())];
        for harness in harnesses {
            let platform = platforms_rs::get_all_platforms()
                .iter()
                .find(|p| p.id == harness);
            let configured = platform.map(|p| match global {
                true => p.global_paths,
                false => p.project_paths,
            });
            let Some(configured) = configured.and_then(|p| p.skills).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let configured = configured
                .strip_prefix("~/")
                .filter(|_| global)
                .unwrap_or(configured);
            let target = posix_join(&[base, configured, name]);
            if target != hub {
                paths.push((target, if copy { source.clone() } else { hub.clone() }));
            }
        }
        for (path, target) in paths {
            // `relativeFromRoot`.
            let below = path
                .strip_prefix(base)
                .map_or(path.as_str(), |p| p.trim_start_matches('/'));
            files.push(below.to_owned());
            // Where it really goes: a folder of skills may be a link to another one.
            let parent = Path::new(&path).parent().unwrap_or(Path::new("/"));
            let parent = real_path(parent)?;
            if !global && !parent.starts_with(&real_base) {
                return Err(format!("Refusing to install outside the project: {below}"));
            }
            let path = parent.join(name);
            // Two paths one case-insensitive file system would take for one.
            let lower = |p: &Path| p.to_string_lossy().to_lowercase();
            match links.iter().find(|(p, _)| lower(p) == lower(&path)) {
                Some((seen, _)) if *seen != path => {
                    return Err(format!(
                        "Two skills would be installed at {}",
                        path.display()
                    ));
                }
                Some(_) => continue,
                None => {}
            }
            let kind = fs::symlink_metadata(&path).ok().map(|m| m.file_type());
            if kind.is_some_and(|k| !(k.is_symlink() || copy && k.is_dir())) {
                return Err(format!(
                    "{} is already there and is not a link. Move it away, then try again.",
                    path.display()
                ));
            }
            links.push((path, target));
        }
    }
    Ok(Plan {
        package,
        copy,
        links,
        files,
    })
}

/// What a run made, taken away again when it fails.
#[derive(Default)]
pub(super) struct Made {
    links: Vec<PathBuf>,
    copies: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    /// The links it took away, and what they pointed at.
    replaced: Vec<(PathBuf, PathBuf)>,
}

impl Made {
    pub(super) fn undo(self) {
        for link in self.links.iter().rev() {
            let _ = fs::remove_file(link);
        }
        for copy in self.copies.iter().rev() {
            let _ = fs::remove_dir_all(copy);
        }
        for (link, target) in &self.replaced {
            let _ = std::os::unix::fs::symlink(target, link);
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

impl Plan<'_> {
    /// Makes the links or copies, with their folders; what it made is gone when one fails.
    pub(super) fn make(&self) -> Result<Made, String> {
        let mut made = Made::default();
        let within = self.package.within()?;
        for (path, target) in &self.links {
            if let Err(message) = self.make_one(&mut made, &within, path, target) {
                made.undo();
                return Err(message);
            }
        }
        Ok(made)
    }

    fn make_one(
        &self,
        made: &mut Made,
        within: &Within,
        path: &Path,
        target: &str,
    ) -> Result<(), String> {
        let failed = || format!("Couldn't write {}.", path.display());
        let parent = path.parent().ok_or_else(failed)?;
        let mut missing: Vec<PathBuf> = parent
            .ancestors()
            .take_while(|p| fs::symlink_metadata(p).is_err())
            .map(Path::to_path_buf)
            .collect();
        missing.reverse();
        let ready = fs::create_dir_all(parent).is_ok();
        made.dirs.extend(missing);
        if !ready {
            return Err(failed());
        }
        if let Ok(old) = fs::read_link(path) {
            if !self.copy && old == Path::new(target) {
                return Ok(());
            }
            fs::remove_file(path).map_err(|_| failed())?;
            made.replaced.push((path.to_owned(), old));
        }
        if !self.copy {
            // Fails where something was put meanwhile.
            std::os::unix::fs::symlink(target, path).map_err(|_| failed())?;
            made.links.push(path.to_owned());
            return Ok(());
        }
        if fs::symlink_metadata(path).is_err() {
            made.copies.push(path.to_owned());
        }
        skill_source::copy(target, path, within, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_fails_undoes_what_was_made() {
        let root = std::env::temp_dir().join(format!("ht-add-links-undo-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("file"), "x").unwrap();
        std::os::unix::fs::symlink("/elsewhere", root.join("old")).unwrap();
        let package = Package {
            root: root.to_str().unwrap().to_owned(),
            namespace: "n".into(),
            git: None,
            skills: Vec::new(),
        };
        let plan = |paths: &[&str]| Plan {
            package: &package,
            copy: false,
            links: paths
                .iter()
                .map(|p| (root.join(p), "/target".to_owned()))
                .collect(),
            files: Vec::new(),
        };
        let points = |p: &str| fs::read_link(root.join(p)).unwrap();
        assert!(plan(&["a/b/x", "old", "file/y"]).make().is_err());
        assert!(!root.join("a").exists());
        assert!(root.join("file").is_file());
        assert_eq!(points("old"), Path::new("/elsewhere"));
        let made = plan(&["a/b/x", "old"]).make().unwrap();
        assert_eq!(points("a/b/x"), Path::new("/target"));
        assert_eq!(points("old"), Path::new("/target"));
        made.undo();
        assert!(!root.join("a").exists());
        assert_eq!(points("old"), Path::new("/elsewhere"));
        fs::remove_dir_all(&root).unwrap();
    }
}

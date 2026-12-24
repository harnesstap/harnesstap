//! `add <owner/repo> --global|--project` (`handleAddCommand`, then `addSkillPackage` in
//! `src/services/add-package.ts`): the clone, `getDb()`, the scope and `--harness` checks,
//! `resolveSelectedSkills`, `--dry-run`, `importSkillPackage`
//! (`src/services/skill-package-import.ts`), the harness targets, `installSkillsToGlobal` or
//! `installSkillsToProject` with symlinks (`src/services/skill-install.ts`), the
//! `imported_snapshot_installs` record, `installed_skill_names`, and the `--plugin` or
//! `--create-plugin` attach.
//!
//! The original clones twice (`addSkillPackage` resolves the checkout again); Rust clones once
//! and decides everything on the staged checkout, before it replaces the cache folder, so a
//! hand-back leaves the cache as it was. The second clone leaves the same files.
//!
//! Handed back before the clone: `--method copy`, a run that may prompt, a locale
//! `localeCompare` follows, and human output in color. Handed back after it, before any write:
//! a link anywhere in the checkout, a `---js` frontmatter, a category named like an
//! `Object.prototype` key, a message `failCaught` rewords, and a link path the original would
//! fail on or that could alias another (a dangling link, a file or folder, a link to elsewhere,
//! a link or file among its folders under the root). The database writes run in one
//! transaction; the links are made before it commits and removed with the folders this run
//! made on a hand-back.

use std::fs;
use std::path::{Path, PathBuf};

use agent_rs::clone::Staged;
use agent_rs::skill_discovery::Skill;
use apm_rs::targets::{assert_supported_harness_targets, unique_harness_targets};
use collate_rs::locale_compare;
use db_rs::paths::posix_join;
use emit_rs::js::{trim, truthy};
use frontmatter_rs::{FrontmatterError, JsValue};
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
use plugin_model_rs::{CreatePluginInput, create_plugin, get_plugin};
use serde_json::{Map, Value, json};

use super::add::{root_locale, staged_checkout};
use super::resource::wizard;
use super::{Ctx, Printed, print_json, reworded, thrown};
use crate::commander::ActionCall;

/// `Object.prototype` names: `categories[name]` reads an inherited value there.
const PROTO: [&str; 12] = [
    "__proto__",
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "toLocaleString",
];

/// What an error thrown here prints, or a hand-back when `failCaught` would reword it.
pub(super) fn raise(message: &str) -> Option<Printed> {
    (!reworded(message)).then(|| thrown(message))
}

/// The install of a GitHub shorthand with a scope flag.
pub(super) fn install(
    call: &ActionCall,
    ctx: &Ctx,
    source: &str,
    owner: &str,
    repo: &str,
    json: bool,
) -> Option<Printed> {
    let opt = |key: &str| call.opts().get(key).filter(|v| !v.is_null());
    let flag = |key: &str| opt(key).is_some_and(truthy);
    // `parseCommaSeparatedList`; `None` for a value that is not a string.
    let list = |key: &str| match opt(key) {
        None => Some(None),
        Some(Value::String(s)) => {
            let items: Vec<String> = s
                .split(',')
                .map(|e| trim(e).to_owned())
                .filter(|e| !e.is_empty())
                .collect();
            Some((!items.is_empty()).then_some(items))
        }
        Some(_) => None,
    };
    let text = |key: &str| match opt(key) {
        None => Some(None),
        Some(Value::String(s)) => Some(Some(s.as_str())),
        Some(_) => None,
    };
    let names = list("skill")?;
    let harnesses = list("harness")?;
    let all = flag("all");
    let global = flag("global");
    let project_root = match opt("project") {
        None => None,
        Some(Value::String(p)) => Some(p.as_str()),
        Some(Value::Bool(true)) => Some("."),
        Some(_) => return None,
    };
    let (create, plugin) = (text("createPlugin")?, text("plugin")?);
    if text("method")? == Some("copy")
        || !root_locale(ctx)
        || (!json && !ctx.answers(true))
        || (!flag("yes") && !all && names.is_none() && wizard(ctx, json))
    {
        return None;
    }
    // One clone: the original's second one (`addSkillPackage`) leaves the same checkout.
    let (staged, skills) = match staged_checkout(ctx, owner, repo)? {
        Ok(found) => found,
        Err(out) => return Some(out),
    };
    // What the run prints once the checkout is in place, as the original's is by then.
    let done = |out: Printed| staged.swap().map(|()| out);
    let printed = super::scan::library(ctx, |db| {
        // `resolveAddScope`, then `assertSupportedHarnessTargets`.
        if global && project_root.is_some() {
            return done(thrown("Pass only one of --global or --project."));
        }
        if let Some(Err(e)) = harnesses.as_deref().map(assert_supported_harness_targets) {
            return raise(e.message()).and_then(done);
        }
        let selected = match select(&skills, names.as_deref(), all) {
            Ok(selected) => selected,
            Err(message) => return raise(&message).and_then(done),
        };
        let namespace = trim(source);
        let installed: Vec<&str> = selected.iter().map(|s| s.name.as_str()).collect();
        let mut payload = json!({
            "source": source,
            "namespace": namespace,
            "discovered": skills.iter().map(|s| &s.name).collect::<Vec<_>>(),
            "imported": skills.iter().map(|s| &s.name).collect::<Vec<_>>(),
            "installed": installed,
            "snapshot_id": "",
        });
        if flag("dryRun") {
            if json {
                return done(print_json(&payload));
            }
            let mut out = Printed::ui();
            out.success(&format!(
                "Dry run → would install {} from {namespace}",
                installed.join(", ")
            ));
            return done(out);
        }

        let import = match read_import(ctx, &staged, &skills, namespace, (owner, repo))? {
            Ok(import) => import,
            Err(message) => return raise(&message).and_then(done),
        };

        // The harness targets, the links and the plugin, then what the run ends with.
        let model = super::harness::ctx(db, ctx);
        let (plan, base) = plan_install(
            ctx,
            &model,
            harnesses.as_deref(),
            project_root,
            &import.root,
            &selected,
        )?;
        // `options.createPlugin ?? options.plugin`: `createPlugin` when `--create-plugin` names
        // one, else `getPlugin`.
        let plugin_name = if create.is_some() { create } else { plugin }.filter(|n| !n.is_empty());
        let existing = match plugin_name {
            Some(name) if create.is_none() => Some(get_plugin(&model, name).ok()?),
            _ => None,
        };
        let error = match (&plan, &existing) {
            (Err(message), _) => Some(message.clone()),
            (_, Some(None)) => Some(format!("Plugin not found: {}", plugin.unwrap_or(""))),
            _ => None,
        };
        if error.as_deref().is_some_and(reworded) {
            return None;
        }

        let tx = db.conn.unchecked_transaction().ok()?;
        let snapshot = import.write(&model)?;
        // The checkout replaces the cache folder only once the run answers, right before the
        // commit: a hand-back up to there leaves it as it was.
        let Ok(plan) = plan else {
            staged.swap()?;
            tx.commit().ok()?;
            return Some(thrown(&error?));
        };
        let attached = (|| {
            record_install(&model, &snapshot, global, &plan.files, &installed)?;
            let target = match (plugin_name, existing.clone()) {
                (Some(name), None) => {
                    let input = CreatePluginInput {
                        name: name.to_owned(),
                        ..Default::default()
                    };
                    create_plugin(&model, &input).ok()?
                }
                (Some(_), Some(Some(found))) => found,
                _ => return Some(None),
            };
            for name in &installed {
                let input = AddAttachment {
                    selector: &format!("skill:{name}@{namespace}"),
                    resource_type: Some("skill"),
                    ..Default::default()
                };
                add_plugin_attachment(&model, &Held, &target, &input).ok()?;
            }
            Some(Some(target.name))
        })();
        // Links first, then the swap and the commit: a link that fails hands back with the cache
        // folder untouched, and a failed swap or commit undoes the links.
        let attached = attached?;
        let made = make_links(&plan.links)?;
        if staged.swap().is_none() || tx.commit().is_err() {
            made.undo();
            return None;
        }
        if let Some(message) = error {
            return Some(thrown(&message));
        }
        payload["snapshot_id"] = json!(snapshot.id);
        if let Some(name) = attached {
            payload["plugin"] = json!(name);
        }
        if json {
            return Some(print_json(&payload));
        }
        let count = installed.len();
        let mut out = Printed::ui();
        out.success(&format!(
            "Installed {count} {} from {namespace}",
            if count == 1 { "skill" } else { "skills" }
        ));
        out.log("");
        out.kv("Skills", &installed.join(", "));
        out.kv("Scope", if global { "global" } else { "project" });
        if !global {
            out.kv("Project", &base);
        }
        out.kv("Snapshot", &snapshot.id);
        Some(out)
    });
    if printed.is_none() {
        staged.discard();
    }
    printed
}

/// `addPluginAttachment` of a skill selector never reaches the host; any call hands back.
pub(super) struct Held;

impl CompositionHost for Held {
    fn marketplace_catalog_warnings(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err("held".into())
    }
    fn catalog_plugin_names(&self, _: &str, _: &str) -> Result<Vec<String>, String> {
        Err("held".into())
    }
    fn install_marketplace_pin_into_cache(&self, _: &str, _: &str, _: &str) -> Result<(), String> {
        Err("held".into())
    }
    fn sync_plugin_resource(&self, _: &models_rs::Ctx, _: &Resource) -> Result<(), String> {
        Err("held".into())
    }
}

/// `resolveSelectedSkills` with no category exclusions: what it selects or throws.
pub(super) fn select<'a>(
    skills: &'a [Skill],
    names: Option<&[String]>,
    all: bool,
) -> Result<Vec<&'a Skill>, String> {
    if all {
        return Ok(skills.iter().collect());
    }
    let Some(names) = names else {
        return Err("No skills selected. Pass --skill <names>, --all, or use the wizard.".into());
    };
    let missing: Vec<&str> = names
        .iter()
        .filter(|n| !skills.iter().any(|s| &s.name == *n))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(format!("Skill(s) not found: {}", missing.join(", ")));
    }
    Ok(skills.iter().filter(|s| names.contains(&s.name)).collect())
}

/// `resolveScanGlobalHarnessTargets(undefined, homeRoot)`: the targets, or what it throws.
fn global_targets(model: &models_rs::Ctx, home: &str) -> Option<Result<Vec<String>, String>> {
    if let Some(preference) = get_harness_preference(model).ok()? {
        let preferred = normalize_registered_harnesses(&preference.registered_harnesses);
        return Some(
            assert_supported_harness_targets(&preferred)
                .map(|()| preferred)
                .map_err(|e| e.message().to_owned()),
        );
    }
    let detected: Vec<String> = serializers_rs::scanner::detect_home_platforms(home)
        .ok()?
        .into_iter()
        .map(|p| p.platform_id)
        .collect();
    let detected = unique_harness_targets(&detected);
    if detected.is_empty() {
        return Some(Err(
            "No global harness targets configured. Run ht harness set or pass --harness <slugs>."
                .into(),
        ));
    }
    Some(Ok(detected))
}

/// `importSkillPackage`, read before anything is written.
pub(super) struct Import<'a> {
    /// The cache folder the original reads the checkout from: named in messages and links.
    pub(super) root: String,
    namespace: &'a str,
    plugin_display: &'a str,
    inputs: Vec<UpsertResourceInput>,
    /// The snapshot's `git_url`, `git_sha` and `categories`.
    metadata: Value,
}

/// `importSkillPackage` of the staged checkout: what it writes, what it throws, or `None` for
/// what the port does not read (a frontmatter or file it cannot read, a category named like an
/// `Object.prototype` key, which crashes the original after its upserts).
pub(super) fn read_import<'a>(
    ctx: &Ctx,
    staged: &Staged,
    skills: &[Skill],
    namespace: &'a str,
    (owner, repo): (&str, &str),
) -> Option<Result<Import<'a>, String>> {
    let dir = db_rs::paths::harnesstap_dir(ctx);
    let root = posix_join(&[&dir, "cache", "sources", owner, repo]);
    let plugin_display = match namespace.rsplit('/').next().map(trim) {
        Some(segment) if !segment.is_empty() => segment,
        _ => namespace,
    };
    let imported_at = SystemClock.now_iso();
    let mut inputs = Vec::new();
    for skill in skills {
        let read = (staged.root(), root.as_str());
        match skill_resource(read, skill, namespace, plugin_display, &imported_at)? {
            Ok(mut input) => {
                input.origin_ref = format!("{namespace}@{}", staged.sha);
                inputs.push(input);
            }
            Err(message) => return Some(Err(message)),
        }
    }
    let mut categories = Map::new();
    for skill in skills {
        if PROTO.contains(&skill.category.as_str()) {
            return None;
        }
        categories
            .entry(skill.category.clone())
            .or_insert_with(|| json!([]))
            .as_array_mut()?
            .push(json!(skill.name));
    }
    for names in categories.values_mut() {
        names
            .as_array_mut()?
            .sort_by(|a, b| locale_compare(a.as_str().unwrap_or(""), b.as_str().unwrap_or("")));
    }
    let metadata = json!({
        "git_url": format!("https://github.com/{owner}/{repo}.git"),
        "git_sha": staged.sha,
        "categories": categories,
    });
    Some(Ok(Import {
        root,
        namespace,
        plugin_display,
        inputs,
        metadata,
    }))
}

impl Import<'_> {
    /// The resource upserts and the imported snapshot.
    pub(super) fn write(&self, model: &models_rs::Ctx) -> Option<ImportedSnapshot> {
        let mut ids = Vec::new();
        for input in &self.inputs {
            let saved: Resource =
                match upsert_resource(model, input, Some(ConflictPolicy::Overwrite), None).ok()? {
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
        .ok()
    }
}

/// The harness targets (`--harness`, else `resolveScanGlobalHarnessTargets`) and the links of
/// `installSkillsToGlobal` (no `project`) or `installSkillsToProject`: the plan or what the
/// targets throw, and the folder installed into. `None` hands back (see [`link_plan`]).
pub(super) fn plan_install(
    ctx: &Ctx,
    model: &models_rs::Ctx,
    harnesses: Option<&[String]>,
    project: Option<&str>,
    root: &str,
    selected: &[&Skill],
) -> Option<(Result<Plan, String>, String)> {
    let home = plugin_model_rs::claude_pins::resolve_home_root(ctx);
    let targets = match harnesses {
        Some(h) => Ok(h.to_vec()),
        None => global_targets(model, &home)?,
    };
    let base = match project {
        Some(p) => ctx.resolve(p)?,
        None => home,
    };
    // `resolve()` of a link target reads the working folder for a relative path.
    if !base.starts_with('/') || !root.starts_with('/') {
        return None;
    }
    let plan = match targets {
        Ok(targets) => Ok(link_plan(
            &base,
            root,
            selected,
            &targets,
            project.is_none(),
        )?),
        Err(message) => Err(message),
    };
    Some((plan, base))
}

/// `recordImportedSnapshotInstall`, then the snapshot's `installed_skill_names`.
pub(super) fn record_install(
    model: &models_rs::Ctx,
    snapshot: &ImportedSnapshot,
    global: bool,
    files: &[String],
    installed: &[&str],
) -> Option<()> {
    let platform = if global { "hub" } else { "project" };
    record_imported_snapshot_install(model, &snapshot.id, platform, &json!(files)).ok()?;
    let mut metadata = snapshot.metadata.clone();
    metadata["installed_skill_names"] = json!(installed);
    let text = emit_rs::json::stringify(&metadata, "");
    model
        .db
        .run(
            "UPDATE imported_snapshots SET metadata = ? WHERE id = ?",
            [text.as_str(), snapshot.id.as_str()],
        )
        .ok()?;
    Some(())
}

/// `buildSkillResource` (without its `origin_ref`): the input, what it throws, or `None` for
/// a frontmatter the port does not read or a file it cannot. `root` is where the checkout is
/// read (staged) and where the original reads it (named in messages).
fn skill_resource(
    (staged, root): (&str, &str),
    skill: &Skill,
    namespace: &str,
    plugin_name: &str,
    imported_at: &str,
) -> Option<Result<UpsertResourceInput, String>> {
    let relative = format!("{}/SKILL.md", skill.dir);
    let path = posix_join(&[root, &relative]);
    let raw =
        String::from_utf8_lossy(&fs::read(posix_join(&[staged, &relative])).ok()?).into_owned();
    let malformed = || Some(Err(format!("Malformed resource frontmatter: {path}")));
    let parsed = match frontmatter_rs::parse_frontmatter(&raw) {
        Ok(parsed) => parsed,
        Err(FrontmatterError::Unsupported(_)) => return None,
        Err(_) => return malformed(),
    };
    if raw.starts_with("---") && parsed.content == raw {
        return malformed();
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
        return Some(Err(format!(
            "Invalid imported resource name in {path}: {name}"
        )));
    }
    let listed = apm_rs::skill_auxiliary::skill_metadata_from_dir(Path::new(&posix_join(&[
        staged, &skill.dir,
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
            "source_label": namespace,
            "plugin_name": plugin_name,
            "source_plugin_kind": "skill-package",
            "relative_path": relative,
            "imported_at": imported_at,
        }),
    );
    Some(Ok(UpsertResourceInput {
        resource_type: "skill".into(),
        name: safe.to_owned(),
        namespace: namespace.to_owned(),
        description: field("description").unwrap_or_default(),
        content: trim(&parsed.content).to_owned(),
        metadata: Value::Object(metadata),
        source: relative,
        origin_kind: "local_snapshot".into(),
        origin_ref: String::new(),
    }))
}

/// What `installSkillsTo*` makes: each link and what it points at, in order, and the `files`
/// it records.
pub(super) struct Plan {
    pub(super) links: Vec<(String, String)>,
    pub(super) files: Vec<String>,
}

/// `installSkillsToGlobal` or `installSkillsToProject` with symlinks, planned; `None` hands
/// back where a link path is not new or a link the original would make again (a dangling link
/// fails there, a file or folder is removed, a link or file among its folders under `base`
/// could alias another path).
fn link_plan(
    base: &str,
    checkout: &str,
    skills: &[&Skill],
    harnesses: &[String],
    global: bool,
) -> Option<Plan> {
    let (mut links, mut files) = (Vec::new(), Vec::new());
    for skill in skills {
        // The import already refused these names (`assertSafeResourceName`); checked again so
        // a link can never land outside its folder.
        let name = skill.name.as_str();
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
            return None;
        }
        let hub = posix_join(&[base, ".agents/skills", &skill.name]);
        links.push((hub.clone(), posix_join(&[checkout, &skill.dir])));
        files.push(posix_join(&[".agents/skills", &skill.name]));
        for harness in harnesses {
            let platform = platforms_rs::get_all_platforms()
                .iter()
                .find(|p| p.id == harness);
            let paths = platform.map(|p| {
                if global {
                    p.global_paths
                } else {
                    p.project_paths
                }
            });
            let Some(configured) = paths.and_then(|p| p.skills).filter(|s| !s.is_empty()) else {
                continue;
            };
            let configured = if global {
                configured.strip_prefix("~/").unwrap_or(configured)
            } else {
                configured
            };
            let target = posix_join(&[base, configured, &skill.name]);
            if target == hub {
                continue;
            }
            // `relativeFromRoot`.
            let prefix = if base.ends_with('/') {
                base.to_owned()
            } else {
                format!("{base}/")
            };
            files.push(target.strip_prefix(&prefix)?.to_owned());
            links.push((target, hub.clone()));
        }
    }
    // Two paths one case-insensitive file system would take for one.
    let mut folded: Vec<(String, &str)> = Vec::new();
    for (path, _) in &links {
        let lower = path.to_lowercase();
        match folded.iter().find(|(l, _)| *l == lower) {
            Some((_, seen)) if seen != path => return None,
            Some(_) => {}
            None => folded.push((lower, path)),
        }
    }
    for (path, target) in &links {
        for dir in Path::new(path).ancestors().skip(1) {
            if dir == Path::new(base) || !dir.starts_with(base) {
                break;
            }
            match fs::symlink_metadata(dir) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return None,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(m) if m.file_type().is_symlink() => {
                if fs::read_link(path).ok()? != Path::new(target) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(Plan { links, files })
}

/// The links and folders a run made, removed again on a hand-back.
#[derive(Default)]
pub(super) struct Made {
    links: Vec<String>,
    dirs: Vec<PathBuf>,
}

impl Made {
    pub(super) fn undo(self) {
        for link in self.links.iter().rev() {
            let _ = fs::remove_file(link);
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

/// Makes the planned links that are not there yet (one already in place points where the
/// plan does), with their folders; `None` after undoing them when one fails.
pub(super) fn make_links(links: &[(String, String)]) -> Option<Made> {
    let mut made = Made::default();
    for (path, target) in links {
        // Only the planned link (this run's, or one already there) counts as made.
        if fs::symlink_metadata(path).is_ok() {
            if fs::read_link(path).is_ok_and(|t| t == Path::new(target)) {
                continue;
            }
            made.undo();
            return None;
        }
        let Some(parent) = Path::new(path).parent() else {
            made.undo();
            return None;
        };
        let mut missing: Vec<PathBuf> = parent
            .ancestors()
            .take_while(|p| fs::symlink_metadata(p).is_err())
            .map(Path::to_path_buf)
            .collect();
        missing.reverse();
        let ok = fs::create_dir_all(parent).is_ok();
        made.dirs.extend(missing);
        if !ok || std::os::unix::fs::symlink(target, path).is_err() {
            made.undo();
            return None;
        }
        made.links.push(path.clone());
    }
    Some(made)
}

#[cfg(test)]
mod tests {
    use super::make_links;

    #[test]
    fn a_link_that_fails_undoes_the_links_and_folders_made() {
        let root = std::env::temp_dir().join(format!("ht-add-links-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("file"), "x").unwrap();
        let at = |p: &str| root.join(p).to_str().unwrap().to_owned();
        let links = [
            (at("a/b/x"), "/target".to_owned()),
            (at("file/y"), "/target".to_owned()),
        ];
        assert!(make_links(&links).is_none());
        assert!(!root.join("a").exists());
        assert!(root.join("file").is_file());
        let made = make_links(&links[..1]).unwrap();
        assert_eq!(
            std::fs::read_link(root.join("a/b/x")).unwrap().to_str(),
            Some("/target")
        );
        made.undo();
        assert!(!root.join("a").exists());
        // A path that is there but not the planned link (another case of the same name on a
        // case-insensitive file system, or one made meanwhile) is not taken as made.
        std::os::unix::fs::symlink("/elsewhere", root.join("other")).unwrap();
        let links = [
            (at("a/x"), "/target".to_owned()),
            (at("other"), "/target".to_owned()),
        ];
        assert!(make_links(&links).is_none());
        assert!(!root.join("a").exists());
        assert_eq!(
            std::fs::read_link(root.join("other")).unwrap().to_str(),
            Some("/elsewhere")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

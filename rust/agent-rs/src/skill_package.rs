//! `importSkillPackage` (`src/services/skill-package-import.ts`): the skills of a package as
//! library resources, with the snapshot of the import.

use std::fs;
use std::path::Path;

use collate_rs::locale_compare;
use db_rs::paths::posix_join;
use emit_rs::js::trim;
use frontmatter_rs::JsValue;
use models_rs::imported_snapshot::{
    ImportedSnapshot, NewImportedSnapshot, create_imported_snapshot,
};
use models_rs::resource::{
    ConflictPolicy, Resource, UpsertResourceInput, UpsertResult, upsert_resource,
};
use models_rs::{Clock, SystemClock};
use serde_json::{Map, Value, json};

use crate::skill_discovery::{Skill, real_within};

/// `importSkillPackage`, read before anything is written.
pub struct Import<'a> {
    namespace: &'a str,
    plugin_display: &'a str,
    inputs: Vec<UpsertResourceInput>,
    /// The snapshot's `git_url`, `git_sha` and `categories`.
    metadata: Value,
}

/// Where a skill package is read, and what its rows say of it.
pub struct Package<'a> {
    /// The folder that holds it now.
    pub read_from: &'a str,
    /// The folder messages and links name.
    pub root: String,
    pub git_url: Option<String>,
    pub sha: Option<&'a str>,
}

/// `importSkillPackage` of a source: what it writes, or what it throws.
pub fn read_import<'a>(
    package: &Package,
    skills: &[Skill],
    namespace: &'a str,
) -> Result<Import<'a>, String> {
    let origin_ref = format!("{namespace}@{}", package.sha.unwrap_or("local"));
    let plugin_display = match namespace.rsplit('/').next().map(trim) {
        Some(segment) if !segment.is_empty() => segment,
        _ => namespace,
    };
    let imported_at = SystemClock.now_iso();
    let real = os_rs::canonicalize(package.read_from)
        .map_err(|_| format!("Couldn't read the folder {}.", package.root))?;
    let mut inputs = Vec::new();
    for skill in skills {
        let mut input = skill_resource(
            package,
            &real,
            skill,
            namespace,
            plugin_display,
            &imported_at,
        )?;
        input.origin_ref = origin_ref.clone();
        inputs.push(input);
    }
    let mut categories: Vec<(&str, Vec<&str>)> = Vec::new();
    for skill in skills {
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
    if let Some(url) = &package.git_url {
        metadata.insert("git_url".into(), json!(url));
    }
    if let Some(sha) = package.sha {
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
    /// The names of the skills.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.inputs.iter().map(|input| input.name.as_str())
    }

    /// The resource upserts and the imported snapshot.
    pub fn write(&self, model: &models_rs::Ctx) -> Result<ImportedSnapshot, String> {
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

/// `buildSkillResource` (without its `origin_ref`): the input, or what it throws.
fn skill_resource(
    package: &Package,
    inside: &Path,
    skill: &Skill,
    namespace: &str,
    plugin_name: &str,
    imported_at: &str,
) -> Result<UpsertResourceInput, String> {
    let relative = format!("{}/SKILL.md", skill.dir);
    let path = posix_join(&[&package.root, &relative]);
    let bytes = real_within(&posix_join(&[package.read_from, &relative]), inside)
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
        package.read_from,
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
            "source_label": namespace,
            "plugin_name": plugin_name,
            "source_plugin_kind": "skill-package",
            "relative_path": relative,
            "imported_at": imported_at,
        }),
    );
    Ok(UpsertResourceInput {
        resource_type: "skill".into(),
        name: safe.to_owned(),
        namespace: namespace.to_owned(),
        description: field("description").unwrap_or_default(),
        content: trim(&parsed.content).to_owned(),
        metadata: Value::Object(metadata),
        source: relative,
        origin_kind: "local_snapshot".into(),
        origin_ref: String::new(),
    })
}

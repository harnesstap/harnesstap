//! `importSkillPackage` (`src/services/skill-package-import.ts`): the skills of a package as
//! library resources, with the snapshot of the import.

use std::fs;
use std::path::Path;

use collate_rs::locale_compare;
use db_rs::paths::posix_join;
use emit_rs::js::trim;
use frontmatter_rs::{FrontmatterError, JsValue};
use models_rs::imported_snapshot::{
    ImportedSnapshot, NewImportedSnapshot, create_imported_snapshot,
};
use models_rs::resource::{
    ConflictPolicy, Resource, UpsertResourceInput, UpsertResult, upsert_resource,
};
use models_rs::{Clock, SystemClock};
use serde_json::{Map, Value, json};

use crate::skill_discovery::Skill;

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

/// `importSkillPackage`, read before anything is written.
pub struct Import<'a> {
    /// The cache folder the original reads the checkout from: named in messages and links.
    pub root: String,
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

/// `importSkillPackage` of a package: what it writes, what it throws, or `None` for what the
/// port does not read (a frontmatter or file it cannot read, a category named like an
/// `Object.prototype` key, which crashes the original after its upserts).
pub fn read_import<'a>(
    package: &Package,
    skills: &[Skill],
    namespace: &'a str,
) -> Option<Result<Import<'a>, String>> {
    let root = package.root.clone();
    let origin_ref = format!("{namespace}@{}", package.sha.unwrap_or("local"));
    let plugin_display = match namespace.rsplit('/').next().map(trim) {
        Some(segment) if !segment.is_empty() => segment,
        _ => namespace,
    };
    let imported_at = SystemClock.now_iso();
    let mut inputs = Vec::new();
    for skill in skills {
        let read = (package.read_from, root.as_str());
        match skill_resource(read, skill, namespace, plugin_display, &imported_at)? {
            Ok(mut input) => {
                input.origin_ref = origin_ref.clone();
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
    let mut metadata = Map::new();
    if let Some(url) = &package.git_url {
        metadata.insert("git_url".into(), json!(url));
    }
    if let Some(sha) = package.sha {
        metadata.insert("git_sha".into(), json!(sha));
    }
    metadata.insert("categories".into(), Value::Object(categories));
    let metadata = Value::Object(metadata);
    Some(Ok(Import {
        root,
        namespace,
        plugin_display,
        inputs,
        metadata,
    }))
}

impl Import<'_> {
    /// The names of the skills.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.inputs.iter().map(|input| input.name.as_str())
    }

    /// The resource upserts and the imported snapshot.
    pub fn write(&self, model: &models_rs::Ctx) -> Option<ImportedSnapshot> {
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

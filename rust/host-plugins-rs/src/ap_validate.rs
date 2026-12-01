//! `src/services/agent-plugins/validate.ts`: the Agent Plugins 1.0.0 manifest check
//! (`diagnoseApManifest` in its `import` and `strict` modes, `validateApManifest`) and
//! the in-memory `$schema` read compat (`withDefaultedApSchema`). Pure: nothing is read
//! or written.

use serde_json::{Map, Value};

use crate::schema_registry::{AP_SCHEMA_URL, ApSchemaLookup, lookup_ap_schema};

/// Agent Plugins 1.0 core fields. The schema is closed: nothing else is legal.
const CORE_FIELDS: [&str; 10] = [
    "$schema",
    "name",
    "version",
    "description",
    "author",
    "homepage",
    "repository",
    "license",
    "keywords",
    "extensions",
];

const AUTHOR_FIELDS: [&str; 3] = ["name", "email", "url"];

/// `ManifestValidationError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestValidationError {
    pub problems: Vec<String>,
}

impl ManifestValidationError {
    pub const NAME: &'static str = "ManifestValidationError";

    /// The error's `message`.
    pub fn message(&self) -> String {
        let lines: Vec<String> = self.problems.iter().map(|p| format!("  {p}")).collect();
        format!("Invalid Agent Plugins manifest:\n{}", lines.join("\n"))
    }
}

impl std::fmt::Display for ManifestValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ManifestValidationError {}

/// `ApManifestMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApManifestMode {
    Import,
    Strict,
}

/// `ApManifestDiagnosis`. `manifest` keeps the original's key order (array-index keys
/// first, as `{ ...manifest }` lays them out).
#[derive(Clone, Debug, PartialEq)]
pub struct ApManifestDiagnosis {
    pub manifest: Option<Map<String, Value>>,
    pub fatal: Vec<String>,
    pub reported: Vec<String>,
}

/// `{ ...object }`: the own keys in JavaScript's order.
fn spread(object: &Map<String, Value>) -> Map<String, Value> {
    emit_rs::js::ordered_entries(object)
        .into_iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn non_empty_string(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn author_problems(author: &Value) -> Vec<String> {
    let Value::Object(author) = author else {
        return vec!["author must be an object with optional name, email, and url strings".into()];
    };
    emit_rs::js::ordered_entries(author)
        .into_iter()
        .filter_map(|(key, value)| {
            if !AUTHOR_FIELDS.contains(&key.as_str()) {
                Some(format!("author.{key} is not allowed"))
            } else if !value.is_string() {
                Some(format!("author.{key} must be a string"))
            } else {
                None
            }
        })
        .collect()
}

/// `diagnoseApManifest(manifest, mode)`.
pub fn diagnose_ap_manifest(manifest: &Value, mode: ApManifestMode) -> ApManifestDiagnosis {
    let Value::Object(manifest) = manifest else {
        return ApManifestDiagnosis {
            manifest: None,
            fatal: vec!["manifest must be a JSON object".into()],
            reported: Vec::new(),
        };
    };
    let strict = mode == ApManifestMode::Strict;
    let mut document = spread(manifest);
    let mut fatal: Vec<String> = Vec::new();
    let mut reported: Vec<String> = Vec::new();

    let unknown: Vec<String> = document
        .keys()
        .filter(|k| !CORE_FIELDS.contains(&k.as_str()))
        .cloned()
        .collect();
    for key in unknown {
        if strict {
            fatal.push(format!(
                "unknown top-level field \"{key}\": HarnessTap fields belong under extensions[\"com.harnesstap\"]"
            ));
        } else {
            reported.push(format!(
                "unknown top-level field \"{key}\" reported and ignored"
            ));
        }
        document.shift_remove(&key);
    }

    match non_empty_string(document.get("$schema")) {
        None => fatal.push("$schema is required and must be a string".into()),
        Some(schema) => match lookup_ap_schema(schema) {
            ApSchemaLookup::Current => {}
            ApSchemaLookup::UnsupportedSpec => fatal.push(format!(
                "unsupported Agent Plugins version: $schema \"{schema}\" (this HarnessTap version reads {AP_SCHEMA_URL})"
            )),
            ApSchemaLookup::Legacy | ApSchemaLookup::Unknown => fatal.push(format!(
                "$schema \"{schema}\" is not a supported Agent Plugins manifest (this HarnessTap version reads {AP_SCHEMA_URL})"
            )),
        },
    }

    match document.get("name") {
        Some(Value::String(name)) => {
            if !plugin_model_rs::name::is_valid_ap_name(name) {
                fatal.push(format!(
                    "name \"{name}\" violates the Agent Plugins name rules (1-64 chars, a-z0-9-. , alphanumeric first and last, no -- or ..)"
                ));
            }
        }
        _ => fatal.push("name is required and must be a string".into()),
    }

    match document.get("version") {
        None => {
            if strict {
                fatal.push("version is required and must be a string".into());
            }
        }
        Some(Value::String(version)) => {
            if strict {
                let options = node_semver_rs::Options::STRICT;
                if node_semver_rs::valid(version, options).is_none() {
                    fatal.push(format!(
                        "version \"{version}\" is not a valid semantic version"
                    ));
                }
            } else if version.is_empty() {
                document.shift_remove("version");
            }
        }
        Some(_) => fatal.push("version is required and must be a string".into()),
    }

    if document.get("description").is_some_and(|v| !v.is_string()) {
        fatal.push("description must be a string".into());
    }
    for key in ["homepage", "repository", "license"] {
        if document.get(key).is_some_and(|v| !v.is_string()) {
            fatal.push(format!("{key} must be a string"));
        }
    }
    if let Some(keywords) = document.get("keywords") {
        let ok = keywords
            .as_array()
            .is_some_and(|entries| entries.iter().all(Value::is_string));
        if !ok {
            fatal.push("keywords must be an array of strings".into());
        }
    }
    if let Some(author) = document.get("author") {
        fatal.extend(author_problems(author));
    }
    if document.get("extensions").is_some_and(|v| !v.is_object()) {
        if strict {
            fatal.push("extensions must be an object keyed by reverse-DNS namespace".into());
        } else {
            reported.push("extensions is not an object; reported and ignored".into());
            document.shift_remove("extensions");
        }
    }

    ApManifestDiagnosis {
        manifest: fatal.is_empty().then_some(document),
        fatal,
        reported,
    }
}

/// `validateApManifest(manifest)`: the publish and authoring lint.
pub fn validate_ap_manifest(manifest: &Value) -> Result<(), ManifestValidationError> {
    let diagnosis = diagnose_ap_manifest(manifest, ApManifestMode::Strict);
    let mut problems = diagnosis.fatal;
    problems.extend(diagnosis.reported);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(ManifestValidationError { problems })
    }
}

/// `withDefaultedApSchema`'s result. `notice` is the line the original writes to stderr
/// when the command runs with `-v` or `--verbose`.
#[derive(Clone, Debug, PartialEq)]
pub struct DefaultedApSchema {
    pub manifest: Value,
    pub defaulted: bool,
    pub upgraded_from: Option<String>,
    pub notice: Option<String>,
}

/// `{ ...document, $schema: AP_SCHEMA_URL }`.
fn with_schema(document: &Map<String, Value>) -> Value {
    let mut out = spread(document);
    out.insert("$schema".into(), Value::String(AP_SCHEMA_URL.into()));
    Value::Object(out)
}

/// `withDefaultedApSchema(manifest)`: read compat for `plugin.json` `$schema`, in memory
/// only. A missing or empty one is defaulted, a legacy HarnessTap one upgraded, anything
/// else left alone.
pub fn with_defaulted_ap_schema(manifest: &Value) -> DefaultedApSchema {
    let unchanged = || DefaultedApSchema {
        manifest: manifest.clone(),
        defaulted: false,
        upgraded_from: None,
        notice: None,
    };
    let Value::Object(document) = manifest else {
        return unchanged();
    };
    match document.get("$schema") {
        Some(Value::String(schema)) if !schema.is_empty() => {
            if lookup_ap_schema(schema) != ApSchemaLookup::Legacy {
                return unchanged();
            }
            DefaultedApSchema {
                manifest: with_schema(document),
                defaulted: false,
                upgraded_from: Some(schema.clone()),
                notice: Some(format!(
                    "plugin.json uses legacy $schema {schema}; reading it as {AP_SCHEMA_URL}"
                )),
            }
        }
        None | Some(Value::String(_)) => DefaultedApSchema {
            manifest: with_schema(document),
            defaulted: true,
            upgraded_from: None,
            notice: Some(format!(
                "plugin.json is missing $schema; defaulting to {AP_SCHEMA_URL}"
            )),
        },
        Some(_) => unchanged(),
    }
}

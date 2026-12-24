//! `--vendor-extensions`: agents, commands and hooks copied into the folders Copilot and Codex
//! read (`planVendorExtensions` in `src/services/agent-plugins/vendor-extensions.ts`).
//!
//! A hook may run a script that lives outside the package. It is copied into the package only
//! when it is a script (it starts with `#!` or is executable), and the copy is reported; a hook
//! naming any other outside file is left out (`rust/DECISIONS.md`, ADR-033). A package made to
//! be shared takes no outside file at all.

use std::path::Path;

use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json, js_value_from_json};
use frontmatter_rs::{JsValue, stringify};
use host_plugins_rs::spec_mcp::js_object;
use models_rs::resource::{AttachedResource, Resource};
use plugin_model_rs::Plugin;
use serde_json::{Map, Value, json};

const COPILOT: &str = "com.github.copilot";
const OPENAI: &str = "com.openai";

/// Whether a package gets the vendor files, and what its hooks may bring along.
#[derive(Clone, Copy)]
pub(crate) enum Vendor<'a> {
    None,
    /// Only what the library holds.
    Library,
    /// Also the scripts its hooks run, reading `~` as this folder.
    Scripts(&'a str),
}

impl<'a> Vendor<'a> {
    pub fn home(self) -> Option<&'a str> {
        match self {
            Vendor::Scripts(home) => Some(home),
            Vendor::None | Vendor::Library => None,
        }
    }
}

/// Files to add to a package, as `(path, text)`, and what to tell the user.
#[derive(Default)]
pub(crate) struct VendorPlan {
    pub files: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

fn safe_stem(name: &str) -> String {
    let mut out = String::new();
    for c in emit_rs::js::trim(name).chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(128).collect();
    match out.as_str() {
        "" | "." | ".." => "item".into(),
        _ => out,
    }
}

fn markdown(stem: &str, resource: &Resource) -> Result<String, String> {
    let mut data = vec![("name".to_owned(), JsValue::String(stem.to_owned()))];
    if !resource.description.is_empty() {
        data.push((
            "description".into(),
            js_value_from_json(&Value::from(resource.description.as_str())),
        ));
    }
    stringify(&resource.content, &JsValue::Object(data)).map_err(|e| e.message().to_owned())
}

fn bare(token: &str) -> &str {
    let token = token.strip_prefix(['"', '\'']).unwrap_or(token);
    token.strip_suffix(['"', '\'']).unwrap_or(token)
}

fn outside(token: &str) -> bool {
    let bare = bare(token);
    let drive = bare.as_bytes();
    bare == "~"
        || bare.starts_with("~/")
        || bare.starts_with('/')
        || (drive.len() > 2
            && drive[0].is_ascii_alphabetic()
            && drive[1] == b':'
            && matches!(drive[2], b'\\' | b'/'))
        || bare.replace('\\', "/").split('/').any(|part| part == "..")
}

/// The text of a script outside the package.
fn read_script(path: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    let text = String::from_utf8(std::fs::read(path).ok()?).ok()?;
    (text.starts_with("#!") || meta.permissions().mode() & 0o111 != 0).then_some(text)
}

struct Bundler<'a> {
    plan: &'a mut VendorPlan,
    dir: String,
    hook: String,
    /// `None`: no outside file is copied.
    home: Option<&'a str>,
}

impl Bundler<'_> {
    fn add(&mut self, stem: &str, text: String) -> String {
        let mut path = format!("{}/{stem}", self.dir);
        for suffix in 1.. {
            match self.plan.files.iter().find(|(p, _)| *p == path) {
                Some((_, known)) if *known == text => return path,
                Some(_) => {
                    path = format!("{}/{}-{suffix}-{stem}", self.dir, safe_stem(&self.hook));
                }
                None => break,
            }
        }
        self.plan.files.push((path.clone(), text));
        path
    }

    /// The command with each outside script replaced by its copy; `None` drops the hook.
    fn command(&mut self, command: &str) -> Option<String> {
        let mut out = String::new();
        for piece in command.split_inclusive(char::is_whitespace) {
            let token = piece.trim_end_matches(char::is_whitespace);
            let space = &piece[token.len()..];
            if token.is_empty() || !outside(token) {
                out.push_str(piece);
                continue;
            }
            let named = bare(token);
            let absolute = match (self.home, named.strip_prefix("~/")) {
                (Some(home), Some(rest)) => format!("{home}/{rest}"),
                _ => named.to_owned(),
            };
            let copied = self.home.is_some() && Path::new(&absolute).is_absolute();
            let text = copied.then(|| read_script(&absolute)).flatten();
            let Some(text) = text else {
                self.plan.warnings.push(format!(
                    "Skipped hook \"{}\": {named} is outside the package and was not bundled.",
                    self.hook
                ));
                return None;
            };
            let stem = safe_stem(absolute.rsplit('/').next().unwrap_or_default());
            let copy = self.add(&stem, text);
            self.plan.warnings.push(format!(
                "Copied {named} into the package as {copy} for hook \"{}\".",
                self.hook
            ));
            out.push_str(&format!("./{copy}{space}"));
        }
        Some(out)
    }

    fn entry(&mut self, value: &Value) -> Option<Value> {
        Some(match value {
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|v| self.entry(v))
                    .collect::<Option<Vec<_>>>()?,
            ),
            Value::Object(map) => {
                let mut next = Map::new();
                for (key, value) in map {
                    let value = match value {
                        Value::String(text) if key == "command" || key == "commandWindows" => {
                            Value::from(self.command(text)?)
                        }
                        value => self.entry(value)?,
                    };
                    next.insert(key.clone(), value);
                }
                Value::Object(next)
            }
            other => other.clone(),
        })
    }
}

/// The hooks a client can run from the package: `{ hooks }`, or `None` when none is left.
fn hooks_document(
    plan: &mut VendorPlan,
    hooks: &[(String, Map<String, Value>)],
    namespace: &str,
    home: Option<&str>,
) -> Option<String> {
    let mut kept = Vec::new();
    for (name, metadata) in hooks {
        let mut bundler = Bundler {
            plan,
            dir: format!("{namespace}/hooks"),
            hook: name.clone(),
            home,
        };
        let script = metadata["script"].as_str().unwrap_or_default();
        let Some(script) = bundler.command(script) else {
            continue;
        };
        let mut hook = metadata.clone();
        hook.insert("script".into(), script.into());
        for key in ["hook_entry", "commandWindows"] {
            let Some(value) = metadata.get(key).filter(|v| !v.is_null()) else {
                continue;
            };
            let next = match value {
                Value::String(text) => bundler.command(text).map(Value::from),
                value => bundler.entry(value),
            };
            match next {
                Some(next) => {
                    hook.insert(key.into(), next);
                }
                None => {
                    hook.clear();
                    break;
                }
            }
        }
        if !hook.is_empty() {
            kept.push(Value::Object(hook));
        }
    }
    let document = build_hooks_json(
        &kept,
        &BuildHooksJsonOptions {
            include_plugin_root: true,
            ..Default::default()
        },
    );
    document["hooks"]
        .as_object()
        .is_some_and(|hooks| !hooks.is_empty())
        .then(|| format!("{}\n", emit_rs::json::stringify(&document, "  ")))
}

/// Adds `patch` to the settings the manifest holds for `namespace`.
fn merge(manifest: &mut Value, namespace: &str, patch: Vec<(String, Value)>) {
    let extensions = &mut manifest["extensions"];
    let mut merged = extensions
        .get(namespace)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    merged.extend(patch);
    if let Some(extensions) = extensions.as_object_mut() {
        extensions.insert(namespace.into(), merged.into());
    }
}

/// Plans the vendor files and adds what they need to `manifest`.
pub(crate) fn plan_vendor_extensions(
    plugin: &Plugin,
    resources: &[AttachedResource],
    manifest: &mut Value,
    home: Option<&str>,
) -> Result<VendorPlan, String> {
    let mut plan = VendorPlan::default();
    let mut copied = false;
    for (kind, folder, extension) in [
        ("agent", "agents", ".agent.md"),
        ("command", "commands", ".md"),
    ] {
        for resource in crate::ap_build::of_type(resources, kind) {
            let stem = safe_stem(&resource.name);
            let text = markdown(&stem, resource)?;
            let path = format!("{COPILOT}/{folder}/{stem}{extension}");
            if plan.files.iter().any(|(known, _)| *known == path) {
                plan.warnings.push(format!(
                    "{kind} \"{}\" was not copied: another one is already at {path}",
                    resource.name
                ));
                continue;
            }
            plan.files.push((path, text));
            copied = true;
        }
    }

    let mut hooks = Vec::new();
    for attached in resources {
        let resource = &attached.resource;
        if resource.resource_type != "hook" {
            continue;
        }
        let text = |key: &str| {
            let value = resource.metadata.get(key).and_then(Value::as_str);
            value.is_some_and(|v| !v.is_empty())
        };
        match resource.metadata.as_object() {
            Some(metadata) if text("event") && text("script") => {
                hooks.push((resource.name.clone(), metadata.clone()));
            }
            _ => plan.warnings.push(format!(
                "hook \"{}\" was not copied into vendor namespaces because it has no event and script",
                resource.name
            )),
        }
    }
    let copilot = hooks_document(&mut plan, &hooks, COPILOT, home);
    // A package that already declares its Codex hooks keeps them.
    let current = manifest["extensions"]
        .get(OPENAI)
        .cloned()
        .unwrap_or(json!({}));
    let openai = match current.get("hooks") {
        Some(Value::String(_)) => None,
        _ => hooks_document(&mut plan, &hooks, OPENAI, home),
    };
    if copilot.is_some() || openai.is_some() {
        let mut interface = current
            .get("interface")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in [
            ("displayName", &plugin.name),
            ("shortDescription", &plugin.description),
        ] {
            if !interface.get(key).is_some_and(emit_rs::js::truthy) && !value.is_empty() {
                interface.insert(key.into(), value.as_str().into());
            }
        }
        let mut patch = Vec::new();
        if openai.is_some() {
            patch.push(("hooks".to_owned(), json!("./com.openai/hooks/hooks.json")));
        }
        patch.push((
            "interface".to_owned(),
            Value::Object(js_object(interface.into_iter().collect())),
        ));
        merge(manifest, OPENAI, patch);
    }
    for (namespace, document) in [(COPILOT, copilot), (OPENAI, openai)] {
        if let Some(text) = document {
            plan.files
                .push((format!("{namespace}/hooks/hooks.json"), text));
        }
    }
    if plan.files.iter().any(|(path, _)| path.starts_with(COPILOT)) {
        merge(manifest, COPILOT, Vec::new());
    }
    if copied {
        plan.warnings.push("agents and commands were copied under com.github.copilot; Codex does not document those paths, so they were not copied under com.openai".into());
    }
    let mut seen = std::collections::HashSet::new();
    plan.warnings.retain(|warning| seen.insert(warning.clone()));
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn only_scripts_are_copied_and_each_copy_is_named() {
        let dir = std::env::temp_dir().join(format!("ht-vendor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, text: &str| {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
        };
        write("check.sh", "#!/bin/sh\n");
        write("notes.txt", "private\n");
        let home = dir.to_str().unwrap().to_owned();
        let mut plan = VendorPlan::default();
        let mut bundler = Bundler {
            plan: &mut plan,
            dir: "hooks".into(),
            hook: "guard".into(),
            home: Some(&home),
        };
        let copied = bundler.command("sh ~/check.sh --all");
        assert_eq!(copied.as_deref(), Some("sh ./hooks/check.sh --all"));
        for refused in [
            "cat ~/notes.txt",
            "cat ../notes.txt",
            "cat ~/missing",
            "ls ~",
        ] {
            assert_eq!(bundler.command(refused), None, "{refused}");
        }
        assert_eq!(
            plan.files,
            [("hooks/check.sh".into(), "#!/bin/sh\n".into())]
        );
        assert_eq!(plan.warnings.len(), 5, "{:?}", plan.warnings);
        assert!(plan.warnings[0].starts_with("Copied ~/check.sh into the package"));
        let script = dir.join("check.sh");
        let mut plan = VendorPlan::default();
        let mut shared = Bundler {
            plan: &mut plan,
            dir: "hooks".into(),
            hook: "guard".into(),
            home: None,
        };
        assert_eq!(shared.command(script.to_str().unwrap()), None);
        assert!(plan.files.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

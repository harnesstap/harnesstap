//! Agents, commands and hooks in the folders other clients read (`planVendorExtensions` in
//! `src/services/agent-plugins/vendor-extensions.ts`): `com.github.copilot/` and, for hooks,
//! `com.openai/`.
//!
//! Only what the library holds is written: a hook whose command names a file outside the package
//! is left out, with a warning.

use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json};
use emit_rs::js::{trim, truthy};
use models_rs::resource::AttachedResource;
use plugin_model_rs::Plugin;
use serde_json::{Map, Value, json};

use crate::ap_build::{R, markdown, of_type};

const COPILOT: &str = "com.github.copilot";
const OPENAI: &str = "com.openai";

#[derive(Default)]
pub(crate) struct Plan {
    pub files: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

/// `safeStem`: a file name of letters, digits, `.`, `_` and `-`.
fn safe_stem(name: &str) -> String {
    let mut stem = String::new();
    let mut replaced = false;
    for c in trim(name).chars() {
        let kept = c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        match (kept, c) {
            (true, _) => stem.push(c),
            (false, '/' | '\\') => stem.push('-'),
            (false, _) if !replaced => stem.push('-'),
            _ => {}
        }
        replaced = !kept && !matches!(c, '/' | '\\');
    }
    let stem = stem.trim_matches('-');
    let stem = &stem[..stem.len().min(128)];
    match stem {
        "" | "." | ".." => "item".to_owned(),
        _ => stem.to_owned(),
    }
}

/// The first word of `command` that names a path outside the package (`outsidePackageToken`).
fn outside(command: &str) -> Option<&str> {
    let quote = ['\'', '"'];
    command.split_whitespace().find_map(|word| {
        let bare = word.strip_prefix(quote).unwrap_or(word);
        let bare = bare.strip_suffix(quote).unwrap_or(bare);
        let mut start = bare.chars();
        let drive = start.next().is_some_and(|c| c.is_ascii_alphabetic())
            && start.next() == Some(':')
            && matches!(start.next(), Some('/' | '\\'));
        let out = bare == "~"
            || bare.starts_with("~/")
            || bare.starts_with('/')
            || drive
            || bare.split(['/', '\\']).any(|part| part == "..");
        out.then_some(bare)
    })
}

/// The same, of every `command` and `commandWindows` in a hook entry.
fn outside_entry(value: &Value) -> Option<&str> {
    match value {
        Value::Array(items) => items.iter().find_map(outside_entry),
        Value::Object(fields) => fields.iter().find_map(|(key, value)| match value {
            Value::String(command) if key == "command" || key == "commandWindows" => {
                outside(command)
            }
            _ => outside_entry(value),
        }),
        _ => None,
    }
}

/// `asHook`.
fn is_hook(metadata: &Value) -> bool {
    let named = |key: &str| {
        let value = metadata.get(key).and_then(Value::as_str);
        value.is_some_and(|text| !text.is_empty())
    };
    named("event") && named("script")
}

/// `manifest.extensions[namespace]`, made when it is not an object.
fn extension<'a>(manifest: &'a mut Value, namespace: &str) -> Option<&'a mut Map<String, Value>> {
    let extensions = manifest.as_object_mut()?;
    let extensions = extensions.entry("extensions").or_insert_with(|| json!({}));
    let found = extensions
        .as_object_mut()?
        .entry(namespace)
        .or_insert_with(|| json!({}));
    if !found.is_object() {
        *found = json!({});
    }
    found.as_object_mut()
}

/// `planVendorExtensions`: the files to add, and the manifest pointing at them.
pub(crate) fn plan(
    plugin: &Plugin,
    resources: &[AttachedResource],
    manifest: &mut Value,
) -> R<Plan> {
    let mut plan = Plan::default();
    for (kind, folder, suffix) in [
        ("agent", "agents", ".agent.md"),
        ("command", "commands", ".md"),
    ] {
        for resource in of_type(resources, kind) {
            let stem = safe_stem(&resource.name);
            let mut data = vec![("name".to_owned(), Value::from(stem.as_str()))];
            if !resource.description.is_empty() {
                data.push(("description".into(), resource.description.as_str().into()));
            }
            let text = markdown(data, &resource.content)?;
            let path = format!("{COPILOT}/{folder}/{stem}{suffix}");
            plan.files.push((path, text));
        }
    }
    let copied = !plan.files.is_empty();

    let mut hooks = Vec::new();
    for attached in resources {
        let resource = &attached.resource;
        if resource.resource_type != "hook" {
            continue;
        }
        let (name, hook) = (&resource.name, &resource.metadata);
        if !is_hook(hook) {
            plan.warnings.push(format!(
                "hook \"{name}\" was not copied into vendor namespaces because it has no event and script"
            ));
            continue;
        }
        let script = hook["script"].as_str().and_then(outside);
        let windows = hook.get("commandWindows").and_then(Value::as_str);
        let found = script
            .or_else(|| windows.and_then(outside))
            .or_else(|| hook.get("hook_entry").and_then(outside_entry));
        match found {
            Some(path) => plan.warnings.push(format!(
                "Skipped hook \"{name}\": {path} is outside the package and was not bundled."
            )),
            None => hooks.push(hook.clone()),
        }
    }
    if !hooks.is_empty() {
        let options = BuildHooksJsonOptions {
            include_plugin_root: true,
            ..Default::default()
        };
        let document = build_hooks_json(&hooks, &options);
        let text = format!("{}\n", emit_rs::json::stringify(&document, "  "));
        let copilot = format!("{COPILOT}/hooks/hooks.json");
        plan.files.push((copilot, text.clone()));
        if let Some(openai) = extension(manifest, OPENAI) {
            if !openai.get("hooks").is_some_and(Value::is_string) {
                plan.files
                    .push((format!("{OPENAI}/hooks/hooks.json"), text));
                openai.insert("hooks".into(), "./com.openai/hooks/hooks.json".into());
            }
            let shown = openai.get("interface").and_then(Value::as_object);
            let mut shown = shown.cloned().unwrap_or_default();
            let description = plugin.description.as_str();
            for (key, value) in [
                ("displayName", plugin.name.as_str()),
                ("shortDescription", description),
            ] {
                if !value.is_empty() && !shown.get(key).is_some_and(truthy) {
                    shown.insert(key.into(), value.into());
                }
            }
            openai.insert("interface".into(), shown.into());
        }
    }
    if !plan.files.is_empty() {
        extension(manifest, COPILOT);
    }
    if copied {
        plan.warnings.push(
            "agents and commands were copied under com.github.copilot; Codex does not document those paths, so they were not copied under com.openai"
                .to_owned(),
        );
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::{outside, outside_entry, safe_stem};
    use serde_json::json;

    #[test]
    fn a_stem_is_a_plain_file_name() {
        assert_eq!(safe_stem(" a/b\\c d  é!e "), "a-b-c-d-e");
        assert_eq!(safe_stem("../.."), "..-..");
        for name in ["", "..", "é", "///"] {
            assert_eq!(safe_stem(name), "item", "{name}");
        }
        assert_eq!(safe_stem(&"x".repeat(200)).len(), 128);
    }

    #[test]
    fn a_command_that_leaves_the_package_is_seen() {
        for command in [
            "~/x.sh",
            "sh '/etc/x'",
            "node ../x.js",
            "a\\..\\b",
            "C:\\x.cmd",
            "cat ~",
        ] {
            assert!(outside(command).is_some(), "{command}");
        }
        for command in ["./x.sh", "sh hooks/x.sh --a=b", "echo a..b 2>/dev/null"] {
            assert_eq!(outside(command), None, "{command}");
        }
        let entry = json!({ "hooks": [{ "type": "command", "commandWindows": "type ..\\x" }] });
        assert_eq!(outside_entry(&entry), Some("..\\x"));
    }
}

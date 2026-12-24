//! `planVendorExtensions` (`src/services/agent-plugins/vendor-extensions.ts`): the opt-in copies
//! of agents, commands and hooks in the folders of other tools. A hook that runs a file outside
//! the package is left out with a warning: the file itself is not copied.

use apm_rs::hook_serialization::{BuildHooksJsonOptions, build_hooks_json};
use models_rs::resource::AttachedResource;
use plugin_model_rs::Plugin;
use serde_json::{Map, Value, json};

use crate::ap_build::{BuildError, markdown, of_type};

const COPILOT: &str = "com.github.copilot";
const OPENAI: &str = "com.openai";

#[derive(Default)]
pub(crate) struct VendorFiles {
    pub(crate) files: Vec<(String, String)>,
    pub(crate) warnings: Vec<String>,
}

fn safe_stem(name: &str) -> String {
    let mut stem = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            stem.push(c);
        } else if !stem.ends_with('-') {
            stem.push('-');
        }
    }
    let stem: String = stem.trim_matches('-').chars().take(128).collect();
    if matches!(stem.as_str(), "" | "." | "..") {
        "item".into()
    } else {
        stem
    }
}

/// Whether a word of a command names a file outside the package.
fn is_outside(word: &str) -> bool {
    let bare = word.trim_matches(['\'', '"']);
    let bytes = bare.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    bare == "~"
        || bare.starts_with("~/")
        || bare.starts_with('/')
        || drive
        || bare.split(['/', '\\']).any(|part| part == "..")
}

fn outside_word(command: &str) -> Option<String> {
    command
        .split_whitespace()
        .find(|word| is_outside(word))
        .map(|word| word.trim_matches(['\'', '"']).to_owned())
}

/// The first word of a command in `value` that leads outside the package.
fn outside_command(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => items.iter().find_map(outside_command),
        Value::Object(map) => map.iter().find_map(|(key, entry)| match entry {
            Value::String(command) if key == "command" || key == "commandWindows" => {
                outside_word(command)
            }
            other => outside_command(other),
        }),
        _ => None,
    }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// The files to add; `manifest` gets the extensions that name them.
pub(crate) fn plan(
    plugin: &Plugin,
    resources: &[AttachedResource],
    manifest: &mut Value,
) -> Result<VendorFiles, BuildError> {
    let mut out = VendorFiles::default();
    for (kind, folder, suffix) in [
        ("agent", "agents", "agent.md"),
        ("command", "commands", "md"),
    ] {
        for resource in of_type(resources, kind) {
            let stem = safe_stem(&resource.name);
            let data = vec![
                ("name".to_owned(), Value::from(stem.as_str())),
                ("description".into(), resource.description.as_str().into()),
            ];
            let content = markdown(data, &resource.content)?;
            out.files
                .push((format!("{COPILOT}/{folder}/{stem}.{suffix}"), content));
        }
    }
    let copied = !out.files.is_empty();

    let mut hooks = Vec::new();
    for resource in resources.iter().map(|r| &r.resource) {
        if resource.resource_type != "hook" {
            continue;
        }
        let name = &resource.name;
        let script = resource
            .metadata
            .as_object()
            .filter(|meta| text(meta, "event").is_some())
            .and_then(|meta| Some((meta, text(meta, "script")?)));
        let Some((meta, script)) = script else {
            out.warnings.push(format!(
                "hook \"{name}\" was not copied into vendor namespaces because it has no event and script"
            ));
            continue;
        };
        let outside =
            outside_word(script).or_else(|| meta.get("hook_entry").and_then(outside_command));
        if let Some(path) = outside {
            out.warnings.push(format!(
                "Skipped hook \"{name}\": {path} is outside the package and was not bundled."
            ));
            continue;
        }
        let mut hook = meta.clone();
        hook.insert("name".into(), name.as_str().into());
        hooks.push(Value::Object(hook));
    }

    let extensions = manifest
        .get_mut("extensions")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| BuildError::Held("a manifest without extensions".into()))?;
    if !hooks.is_empty() {
        let options = BuildHooksJsonOptions {
            include_plugin_root: true,
            ..Default::default()
        };
        let document = emit_rs::json::stringify(&build_hooks_json(&hooks, &options), "  ") + "\n";
        out.files
            .push((format!("{COPILOT}/hooks/hooks.json"), document.clone()));
        let mut openai = extensions
            .get(OPENAI)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if !openai.get("hooks").is_some_and(Value::is_string) {
            out.files
                .push((format!("{OPENAI}/hooks/hooks.json"), document));
            openai.insert("hooks".into(), "./com.openai/hooks/hooks.json".into());
        }
        let mut interface = openai
            .get("interface")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in [
            ("displayName", &plugin.name),
            ("shortDescription", &plugin.description),
        ] {
            let set = interface.get(key).is_some_and(emit_rs::js::truthy);
            if !set && !value.is_empty() {
                interface.insert(key.into(), value.as_str().into());
            }
        }
        openai.insert("interface".into(), interface.into());
        extensions.insert(OPENAI.into(), openai.into());
    }
    if (copied || !hooks.is_empty()) && !extensions.get(COPILOT).is_some_and(Value::is_object) {
        extensions.insert(COPILOT.into(), json!({}));
    }
    if copied {
        out.warnings.push(
            "agents and commands were copied under com.github.copilot; Codex does not document those paths, so they were not copied under com.openai".into(),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_that_leave_the_package() {
        for word in ["/bin/x", "~/x", "~", "\"/a\"", "../x", "a/../../b", "C:\\x"] {
            assert!(is_outside(word), "{word}");
        }
        for word in ["node", "./a.sh", "${CLAUDE_PLUGIN_ROOT}/a.sh", "--x=1", "."] {
            assert!(!is_outside(word), "{word}");
        }
        assert_eq!(safe_stem(" a/b  c! "), "a-b-c");
        assert_eq!(safe_stem(".."), "item");
    }
}

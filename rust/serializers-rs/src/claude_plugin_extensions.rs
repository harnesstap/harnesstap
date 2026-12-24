//! `applyClaudePluginExtensions` (`src/platforms/claude-plugin-extensions.ts`): the Claude Code
//! `.claude/settings.json` that declares the marketplaces (`extraKnownMarketplaces`) and turns on
//! the plugins (`enabledPlugins`) of a stacked plugin config, merged key by key into the
//! settings on disk and the generated settings. Reads `installed_plugins.json` and
//! `known_marketplaces.json` under the root; writes nothing.
//!
//! Held (`Held:` error): user JSON only `JSON.parse` reads, settings on disk that are not an
//! object, a string spread where a record is merged, a `__proto__` marketplace or plugin id (an
//! assignment sets the prototype there), a plugin id that is neither a string nor absent, and a
//! config whose `marketplaces` or `plugins` is a shape the original iterates as characters,
//! indices or a non-iterable.

use crate::HELD_PREFIX;
use crate::js::{JsResult, join};
use crate::support::{spread, type_error};
use emit_rs::js::truthy;
use host_plugins_rs::claude_installed::get_installed_plugin_record;
use host_plugins_rs::claude_marketplaces::{
    CLAUDE_KNOWN_MARKETPLACES_PATH, harness_tap_registered_sources,
};
use serde_json::{Map, Value, json};

const SETTINGS_PATH: &str = ".claude/settings.json";
const INSTALLED_PLUGINS_PATH: &str = ".claude/plugins/installed_plugins.json";

fn held(message: impl AsRef<str>) -> String {
    format!(
        "{HELD_PREFIX}applyClaudePluginExtensions {}",
        message.as_ref()
    )
}

/// `JSON.parse(text)`: `Ok(None)` where it throws, held where only `JSON.parse` reads it.
fn parse(text: &str, what: &str) -> JsResult<Option<Value>> {
    match serde_json::from_str(text) {
        Ok(value) => Ok(Some(value)),
        Err(_) if js_json_rs::only_json_parse_reads(text) => Err(held(format!(
            "would read {what}, which holds JSON HarnessTap cannot read"
        ))),
        Err(_) => Ok(None),
    }
}

/// `files.find((file) => file.path === path)?.content`.
fn pending_content<'a>(files: &'a [Value], path: &str) -> Option<&'a Value> {
    files
        .iter()
        .find(|f| f.get("path").and_then(Value::as_str) == Some(path))
        .and_then(|f| f.get("content"))
}

/// `parseObject(raw)`: a JSON object, `{}` for anything else.
fn parse_object(raw: Option<&Value>, what: &str) -> JsResult<Map<String, Value>> {
    let text = match raw {
        None | Some(Value::Null) => return Ok(Map::new()),
        Some(Value::String(s)) if s.is_empty() => return Ok(Map::new()),
        Some(Value::String(s)) => s,
        Some(_) => return Err(held(format!("with a {what} whose content is not text"))),
    };
    Ok(match parse(text, what)? {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    })
}

/// `{ ...(value ?? {}) }`, held for a string (spread by UTF-16 unit).
fn spread_record(value: Option<&Value>) -> JsResult<Map<String, Value>> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Err(held("would spread a string as a record")),
        Some(v) => Ok(spread(v)),
        None => Ok(Map::new()),
    }
}

/// `enabledPluginsRecord(value)`: a copy of a plain object, `{}` for anything else.
fn enabled_plugins_record(value: Option<&Value>) -> Map<String, Value> {
    match value {
        Some(v @ Value::Object(_)) => spread(v),
        _ => Map::new(),
    }
}

/// `value && typeof value === "object" && Object.keys(value).length > 0`.
fn has_keys(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        _ => false,
    }
}

/// `readExistingSettings(projectRoot)`: `{}` when the file is missing, unreadable or not JSON.
fn read_existing_settings(project_root: &str) -> JsResult<Map<String, Value>> {
    let path = join(&[project_root, SETTINGS_PATH]);
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(Map::new());
    };
    match parse(&String::from_utf8_lossy(&bytes), &path)? {
        None => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map),
        Some(_) => Err(held(format!("with {path} not a JSON object"))),
    }
}

/// `Object.keys(parsed.plugins ?? {})` of the `installed_plugins.json` this apply writes.
fn generated_installed_refs(files: &[Value]) -> JsResult<Vec<String>> {
    let parsed = parse_object(
        pending_content(files, INSTALLED_PLUGINS_PATH),
        INSTALLED_PLUGINS_PATH,
    )?;
    Ok(match parsed.get("plugins") {
        Some(Value::Object(map)) => map.keys().cloned().collect(),
        Some(Value::Array(items)) => (0..items.len()).map(|i| i.to_string()).collect(),
        Some(Value::String(s)) => (0..s.encode_utf16().count())
            .map(|i| i.to_string())
            .collect(),
        _ => Vec::new(),
    })
}

/// `declaredMarketplacesWithRegisteredSources(declared, files, projectRoot)`.
fn declared_marketplaces_with_registered_sources(
    env: &dyn db_rs::paths::Env,
    declared: &Map<String, Value>,
    files: &[Value],
    project_root: &str,
) -> JsResult<Map<String, Value>> {
    let known_raw = match pending_content(files, CLAUDE_KNOWN_MARKETPLACES_PATH) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(held(
                "with a known_marketplaces.json whose content is not text",
            ));
        }
        None => {
            let path = join(&[project_root, CLAUDE_KNOWN_MARKETPLACES_PATH]);
            match std::fs::read(&path) {
                Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
                // `existsSync` false reads as no text; a read error past it keeps `declared`.
                Err(_) if std::fs::metadata(&path).is_err() => None,
                Err(_) => return Ok(declared.clone()),
            }
        }
    };
    let registered = harness_tap_registered_sources(env, project_root, known_raw.as_deref())?;
    if registered.is_empty() {
        return Ok(declared.clone());
    }
    let mut aligned = Map::new();
    for (name, entry) in declared {
        let entry = match registered.get(name) {
            Some(source) => {
                if !entry.is_object() {
                    return Err(held(format!("with marketplace {name} not an object")));
                }
                let mut entry = spread(entry);
                entry.insert("source".into(), source.clone());
                Value::Object(entry)
            }
            None => entry.clone(),
        };
        aligned.insert(name.clone(), entry);
    }
    Ok(aligned)
}

/// `applyClaudePluginExtensions(files, config, projectRoot)` for a truthy `config`.
pub fn apply_claude_plugin_extensions(
    env: &dyn db_rs::paths::Env,
    files: Vec<Value>,
    config: &Value,
    project_root: &str,
) -> JsResult<Vec<Value>> {
    let field = |key: &str| config.as_object().and_then(|c| c.get(key));
    let (marketplaces, plugins) = (field("marketplaces"), field("plugins"));
    if !marketplaces.is_some_and(truthy) && !plugins.is_some_and(truthy) {
        return Ok(files);
    }

    let mut settings = read_existing_settings(project_root)?;
    let generated_settings = parse_object(pending_content(&files, SETTINGS_PATH), SETTINGS_PATH)?;
    let pending_installs = generated_installed_refs(&files)?;

    // `config.marketplaces && Object.keys(config.marketplaces).length > 0`
    let declared = match marketplaces {
        Some(Value::Object(map)) if !map.is_empty() => Some(map),
        Some(Value::String(s)) if !s.is_empty() => {
            return Err(held("with marketplaces that are a string"));
        }
        Some(Value::Array(items)) if !items.is_empty() => {
            return Err(held("with marketplaces that are an array"));
        }
        _ => None,
    };
    if let Some(declared) = declared {
        if declared.contains_key("__proto__") {
            return Err(held("with a __proto__ marketplace"));
        }
        let aligned =
            declared_marketplaces_with_registered_sources(env, declared, &files, project_root)?;
        let mut merged = spread_record(settings.get("extraKnownMarketplaces"))?;
        merged.extend(aligned);
        settings.insert("extraKnownMarketplaces".into(), Value::Object(merged));
    }

    // `config.plugins && config.plugins.length > 0`
    let list = match plugins {
        Some(Value::Array(items)) if !items.is_empty() => Some(items),
        Some(Value::String(s)) if !s.is_empty() => {
            return Err(held("with plugins that are a string"));
        }
        Some(Value::Object(map)) if map.contains_key("length") => {
            return Err(held("with plugins that are an object with a length"));
        }
        _ => None,
    };
    if let Some(list) = list {
        let on_disk = enabled_plugins_record(settings.get("enabledPlugins"));
        let mut enabled_plugins = on_disk.clone();
        enabled_plugins.extend(enabled_plugins_record(
            generated_settings.get("enabledPlugins"),
        ));
        for plugin in list {
            let (id, enabled) = match plugin {
                Value::Null => {
                    return Err(type_error("Cannot read properties of null (reading 'id')"));
                }
                Value::Object(p) => (p.get("id"), p.get("enabled")),
                _ => (None, None),
            };
            // A missing id is the key `"undefined"`, which `Set.has(undefined)` never finds.
            let (key, pending) = match id {
                None => ("undefined", false),
                Some(Value::String(s)) => (s.as_str(), pending_installs.contains(s)),
                Some(_) => return Err(held("with a plugin id that is not a string")),
            };
            if key == "__proto__" {
                return Err(held("with a __proto__ plugin id"));
            }
            let installed = get_installed_plugin_record(project_root, key)
                .map_err(|e| format!("{}: {}", e.name, e.message))?
                .is_some()
                || pending;
            let turned_on = enabled != Some(&Value::Bool(false));
            // A plugin the user disabled in settings.json stays disabled.
            if installed && !(on_disk.get(key) == Some(&Value::Bool(false)) && turned_on) {
                enabled_plugins.insert(key.to_owned(), Value::Bool(turned_on));
            }
        }
        if enabled_plugins.is_empty() {
            settings.shift_remove("enabledPlugins");
        } else {
            settings.insert("enabledPlugins".into(), Value::Object(enabled_plugins));
        }
    }

    let has_marketplace = has_keys(settings.get("extraKnownMarketplaces"));
    let has_enabled = has_keys(settings.get("enabledPlugins"));
    let existing = pending_content(&files, SETTINGS_PATH).cloned();
    let had_settings = files
        .iter()
        .any(|f| f.get("path").and_then(Value::as_str) == Some(SETTINGS_PATH));
    let mut out: Vec<Value> = files
        .into_iter()
        .filter(|f| f.get("path").and_then(Value::as_str) != Some(SETTINGS_PATH))
        .collect();
    let settings_file = |content: &Map<String, Value>| {
        json!({
            "path": SETTINGS_PATH,
            "content": emit_rs::json::stringify(&Value::Object(content.clone()), "  "),
        })
    };

    if had_settings {
        let generated = match &existing {
            Some(Value::String(text)) => parse(text, SETTINGS_PATH)?,
            // `JSON.parse(undefined)` throws.
            None => None,
            Some(_) => return Err(held("with a generated settings.json that is not text")),
        };
        let Some(generated) = generated else {
            out.push(settings_file(&settings));
            return Ok(out);
        };
        let Value::Object(generated) = generated else {
            return Err(held("with a generated settings.json that is not an object"));
        };
        let mut overlay = spread(&Value::Object(generated.clone()));
        if has_marketplace {
            let mut merged = spread_record(generated.get("extraKnownMarketplaces"))?;
            merged.extend(spread_record(settings.get("extraKnownMarketplaces"))?);
            overlay.insert("extraKnownMarketplaces".into(), Value::Object(merged));
        }
        if has_enabled {
            let mut merged = enabled_plugins_record(generated.get("enabledPlugins"));
            merged.extend(enabled_plugins_record(settings.get("enabledPlugins")));
            overlay.insert("enabledPlugins".into(), Value::Object(merged));
        }
        out.push(settings_file(&overlay));
        return Ok(out);
    }

    if !has_marketplace && !has_enabled && settings.is_empty() {
        return Ok(out);
    }
    out.push(settings_file(&settings));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEnv;
    impl db_rs::paths::Env for NoEnv {
        fn var(&self, _: &str) -> Option<String> {
            None
        }
    }

    fn root(name: &str, settings: Option<&str>) -> String {
        let dir = std::env::temp_dir().join(format!("ht-cpe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".claude")).unwrap();
        if let Some(text) = settings {
            std::fs::write(dir.join(".claude/settings.json"), text).unwrap();
        }
        dir.to_string_lossy().into_owned()
    }

    fn run(root: &str, files: Vec<Value>, config: Value) -> JsResult<Vec<Value>> {
        apply_claude_plugin_extensions(&NoEnv, files, &config, root)
    }

    #[test]
    fn holds_what_the_original_reads_differently() {
        let config = json!({ "plugins": [{ "id": "a@m" }] });
        // A lone surrogate escape: only JSON.parse reads it.
        let r = root("surrogate", Some(r#"{"x":"\ud800"}"#));
        assert!(run(&r, vec![], config.clone()).is_err_and(|e| e.starts_with(HELD_PREFIX)));
        let r = root("array", Some("[1]"));
        assert!(run(&r, vec![], config.clone()).is_err_and(|e| e.starts_with(HELD_PREFIX)));
        let r = root("plain", None);
        for held_config in [
            json!({ "plugins": [{ "id": "__proto__" }] }),
            json!({ "plugins": [{ "id": 3 }] }),
            json!({ "plugins": "a@m" }),
            json!({ "marketplaces": { "__proto__": {} } }),
            json!({ "marketplaces": ["m"] }),
        ] {
            let got = run(&r, vec![], held_config.clone());
            assert!(
                got.is_err_and(|e| e.starts_with(HELD_PREFIX)),
                "{held_config}"
            );
        }
        let generated = vec![json!({ "path": SETTINGS_PATH, "content": r#"{"a":"\udc00"}"# })];
        assert!(run(&r, generated, config).is_err_and(|e| e.starts_with(HELD_PREFIX)));
        let null_plugin = run(&r, vec![], json!({ "plugins": [null] }));
        assert_eq!(
            null_plugin,
            Err("TypeError: Cannot read properties of null (reading 'id')".into())
        );
    }

    #[test]
    fn merges_into_the_settings_and_moves_them_last() {
        let r = root(
            "merge",
            Some(
                r#"{"enabledPlugins":{"off@m":false,"z":true},"extraKnownMarketplaces":{"old":{}},"b":1.0}"#,
            ),
        );
        let installed = json!({ "plugins": { "on@m": [{}], "off@m": [{}] } }).to_string();
        let files = vec![
            json!({ "path": SETTINGS_PATH, "content": "{\"model\":\"x\",\"enabledPlugins\":{\"g\":true}}" }),
            json!({ "path": INSTALLED_PLUGINS_PATH, "content": installed }),
        ];
        let config = json!({
            "marketplaces": { "m": { "source": { "source": "github", "repo": "o/m" } } },
            "plugins": [{ "id": "on@m" }, { "id": "off@m" }, { "id": "gone@m" }],
        });
        let got = run(&r, files, config).unwrap();
        assert_eq!(got[0]["path"], INSTALLED_PLUGINS_PATH);
        assert_eq!(got[1]["path"], SETTINGS_PATH);
        assert_eq!(
            got[1]["content"],
            "{\n  \"model\": \"x\",\n  \"enabledPlugins\": {\n    \"g\": true,\n    \"off@m\": false,\n    \"z\": true,\n    \"on@m\": true\n  },\n  \"extraKnownMarketplaces\": {\n    \"old\": {},\n    \"m\": {\n      \"source\": {\n        \"source\": \"github\",\n        \"repo\": \"o/m\"\n      }\n    }\n  }\n}"
        );
        // Nothing installed, no settings anywhere: the files stay as they are.
        let r = root("none", None);
        let files = vec![json!({ "path": "CLAUDE.md", "content": "x" })];
        let got = run(&r, files.clone(), json!({ "plugins": ["x@y"] })).unwrap();
        assert_eq!(got, files);
    }
}

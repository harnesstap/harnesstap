//! `GET /v1/discover/search` (`handleDiscoverSearch` in `src/agent/discover-search-handlers.ts`,
//! with `searchDiscover` from `src/services/discover-search.ts`, `listCatalogPlugins` from
//! `src/services/marketplace-catalog.ts` and `catalogPluginMatchesQuery` from
//! `src/services/marketplace-catalog-index.ts`). Reads only, no network: a `mkt:<name>` source
//! reads the marketplace's stored catalog as is, stale or not. `local`, `org:`, `cat:` and
//! unknown sources add no group.
//!
//! A stored plugin without a string `name` and `ref`, or with a field of another type, is left out.

use emit_rs::js::trim;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::marketplaces::{content_root, visible_marketplace};
use crate::{Ctx, Request, Response, Target, marketplace_catalog};

/// An optional field: absent, `null` or a string.
fn optional_string(plugin: &Value, key: &str) -> Option<Option<String>> {
    match plugin.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => None,
    }
}

/// An optional array field: absent, `null` or an array.
fn optional_array<'a>(plugin: &'a Value, key: &str) -> Option<Option<&'a [Value]>> {
    match plugin.get(key) {
        None | Some(Value::Null) => Some(None),
        Some(Value::Array(items)) => Some(Some(items)),
        Some(_) => None,
    }
}

/// One stored plugin, checked: the strings `catalogPluginMatchesQuery` compares, and the answer
/// `marketplaceGroup` builds. `None` leaves it out.
fn checked_plugin(plugin: &Value) -> Option<(Vec<String>, Value)> {
    let Some(Value::String(name)) = plugin.get("name") else {
        return None;
    };
    let Some(Value::String(reference)) = plugin.get("ref") else {
        return None;
    };
    let version = optional_string(plugin, "version")?;
    let description = optional_string(plugin, "description")?;
    let tags = optional_array(plugin, "tags")?;
    let contents = optional_array(plugin, "contents")?;
    let mut haystack = vec![name.clone(), reference.clone()];
    haystack.extend(description.clone());
    for tag in tags.unwrap_or_default() {
        let Value::String(tag) = tag else {
            return None;
        };
        haystack.push(tag.clone());
    }
    for content in contents.unwrap_or_default() {
        let Some(Value::String(content_name)) = content.get("name") else {
            return None;
        };
        haystack.push(content_name.clone());
        haystack.extend(optional_string(content, "description")?);
    }
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("ref".into(), json!(reference));
    if let Some(version) = version.filter(|v| !v.is_empty()) {
        out.insert("version".into(), json!(version));
    }
    if let Some(description) = description.filter(|d| !d.is_empty()) {
        out.insert("description".into(), json!(description));
    }
    if let Some(tags) = plugin.get("tags").filter(|_| tags.is_some()) {
        out.insert("tags".into(), tags.clone());
    }
    if let Some(contents) = plugin.get("contents").filter(|_| contents.is_some()) {
        out.insert("contents".into(), contents.clone());
    }
    Some((haystack, Value::Object(out)))
}

/// `GET /v1/discover/search`.
pub(crate) fn handle_discover_search(request: &Request, target: &Target, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let q = target
        .param("q")
        .map(|q| trim(&q).to_owned())
        .unwrap_or_default();
    let sources = target.param("sources").unwrap_or_default();
    let needle = q.to_lowercase();
    let mut groups = Vec::new();
    for source_id in sources.split(',').map(trim).filter(|id| !id.is_empty()) {
        let Some(name) = source_id
            .strip_prefix("mkt:")
            .map(trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
        let home_root = resolve_home_root_in(ctx.env);
        let Some(entry) = visible_marketplace(&harnesstap_dir, &home_root, name) else {
            continue;
        };
        let stored = match content_root(&home_root, &harnesstap_dir, &entry) {
            Some(root) => marketplace_catalog::from_root(&root, name, &entry.platforms),
            None => marketplace_catalog::list(&harnesstap_dir, name),
        };
        let mut plugins = Vec::new();
        for (haystack, answer) in stored.iter().filter_map(checked_plugin) {
            // ponytail: `str::to_lowercase` stands for JS `toLowerCase`; they can differ only on
            // characters one Unicode version adds and the other does not have.
            if needle.is_empty() || haystack.iter().any(|s| s.to_lowercase().contains(&needle)) {
                plugins.push(answer);
            }
        }
        groups.push(json!({ "sourceId": source_id, "sourceLabel": name, "plugins": plugins }));
    }
    Response::js(&json!({ "groups": groups }))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::test_support::Home;

    #[test]
    fn malformed_plugins_and_catalogs_are_left_out() {
        let home = Home::new("discover");
        let plugins = json!([
            {"name": "a", "ref": "a"},
            42,
            {"name": "noref"},
            {"name": "b", "ref": "b", "tags": [1]},
            {"name": "c", "ref": "c", "contents": [null]},
            {"name": "d", "ref": "d", "version": 1},
        ]);
        let catalog = json!({"indexVersion": 2, "plugins": plugins}).to_string();
        let mut registered = Vec::new();
        for (name, text) in [
            ("ok", catalog.as_str()),
            ("v1", r#"{"plugins":[{"name":"a","ref":"a"}]}"#),
            ("infinite", r#"{"indexVersion":2,"plugins":[],"n":1e999}"#),
            ("broken", "{"),
        ] {
            let folder = home.dot().join("cache/marketplaces").join(name);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("catalog.json"), text).unwrap();
            registered.push(json!({"name": name, "url": format!("https://github.com/o/{name}"), "platforms": ["cursor"]}));
        }
        // One Claude installed from a folder, read from there.
        let root = home.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("marketplace.json"),
            r#"{"plugins":[{"name":"l","source":"./l"}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(home.path().join(".claude/plugins")).unwrap();
        let known = json!({"local": {"source": {"source": "directory", "path": root}, "installLocation": root}});
        std::fs::write(
            home.path().join(".claude/plugins/known_marketplaces.json"),
            known.to_string(),
        )
        .unwrap();
        std::fs::write(
            home.dot().join("config.jsonc"),
            json!({"plugins": {"marketplaces": registered}}).to_string(),
        )
        .unwrap();
        let sources = "mkt:ok,mkt:v1,mkt:infinite,mkt:broken,mkt:local,local,mkt:unknown";
        let (status, body) = home.send(
            &Default::default(),
            "GET",
            &format!("/v1/discover/search?sources={sources}"),
            &Value::Null,
        );
        assert_eq!(status, 200);
        let found: Vec<Value> = body["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                let names = g["plugins"].as_array().unwrap().iter();
                json!([
                    g["sourceLabel"],
                    names.map(|p| &p["name"]).collect::<Vec<_>>()
                ])
            })
            .collect();
        assert_eq!(
            json!(found),
            json!([
                ["ok", ["a"]],
                ["v1", ["a"]],
                ["infinite", []],
                ["broken", []],
                ["local", ["l"]]
            ])
        );
    }
}

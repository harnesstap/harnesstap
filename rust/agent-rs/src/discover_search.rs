//! `GET /v1/discover/search` (`handleDiscoverSearch` in `src/agent/discover-search-handlers.ts`,
//! with `searchDiscover` from `src/services/discover-search.ts`, `listCatalogPlugins` from
//! `src/services/marketplace-catalog.ts` and `catalogPluginMatchesQuery` from
//! `src/services/marketplace-catalog-index.ts`). Reads only, no network: a `mkt:<name>` source
//! reads the marketplace's stored catalog as is, stale or not. `local`, `org:`, `cat:` and
//! unknown sources add no group.
//!
//! Held (`None`, the original answers), with nothing written: an unmanaged marketplace with a
//! content root (`listPluginsFromMarketplaceRoot` is not ported), a stored catalog without
//! `indexVersion` 2 (`persistIndexedCatalog` rewrites it), one that is not UTF-8, holds a
//! `\ud8xx` to `\udfxx` escape, a number out of range or nesting `serde_json` refuses, a plugin
//! that is not an object with string `name` and `ref` and optional fields of the types
//! `CatalogPlugin` declares, a HOME that is not absolute, and what `listVisibleMarketplaces`
//! holds.

use emit_rs::js::trim;
use js_json_rs::JsonValue;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response, Target};

/// An optional field: absent, `null` or a string.
fn optional_string(plugin: &JsonValue, key: &str) -> Option<Option<String>> {
    match plugin.get(key) {
        None | Some(JsonValue::Null) => Some(None),
        Some(JsonValue::String(s)) => Some(Some(s.clone())),
        Some(_) => None,
    }
}

/// An optional array field: absent, `null` or an array.
fn optional_array<'a>(plugin: &'a JsonValue, key: &str) -> Option<Option<&'a [JsonValue]>> {
    match plugin.get(key) {
        None | Some(JsonValue::Null) => Some(None),
        Some(JsonValue::Array(items)) => Some(Some(items)),
        Some(_) => None,
    }
}

/// One stored plugin, checked: the strings `catalogPluginMatchesQuery` compares, and the answer
/// `marketplaceGroup` builds. `None` holds.
fn checked_plugin(plugin: &JsonValue) -> Option<(Vec<String>, Value)> {
    let Some(JsonValue::String(name)) = plugin.get("name") else {
        return None;
    };
    let Some(JsonValue::String(reference)) = plugin.get("ref") else {
        return None;
    };
    let version = optional_string(plugin, "version")?;
    let description = optional_string(plugin, "description")?;
    let tags = optional_array(plugin, "tags")?;
    let contents = optional_array(plugin, "contents")?;
    let mut haystack = vec![name.clone(), reference.clone()];
    haystack.extend(description.clone());
    for tag in tags.unwrap_or_default() {
        let JsonValue::String(tag) = tag else {
            return None;
        };
        haystack.push(tag.clone());
    }
    for content in contents.unwrap_or_default() {
        let Some(JsonValue::String(content_name)) = content.get("name") else {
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
        out.insert("tags".into(), tags.to_value()?);
    }
    if let Some(contents) = plugin.get("contents").filter(|_| contents.is_some()) {
        out.insert("contents".into(), contents.to_value()?);
    }
    Some((haystack, Value::Object(out)))
}

/// `listCatalogPlugins`: the stored catalog's plugins, or none when it is missing, unreadable,
/// not JSON or has no `plugins` array. `None` holds.
fn stored_catalog_plugins(harnesstap_dir: &str, name: &str) -> Option<Vec<JsonValue>> {
    let path = db_rs::paths::posix_join(&[
        harnesstap_dir,
        "cache",
        "marketplaces",
        name,
        "catalog.json",
    ]);
    let Ok(bytes) = std::fs::read(&path) else {
        return Some(Vec::new());
    };
    let text = String::from_utf8(bytes).ok()?;
    let lower = text.to_ascii_lowercase();
    if [
        "\\ud8", "\\ud9", "\\uda", "\\udb", "\\udc", "\\udd", "\\ude", "\\udf",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return None;
    }
    // `serde_json` first: it bounds the nesting `js_json_rs` builds (and drops) recursively,
    // and refuses infinite numbers.
    let checked = serde_json::from_str::<Value>(&text);
    if let Err(e) = &checked {
        let message = e.to_string();
        if message.contains("recursion limit") || message.contains("out of range") {
            return None;
        }
    }
    let Ok(raw) = js_json_rs::parse(&text) else {
        return Some(Vec::new());
    };
    checked.ok()?;
    let Some(JsonValue::Array(plugins)) = raw.get("plugins") else {
        return Some(Vec::new());
    };
    match raw.get("indexVersion") {
        Some(JsonValue::Number(n)) if *n == 2.0 => Some(plugins.clone()),
        _ => None,
    }
}

/// `GET /v1/discover/search`. See the module notes for what holds.
pub(crate) fn handle_discover_search(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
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
        if !home_root.starts_with('/') {
            return None;
        }
        let Some(from_root) = crate::marketplaces::visible_marketplace_may_have_content_root(
            &harnesstap_dir,
            &home_root,
            name,
        )?
        else {
            continue;
        };
        if from_root {
            return None;
        }
        let mut plugins = Vec::new();
        for plugin in stored_catalog_plugins(&harnesstap_dir, name)? {
            let (haystack, answer) = checked_plugin(&plugin)?;
            // ponytail: `str::to_lowercase` stands for JS `toLowerCase`; they can differ only on
            // characters one Unicode version adds and the other does not have.
            if needle.is_empty() || haystack.iter().any(|s| s.to_lowercase().contains(&needle)) {
                plugins.push(answer);
            }
        }
        groups.push(json!({ "sourceId": source_id, "sourceLabel": name, "plugins": plugins }));
    }
    let mut response = Response::json(200, &Value::Null);
    response.body = emit_rs::json::stringify(&json!({ "groups": groups }), "").into_bytes();
    Some(response)
}

#[cfg(test)]
mod tests {
    use crate::{Ctx, Request};

    /// A content root, a catalog the original rewrites or this port cannot read like it, and
    /// plugins of other shapes hold; no catalog is written. A stale catalog is answered.
    #[test]
    fn searches_the_original_rewrites_or_reads_from_a_root_hold() {
        let home = std::env::temp_dir().join(format!("agent-rs-discover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let cache = home.join(".harnesstap/cache/marketplaces");
        let deep = format!(
            r#"{{"indexVersion":2,"plugins":[{{"name":"a","ref":"a","contents":[{{"name":"c","x":{}1{}}}]}}]}}"#,
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        let catalogs: Vec<(&str, Vec<u8>)> = vec![
            (
                "stale",
                br#"{"indexVersion":2,"plugins":[{"name":"a","ref":"a"}]}"#.to_vec(),
            ),
            ("v1", br#"{"plugins":[]}"#.to_vec()),
            (
                "lone",
                br#"{"indexVersion":2,"plugins":[{"name":"\ud800","ref":"a"}]}"#.to_vec(),
            ),
            (
                "latin1",
                b"{\"indexVersion\":2,\"plugins\":[{\"name\":\"\xe9\",\"ref\":\"a\"}]}".to_vec(),
            ),
            (
                "infinite",
                br#"{"indexVersion":2,"plugins":[],"n":1e999}"#.to_vec(),
            ),
            ("deep", deep.into_bytes()),
            ("scalar", br#"{"indexVersion":2,"plugins":[42]}"#.to_vec()),
            (
                "noref",
                br#"{"indexVersion":2,"plugins":[{"name":"a"}]}"#.to_vec(),
            ),
            (
                "numtag",
                br#"{"indexVersion":2,"plugins":[{"name":"a","ref":"a","tags":[1]}]}"#.to_vec(),
            ),
            (
                "nullcontent",
                br#"{"indexVersion":2,"plugins":[{"name":"a","ref":"a","contents":[null]}]}"#
                    .to_vec(),
            ),
            (
                "numversion",
                br#"{"indexVersion":2,"plugins":[{"name":"a","ref":"a","version":1}]}"#.to_vec(),
            ),
        ];
        for (name, catalog) in &catalogs {
            std::fs::create_dir_all(cache.join(name)).unwrap();
            std::fs::write(cache.join(name).join("catalog.json"), catalog).unwrap();
        }
        std::fs::create_dir_all(home.join("root/.claude-plugin")).unwrap();
        std::fs::create_dir_all(home.join(".claude/plugins")).unwrap();
        let root = home.join("root").to_string_lossy().into_owned();
        std::fs::write(
            home.join(".claude/plugins/known_marketplaces.json"),
            format!(
                r#"{{"local":{{"source":{{"source":"directory","path":"{root}"}},"installLocation":"{root}"}}}}"#
            ),
        )
        .unwrap();
        let registered = catalogs
            .iter()
            .map(|(n, _)| {
                format!(
                    r#"{{"name":"{n}","url":"https://github.com/o/{n}","platforms":["cursor"]}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        std::fs::write(
            home.join(".harnesstap/config.jsonc"),
            format!(r#"{{"plugins":{{"marketplaceRefreshMaxAgeMinutes":1e-9,"marketplaces":[{registered}]}}}}"#),
        )
        .unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            env: &env,
        };
        let call = |query: &str| {
            crate::handle(
                &Request {
                    method: "GET".into(),
                    target: format!("/v1/discover/search?{query}"),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: Vec::new(),
                },
                &ctx,
            )
        };
        for (name, _) in catalogs.iter().skip(1) {
            assert_eq!(call(&format!("sources=mkt:{name}")), None, "{name}");
            assert_eq!(call(&format!("q=a&sources=mkt:{name}")), None, "{name}");
        }
        assert_eq!(call("sources=mkt:local"), None);
        // A held source holds the whole answer, whatever comes before it.
        assert_eq!(call("sources=mkt:stale,mkt:v1"), None);
        let answer = call("sources=mkt:stale,local").unwrap();
        assert_eq!(
            String::from_utf8(answer.body).unwrap(),
            r#"{"groups":[{"sourceId":"mkt:stale","sourceLabel":"stale","plugins":[{"name":"a","ref":"a"}]}]}"#
        );
        let relative = |name: &str| (name == "HOME").then(|| "relative".to_owned());
        let relative_ctx = Ctx {
            env: &relative,
            ..ctx
        };
        let request = Request {
            method: "GET".into(),
            target: "/v1/discover/search?sources=mkt:stale".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: Vec::new(),
        };
        assert_eq!(crate::handle(&request, &relative_ctx), None);
        for (name, catalog) in &catalogs {
            assert_eq!(
                &std::fs::read(cache.join(name).join("catalog.json")).unwrap(),
                catalog
            );
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}

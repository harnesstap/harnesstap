//! `POST /v1/profiles/:name/file-diff` (`handleProfileFileDiff` in
//! `src/agent/profile-file-diff-handlers.ts`, `getManagedFileDiff` in
//! `src/services/profile-file-diff.ts`): the expected and current text of one managed file.
//!
//! The expected files are what applying the profile would write (`profile_expected`), matched by
//! path or by a `resource`'s identity. An `mcp_server`, `permission`, `hook` or `env_var` resource
//! picks the shared config file and cuts it down to that resource; a config the cut cannot read is
//! shown whole. Every request is answered, and only files inside the root are read.

use std::path::Path;

use apm_rs::hook_serialization::parse_hooks_json_content;
use emit_rs::js::trim;
use fs_layer_rs::js_bytes::utf8_lossy;
use fs_layer_rs::merged_host_config::is_mergeable_host_config_path;
use js_json_rs::JsonValue;
use serde_json::Value;
use serde_json::json;
use serializers_rs::managed_paths::resource_key_from_managed_path;
use serializers_rs::materialize::serialized_file_bytes;
use serializers_rs::profile_owned_paths::normalize_managed_path;

use crate::body::request_json;
use crate::boot::{model, open_library};
use crate::profile_discard::{bad_request, decode_name};
use crate::profile_expected::collect;
use crate::{Ctx, Request, Response};

/// `^/v1/profiles/([^/]+)/file-diff$`: the still-encoded name.
pub(crate) fn file_diff_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/profiles/")?
        .strip_suffix("/file-diff")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

/// The body `parseFileDiffBody` (or `parseRestoreFileBody`) returns, with the trimmed name.
pub(crate) struct Parsed {
    pub(crate) profile: String,
    pub(crate) project: bool,
    pub(crate) project_path: Option<String>,
    pub(crate) harness: Option<String>,
    pub(crate) path: String,
    pub(crate) resource: Option<(String, String)>,
}

/// `parseFileDiffBody`; without `with_resource`, `parseRestoreFileBody`.
fn parse_body(body: &JsonValue, with_resource: bool) -> Result<Parsed, Response> {
    if !matches!(body, JsonValue::Object(_)) {
        return Err(bad_request("invalid_body", None));
    }
    let project = match body.get("scope") {
        Some(JsonValue::String(s)) if s == "home" => false,
        Some(JsonValue::String(s)) if s == "project" => true,
        _ => {
            return Err(bad_request(
                "invalid_scope",
                Some("scope must be home or project"),
            ));
        }
    };
    let optional_string = |key: &str, error: &str, message: &str| match body.get(key) {
        None => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad_request(error, Some(message))),
    };
    let project_path = optional_string(
        "projectPath",
        "invalid_project_path",
        "projectPath must be a string",
    )?;
    let harness = optional_string("harness", "invalid_harness", "harness must be a string")?;
    if project && project_path.as_deref().is_none_or(|p| trim(p).is_empty()) {
        return Err(bad_request(
            "project_path_required",
            Some("projectPath is required for project scope"),
        ));
    }
    let path = match body.get("path") {
        Some(JsonValue::String(s)) => trim(s).to_owned(),
        _ => String::new(),
    };
    if path.is_empty() {
        return Err(bad_request("invalid_path", Some("path is required")));
    }
    let resource = match body.get("resource").filter(|_| with_resource) {
        None => None,
        Some(value @ JsonValue::Object(_)) => {
            let field = |key: &str| match value.get(key) {
                Some(JsonValue::String(s)) => trim(s).to_owned(),
                _ => String::new(),
            };
            let (kind, name) = (field("type"), field("name"));
            if kind.is_empty() || name.is_empty() {
                return Err(bad_request(
                    "invalid_resource",
                    Some("resource.type and resource.name are required"),
                ));
            }
            Some((kind, name))
        }
        Some(_) => {
            return Err(bad_request(
                "invalid_resource",
                Some("resource must be an object"),
            ));
        }
    };
    let non_blank = |s: Option<String>| s.map(|s| trim(&s).to_owned()).filter(|s| !s.is_empty());
    Ok(Parsed {
        profile: String::new(),
        project,
        project_path: non_blank(project_path),
        harness: non_blank(harness),
        path,
        resource,
    })
}

pub(crate) fn handle_profile_file_diff(request: &Request, segment: &str, ctx: &Ctx) -> Response {
    match parse_request(request, segment, ctx, true) {
        Ok(parsed) => diff(&parsed, ctx).map_or_else(
            |message| failed("file_diff_failed", &message),
            |body| Response::json(200, &body),
        ),
        Err(response) => response,
    }
}

/// `getManagedFileDiff`.
fn diff(parsed: &Parsed, ctx: &Ctx) -> Result<Value, String> {
    let db = open_library(ctx.env)?;
    let expected = collect(parsed, ctx, &model(&db, ctx.env))?;
    if let Some(warning) = expected.warning {
        return Err(warning);
    }
    let root = expected.root;
    let files: Vec<ExpectedFile> = expected
        .files
        .iter()
        .map(|file| {
            let path = file["path"].as_str().unwrap_or_default().to_owned();
            (path, utf8_lossy(&serialized_file_bytes(file)))
        })
        .collect();
    let resource = parsed.resource.as_ref();
    let one_to_one =
        resource.is_some_and(|(kind, _)| ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str()));
    let live_absolute = resolve_live_absolute(&parsed.path, &root);
    if let Some((path, content)) = find_expected_managed_file(&files, parsed, &root) {
        // `resolveCurrentAbsolute`.
        let relative = normalize_managed_path(path, Some(&root));
        let absolute = match &live_absolute {
            Some(live) if !one_to_one && Path::new(live).exists() => live.clone(),
            _ => serializers_rs::js::join(&[&root, &relative]),
        };
        if crate::scope_path::leaves(&root, &absolute) {
            return Err(crate::scope_path::outside(&parsed.path));
        }
        let current = read_live_file(&absolute);
        let (content, current) = match resource {
            Some((kind, name)) => {
                apply_resource_scope(&relative, &root, kind, name, content, current)
            }
            None => (content.clone(), current),
        };
        return Ok(json!({
            "path": relative,
            "absolute_path": absolute,
            "expected": content,
            "current": current,
        }));
    }
    if let Some((kind, _)) = resource
        && kind == "agent"
        && let Some(live_absolute) = live_absolute
        && really_inside(&live_absolute, &root)
        && let Some(live) = read_live_file(&live_absolute)
    {
        return Ok(json!({
            "path": normalize_managed_path(&live_absolute, Some(&root)),
            "absolute_path": live_absolute,
            "expected": live,
            "current": live,
        }));
    }
    Err(not_managed(&parsed.path))
}

/// `ONE_TO_ONE_DIFF_TYPES`.
const ONE_TO_ONE_DIFF_TYPES: [&str; 5] = ["skill", "agent", "command", "rule", "instruction"];
/// `HOST_CONFIG_DIFF_TYPES`.
const HOST_CONFIG_DIFF_TYPES: [&str; 3] = ["permission", "hook", "env_var"];

/// `isMcpConfigManagedPath(path, rootPath)`.
fn is_mcp_config_path(path: &str, root: &str) -> bool {
    serializers_rs::materialize::is_mcp_config_managed_path(&normalize_managed_path(
        path,
        Some(root),
    ))
}

/// `findExpectedManagedFile`.
fn find_expected_managed_file<'a>(
    expected: &'a [ExpectedFile],
    parsed: &Parsed,
    root: &str,
) -> Option<&'a ExpectedFile> {
    let by_path = expected
        .iter()
        .find(|(path, _)| paths_refer_to_same_managed_file(path, &parsed.path, root));
    let Some((kind, name)) = &parsed.resource else {
        return by_path;
    };
    // The aggregate configs: the requested file if it is one, else the first expected one.
    let aggregate = |is_config: &dyn Fn(&str) -> bool| {
        by_path
            .filter(|file| is_config(&file.0))
            .or_else(|| expected.iter().find(|(path, _)| is_config(path)))
            .or(by_path)
    };
    if kind == "mcp_server" {
        return aggregate(&|path| is_mcp_config_path(path, root));
    }
    if HOST_CONFIG_DIFF_TYPES.contains(&kind.as_str()) {
        return aggregate(&is_mergeable_host_config_path);
    }
    let matches = |path: &str| {
        resource_key_from_managed_path(path, root)
            .is_some_and(|(k, n)| k == kind.as_str() && n.to_lowercase() == name.to_lowercase())
    };
    if ONE_TO_ONE_DIFF_TYPES.contains(&kind.as_str())
        && let Some(file) = by_path
        && matches(&file.0)
    {
        return Some(file);
    }
    expected.iter().find(|(path, _)| matches(path)).or(by_path)
}

/// `pathsReferToSameManagedFile`.
fn paths_refer_to_same_managed_file(left: &str, right: &str, root: &str) -> bool {
    let a = normalize_managed_path(left, Some(root));
    let b = normalize_managed_path(right, Some(root));
    a == b || a.ends_with(&format!("/{b}")) || b.ends_with(&format!("/{a}"))
}

/// `Path is not a managed file for this profile: ...`.
pub(crate) fn not_managed(path: &str) -> String {
    format!("Path is not a managed file for this profile: {path}")
}

pub(crate) fn failed(error: &str, message: &str) -> Response {
    bad_request(error, Some(message))
}

/// The token, the name, the JSON body and `parse*Body` (`with_resource` for file-diff).
pub(crate) fn parse_request(
    request: &Request,
    segment: &str,
    ctx: &Ctx,
    with_resource: bool,
) -> Result<Parsed, Response> {
    let name = decode_name(request, segment, ctx)?;
    let Some(body) = request_json(request) else {
        return Err(bad_request("invalid_json", None));
    };
    let mut parsed = parse_body(&body, with_resource)?;
    parsed.profile = trim(&name).to_owned();
    Ok(parsed)
}

/// An expected file: its path as `generateFiles` gives it, and its text.
type ExpectedFile = (String, String);

/// The part of a shared config that holds one resource, the whole text for other types. `None`
/// when it cannot be cut.
pub(crate) fn scope_to_resource(content: &str, kind: &str, name: &str) -> Option<String> {
    match kind {
        "mcp_server" => scope_mcp_config_to_server(content, name),
        "permission" => scope_to_permission(content, name),
        "hook" => scope_to_hook(content, name),
        "env_var" => scope_to_env_var(content, name),
        _ => Some(content.to_owned()),
    }
}

/// `applyResourceScope`: the expected and current text cut down to the resource when the file
/// is a shared MCP or host config. When either cannot be cut, both stay whole.
fn apply_resource_scope(
    relative: &str,
    root: &str,
    kind: &str,
    name: &str,
    expected: &str,
    current: Option<String>,
) -> (String, Option<String>) {
    let mcp = kind == "mcp_server" && is_mcp_config_path(relative, root);
    let host = HOST_CONFIG_DIFF_TYPES.contains(&kind) && is_mergeable_host_config_path(relative);
    let scope = |content: &str| scope_to_resource(content, kind, name);
    let scoped = || {
        let current = match &current {
            Some(current) => Some(scope(current)?),
            None => None,
        };
        Some((scope(expected)?, current))
    };
    (mcp || host)
        .then(scoped)
        .flatten()
        .unwrap_or_else(|| (expected.to_owned(), current))
}

/// `JSON.parse(content)`: `Some(None)` when it throws or gives anything but an object, `None`
/// past the nesting [`js_json_rs::parse_bounded`] reads.
fn parse_json_object(content: &str) -> Option<Option<JsonValue>> {
    Some(match js_json_rs::parse_bounded(content)? {
        Ok(object @ JsonValue::Object(_)) => Some(object),
        _ => None,
    })
}

/// `JSON.stringify(value, null, 2) + "\n"`; `None` on U+FFFD, which may stand for a lone surrogate
/// the file escapes.
fn fragment(value: &Value) -> Option<String> {
    let text = emit_rs::json::to_file_string(value);
    (!text.contains('\u{FFFD}')).then_some(text)
}

/// `scopeMcpConfigToServer` (`mcp-resource-detail.ts`): JSON only, other text unchanged.
fn scope_mcp_config_to_server(content: &str, name: &str) -> Option<String> {
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    // `mcpServersWrapperKey`.
    let wrapper = ["mcpServers", "mcp_servers", "mcp"]
        .into_iter()
        .find_map(|key| {
            let servers = document.get(key)?;
            matches!(servers, JsonValue::Object(_)).then_some((key, servers))
        });
    let Some((wrapper, servers)) = wrapper else {
        return Some(content.to_owned());
    };
    // `None` for a number too large to print.
    let scoped = match servers.get(name) {
        Some(entry) => json!({ name: entry.to_value()? }),
        None => json!({}),
    };
    fragment(&json!({ wrapper: scoped }))
}

/// `scopeToPermission` (`host-config-resource-detail.ts`).
fn scope_to_permission(content: &str, name: &str) -> Option<String> {
    // `parsePermissionResourceName`, before any parse.
    let parsed = ["allow", "deny", "ask"].into_iter().find_map(|action| {
        let pattern = name.strip_prefix(action)?.strip_prefix('-')?;
        (!pattern.is_empty()).then_some((action, pattern))
    });
    let Some((action, pattern)) = parsed else {
        return Some(content.to_owned());
    };
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    let present = matches!(
        document.get("permissions").and_then(|p| p.get(action)),
        Some(JsonValue::Array(items))
            if items.iter().any(|i| matches!(i, JsonValue::String(s) if s == pattern))
    );
    if present {
        return fragment(&json!({"permissions": { action: [pattern] }}));
    }
    fragment(&json!({"permissions": {}}))
}

fn wrap_hooks(document: &Value) -> String {
    emit_rs::json::stringify(&json!({"hooks": document}), "")
}

/// `hookResourcesFromContent`: the hooks of a settings file, or of a bare hooks object.
pub(crate) fn hooks_in(
    content: &str,
    document: &Value,
) -> Vec<apm_rs::hook_serialization::HookResource> {
    let hooks = parse_hooks_json_content(content, "");
    if hooks.is_empty() {
        return parse_hooks_json_content(&wrap_hooks(document), "");
    }
    hooks
}

/// `scopeToHook` (`host-config-resource-detail.ts`), on `hookResourcesFromContent`.
fn scope_to_hook(content: &str, name: &str) -> Option<String> {
    if parse_json_object(content)?.is_none() {
        return Some(content.to_owned());
    }
    // `toLowerCase` of other text may differ from Rust's; an ASCII needle cannot match a name
    // the two lower apart, as those lower to text other than ASCII.
    if !name.is_ascii() {
        return None;
    }
    // `parseHooksJsonContent` reads with `serde_json`, which refuses some of what `JSON.parse`
    // reads (a lone surrogate escape, a number past `f64`, deep nesting).
    let document = serde_json::from_str::<Value>(content).ok()?;
    // The wrap adds a level: `None` where `serde_json` now refuses the nesting, instead of
    // reading it as no hooks.
    serde_json::from_str::<Value>(&wrap_hooks(&document)).ok()?;
    let hooks = hooks_in(content, &document);
    let needle = name.to_ascii_lowercase();
    let Some(hook) = hooks.iter().find(|h| h.name.to_lowercase() == needle) else {
        return fragment(&json!({"hooks": {}}));
    };
    let Some(frontmatter_rs::JsValue::String(event)) = hook.metadata.get("event") else {
        return None;
    };
    let entry = hook.metadata.get("hook_entry")?.to_json();
    fragment(&json!({"hooks": { event.as_str(): [entry] }}))
}

/// `scopeToEnvVar` (`host-config-resource-detail.ts`).
fn scope_to_env_var(content: &str, name: &str) -> Option<String> {
    let Some(document) = parse_json_object(content)? else {
        return Some(content.to_owned());
    };
    match document.get("env").and_then(|env| env.get(name)) {
        Some(value) => fragment(&json!({"env": { name: value.to_value()? }})),
        None => fragment(&json!({"env": {}})),
    }
}

/// `resolveLiveAbsolute`, `None` for a path outside the root.
fn resolve_live_absolute(path: &str, root: &str) -> Option<String> {
    let normalized = normalize_managed_path(path, Some(root));
    let absolute = if os_rs::is_absolute(&normalized) {
        serializers_rs::js::join(&[&normalized])
    } else {
        serializers_rs::js::join(&[root, &normalized])
    };
    absolute
        .strip_prefix(root)?
        .starts_with('/')
        .then_some(absolute)
}

/// Whether what `path` leads to, links followed, is inside the root.
fn really_inside(path: &str, root: &str) -> bool {
    match (os_rs::canonicalize(path), os_rs::canonicalize(root)) {
        (Ok(path), Ok(root)) => path.starts_with(root),
        _ => false,
    }
}

/// `readLiveFile`: `None` when missing or unreadable (a folder), invalid UTF-8 replaced.
fn read_live_file(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_diff_segments() {
        assert_eq!(
            file_diff_segment("/v1/profiles/work/file-diff"),
            Some("work")
        );
        assert_eq!(file_diff_segment("/v1/profiles//file-diff"), None);
        assert_eq!(file_diff_segment("/v1/profiles/a/b/file-diff"), None);
        assert_eq!(file_diff_segment("/v1/profiles/work"), None);
    }

    /// Every type is answered, here with no shared config to scope. Nothing on disk changes.
    #[test]
    fn resources_answer_when_a_harness_is_detected() {
        let root = std::env::temp_dir().join(format!("agent-rs-file-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', ''); \
             INSERT INTO resources (id, type, name, metadata, content, created_at, updated_at) \
             VALUES ('a', 'agent', 'helper', '{}', 'Help.', '', ''); \
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\") \
             VALUES ('01JDT000000000000000000001', 'a', 0);",
        )
        .unwrap();
        drop(db);
        let project = root.join("claude");
        std::fs::create_dir_all(project.join(".claude")).unwrap();
        std::fs::write(project.join("CLAUDE.md"), "mine\n").unwrap();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = |kind: &str, name: &str| Request {
            method: "POST".into(),
            target: "/v1/profiles/work/file-diff".into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: serde_json::to_vec(&json!({
                "scope": "project",
                "projectPath": project.to_string_lossy(),
                "path": ".claude/agents/helper.md",
                "resource": {"type": kind, "name": name},
            }))
            .unwrap(),
        };
        for kind in ["mcp_server", "permission", "hook", "env_var"] {
            let answered = crate::handle(&request(kind, "helper"), &ctx).unwrap();
            assert_eq!(answered.status, 200, "{kind}");
        }
        let answered = crate::handle(&request("agent", "h\u{FFFD}"), &ctx).unwrap();
        assert_eq!(answered.status, 200);
        let answered = crate::handle(&request("agent", "HELPER"), &ctx).unwrap();
        assert_eq!(answered.status, 200);
        let listing = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        let mut top = listing(&project);
        top.sort();
        assert_eq!(top, [".claude", "CLAUDE.md"]);
        assert!(listing(&project.join(".claude")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A config the cut cannot read or print is `None`, and shown whole; text that is not a JSON
    /// object comes back unchanged.
    #[test]
    fn a_config_that_cannot_be_cut_is_shown_whole() {
        // Top-level hook events nested 127 deep: the `{hooks: doc}` wrap reaches 128.
        let wrapped_deep = format!(
            "{{\"E\":[{{\"command\":\"a\",\"d\":{}{}}}]}}",
            "[".repeat(124),
            "]".repeat(124)
        );
        assert_eq!(scope_to_hook(&wrapped_deep, "E-1"), None);
        let deep = format!(
            "{{\"mcpServers\":{{\"srv\":{}{}}}}}",
            "[".repeat(130),
            "]".repeat(130)
        );
        assert_eq!(scope_mcp_config_to_server(&deep, "srv"), None);
        // `JSON.stringify` prints `Infinity` as `null`.
        let infinite = r#"{"mcpServers":{"srv":{"n":1e400},"x":{"n":1e400}}}"#;
        assert_eq!(scope_mcp_config_to_server(infinite, "srv"), None);
        assert_eq!(
            scope_mcp_config_to_server(infinite, "y").as_deref(),
            Some("{\n  \"mcpServers\": {}\n}\n")
        );
        // A lone surrogate the original escapes when it prints it.
        let lone = r#"{"mcpServers":{"srv":{"c":"\ud800"}}}"#;
        assert_eq!(scope_mcp_config_to_server(lone, "srv"), None);
        assert_eq!(
            apply_resource_scope(
                ".mcp.json",
                "/r",
                "mcp_server",
                "srv",
                "{}",
                Some(lone.into())
            ),
            ("{}".to_owned(), Some(lone.to_owned()))
        );
        assert_eq!(scope_to_env_var(r#"{"env":{"A":"\udc00"}}"#, "A"), None);
        assert_eq!(
            scope_to_env_var(r#"{"env":{"A":"\udc00","B":"b"}}"#, "B").as_deref(),
            Some("{\n  \"env\": {\n    \"B\": \"b\"\n  }\n}\n")
        );
        // A needle other than ASCII, and hooks `serde_json` refuses.
        assert_eq!(scope_to_hook(r#"{"hooks":{}}"#, "\u{C9}-1"), None);
        let refused = r#"{"hooks":{"E":[{"command":"\ud800"}]}}"#;
        assert_eq!(scope_to_hook(refused, "E-1"), None);
        assert_eq!(scope_to_hook(&deep, "E-1"), None);
        // Not a JSON object: unchanged, a permission name that does not parse before any read.
        for content in ["not json {", "[1]", "# x\n"] {
            assert_eq!(
                scope_mcp_config_to_server(content, "srv").as_deref(),
                Some(content)
            );
            assert_eq!(scope_to_hook(content, "E-1").as_deref(), Some(content));
            assert_eq!(scope_to_env_var(content, "A").as_deref(), Some(content));
        }
        assert_eq!(
            scope_to_permission(&deep, "Bash").as_deref(),
            Some(deep.as_str())
        );
        assert_eq!(scope_to_permission(&deep, "allow-Bash"), None);
    }

    #[test]
    fn live_paths_resolve_against_the_root() {
        assert!(paths_refer_to_same_managed_file(
            "/r/.claude/a.md",
            "./.claude/a.md",
            "/r"
        ));
        assert!(paths_refer_to_same_managed_file(
            ".claude/a.md",
            "a.md",
            "/r"
        ));
        assert!(!paths_refer_to_same_managed_file(
            ".claude/a.md",
            "b/a.md",
            "/r"
        ));
        let live = |path| resolve_live_absolute(path, "/r");
        assert_eq!(live("a/../b.md").as_deref(), Some("/r/b.md"));
        assert_eq!(live("/r/b.md").as_deref(), Some("/r/b.md"));
        for outside in ["/abs/x", "../x", "/rr/x", "/r/../x"] {
            assert_eq!(live(outside), None, "{outside}");
        }
    }
}

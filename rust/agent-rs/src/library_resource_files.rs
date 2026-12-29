//! `GET /v1/library/resources/:selector/files` (`handleLibraryResourceFiles` in
//! `src/agent/profile-library-handlers.ts`, `listResourceContainedFiles` in
//! `src/services/plugin-resource-show.ts`).

use host_plugins_rs::contained_files::{
    contained_file_stem, infer_package_contained_file_type, is_package_entry,
    list_contained_files_page, package_directory_display_path,
};
use host_plugins_rs::resource_path::resolve_existing_resource_filesystem_path;
use models_rs::resource::{ResolveMode, Resource, ResourceLookup};
use serde_json::{Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::boot::{model, open_library};
use crate::health::resolve_home_root_in;
use crate::{Ctx, Request, Response, Target};

/// The routes under `/v1/library/resources/`: `/delete-plan`, `/files` and the detail.
pub(crate) fn handle_library_resource_subpath(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    let rest = target.pathname.strip_prefix("/v1/library/resources/")?;
    if let Some(selector) = delete_plan_segment(rest) {
        return crate::library_resource_delete_plan::handle_library_resource_delete_plan(
            request, selector, ctx,
        );
    }
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    let path_hint = target.param("path");
    let Some(segment) = files_segment(&target.pathname) else {
        // decodeURIComponent throws on a malformed escape; the original's error path answers.
        let selector = decode_uri_component(rest)?;
        let include_contained =
            parse_include_contained(target.param("include_contained").as_deref());
        return crate::library_resource_detail::handle_library_resource_detail(
            &selector,
            path_hint.as_deref(),
            include_contained,
            ctx,
        );
    };
    let selector = decode_uri_component(segment)?;
    let limit = parse_page_int(target.param("limit").as_deref());
    let offset = parse_page_int(target.param("offset").as_deref()).unwrap_or(0);
    handle_library_resource_files(&selector, path_hint.as_deref(), limit, offset, ctx)
}

/// `^/v1/library/resources/([^/]+)/delete-plan$`, after the prefix: the raw selector.
fn delete_plan_segment(rest: &str) -> Option<&str> {
    rest.strip_suffix("/delete-plan")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

/// `parseIncludeContained`: on unless `0`, `false` or `no`.
fn parse_include_contained(raw: Option<&str>) -> bool {
    let Some(raw) = raw.map(emit_rs::js::trim).filter(|r| !r.is_empty()) else {
        return true;
    };
    !matches!(raw.to_lowercase().as_str(), "0" | "false" | "no")
}

/// `^/v1/library/resources/([^/]+)/files$`: the still-encoded selector.
fn files_segment(pathname: &str) -> Option<&str> {
    pathname
        .strip_prefix("/v1/library/resources/")?
        .strip_suffix("/files")
        .filter(|s| !s.is_empty() && !s.contains('/'))
}

fn handle_library_resource_files(
    selector: &str,
    path_hint: Option<&str>,
    limit: Option<usize>,
    offset: usize,
    ctx: &Ctx,
) -> Option<Response> {
    let trimmed = emit_rs::js::trim(selector);
    if trimmed.is_empty() {
        return Some(invalid_selector());
    }
    if is_untracked_selector(trimmed) {
        return Some(Response::json(
            200,
            &json!({"files": [], "has_more": false}),
        ));
    }
    if crate::codync_skills::parse_selector(trimmed).is_some() {
        return crate::codync_skills::live_files(trimmed, ctx);
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match lookup(&mctx, trimmed)? {
        Ok(resource) => resource,
        Err(response) => return Some(response),
    };
    let cwd = process_cwd()?;
    let home = resolve_home_root_in(ctx.env);
    let page = if resource.resource_type == "plugin" {
        plugin_files(&mctx, &resource, &home, &cwd, ctx.env, limit, offset)?
    } else {
        package_files(&mctx, &resource, path_hint, &home, &cwd, limit, offset)?
    };
    let (files, has_more) = page.unwrap_or_default();
    Some(Response::json(
        200,
        &json!({"files": files, "has_more": has_more}),
    ))
}

/// The process working folder, against which the original resolves relative paths.
pub(crate) fn process_cwd() -> Option<String> {
    os_rs::current_dir()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

/// A plugin's files: its install tree once `pluginResourceShowExtras` finds the install folder.
/// `None` hands back.
fn plugin_files(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    home: &str,
    cwd: &str,
    env: &dyn db_rs::paths::Env,
    limit: Option<usize>,
    offset: usize,
) -> Option<Option<(Vec<Value>, bool)>> {
    use crate::plugin_resource_show::{
        Roots, contained_plugin_files, plugin_origin_ref, plugin_resource_show_extras,
    };
    let harnesstap_dir = db_rs::paths::harnesstap_dir(env);
    let home_harnesstap_dir = db_rs::paths::harnesstap_dir_for_home_root(env, home);
    let roots = Roots {
        home,
        cwd,
        harnesstap_dir: &harnesstap_dir,
        home_harnesstap_dir: &home_harnesstap_dir,
    };
    let extras = plugin_resource_show_extras(mctx, resource, &roots);
    let Some(install_path) = extras.install_path.filter(|p| !p.is_empty()) else {
        return Some(None);
    };
    contained_plugin_files(
        mctx,
        &install_path,
        plugin_origin_ref(resource),
        &resource.id,
        cwd,
        limit,
        offset,
    )
    .map(Some)
}

/// `listPackageContainedFiles`: the package folder's files, each `{type, name, path,
/// relative_path}`, when the resource resolves to its entry file; `Some(None)` when it does not.
/// `None` hands back.
pub(crate) fn package_files(
    mctx: &models_rs::Ctx,
    resource: &Resource,
    path_hint: Option<&str>,
    home: &str,
    cwd: &str,
    limit: Option<usize>,
    offset: usize,
) -> Option<Option<(Vec<Value>, bool)>> {
    let file = resolve_existing_resource_filesystem_path(mctx, resource, path_hint, home, cwd)?;
    let Some(dir) = file
        .filter(|f| is_package_entry(f.rsplit(['/', '\\']).next().unwrap_or("")))
        .map(|f| package_directory_display_path(&f))
    else {
        return Some(None);
    };
    let root = db_rs::paths::posix_resolve(cwd, &dir);
    let page = list_contained_files_page(&root, limit, offset)?;
    let files = page
        .files
        .iter()
        .map(|relative| {
            json!({
                "type": infer_package_contained_file_type(relative),
                "name": contained_file_stem(relative),
                "path": host_plugins_rs::js::join(&[&dir, relative]),
                "relative_path": relative,
            })
        })
        .collect();
    Some(Some((files, page.has_more)))
}

/// `resolveResource(selector)` (display mode): the resource, or the 404 or 409 answer.
/// `None`: the library cannot be read.
pub(crate) fn lookup(
    mctx: &models_rs::Ctx,
    trimmed: &str,
) -> Option<Result<Box<Resource>, Response>> {
    Some(
        match models_rs::resource::resolve_resource(mctx, trimmed, ResolveMode::Display).ok()? {
            ResourceLookup::Found { resource } => Ok(resource),
            ResourceLookup::NotFound => Err(not_found(&format!("Resource not found: {trimmed}"))),
            ResourceLookup::Ambiguous { matches } => {
                let matches: Vec<Value> = matches.iter().map(match_entry).collect();
                Err(Response::json(
                    409,
                    &json!({
                        "error": "ambiguous",
                        "message": format!("Ambiguous resource name: {trimmed}"),
                        "matches": matches,
                    }),
                ))
            }
        },
    )
}

pub(crate) fn not_found(message: &str) -> Response {
    Response::json(404, &json!({"error": "not_found", "message": message}))
}

pub(crate) fn invalid_selector() -> Response {
    Response::json(
        400,
        &json!({"error": "invalid_selector", "message": "Resource selector is required"}),
    )
}

/// `resourceSummary`, also one of `ambiguousResponse`'s matches.
pub(crate) fn match_entry(resource: &Resource) -> Value {
    json!({
        "id": resource.id,
        "type": resource.resource_type,
        "name": resource.name,
        "namespace": if resource.namespace.is_empty() {
            Value::Null
        } else {
            Value::String(resource.namespace.clone())
        },
    })
}

/// `parseUntrackedResourceSelector(selector) !== null`: `untracked:<type>:<name>`, both parts
/// non-empty.
fn is_untracked_selector(trimmed: &str) -> bool {
    parse_untracked_selector(trimmed).is_some()
}

/// `parseUntrackedResourceSelector`: `(type, name)`.
pub(crate) fn parse_untracked_selector(trimmed: &str) -> Option<(&str, &str)> {
    let rest = trimmed.strip_prefix("untracked:")?;
    let separator = rest.find(':').filter(|&s| s > 0 && s + 1 < rest.len())?;
    Some((&rest[..separator], &rest[separator + 1..]))
}

/// `decodeURIComponent`: `None` where it throws (a `%` not followed by two hex digits, bytes
/// that are not UTF-8).
pub fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            // Two hex digits: `from_str_radix` alone would take a sign (`%+1`).
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `parsePageInt`: `Number.parseInt(raw, 10)` when it is a number of at least zero. A value past
/// `usize` saturates, which pages the same way.
fn parse_page_int(raw: Option<&str>) -> Option<usize> {
    let text = emit_rs::js::trim(raw?);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let run = digits.bytes().take_while(u8::is_ascii_digit).count();
    if run == 0 {
        return None;
    }
    let digits = &digits[..run];
    if negative {
        // `-0` is not below zero.
        return digits.bytes().all(|b| b == b'0').then_some(0);
    }
    Some(digits.parse::<usize>().unwrap_or(usize::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_ints_parse_as_parse_int_does() {
        let p = |s: &str| parse_page_int(Some(s));
        assert_eq!(parse_page_int(None), None);
        assert_eq!(p("  "), None);
        assert_eq!(p(" 12abc"), Some(12));
        assert_eq!(p("+3"), Some(3));
        assert_eq!(p("-0"), Some(0));
        assert_eq!(p("-00"), Some(0));
        assert_eq!(p("-1"), None);
        assert_eq!(p("x1"), None);
        assert_eq!(p("-"), None);
        assert_eq!(p("1e3"), Some(1));
        assert_eq!(p("99999999999999999999999"), Some(usize::MAX));
    }

    #[test]
    fn decodes_as_decode_uri_component_does() {
        assert_eq!(decode_uri_component("a%2Fb%20c").as_deref(), Some("a/b c"));
        assert_eq!(decode_uri_component("%C3%A9").as_deref(), Some("\u{e9}"));
        // `decodeURIComponent` throws on each of these.
        for bad in ["%+1", "%-1", "%1", "%", "%g0", "%C3", "%FF"] {
            assert_eq!(decode_uri_component(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_one_segment_before_files_matches() {
        assert_eq!(
            files_segment("/v1/library/resources/a%2Fb/files"),
            Some("a%2Fb")
        );
        assert_eq!(files_segment("/v1/library/resources//files"), None);
        assert_eq!(files_segment("/v1/library/resources/a/b/files"), None);
        assert_eq!(files_segment("/v1/library/resources/a"), None);
        assert_eq!(files_segment("/v1/library/resources/a/delete-plan"), None);
    }

    #[test]
    fn relative_paths_resolve_against_the_process_folder() {
        let cwd = os_rs::current_dir().unwrap();
        assert_eq!(process_cwd().as_deref(), cwd.to_str());
    }

    #[test]
    fn delete_plan_and_include_contained() {
        assert_eq!(delete_plan_segment("x/delete-plan"), Some("x"));
        assert_eq!(delete_plan_segment("/delete-plan"), None);
        assert_eq!(delete_plan_segment("a/b/delete-plan"), None);
        assert_eq!(delete_plan_segment("x"), None);
        assert!(parse_include_contained(None));
        assert!(parse_include_contained(Some(" ")));
        assert!(parse_include_contained(Some("yes")));
        assert!(!parse_include_contained(Some(" FALSE ")));
        assert!(!parse_include_contained(Some("0")));
        assert!(!parse_include_contained(Some("No")));
        assert_eq!(
            parse_untracked_selector("untracked:skill:a:b"),
            Some(("skill", "a:b"))
        );
    }

    #[test]
    fn selectors_decode_and_classify() {
        assert_eq!(decode_uri_component("a%20b%2Fc").as_deref(), Some("a b/c"));
        assert_eq!(decode_uri_component("%C3%A9").as_deref(), Some("\u{e9}"));
        assert_eq!(decode_uri_component("%E9"), None);
        assert_eq!(decode_uri_component("%zz"), None);
        assert_eq!(decode_uri_component("50%"), None);
        assert_eq!(decode_uri_component("%2"), None);
        assert!(is_untracked_selector("untracked:skill:x"));
        assert!(!is_untracked_selector("untracked::x"));
        assert!(!is_untracked_selector("untracked:skill:"));
        assert!(!is_untracked_selector("untracked:skill"));
        assert!(!is_untracked_selector("skill:x"));
    }
}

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

/// The routes under `/v1/library/resources/`. Only `/files` is ported; the detail and
/// `/delete-plan` routes hand back.
pub(crate) fn handle_library_resource_subpath(
    request: &Request,
    target: &Target,
    ctx: &Ctx,
) -> Option<Response> {
    let segment = files_segment(&target.pathname)?;
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return Some(denied);
    }
    // decodeURIComponent throws on a malformed escape; the original's error path answers.
    let selector = decode_uri_component(segment)?;
    let path_hint = target.param("path");
    let limit = parse_page_int(target.param("limit").as_deref());
    let offset = parse_page_int(target.param("offset").as_deref()).unwrap_or(0);
    handle_library_resource_files(&selector, path_hint.as_deref(), limit, offset, ctx)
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
        return Some(Response::json(
            400,
            &json!({"error": "invalid_selector", "message": "Resource selector is required"}),
        ));
    }
    if is_untracked_selector(trimmed) {
        return Some(Response::json(
            200,
            &json!({"files": [], "has_more": false}),
        ));
    }
    let db = open_library(ctx.env).ok()?;
    let mctx = model(&db, ctx.env);
    let resource = match models_rs::resource::resolve_resource(&mctx, trimmed, ResolveMode::Display)
        .ok()?
    {
        ResourceLookup::NotFound => {
            return Some(Response::json(
                404,
                &json!({"error": "not_found", "message": format!("Resource not found: {trimmed}")}),
            ));
        }
        ResourceLookup::Ambiguous { matches } => {
            let matches: Vec<Value> = matches.iter().map(match_entry).collect();
            return Some(Response::json(
                409,
                &json!({
                    "error": "ambiguous",
                    "message": format!("Ambiguous resource name: {trimmed}"),
                    "matches": matches,
                }),
            ));
        }
        ResourceLookup::Found { resource } => resource,
    };
    // A plugin lists its install tree (`pluginResourceShowExtras`), not ported yet.
    if resource.resource_type == "plugin" {
        return None;
    }
    // listPackageContainedFiles: the package folder's files when the resource is its entry file.
    let cwd = std::env::current_dir()
        .ok()?
        .into_os_string()
        .into_string()
        .ok()?;
    let home = resolve_home_root_in(ctx.env);
    let file = resolve_existing_resource_filesystem_path(&mctx, &resource, path_hint, &home, &cwd)?;
    let package_dir = file
        .filter(|f| is_package_entry(f.rsplit(['/', '\\']).next().unwrap_or("")))
        .map(|f| package_directory_display_path(&f));
    let (files, has_more) = match package_dir {
        Some(dir) => {
            let root = db_rs::paths::posix_resolve(&cwd, &dir);
            let page = list_contained_files_page(&root, limit, offset)?;
            let files: Vec<Value> = page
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
            (files, page.has_more)
        }
        None => (Vec::new(), false),
    };
    Some(Response::json(
        200,
        &json!({"files": files, "has_more": has_more}),
    ))
}

fn match_entry(resource: &Resource) -> Value {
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
    let Some(rest) = trimmed.strip_prefix("untracked:") else {
        return false;
    };
    matches!(rest.find(':'), Some(separator) if separator > 0 && separator + 1 < rest.len())
}

/// `decodeURIComponent`: `None` where it throws (a `%` not followed by two hex digits, bytes
/// that are not UTF-8).
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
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

//! The files of a catalog's package (`GET /v1/catalogs/plugins/preview`), and the pulls:
//! `POST /v1/catalogs/plugins/pull` (`catalog-scope.ts` in `src/agent/parity-handlers/`) and
//! `POST /v1/profiles/cloud/pull` (`src/agent/profile-cloud-handlers.ts`). A pull is the CLI's.

use agent_rs::body::request_json;
use agent_rs::boot::{model, open_library};
use agent_rs::{Ctx, Request, Response, Target, switch};
use apm_bundle_rs::{ApEncoding, bytes_from_package_files, parse_ap_envelope};
use cli_rs::actions::plugin_pull::{Given, Remote, Source, install, resolve};
use cli_rs::catalog_config::CatalogConfig;
use cloud_rs::account::ensure;
use cloud_rs::catalog::Catalog;
use emit_rs::js::trim;
use js_json_rs::JsonValue;
use plugin_model_rs::{Plugin, get_plugin_by_name};
use serde_json::{Value, json};

use crate::catalogs::{answered, sign_in_to_browse};
use crate::command::{with_cloud, with_command};
use crate::error;

fn invalid_selector() -> Response {
    let message = "selector must be a non-empty string";
    error(400, "invalid_selector", message)
}

fn auth_required() -> Response {
    Response::json(401, &json!({ "error": "auth_required" }))
}

/// `resolveInstallSelector(selector)`.
fn remote(
    ctx: &Ctx,
    catalog: &mut Catalog,
    config: &CatalogConfig,
    selector: &str,
) -> Result<Remote, String> {
    with_command(ctx, |command| {
        resolve(command, catalog, config, selector, &Given::default()).map_err(|e| e.message)
    })
}

/// `isInvalidPreviewPath`.
fn is_invalid_preview_path(path: &str) -> bool {
    path.contains('\0') || os_rs::is_absolute(path) || path.split(['/', '\\']).any(|p| p == "..")
}

/// `GET /v1/catalogs/plugins/preview`: the files of a package, or one of them.
pub(crate) fn preview(target: &Target, ctx: &Ctx) -> Response {
    let param = |name| trim(&target.param(name).unwrap_or_default()).to_owned();
    let (selector, path) = (param("selector"), param("path"));
    if selector.is_empty() {
        return invalid_selector();
    }
    if is_invalid_preview_path(&path) {
        return Response::json(400, &json!({ "error": "invalid_path" }));
    }
    let files = with_cloud(ctx, |config, root, accounts, run| {
        if ensure(accounts, None, &run)?.is_none() {
            return Ok(None);
        }
        let mut catalog = Catalog::open(root, accounts, None, run);
        let of = remote(ctx, &mut catalog, config, &selector)?;
        let in_scope = config.in_scope(&of.org, &of.catalog, &of.slug);
        let version = of.version.as_deref().unwrap_or("latest");
        let package = catalog.download([&of.org, &of.catalog, &of.slug], version, in_scope)?;
        let files = parse_ap_envelope(&package.text, &package.url);
        files.map(Some).map_err(|e| e.message())
    });
    let mut files = match files {
        Ok(Some(files)) => files,
        Ok(None) => return auth_required(),
        Err(message) => return error(400, "preview_failed", &message),
    };
    if path.is_empty() {
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let row = |path: &String| json!({ "path": path, "kind": "file" });
        let rows: Vec<Value> = files.iter().map(|(path, _)| row(path)).collect();
        return Response::json(200, &json!({ "files": rows }));
    }
    files.retain(|(p, _)| *p == path);
    let Some((_, file)) = files.first() else {
        return Response::json(404, &json!({ "error": "not_found" }));
    };
    let content = match file.encoding {
        ApEncoding::Utf8 => file.content.clone(),
        ApEncoding::Base64 => match bytes_from_package_files(&files) {
            Ok(bytes) => String::from_utf8_lossy(&bytes[0].1).into_owned(),
            Err(e) => return error(400, "preview_failed", &e.message()),
        },
    };
    Response::json(200, &json!({ "path": path, "content": content }))
}

/// The body of a pull.
struct Pull {
    selector: String,
    rename: Option<String>,
}

/// `parsePullInput`. `use` is only checked: no pull switches to what it installs.
fn parse(request: &Request, with_use: bool) -> Result<Pull, Response> {
    let refuse = |code: &str| Err(Response::json(400, &json!({ "error": code })));
    let Some(body) = request_json(request) else {
        return refuse("invalid_json");
    };
    if !matches!(body, JsonValue::Object(_)) {
        return refuse("invalid_body");
    }
    let filled = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) if !trim(s).is_empty() => Some(trim(s).to_owned()),
        _ => None,
    };
    let Some(selector) = filled("selector") else {
        return Err(invalid_selector());
    };
    let rename = filled("as");
    if rename.is_none() && body.get("as").is_some() {
        return Err(error(400, "invalid_as", "as must be a non-empty string"));
    }
    if with_use && !matches!(body.get("use"), None | Some(JsonValue::Bool(_))) {
        return Err(error(400, "invalid_use", "use must be a boolean"));
    }
    Ok(Pull { selector, rename })
}

/// Installs what `pull` names. `unauthorized`: the answer without a signed-in account.
fn pull(ctx: &Ctx, pull: &Pull, profile: bool, unauthorized: Response) -> Result<Plugin, Response> {
    let mut refused = None;
    let installed = with_cloud(ctx, |config, root, accounts, run| {
        if ensure(accounts, None, &run)?.is_none() {
            refused = Some(unauthorized);
            return Err(String::new());
        }
        let mut catalog = Catalog::open(root, accounts, None, run);
        let of = remote(ctx, &mut catalog, config, &pull.selector)?;
        let db = open_library(ctx.env)?;
        let mctx = model(&db, ctx.env);
        let name = pull.rename.as_deref().unwrap_or(&of.slug);
        if get_plugin_by_name(&mctx, name, None)?.is_some() {
            let message = format!(
                "A local plugin named \"{name}\" already exists; provide as to pull under a different name"
            );
            refused = Some(error(409, "name_collision", &message));
            return Err(String::new());
        }
        let mut source = Source {
            catalog: &mut catalog,
            config,
            mctx: &mctx,
            left_out: Vec::new(),
            created: Vec::new(),
        };
        install(&mut source, &of, pull.rename.as_deref(), profile)
    });
    installed.map_err(|message| refused.unwrap_or_else(|| error(400, "pull_failed", &message)))
}

/// `POST /v1/catalogs/plugins/pull`.
pub(crate) fn plugin(request: &Request, ctx: &Ctx) -> Response {
    answered(parse(request, false).and_then(|body| {
        let plugin = pull(ctx, &body, false, auth_required())?;
        let plugin = json!({ "name": plugin.name, "id": plugin.id });
        Ok(Response::json(
            200,
            &json!({ "plugin": plugin, "tagged": false }),
        ))
    }))
}

/// `POST /v1/profiles/cloud/pull`.
pub(crate) fn profile(request: &Request, ctx: &Ctx) -> Response {
    if switch::in_progress(ctx) {
        return switch::busy();
    }
    answered(parse(request, true).and_then(|body| {
        let plugin = pull(ctx, &body, true, sign_in_to_browse())?;
        let profile = json!({ "name": plugin.name, "id": plugin.id });
        Ok(Response::json(
            200,
            &json!({ "profile": profile, "tagged": true }),
        ))
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::test_support::{Home, cloud, package};

    const PULL: &str = "/v1/catalogs/plugins/pull";
    const PULL_PROFILE: &str = "/v1/profiles/cloud/pull";

    #[test]
    fn a_pull_installs_the_plugin_and_a_taken_name_is_a_409() {
        let home = Home::new("pull");
        let (root, requests) = cloud(vec![package("p", json!({})), package("p", json!({}))]);
        home.signed_in(&root);
        let body = r#"{"selector":"o/c/p@1.0.0"}"#;
        let (status, answer) = home.json("POST", PULL, body);
        assert_eq!(
            (status, &answer["plugin"]["name"]),
            (200, &json!("p")),
            "{answer}"
        );
        assert_eq!(answer["tagged"], false);
        let request = requests.recv().unwrap().to_lowercase();
        assert!(request.contains("authorization: bearer a1"));
        let (status, answer) = home.unchanged("POST", PULL, body);
        assert_eq!((status, &answer["error"]), (409, &json!("name_collision")));
        let body = r#"{"selector":"o/c/p@1.0.0","as":"q"}"#;
        let (status, answer) = home.json("POST", PULL_PROFILE, body);
        assert_eq!(
            (status, &answer["profile"]["name"]),
            (200, &json!("q")),
            "{answer}"
        );
        let (_, profiles) = home.json("GET", "/v1/profiles", "");
        assert!(profiles.to_string().contains("\"q\""), "{profiles}");
    }

    #[test]
    fn a_package_that_cannot_be_used_stores_nothing() {
        let home = Home::new("pull-refused");
        let (root, _requests) = cloud(vec![(200, "{}".into()), (404, "{}".into())]);
        home.signed_in(&root);
        home.sql("SELECT 1");
        for _ in 0..2 {
            let (status, body) = home.unchanged("POST", PULL, r#"{"selector":"o/c/p@1.0.0"}"#);
            assert_eq!((status, &body["error"]), (400, &json!("pull_failed")));
        }
    }

    #[test]
    fn bad_requests_and_signed_out_users_are_refused() {
        let home = Home::new("pull-checks");
        for (route, body, status, code) in [
            (PULL, "{", 400, "invalid_json"),
            (PULL, "[]", 400, "invalid_body"),
            (PULL, r#"{"selector":" "}"#, 400, "invalid_selector"),
            (PULL, r#"{"selector":"a","as":1}"#, 400, "invalid_as"),
            (
                PULL_PROFILE,
                r#"{"selector":"a","use":1}"#,
                400,
                "invalid_use",
            ),
            (PULL, r#"{"selector":"a"}"#, 401, "auth_required"),
            (PULL_PROFILE, r#"{"selector":"a"}"#, 401, "auth_required"),
        ] {
            let (got, answer) = home.unchanged("POST", route, body);
            assert_eq!((got, &answer["error"]), (status, &json!(code)), "{body}");
        }
    }

    #[test]
    fn a_preview_lists_the_files_and_shows_one() {
        let home = Home::new("preview");
        let files = || package("p", json!({}));
        let (root, _requests) = cloud(vec![files(), files(), files()]);
        let route = "/v1/catalogs/plugins/preview?selector=o/c/p@1.0.0";
        assert_eq!(home.unchanged("GET", route, "").0, 401);
        assert_eq!(
            home.unchanged("GET", &format!("{route}&path=../x"), "").0,
            400
        );
        home.signed_in(&root);
        let (_, body) = home.unchanged("GET", route, "");
        assert_eq!(
            body["files"][1],
            json!({ "path": "skills/a/SKILL.md", "kind": "file" })
        );
        let (_, body) = home.unchanged("GET", &format!("{route}&path=skills/a/SKILL.md"), "");
        assert!(body["content"].as_str().unwrap().contains("name: a"));
        assert_eq!(
            home.unchanged("GET", &format!("{route}&path=nope"), "").0,
            404
        );
    }
}

//! `POST /v1/profiles/:name/publish/plan` and `/publish`
//! (`src/agent/parity-handlers/publish.ts`). The package is built and checked before anything is
//! sent, by the CLI's code.

use agent_rs::boot::{model, open_library};
use agent_rs::{Ctx, Response};
use cli_rs::actions::plugin_publish::{next_version, packed, publish_to, unpublished};
use cli_rs::catalog_config::RegisteredCatalog;
use cloud_rs::account::ensure;
use db_rs::connection::Db;
use plugin_model_rs::composition::list_attached_plugin_refs;
use plugin_model_rs::extends::assert_parent_published;
use plugin_model_rs::origin::{AuthoredCapability, assert_authored};
use plugin_model_rs::{Plugin, get_plugin_resources, update_plugin_published_identity};
use serde_json::{Value, json};

use crate::catalogs::{allow_list, answered, catalog_config, effective, internal, profile_of};
use crate::command::{with_cloud, with_command};
use crate::error;

/// `requireCloudAndPlugin`.
fn publishable(mctx: &models_rs::Ctx, segment: &str, ctx: &Ctx) -> Result<Plugin, Response> {
    let signed_in = with_cloud(ctx, |_, _, accounts, run| ensure(accounts, None, &run));
    if signed_in.map_err(internal)?.is_none() {
        let message = "Sign in to a HarnessTap cloud account to publish";
        return Err(error(401, "auth_required", message));
    }
    let plugin = profile_of(mctx, segment)?;
    assert_authored(mctx, &plugin.id, AuthoredCapability::Publish)
        .map_err(|message| error(400, "not_authored", &message))?;
    Ok(plugin)
}

/// `requireTargets`.
fn targets_of(ctx: &Ctx, db: &Db, plugin: &Plugin) -> Result<Vec<RegisteredCatalog>, Response> {
    let registered = catalog_config(ctx).map_err(internal)?.settings.registered;
    if registered.is_empty() {
        let message = "No publish catalogs registered. Register one in Settings first.";
        return Err(error(400, "no_publish_catalogs", message));
    }
    let targets = effective(&registered, &allow_list(db, &plugin.id).map_err(internal)?);
    if targets.is_empty() {
        let message = "No effective publish catalogs for this profile. Update the publish catalog allow list.";
        return Err(error(400, "no_effective_catalogs", message));
    }
    Ok(targets)
}

/// `upstreamBlocker` and `profilePublishBlockers`.
fn blockers(mctx: &models_rs::Ctx, plugin: &Plugin) -> Result<Vec<Value>, Response> {
    let mut blockers = Vec::new();
    if let Err(message) = assert_parent_published(mctx, plugin) {
        let reference = plugin.upstream.as_ref().map(|u| &u.reference);
        blockers
            .push(json!({ "code": "upstream_unpublished", "ref": reference, "message": message }));
    }
    let names = unpublished(mctx, plugin).map_err(internal)?;
    if !names.is_empty() {
        let message = format!(
            "Cannot publish {}: it depends on local plugins that are not in a catalog: {}. Publish them first, or remove them from {}.",
            plugin.name,
            names.join(", "),
            plugin.name
        );
        blockers.push(json!({
            "code": "unpublished_dependencies", "message": message, "dependencies": names,
        }));
    }
    Ok(blockers)
}

/// `profilePublishWarnings`.
fn warnings(mctx: &models_rs::Ctx, plugin: &Plugin) -> Result<Vec<Value>, String> {
    let resources = get_plugin_resources(mctx, &plugin.id)?;
    let empty = list_attached_plugin_refs(mctx, &plugin.id)?.is_empty()
        && resources
            .iter()
            .all(|r| r.resource.resource_type == "plugin");
    let message = format!(
        "Profile {} has no plugin references and no material resources.",
        plugin.name
    );
    let warning = json!({ "code": "empty_profile", "message": message });
    Ok(empty.then_some(warning).into_iter().collect())
}

/// `catalogAccount`.
fn account(target: &RegisteredCatalog) -> &str {
    target.account.as_deref().unwrap_or("default")
}

/// `POST /v1/profiles/:name/publish/plan`.
pub(crate) fn plan(segment: &str, ctx: &Ctx) -> Response {
    let go = || {
        let db = open_library(ctx.env).map_err(internal)?;
        let mctx = model(&db, ctx.env);
        let plugin = publishable(&mctx, segment, ctx)?;
        let targets = targets_of(ctx, &db, &plugin)?;
        let (blockers, warnings) = (
            blockers(&mctx, &plugin)?,
            warnings(&mctx, &plugin).map_err(internal)?,
        );
        let row = |target: &RegisteredCatalog| {
            let (used, next) = with_command(ctx, |command| {
                next_version(command, target.account.as_deref(), target, &plugin)
            });
            let mut row = json!({
                "target": {
                    "org": target.org, "catalog": target.catalog, "account": account(target),
                },
                "account": used.as_deref().unwrap_or(account(target)),
            });
            if let Ok(version) = &next {
                row["nextVersion"] = json!(version);
            }
            row["ok"] = json!(next.is_ok());
            if let Err(message) = next {
                row["error"] = json!(message);
            }
            row
        };
        let plans: Vec<Value> = targets.iter().map(row).collect();
        Ok(Response::json(
            200,
            &json!({
                "profile": plugin.name,
                "dirty": plugin.dirty,
                "authored": true,
                "warnings": warnings,
                "blockers": blockers,
                "plans": plans,
            }),
        ))
    };
    answered(go())
}

/// `POST /v1/profiles/:name/publish`.
pub(crate) fn publish(segment: &str, ctx: &Ctx) -> Response {
    let go = || {
        let db = open_library(ctx.env).map_err(internal)?;
        let mctx = model(&db, ctx.env);
        let plugin = publishable(&mctx, segment, ctx)?;
        if plugin.dirty {
            let message = format!(
                "Cannot share plugins with unpublished edits: {}@{}",
                plugin.name, plugin.version
            );
            let dirty = json!([{ "name": plugin.name, "version": plugin.version }]);
            let body =
                json!({ "error": "dirty_plugins", "message": message, "dirty_plugins": dirty });
            return Err(Response::json(409, &body));
        }
        if let Some(blocker) = blockers(&mctx, &plugin)?.first() {
            let mut body = json!({ "error": blocker["code"], "message": blocker["message"] });
            for key in ["ref", "dependencies"] {
                if let Some(value) = blocker.get(key) {
                    body[key] = value.clone();
                }
            }
            return Err(Response::json(409, &body));
        }
        let targets = targets_of(ctx, &db, &plugin)?;
        let (package, _) = packed(&mctx, &plugin, false, false).map_err(internal)?;
        let results: Vec<_> = targets
            .iter()
            .map(|target| {
                let account = target.account.as_deref();
                with_command(ctx, |command| {
                    publish_to(command, account, target, &plugin, &package)
                })
            })
            .collect();
        if let ([target], [Ok(version)]) = (&targets[..], &results[..]) {
            let (org, catalog) = (&target.org, &target.catalog);
            update_plugin_published_identity(&mctx, &plugin.id, org, catalog, Some(version))
                .map_err(|message| {
                    internal(format!(
                        "The plugin is published, but the library could not note it: {message}"
                    ))
                })?;
        }
        let first = results.iter().find_map(|result| result.as_ref().ok());
        let row = |(target, result): (&RegisteredCatalog, &Result<String, String>)| {
            let mut row = json!({
                "org": target.org, "catalog": target.catalog, "account": account(target),
                "ok": result.is_ok(),
            });
            match result {
                Ok(version) => row["version"] = json!(version),
                Err(message) => row["error"] = json!(message),
            }
            row
        };
        let rows: Vec<Value> = targets.iter().zip(&results).map(row).collect();
        Ok(Response::json(
            200,
            &json!({
                "profile": plugin.name,
                "version": first.unwrap_or(&plugin.version),
                "results": rows,
            }),
        ))
    };
    answered(go())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::test_support::{Home, cloud};

    const PLAN: &str = "/v1/profiles/mine/publish/plan";
    const PUBLISH: &str = "/v1/profiles/mine/publish";
    const ORGS: &str = r#"{"orgs":[{"id":"7","slug":"acme"}]}"#;

    fn ok(body: &str) -> (u16, String) {
        (200, body.to_owned())
    }

    /// A home whose profile `mine` publishes to `acme/tools`.
    fn home(name: &str, answers: Vec<(u16, String)>) -> (Home, std::sync::mpsc::Receiver<String>) {
        let home = Home::new(name);
        home.profile("p1", "mine", false);
        home.write(
            ".harnesstap/config.jsonc",
            r#"{"catalog":{"registered":[{"org":"acme","catalog":"tools"}]}}"#,
        );
        let (root, requests) = cloud(answers);
        home.signed_in(&root);
        (home, requests)
    }

    #[test]
    fn a_plan_says_the_next_version_and_changes_nothing() {
        let rows = r#"{"plugins":[{"id":"1","slug":"mine","catalogSlug":"tools","latestVersion":"1.0.4"}]}"#;
        let (home, _requests) = home("publish-plan", vec![ok(ORGS), ok(rows)]);
        let (status, body) = home.unchanged("POST", PLAN, "");
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["warnings"][0]["code"], "empty_profile");
        assert_eq!(
            body["plans"],
            json!([{
                "target": { "org": "acme", "catalog": "tools", "account": "default" },
                "account": "me", "nextVersion": "1.0.5", "ok": true,
            }])
        );
    }

    #[test]
    fn publishing_notes_where_the_plugin_is() {
        let answers = vec![
            ok(ORGS),
            ok(r#"{"plugins":[]}"#),
            ok(r#"{"plugin":{"id":"9"}}"#),
            ok(r#"{"version":{"version":"2.0.0"}}"#),
        ];
        let (home, requests) = home("publish", answers);
        let (status, body) = home.json("POST", PUBLISH, "");
        assert_eq!((status, &body["version"]), (200, &json!("2.0.0")), "{body}");
        assert_eq!(body["results"][0]["ok"], true);
        let sent: Vec<String> = requests.iter().collect();
        assert!(sent[3].starts_with("PATCH /api/plugins "));
        let rows = home.rows().unwrap().join("\n");
        for noted in ["acme", "tools", "2.0.0"] {
            assert!(rows.contains(&format!("{:?}", noted.as_bytes())), "{noted}");
        }
    }

    #[test]
    fn what_cannot_be_published_is_refused_before_anything_is_sent() {
        let (home, requests) = home("publish-refused", vec![]);
        home.sql("UPDATE plugins SET dirty = 1");
        let (status, body) = home.unchanged("POST", PUBLISH, "");
        assert_eq!((status, &body["error"]), (409, &json!("dirty_plugins")));
        home.sql("UPDATE plugins SET dirty = 0, origin = 'catalog'");
        let (status, body) = home.unchanged("POST", PUBLISH, "");
        assert_eq!((status, &body["error"]), (400, &json!("not_authored")));
        home.sql("UPDATE plugins SET origin = 'authored'");
        home.write(".harnesstap/config.jsonc", "{}");
        let (status, body) = home.unchanged("POST", PUBLISH, "");
        assert_eq!(
            (status, &body["error"]),
            (400, &json!("no_publish_catalogs"))
        );
        assert_eq!(home.unchanged("POST", "/v1/profiles/x/publish", "").0, 404);
        assert!(requests.try_recv().is_err());
    }
}

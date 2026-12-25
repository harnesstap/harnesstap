//! `GET /v1/marketplaces/reachability` (`handleMarketplacesReachability` in
//! `src/agent/marketplace-handlers.ts`, with `checkMarketplaceReachability` from
//! `src/services/marketplace-reachability.ts`). Reads only. A remote is asked with
//! `git ls-remote`, all of them at once.

use emit_rs::js::trim;
use serde_json::{Map, Value, json};

use crate::auth::require_agent_bearer_auth;
use crate::health::resolve_home_root_in;
use crate::marketplaces::{
    is_local_filesystem_source, list_visible_marketplaces, normalize_source,
};
use crate::{Ctx, Request, Response, git};

const REQUIRED: &str = "Marketplace URL or path is required";

/// `checkLocalPath`.
fn check_local_path(path: &str) -> Result<(), &'static str> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("Local directory is missing"),
        Err(_) => Err("Local directory is unreachable"),
        Ok(m) if !m.is_dir() => Err("Local path is not a directory"),
        Ok(_) => std::fs::read_dir(path)
            .map(drop)
            .map_err(|_| "Local directory is unreachable"),
    }
}

/// `summarizeGitError`: why git could not read a remote, in a few words.
fn summarize(stderr: &str) -> &'static str {
    let line = stderr
        .lines()
        .map(trim)
        .find(|line| !line.is_empty() && !line.to_lowercase().starts_with("warning:"))
        .unwrap_or("")
        .to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| line.contains(needle));
    if has(&[
        "command not found",
        "enoent",
        "not recognized as an internal",
    ]) {
        "Git is not available"
    } else if has(&["timed out", "timeout", "stalled", "signal: sigterm"]) {
        "Remote check timed out"
    } else if has(&[
        "authentication failed",
        "could not read username",
        "access denied",
        "permission denied",
        "http basic",
        "401",
        "403",
    ]) {
        "Could not authenticate with the remote"
    } else if has(&["repository not found", "remote: not found", "404"]) {
        "Remote repository was not found"
    } else if has(&[
        "could not resolve host",
        "name or service not known",
        "temporary failure in name resolution",
        "nodename nor servname",
        "network is unreachable",
        "connection refused",
        "failed to connect",
        "unable to access",
        "could not access",
    ]) {
        "Could not reach the remote host"
    } else {
        "Could not reach the remote repository"
    }
}

/// What a marketplace's source still needs: nothing, or git.
enum Check {
    Done(Result<(), &'static str>),
    Remote(String),
}

/// `checkMarketplaceReachability`, up to git.
fn check(source: &str, ctx: &Ctx) -> Check {
    let trimmed = trim(source);
    let normalized = normalize_source(trimmed, ctx);
    if normalized.is_empty() {
        return Check::Done(Err(REQUIRED));
    }
    if is_local_filesystem_source(trimmed) && os_rs::is_absolute(&normalized) {
        return Check::Done(check_local_path(&normalized));
    }
    Check::Remote(normalized)
}

/// The variables git is run with, read once: the threads cannot share the request's.
fn snapshot(ctx: &Ctx) -> std::collections::HashMap<&'static str, String> {
    crate::marketplace_catalog::REFRESH_ENV
        .iter()
        .filter_map(|key| Some((*key, ctx.env.var(key)?)))
        .collect()
}

pub(crate) fn handle_marketplaces_reachability(request: &Request, ctx: &Ctx) -> Response {
    if let Some(denied) = require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let harnesstap_dir = db_rs::paths::harnesstap_dir(ctx.env);
    let home_root = resolve_home_root_in(ctx.env);
    let settings = settings_rs::load_settings(&harnesstap_dir);
    let listed = list_visible_marketplaces(&settings.marketplaces, &home_root);
    let vars = snapshot(ctx);
    let results: Vec<Result<(), &'static str>> = std::thread::scope(|scope| {
        let running: Vec<_> = listed
            .iter()
            .map(|entry| match check(&entry.url, ctx) {
                Check::Done(result) => Err(result),
                Check::Remote(url) => Ok(scope.spawn(|| {
                    let env = |name: &str| vars.get(name).cloned();
                    let url = url;
                    let output = git::ls_remote(&env, &url);
                    if output.ok {
                        Ok(())
                    } else {
                        Err(summarize(&output.stderr))
                    }
                })),
            })
            .collect();
        running
            .into_iter()
            .map(|one| match one {
                Err(result) => result,
                Ok(thread) => thread
                    .join()
                    .unwrap_or(Err("Could not reach the remote repository")),
            })
            .collect()
    });
    let marketplaces: Vec<Value> = listed
        .iter()
        .map(|entry| {
            // `Object.fromEntries`: the last row with a name gives every row of that name.
            let i = listed
                .iter()
                .rposition(|e| e.name == entry.name)
                .unwrap_or_default();
            let mut row = Map::new();
            row.insert("name".into(), json!(entry.name));
            match results[i] {
                Ok(()) => {
                    row.insert("status".into(), json!("healthy"));
                }
                Err(reason) => {
                    row.insert("status".into(), json!("error"));
                    row.insert("reason".into(), json!(reason));
                }
            }
            Value::Object(row)
        })
        .collect();
    Response::js(&json!({ "marketplaces": marketplaces }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Home;

    #[test]
    fn every_source_gets_a_status() {
        let home = Home::new("mkt-reach");
        crate::git::tests::repository(&home.path().join("m"), &[("f", "x")]);
        let missing = "Local directory is missing";
        let host = "Could not reach the remote host";
        let rows = [
            (
                "cursor-public",
                "https://github.com/cursor/plugins.git",
                Some(host),
            ),
            ("a", "~/m", None),
            ("b", "~/m/f", Some("Local path is not a directory")),
            ("c", "~/gone", Some(missing)),
            ("d", "./no-such-folder", Some(missing)),
            ("e", ".git", Some(REQUIRED)),
            (
                "f",
                "http://host/r",
                Some("Could not reach the remote repository"),
            ),
        ];
        let entries: Vec<Value> = rows
            .iter()
            .map(|(name, url, _)| json!({"name": name, "url": url, "platforms": ["cursor"]}))
            .collect();
        std::fs::write(
            home.dot().join("config.jsonc"),
            json!({"plugins": {"marketplaces": entries}}).to_string(),
        )
        .unwrap();
        let (status, body) = home.send(
            &Default::default(),
            "GET",
            "/v1/marketplaces/reachability",
            &Value::Null,
        );
        assert_eq!(status, 200);
        let expected: Vec<Value> = rows
            .iter()
            .map(|(name, _, reason)| match reason {
                None => json!({"name": name, "status": "healthy"}),
                Some(reason) => json!({"name": name, "status": "error", "reason": reason}),
            })
            .collect();
        assert_eq!(body["marketplaces"], json!(expected));
    }

    #[test]
    fn git_errors_in_a_few_words() {
        for (stderr, expected) in [
            ("git: command not found", "Git is not available"),
            ("git timed out", "Remote check timed out"),
            (
                "warning: x\nfatal: could not read Username for 'https://h'",
                "Could not authenticate with the remote",
            ),
            (
                "remote: Repository not found.",
                "Remote repository was not found",
            ),
            (
                "fatal: unable to access 'u'",
                "Could not reach the remote host",
            ),
            ("", "Could not reach the remote repository"),
        ] {
            assert_eq!(summarize(stderr), expected, "{stderr}");
        }
    }
}

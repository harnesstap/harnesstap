//! `POST /v1/library/plugins/import-git` and `/import-marketplace`
//! (`src/services/plugin-git-import.ts`, `src/services/plugin-marketplace-import.ts`): a plugin of
//! a GitHub repository or of a marketplace becomes an upstream plugin, or its update.
//!
//! The source is read, and refused if it has to be, before the first write; the writes are one
//! transaction. A resource of another plugin is never written over (ADR-032).

use std::path::Path;

use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::trim;
use host_plugins_rs::install_root::is_plugin_install_root;
use js_json_rs::JsonValue;
use models_rs::Ctx as Model;
use models_rs::resource::ResourceUpdate;
use plugin_model_rs::composition::{attach_plugin_pin_to_plugin, find_plugin_resource_by_pin};
use plugin_model_rs::git_constraint::{
    GitDependencyPin, git_pin_fetch_ref, parse_git_dependency_constraint,
};
use plugin_model_rs::origin::get_plugin_origin;
use plugin_model_rs::origin_check::apply_origin;
use plugin_model_rs::origin_locator::{
    OriginLocator, format_origin_locator, recover_origin_locator, split_git_locator,
};
use plugin_model_rs::{
    CreatePluginInput, Plugin, StampOrigin, create_plugin, get_plugin_by_name,
    get_plugin_resources, remove_resource_from_plugin, transaction, update_plugin_description,
};
use plugin_semver_rs::port::{plugin_description_from_manifest, semver_safe_plugin_version};
use serde_json::{Value, json};
use serializers_rs::scan_persist::normalized;

use crate::boot::{model, open_library};
use crate::host_plugin_source::declared_version;
use crate::library_plugins::{
    error, import_diagnostics, library_unavailable, object_body, plugin_head,
};
use crate::marketplace_tree::{Preview, inside, preview_target};
use crate::{Ctx, Request, Response, git, marketplace_catalog, package_cache, resource_sync};

const MISSING_PLUGIN_JSON: &str = "No plugin.json found at the repository root. Import currently supports Agent Plugins packages only; scanning the tree as loose resources is not available yet.";

/// A code of the original's errors, and its message.
type Failure = (&'static str, String);

struct Imported {
    plugin: Plugin,
    locator: String,
    fingerprint: String,
    created: bool,
}

pub(crate) fn handle(request: &Request, path: &str, ctx: &Ctx) -> Response {
    let body = match object_body(request) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(text)) => trim(text).to_owned(),
        _ => String::new(),
    };
    let from_git = path == "/import-git";
    let (source, marketplace, name) = (text("source"), text("marketplace"), text("plugin"));
    if from_git && source.is_empty() {
        return error(400, "invalid_body", "source is required");
    }
    if !from_git && (marketplace.is_empty() || name.is_empty()) {
        return error(400, "invalid_body", "marketplace and plugin are required");
    }
    let Ok(db) = open_library(ctx.env) else {
        return library_unavailable();
    };
    let mctx = model(&db, ctx.env);
    let done = if from_git {
        github_source(&source).and_then(|(url, reference)| {
            from_repository(ctx, &mctx, &url, reference.as_deref(), None)
        })
    } else {
        from_marketplace(ctx, &mctx, &marketplace, &name, &text("as"))
    };
    match done {
        Ok(imported) => answer(&mctx, &imported).unwrap_or_else(library_unavailable),
        Err((code, message)) => {
            let message = message.strip_prefix("Error: ").unwrap_or(&message);
            let status = match code {
                "name_conflict" => 409,
                "clone_failed" | "refresh_failed" => 502,
                _ => 400,
            };
            let code = if code == "refresh_failed" {
                "import_failed"
            } else {
                code
            };
            error(status, code, message)
        }
    }
}

fn answer(mctx: &Model, imported: &Imported) -> Option<Response> {
    let name = &imported.plugin.name;
    let snapshot = models_rs::imported_snapshot::get_latest_imported_snapshot(mctx, name).ok()?;
    let notes = snapshot.and_then(|snapshot| import_diagnostics(&json!(snapshot.metadata)));
    Some(Response::json(
        200,
        &json!({
            "plugin": plugin_head(mctx, &imported.plugin)?,
            "origin_locator": imported.locator,
            "origin_fingerprint": imported.fingerprint,
            "created": imported.created,
            "diagnostics": notes,
        }),
    ))
}

/// `splitGitHubPluginRef`, then `normalizeGitHubPluginUrl`: the clone URL and the ref.
fn github_source(input: &str) -> Result<(String, Option<String>), Failure> {
    let (source, reference) = match split_git_locator(input) {
        OriginLocator::Git { url, git_ref } => (trim(&url).to_owned(), git_ref),
        _ => (input.to_owned(), None),
    };
    let word = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    let path = || {
        let short = match source.get(..3) {
            Some(start) if start.eq_ignore_ascii_case("gh:") => trim(&source[3..]),
            _ => source.as_str(),
        };
        if let Some(path) = short.strip_prefix("git@github.com:") {
            return Some((path.to_owned(), true));
        }
        if !short.contains("://") {
            return Some((short.to_owned(), true));
        }
        let url = url::Url::parse(short).ok()?;
        let known = matches!(url.scheme(), "http" | "https")
            && matches!(url.host_str(), Some("github.com" | "www.github.com"));
        known.then(|| (url.path().trim_matches('/').to_owned(), false))
    };
    path()
        .and_then(|(path, whole)| {
            let mut parts = path.split('/').filter(|part| !part.is_empty());
            let (owner, repo) = (parts.next()?, parts.next()?);
            let repo = repo.strip_suffix(".git").unwrap_or(repo);
            ((!whole || parts.next().is_none()) && word(owner) && word(repo))
                .then(|| format!("https://github.com/{owner}/{repo}.git"))
        })
        .map(|url| (url, reference))
        .ok_or_else(|| {
            let message = format!(
                "Unrecognized GitHub plugin source \"{source}\". Use https://github.com/owner/repo, owner/repo, gh:owner/repo, or git@github.com:owner/repo.git, optionally followed by #<commit, tag or branch>."
            );
            ("invalid_ref", message)
        })
}

/// `gitFetchRefForPin`: the ref to fetch, and the one the locator keeps.
fn pinned(
    ctx: &Ctx,
    url: &str,
    reference: Option<&str>,
) -> Result<(Option<String>, Option<String>), Failure> {
    let invalid = |message: String| ("invalid_ref", message);
    let pin = parse_git_dependency_constraint(reference).map_err(invalid)?;
    let kept = git_pin_fetch_ref(&pin).map(str::to_owned);
    let GitDependencyPin::Semver { range } = &pin else {
        return Ok((kept.clone(), kept));
    };
    let listed = git::ls_remote_tags(ctx.env, url);
    if !listed.ok {
        return Err((
            "clone_failed",
            format!("Couldn't list the tags of {}.", git::shown(url)),
        ));
    }
    let tags: Vec<String> = apm_rs::git_resolve::parse_ls_remote(&listed.stdout)
        .into_iter()
        .map(|tag| tag.name)
        .collect();
    let tag = apm_rs::git_resolve::select_semver_tag(range, &tags).ok_or_else(|| {
        invalid(format!(
            "No git tag satisfies {range} for {}",
            git::shown(url)
        ))
    })?;
    Ok((Some(tag.tag), kept))
}

/// The upstream plugin `name` when `same` is its origin; `None` without a plugin of that name.
fn existing(
    mctx: &Model,
    name: &str,
    same: impl FnOnce(&OriginLocator) -> bool,
) -> Result<Option<Plugin>, Failure> {
    let failed = |message: String| ("import_failed", message);
    let Some(plugin) = get_plugin_by_name(mctx, name, None).map_err(failed)? else {
        return Ok(None);
    };
    let upstream = get_plugin_origin(mctx, &plugin.id).map_err(failed)? == "upstream";
    let locator = recover_origin_locator(mctx, &plugin).map_err(failed)?;
    if upstream && locator.as_ref().is_some_and(same) {
        return Ok(Some(plugin));
    }
    Err((
        "name_conflict",
        format!(
            "Plugin name already exists: {name}. Use a different local name or delete the existing plugin first."
        ),
    ))
}

/// `applyCheckedPluginOrigin` of the scanned plugin `scan`.
fn apply(
    mctx: &Model,
    plugin: &Plugin,
    locator: &OriginLocator,
    fingerprint: &str,
    scan: &Value,
) -> Result<Plugin, String> {
    let declared = scan["plugin_version"].as_str().map(str::to_owned);
    let version = semver_safe_plugin_version(declared, Some(fingerprint.to_owned()))?;
    let resources = scan["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|resource| normalized(resource, "", "marketplace_link", &|| Ok(String::new())))
        .collect::<Result<Vec<_>, String>>()?;
    let stamp = StampOrigin {
        locator: format_origin_locator(locator),
        fingerprint: Some(fingerprint.to_owned()).filter(|f| !f.is_empty()),
        fingerprint_kind: Some("git_sha".to_owned()),
    };
    apply_origin(mctx, plugin, &stamp, &version, &resources)
}

/// `importPluginFromGitHubRef` with `anyGitRemote`, for the git dependency `source` of a profile.
pub(crate) fn from_git_dependency(
    ctx: &Ctx,
    mctx: &Model,
    source: &str,
    constraint: Option<&str>,
    expected: &str,
) -> Result<Plugin, String> {
    let (url, reference) =
        github_source(source).unwrap_or_else(|_| match split_git_locator(source) {
            OriginLocator::Git { url, git_ref } => (trim(&url).to_owned(), git_ref),
            _ => (source.to_owned(), None),
        });
    let reference = constraint.or(reference.as_deref());
    from_repository(ctx, mctx, &url, reference, Some(expected))
        .map(|imported| imported.plugin)
        .map_err(|(_, message)| message)
}

/// `importPluginFromGitHub` once the URL is known.
/// `expected`: the name the plugin must have, or nothing of it is stored.
fn from_repository(
    ctx: &Ctx,
    mctx: &Model,
    url: &str,
    reference: Option<&str>,
    expected: Option<&str>,
) -> Result<Imported, Failure> {
    let failed = |message: String| ("import_failed", message);
    let (fetched, kept) = pinned(ctx, url, reference)?;
    let dir = harnesstap_dir(ctx.env);
    let digest = fs_layer_rs::hash::sha256_hex(url.as_bytes());
    let target = posix_join(&[&dir, "cache", "git-origins", &digest]);
    let staged = git::stage(ctx.env, url, fetched.as_deref(), &dir, &target)
        .map_err(|message| ("clone_failed", message))?;
    let (root, sha) = (staged.root(), staged.sha.clone());
    let missing = || ("missing_plugin_json", MISSING_PLUGIN_JSON.to_owned());
    if is_plugin_install_root(&root) != Ok(true) {
        return Err(missing());
    }
    let scans = resource_sync::scan(mctx, &root).map_err(failed)?;
    // What is stored names the checkout's place, not where it was read.
    let scan: Value = scans
        .first()
        .and_then(|scan| serde_json::from_str(&scan.to_string().replace(&root, &target)).ok())
        .ok_or_else(missing)?;
    let name = match scan["plugin_name"].as_str() {
        Some(name) if !name.is_empty() => name,
        _ => return Err(missing()),
    };
    if let Some(expected) = expected.filter(|expected| *expected != name) {
        return Err(failed(format!(
            "the repository holds the plugin {name}, not {expected}"
        )));
    }
    let held = existing(
        mctx,
        name,
        |locator| matches!(locator, OriginLocator::Git { url: held, .. } if held == url),
    )?;
    let locator = OriginLocator::Git {
        url: url.to_owned(),
        git_ref: kept,
    };
    let created = held.is_none();
    let plugin = transaction(mctx, || {
        let text = |key: &str| scan[key].as_str().map(str::to_owned);
        let description = plugin_description_from_manifest(text("plugin_description"))?;
        let plugin = match held {
            Some(plugin) => {
                if !description.is_empty() && description != plugin.description {
                    update_plugin_description(mctx, &plugin.id, &description)?;
                }
                plugin
            }
            None => create_plugin(
                mctx,
                &CreatePluginInput {
                    name: name.to_owned(),
                    version: Some(semver_safe_plugin_version(
                        text("plugin_version"),
                        Some(sha.clone()),
                    )?),
                    description: Some(description),
                    origin: Some("upstream".to_owned()),
                    ..Default::default()
                },
            )?,
        };
        let plugin = apply(mctx, &plugin, &locator, &sha, &scan)?;
        let pin = pin_to_itself(mctx, &plugin)?;
        let reference = format!("{}@local", plugin.name);
        // Last: files are not rolled back.
        package_cache::renew(&dir, &reference, &plugin.version, &root)?;
        package_cache::ingest(mctx, &dir, &reference, &root, &plugin.version, Some(&pin))?;
        staged.swap()?;
        Ok(plugin)
    })
    .map_err(failed)?;
    Ok(Imported {
        plugin,
        locator: format_origin_locator(&locator),
        fingerprint: sha,
        created,
    })
}

/// The pin `<name>@local` at the plugin's version, in place of an older one: the pin's id. It
/// records what was fetched, and is no edit of the plugin.
fn pin_to_itself(mctx: &Model, plugin: &Plugin) -> Result<String, String> {
    let reference = format!("{}@local", plugin.name);
    let version = plugin.version.as_str();
    attach_plugin_pin_to_plugin(mctx, &plugin.id, &reference, version, false, Some(false))?;
    let pin = find_plugin_resource_by_pin(mctx, &reference, Some(version))?
        .ok_or_else(|| format!("Resource not found: {reference}"))?;
    let mut metadata = pin.metadata.as_object().cloned().unwrap_or_default();
    metadata.insert("resolved_version".into(), json!(version));
    metadata.insert("sync_status".into(), json!("synced"));
    metadata.insert("marketplace_name".into(), json!("local"));
    let update = ResourceUpdate {
        name: None,
        description: None,
        content: None,
        metadata: Some(Value::Object(metadata)),
    };
    models_rs::resource::update_resource(mctx, &pin.id, &update)?;
    for attached in get_plugin_resources(mctx, &plugin.id)? {
        let row = attached.resource;
        if row.resource_type == "plugin" && row.origin_ref == reference && row.id != pin.id {
            remove_resource_from_plugin(mctx, &plugin.id, &row.id)?;
        }
    }
    Ok(pin.id)
}

/// `resolveMarketplacePluginDirectory`: the folder its manifest gives the plugin, else one with
/// its name, inside the marketplace.
fn plugin_folder(root: &str, name: &str) -> Option<String> {
    if matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return None;
    }
    if let Preview::Dir(dir) = preview_target(root, name) {
        return inside(root, &dir).then_some(dir);
    }
    named_below(Path::new(root), name, 0)
}

/// `walkNamedPluginInstallRoot`. Links are not followed.
fn named_below(dir: &Path, name: &str, depth: usize) -> Option<String> {
    if depth > 6 {
        return None;
    }
    let mut folders: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            ![".git", "node_modules", ".hg"]
                .iter()
                .any(|s| entry.file_name() == *s)
        })
        .map(|entry| entry.path())
        .collect();
    folders.sort();
    let found = folders.iter().find_map(|folder| {
        let path = folder.to_str()?;
        (folder.file_name()? == name && is_plugin_install_root(path) == Ok(true))
            .then(|| path.to_owned())
    });
    found.or_else(|| {
        folders
            .iter()
            .find_map(|folder| named_below(folder, name, depth + 1))
    })
}

/// `importPluginFromMarketplace`.
fn from_marketplace(
    ctx: &Ctx,
    mctx: &Model,
    marketplace: &str,
    name: &str,
    local: &str,
) -> Result<Imported, Failure> {
    let failed = |message: String| ("import_failed", message);
    let dir = harnesstap_dir(ctx.env);
    let folder = marketplace_catalog::source(&dir, marketplace)
        .and_then(|_| marketplace_catalog::folder(&dir, marketplace))
        .ok_or_else(|| {
            let message = format!("Marketplace not found: {marketplace}");
            ("marketplace_not_found", message)
        })?;
    let refreshed = marketplace_catalog::refresh(&ctx.state.catalogs, ctx.env, marketplace, false);
    if !refreshed.ok {
        return Err((
            "refresh_failed",
            Some(refreshed.message)
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| format!("Failed to refresh marketplace {marketplace}")),
        ));
    }
    let not_found = || {
        let message = format!("Plugin {name} was not found in marketplace {marketplace}");
        ("plugin_not_found", message)
    };
    let root = plugin_folder(&folder, name).ok_or_else(not_found)?;
    let reference = format!("{name}@{marketplace}");
    let local = if local.is_empty() { name } else { local };
    let held = existing(mctx, local, |locator| {
        format_origin_locator(locator) == reference
    })?;
    let scans = resource_sync::scan(mctx, &root).map_err(failed)?;
    let scan = scans
        .iter()
        .find(|scan| scan["plugin_name"] == local)
        .or(scans.first())
        .ok_or_else(|| failed(format!("No plugin source found at {root}")))?;
    let locator = OriginLocator::Marketplace {
        reference: reference.clone(),
    };
    let created = held.is_none();
    let plugin = transaction(mctx, || {
        let plugin = match held {
            Some(plugin) => plugin,
            None => create_plugin(
                mctx,
                &CreatePluginInput {
                    name: local.to_owned(),
                    version: Some("0.0.0".to_owned()),
                    description: Some(format!("Upstream plugin {reference}")),
                    origin: Some("upstream".to_owned()),
                    ..Default::default()
                },
            )?,
        };
        let plugin = apply(mctx, &plugin, &locator, &refreshed.sha, scan)?;
        let version = declared_version(&root).unwrap_or_else(|| plugin.version.clone());
        package_cache::renew(&dir, &reference, &version, &root)?;
        Ok(plugin)
    })
    .map_err(failed)?;
    Ok(Imported {
        fingerprint: plugin.origin_fingerprint.clone().unwrap_or(refreshed.sha),
        plugin,
        locator: reference,
        created,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::{commit, repository, run};
    use crate::library_resource_sync::tests::marketplace;
    use crate::test_support::Home;

    const SKILL: &str = "---\nname: one\ndescription: First\n---\nOne\n";

    fn manifest(version: &str) -> String {
        json!({"name": "tool", "version": version, "description": "A tool"}).to_string()
    }

    fn from_url(home: &Home, url: &Path, reference: Option<&str>) -> Result<Imported, Failure> {
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let mctx = model(&db, ctx.env);
            from_repository(
                ctx,
                &mctx,
                &format!("file://{}", url.display()),
                reference,
                None,
            )
        })
    }

    #[test]
    fn a_repository_is_imported_then_updated() {
        let home = Home::new("import-git");
        let repo = home.at("repo");
        let files = [
            (".claude-plugin/plugin.json", manifest("1.0.0")),
            ("skills/one/SKILL.md", SKILL.to_owned()),
        ];
        let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let sha = repository(&repo, &files);
        run(&repo, &["tag", "v1.0.0"]);
        // Asked for under another name, nothing of it is stored.
        home.with(&Default::default(), |ctx| {
            let db = open_library(ctx.env).unwrap();
            let url = format!("file://{}", repo.display());
            let refused = from_git_dependency(ctx, &model(&db, ctx.env), &url, None, "other");
            let message = refused.map(|plugin| plugin.name).unwrap_err();
            assert_eq!(message, "the repository holds the plugin tool, not other");
        });
        assert_eq!(home.count("SELECT COUNT(*) FROM plugins"), 0);
        assert_eq!(home.count("SELECT COUNT(*) FROM resources"), 0);

        let first = from_url(&home, &repo, Some("^1.0.0")).unwrap();
        assert!(first.created);
        assert_eq!(first.fingerprint, sha);
        assert_eq!(first.locator, format!("file://{}#^1.0.0", repo.display()));
        assert_eq!(first.plugin.version, "1.0.0");
        assert_eq!(first.plugin.description, "A tool");
        let copy = ".harnesstap/cache/packages/host-plugin/local/tool";
        assert!(
            home.at(&format!("{copy}/1.0.0/skills/one/SKILL.md"))
                .exists()
        );
        let staged = "SELECT COUNT(*) FROM resources WHERE metadata LIKE '%.incoming-%'";
        assert_eq!(home.count(staged), 0);

        let next = manifest("2.0.0");
        commit(&repo, &[(".claude-plugin/plugin.json", &next)]);
        let second = from_url(&home, &repo, None).unwrap();
        assert!(!second.created);
        assert_eq!(second.plugin.id, first.plugin.id);
        assert_eq!(second.plugin.version, "2.0.0");
        let pins = "SELECT COUNT(*) FROM plugin_resources pr JOIN resources r ON r.id = pr.resource_id WHERE r.type = 'plugin'";
        assert_eq!(home.count(pins), 1);
    }

    #[test]
    fn a_repository_that_is_refused_stores_nothing() {
        let home = Home::new("import-git-refused");
        let plugin = manifest("1.0.0");
        repository(&home.at("bare"), &[("README.md", "x")]);
        let files = [
            (".claude-plugin/plugin.json", plugin.as_str()),
            ("skills/one/SKILL.md", SKILL),
        ];
        repository(&home.at("repo"), &files);
        repository(&home.at("out"), &[(".claude-plugin/plugin.json", &plugin)]);
        home.write("secret/SKILL.md", SKILL);
        std::fs::create_dir_all(home.at("out/skills")).unwrap();
        std::os::unix::fs::symlink(home.at("secret"), home.at("out/skills/one")).unwrap();
        commit(&home.at("out"), &[("README.md", "x")]);
        let code = |repo: &str, reference: Option<&str>| {
            from_url(&home, &home.at(repo), reference)
                .err()
                .map(|e| e.0)
        };
        assert_eq!(code("bare", None), Some("missing_plugin_json"));
        assert_eq!(code("repo", Some("^3.0.0")), Some("invalid_ref"));
        assert_eq!(
            code("repo", Some("ref:--upload-pack=x")),
            Some("invalid_ref")
        );
        assert_eq!(code("repo", Some("ref:none")), Some("clone_failed"));
        assert_eq!(code("out", None), Some("import_failed"));
        assert_eq!(home.count("SELECT COUNT(*) FROM plugins"), 0);
        home.sql("INSERT INTO plugins (id, name, version, created_at, updated_at) VALUES ('01ARZ3NDEKTSV4RRFFQ69G5FAV', 'tool', '1.0.0', 't', 't')");
        assert_eq!(code("repo", None), Some("name_conflict"));
        assert!(!home.at(".harnesstap/cache/packages").exists());
        let kept = std::fs::read_dir(home.at(".harnesstap/cache/git-origins")).unwrap();
        assert_eq!(kept.count(), 0);
    }

    #[test]
    fn github_sources() {
        let url = "https://github.com/o/r.git";
        for source in [
            "o/r",
            "gh:o/r",
            "o/r.git",
            "git@github.com:o/r.git",
            "https://github.com/o/r",
            "http://www.github.com/o/r/tree/main",
        ] {
            assert_eq!(github_source(source).unwrap().0, url, "{source}");
        }
        let pinned = github_source("o/r#v1").unwrap();
        assert_eq!(pinned.1.as_deref(), Some("v1"));
        for source in ["o", "o/..", "o/r/s", "https://h.test/o/r", "--x/r y"] {
            assert_eq!(github_source(source).unwrap_err().0, "invalid_ref");
        }
    }

    #[test]
    fn a_marketplace_plugin_is_imported_under_a_name() {
        let home = Home::new("import-marketplace");
        marketplace(&home);
        let send = |path: &str, body: Value| {
            home.json(
                "POST",
                &format!("/v1/library/plugins{path}"),
                &body.to_string(),
            )
        };
        let body = json!({"marketplace": "market", "plugin": "tool", "as": "mine"});
        let (status, done) = send("/import-marketplace", body.clone());
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["plugin"]["name"], "mine");
        assert_eq!(done["plugin"]["version"], "1.0.0");
        assert_eq!(done["origin_locator"], "tool@market");
        assert_eq!(done["created"], true);
        assert_eq!(done["diagnostics"], Value::Null);
        let (status, again) = send("/import-marketplace", body);
        assert_eq!((status, &again["created"]), (200, &json!(false)), "{again}");

        home.profile("p1", "work", false);
        for (path, body, status, code) in [
            (
                "/import-marketplace",
                json!({"marketplace": "market"}),
                400,
                "invalid_body",
            ),
            (
                "/import-marketplace",
                json!({"marketplace": "no", "plugin": "tool"}),
                400,
                "marketplace_not_found",
            ),
            (
                "/import-marketplace",
                json!({"marketplace": "market", "plugin": ".."}),
                400,
                "plugin_not_found",
            ),
            (
                "/import-marketplace",
                json!({"marketplace": "market", "plugin": "tool", "as": "work"}),
                409,
                "name_conflict",
            ),
            ("/import-git", json!({}), 400, "invalid_body"),
            ("/import-git", json!({"source": "nope"}), 400, "invalid_ref"),
            ("/import-git", json!({"source": "o/r"}), 502, "clone_failed"),
        ] {
            let (got, answer) = send(path, body.clone());
            assert_eq!(
                (got, &answer["error"]),
                (status, &json!(code)),
                "{body} {answer}"
            );
        }
    }
}

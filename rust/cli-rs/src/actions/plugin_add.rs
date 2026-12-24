//! `plugin add <ref> --to <plugin>` (`handlePluginAddDependencyCommand` in
//! `src/cli/commands/plugin.ts`), with `marketplaceIsKnown`
//! (`services/resource-sync-install.ts`) and `marketplaceListsPlugin`
//! (`services/host-plugin-source.ts`), and the refusal of a ref that is neither a dependency nor
//! a GitHub source. Reads only what is on disk: importing a GitHub package hands back, as do a
//! stored catalog the original would rewrite, a marketplace named like a member every JavaScript
//! object has, and a database error. A marketplace name that walks out of its folder is never
//! looked up: it is not configured, where the original follows it.

use std::path::Path;

use db_rs::paths::{harnesstap_dir, posix_join};
use emit_rs::js::{trim, truthy};
use plugin_model_rs::claude_pins::{claude_plugins_dir, resolve_home_root};
use plugin_model_rs::dependency::{AddDependencyOptions, add_dependency, parse_dependency_ref};
use plugin_model_rs::resolve::known_marketplace_url_in;
use plugin_model_rs::{get_plugin, list_plugins};
use serde_json::{Map, Value, json};

use super::harness::ctx as model_ctx;
use super::marketplace::{plugins_of, stored_catalog};
use super::mcp::undriven;
use super::plugin::first_arg;
use super::plugin_write::quoted_name;
use super::scan::library;
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json};
use crate::commander::ActionCall;

/// `MARKETPLACE_MANIFEST_RELATIVE_PATHS`.
const MANIFESTS: [&str; 5] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    "marketplace.json",
];

/// Names `record[name]` finds on `Object.prototype`.
const INHERITED: [&str; 12] = [
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
    "__proto__",
    "constructor",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toLocaleString",
    "toString",
    "valueOf",
];

/// Whether a marketplace name, used as a folder name, stays under its parent folder.
fn stays_in_folder(name: &str) -> bool {
    !name.contains('\0') && !name.split('/').any(|part| matches!(part, "" | "." | ".."))
}

/// `readCachedMarketplaceJson` for an object: `Some(None)` when the original reads none there,
/// `None` when it may read it differently.
fn read_object(path: &str) -> Option<Option<Map<String, Value>>> {
    let Ok(bytes) = std::fs::read(path) else {
        return Some(None);
    };
    let text = String::from_utf8(bytes).ok()?;
    let Ok(parsed) = js_json_rs::parse_bounded(&text)? else {
        return Some(None);
    };
    match parsed.to_value()? {
        Value::Object(object) => Some(Some(object)),
        _ => Some(None),
    }
}

/// `resolveMarketplaceRoot`: where Claude says it installed the marketplace, else its default
/// folder.
fn marketplace_root(home: &str, marketplace: &str) -> Option<Option<String>> {
    let plugins = claude_plugins_dir(home).to_string_lossy().into_owned();
    let known = read_object(&posix_join(&[&plugins, "known_marketplaces.json"]))?;
    let installed = known
        .as_ref()
        .and_then(|known| known.get(marketplace)?.get("installLocation")?.as_str())
        .map(trim)
        .filter(|path| !path.is_empty() && Path::new(path).exists());
    if let Some(path) = installed {
        return Some(Some(path.to_owned()));
    }
    let fallback = posix_join(&[&plugins, "marketplaces", marketplace]);
    Some(Path::new(&fallback).exists().then_some(fallback))
}

/// The `plugins` of `readMarketplaceFile`: the first manifest that holds an object, when it
/// lists plugins.
fn listed_plugins(root: &str) -> Option<Option<Vec<Value>>> {
    for relative in MANIFESTS {
        if let Some(mut file) = read_object(&posix_join(&[root, relative]))? {
            return Some(match file.remove("plugins") {
                Some(Value::Array(plugins)) => Some(plugins),
                _ => None,
            });
        }
    }
    Some(None)
}

/// `marketplaceListsPlugin`: `Some(None)` when nothing about the marketplace is on disk.
fn lists_plugin(home: &str, dir: &str, marketplace: &str, plugin: &str) -> Option<Option<bool>> {
    let named = |entry: &Value| entry.get("name").and_then(Value::as_str) == Some(plugin);
    let mut readable = false;
    let cache = posix_join(&[dir, "cache", "marketplaces", marketplace]);
    for root in [marketplace_root(home, marketplace)?, Some(cache)] {
        let Some(root) = root else { continue };
        if let Some(plugins) = listed_plugins(&root)? {
            readable = true;
            if plugins.iter().any(named) {
                return Some(Some(true));
            }
        }
    }
    let catalog = plugins_of(stored_catalog(dir, marketplace)?.as_ref());
    // `plugin.name` throws on null.
    if catalog.iter().any(Value::is_null) {
        return None;
    }
    readable |= !catalog.is_empty();
    if catalog.iter().any(named) {
        return Some(Some(true));
    }
    Some(readable.then_some(false))
}

/// Whether `isGitHubPluginRef` may accept `reference`. A URL it would refuse for its path counts
/// as one: importing is the original's.
fn may_be_github(reference: &str) -> bool {
    let trimmed = trim(reference);
    let source = match trimmed.rfind('#') {
        Some(hash) if hash > 0 => trim(&trimmed[..hash]),
        _ => trimmed,
    };
    let candidate = match source.get(..3) {
        Some(prefix) if prefix.eq_ignore_ascii_case("gh:") => trim(&source[3..]),
        _ => source,
    };
    // Without a scheme `new URL` throws, so only `owner/repo` is left. One with a character the
    // URL parser drops or maps is not judged here.
    if candidate.contains(':') {
        let lower = candidate.to_ascii_lowercase();
        return !lower.bytes().all(|b| b.is_ascii_graphic())
            || lower.starts_with("git@github.com:")
            || (lower.starts_with("http")
                && (lower.contains("github.com") || lower.contains('%')));
    }
    let bare = match candidate.len().checked_sub(4) {
        Some(at)
            if candidate.is_char_boundary(at) && candidate[at..].eq_ignore_ascii_case(".git") =>
        {
            &candidate[..at]
        }
        _ => candidate,
    };
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    matches!(bare.split('/').collect::<Vec<_>>()[..], [owner, repo] if word(owner) && word(repo))
}

/// `plugin add <ref>`.
pub(super) fn add(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let reference = first_arg(call)?;
    let to = opt_str(call, "to");
    let layer = opt_str(call, "layer");
    let given = |opt: Option<&str>| opt.map(trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let Some(target) = given(to).or_else(|| given(layer)) else {
        if may_be_github(reference) {
            return None;
        }
        let mut out = fail(
            "Plugin is required. Pass --to <plugin> to add a dependency, or a GitHub URL / owner/repo to import a plugin package.",
            &["Run `ht plugin add --help` for usage."],
        );
        out.code = 2;
        return Some(out);
    };
    let deprecated = layer.is_some_and(|l| !l.is_empty()) && to.is_none_or(str::is_empty);
    // Every outcome comes after the notice.
    let noticed = |printed: Printed| {
        if !deprecated {
            return printed;
        }
        let mut out = Printed::styled();
        out.warn("`--layer` is deprecated; use `--to` instead.");
        out.stdout.push_str(&printed.stdout);
        out.stderr.push_str(&printed.stderr);
        out.code = printed.code;
        out.themed |= printed.themed;
        out
    };
    let host = ctx.host;
    let env = |n: &str| host.var(n);
    library(ctx, |db| {
        let answer = |printed: Printed| {
            let out = noticed(printed);
            ctx.answers(out.themed).then_some(out)
        };
        let mctx = model_ctx(db, &env);
        let Some(plugin) = get_plugin(&mctx, &target).ok()? else {
            return answer(fail(&format!("Plugin not found: {target}"), &[]));
        };
        let parsed = parse_dependency_ref(reference);
        if parsed.source_kind == "marketplace" && !parsed.namespace.is_empty() {
            let marketplace = parsed.namespace.as_str();
            if INHERITED.contains(&marketplace) {
                return None;
            }
            let (dir, home) = (harnesstap_dir(ctx), resolve_home_root(&env));
            let known = stays_in_folder(marketplace)
                && (known_marketplace_url_in(&dir, marketplace).is_some()
                    || claude_plugins_dir(&home)
                        .join("marketplaces")
                        .join(marketplace)
                        .join(".claude-plugin/marketplace.json")
                        .exists()
                    || list_plugins(&mctx).ok()?.iter().any(|p| {
                        p.claude
                            .as_ref()
                            .and_then(|c| c.get("marketplaces")?.get(marketplace))
                            .is_some_and(truthy)
                    }));
            if !known {
                return answer(fail(
                    &format!("Marketplace {marketplace} is not configured."),
                    &[&format!(
                        "ht marketplace add <git-url> --name {}",
                        quoted_name(marketplace)
                    )],
                ));
            }
            if lists_plugin(&home, &dir, marketplace, &parsed.name)? == Some(false) {
                return answer(fail(
                    &format!(
                        "Plugin {} not found in marketplace {marketplace}.",
                        parsed.name
                    ),
                    &[&format!("ht marketplace show {}", quoted_name(marketplace))],
                ));
            }
        }
        let tx = db.conn.unchecked_transaction().ok()?;
        let added = add_dependency(
            &mctx,
            &plugin.id,
            reference,
            &AddDependencyOptions::default(),
        );
        if let Err(message) = added {
            // Thrown before the original writes; any other error is the database's.
            return message
                .ends_with(" is frozen and cannot be marked dirty")
                .then(|| fail(&undriven(&message), &[]))
                .and_then(answer);
        }
        // The original reads --format after the write, which an invalid one leaves in place.
        let out = answer(match output_format(call) {
            Err(refusal) => refusal,
            Ok(Format::Json) => print_json(&json!({ "ref": reference, "to": plugin.name })),
            Ok(Format::Human) => {
                let mut out = Printed::styled();
                out.success(&format!(
                    "Added dependency {reference} to plugin {}",
                    undriven(&format!("{}@{}", plugin.name, plugin.version))
                ));
                out
            }
        })?;
        tx.commit().ok()?;
        Some(out)
    })
}

#[cfg(test)]
mod tests {
    use super::{may_be_github, stays_in_folder};

    #[test]
    fn only_a_possible_github_source_is_left_to_the_original() {
        for source in [
            "owner/repo",
            "gh:owner/repo#v1",
            "GH: owner/repo.git",
            "https://www.github.com/owner/repo",
            "git@github.com:owner/repo.git",
            "https://git%68ub.com/owner/repo",
            "ht\ntps://github.com/owner/repo",
        ] {
            assert!(may_be_github(source), "{source:?}");
        }
        for other in [
            "",
            "kit",
            "kit@market",
            "org/catalog/name",
            "./kit/x y",
            "https://gitlab.com/owner/repo",
            "ssh://git@github.com/owner/repo",
        ] {
            assert!(!may_be_github(other), "{other:?}");
        }
    }

    #[test]
    fn a_marketplace_name_never_leaves_its_folder() {
        assert!(stays_in_folder("team-tools"));
        assert!(stays_in_folder("org/tools"));
        for name in ["..", "../x", "a/../../x", "/etc", "a//b", ".", ""] {
            assert!(!stays_in_folder(name), "{name:?}");
        }
    }
}

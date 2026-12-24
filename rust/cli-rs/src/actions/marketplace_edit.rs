//! `marketplace add` and `marketplace remove` (`src/cli/commands/marketplace.ts`,
//! `src/services/marketplace-registry.ts`, `src/services/marketplace-validate.ts`).
//!
//! `add` clones the marketplace and reads its catalog first; the cached copy and `config.jsonc`
//! change only once that worked, so a refusal leaves nothing to undo.
//! Hands back a settings file Rust cannot read, before anything else.

use std::path::Path;

use db_rs::paths::{harnesstap_dir, posix_resolve};
use emit_rs::js::trim;
use serde_json::{Map, Value, json};
use settings_rs::{PluginMarketplaceEntry, load_settings, save_settings, settings_held};

use super::environment_write::strings;
use super::marketplace::{
    BUILTIN_MARKETPLACE as BUILTIN, BUILTIN_URL, plugins_of, stored_catalog_at,
};
use super::mcp::undriven;
use super::{
    Ctx, Format, Printed, clone, fail, marketplace_refresh, opt_str, output_format, print_json,
    thrown, uncolored,
};
use crate::commander::ActionCall;

const PLATFORMS: [&str; 4] = ["claude-code", "cursor", "goose", "copilot-cli"];
const NOTHING_SAVED: &str = "Nothing was saved.";
const CHECK_URL: &str = "Check the URL, or sign in with ht github login if it's private.";

/// `MARKETPLACE_TYPE_CANDIDATES`.
const MANIFESTS: [&str; 6] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".github/plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".codex-plugin/marketplace.json",
    "marketplace.json",
];

fn without_git(url: &str) -> &str {
    let cut = url.len().saturating_sub(4);
    match url.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case(".git") => &url[..cut],
        _ => url,
    }
}

/// `isLocalFilesystemSource`, where there are no drive letters.
fn is_local(url: &str) -> bool {
    ["file:", "/", "./", "../", "~/"]
        .iter()
        .any(|start| url.starts_with(start))
}

/// `fileURLToPath`: `None` for another host or a path that does not decode.
fn file_path(url: &str) -> Option<String> {
    let rest = url.strip_prefix("file:")?;
    let path = match rest.strip_prefix("//") {
        Some(rest) => rest.strip_prefix("localhost").unwrap_or(rest),
        None => rest,
    };
    let path = path.split(['?', '#']).next()?;
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::new();
    let mut rest = path.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        if *first != b'%' {
            bytes.push(*first);
            continue;
        }
        let hex = tail
            .get(..2)
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
        let byte = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
        if matches!(byte, b'/' | 0) {
            return None;
        }
        bytes.push(byte);
        rest = &tail[2..];
    }
    String::from_utf8(bytes).ok()
}

/// `normalizeMarketplaceUrl`.
fn normalized(ctx: &Ctx, url: &str) -> Option<String> {
    let url = trim(url);
    let path = if let Some(path) = file_path(url) {
        path
    } else if let Some(rest) = url.strip_prefix("~/") {
        posix_resolve(&plugin_model_rs::claude_pins::resolve_home_root(ctx), rest)
    } else if url.starts_with("./") || url.starts_with("../") {
        ctx.resolve(url)?
    } else {
        url.to_owned()
    };
    let short = without_git(&path);
    // A bare repository keeps its suffix: without it, the folder is not there.
    let bare = path.starts_with('/') && !Path::new(short).exists() && Path::new(&path).exists();
    Some(if bare { path } else { short.to_owned() })
}

/// `deriveMarketplaceNameFromUrl`.
fn derived_name(url: &str) -> Option<String> {
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split(['?', '#']).next()?,
        None => url,
    };
    let last = path.split('/').rfind(|part| !part.is_empty())?;
    Some(without_git(last).to_owned()).filter(|name| !name.is_empty())
}

/// `parsePlatforms`.
fn platforms(asked: &[&str]) -> Result<Vec<String>, Printed> {
    if let Some(other) = asked.iter().find(|p| !PLATFORMS.contains(p)) {
        return Err(thrown(&format!(
            "Invalid --platform value: {}. Use claude-code, cursor, goose, or copilot-cli.",
            undriven(other)
        )));
    }
    Ok(match asked {
        [] => vec!["claude-code".into()],
        _ => asked.iter().map(|p| (*p).to_owned()).collect(),
    })
}

/// The local half of `assertMarketplaceSourceReachable`.
fn local_refusal(path: &str) -> Option<Printed> {
    let shown = undriven(path);
    if !Path::new(path).exists() {
        let message = format!("Error: Couldn't find a marketplace at \"{shown}\".");
        return Some(fail(&message, &[NOTHING_SAVED]));
    }
    if !MANIFESTS.iter().any(|m| Path::new(path).join(m).exists()) {
        let message =
            format!("Error: \"{shown}\" is not a marketplace. It needs a marketplace.json file.");
        return Some(fail(&message, &[NOTHING_SAVED]));
    }
    None
}

/// `alignImplicitMarketplacePlatforms`: the platforms the catalog has plugins for.
fn catalog_platforms(plugins: &[Value]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for flavor in plugins.iter().filter_map(|p| p.get("flavor")?.as_str()) {
        if PLATFORMS.contains(&flavor) && !found.iter().any(|f| f == flavor) {
            found.push(flavor.to_owned());
        }
    }
    found
}

/// `marketplace add` (`handleMarketplaceAddCommand`).
pub(super) fn add(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let dir = harnesstap_dir(ctx);
    if !ctx.answers(!json && uncolored()) || settings_held(&dir) {
        return None;
    }
    let source = trim(super::plugin::first_arg(call)?);
    let url = normalized(ctx, source)?;
    if url.is_empty() {
        let message = format!("Error: Couldn't reach {}.", undriven(source));
        return Some(fail(&message, &[CHECK_URL, NOTHING_SAVED]));
    }
    let name = match opt_str(call, "name").map(trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => match derived_name(&url) {
            Some(name) => name,
            None => {
                let message = "Could not derive marketplace name from URL; pass --name.";
                return Some(thrown(message));
            }
        },
    };
    let asked = strings(call, "platform");
    let platforms = match platforms(&asked) {
        Ok(platforms) => platforms,
        Err(refusal) => return Some(refusal),
    };
    if is_local(source)
        && let Some(refusal) = local_refusal(&url)
    {
        return Some(refusal);
    }

    let mut settings = load_settings(&dir);
    let same_url =
        |e: &&PluginMarketplaceEntry| normalized(ctx, &e.url).is_some_and(|other| other == url);
    let known = settings.marketplaces.iter().find(same_url).cloned();
    let added = known.is_none();
    // The cached copies are folders, and two names in another case are one folder on macOS.
    let taken = settings
        .marketplaces
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(&name))
        .map(|e| (e.name.clone(), e.url.clone()));
    // The built-in name stands for one repository only.
    let official = name == BUILTIN && url == without_git(BUILTIN_URL);
    let builtin = (name.eq_ignore_ascii_case(BUILTIN) && !official)
        .then(|| (BUILTIN.to_owned(), "a built-in marketplace".to_owned()));
    if added && let Some((taken, at)) = taken.or(builtin) {
        return Some(thrown(&format!(
            "Marketplace name conflict: \"{}\" already points at {}. Pass a different --name or remove it first.",
            undriven(&taken),
            undriven(&clone::without_password(&at))
        )));
    }
    let branches = settings_rs::parse_tracked_branches(Some(&json!(strings(call, "branch"))));
    let mut entry = known.unwrap_or_else(|| PluginMarketplaceEntry {
        name,
        url,
        platforms,
        tracked_branches: (!branches.is_empty()).then_some(branches),
    });

    let unreachable = format!(
        "Error: Couldn't reach {}.",
        undriven(&clone::without_password(&entry.url))
    );
    let refused = |message: &str| {
        // git said no more than that: the way out is the URL or a sign-in.
        let why = match message.starts_with("Couldn't reach") {
            true => CHECK_URL.to_owned(),
            false => undriven(message),
        };
        Some(fail(&unreachable, &[&why, NOTHING_SAVED]))
    };
    if marketplace_refresh::supported(std::slice::from_ref(&entry)).is_none() {
        return refused("The marketplace name or one of its branches cannot be used.");
    }
    let token = clone::github_token(ctx)?;
    let Some(prepared) = marketplace_refresh::prepare(ctx, &dir, &entry, token.as_deref()) else {
        return refused("The marketplace could not be cloned.");
    };
    if let Some(message) = &prepared.failure {
        prepared.discard();
        return refused(message);
    }
    let catalog = prepared
        .catalog()
        .and_then(|path| stored_catalog_at(&path))
        .flatten();
    let Some(catalog) = catalog else {
        prepared.discard();
        return refused(marketplace_refresh::UNREADABLE);
    };
    if prepared.commit().is_none() {
        prepared.discard();
        return refused("The cached copy could not be written.");
    }

    let before = entry.platforms.clone();
    if asked.is_empty() {
        let found = catalog_platforms(&plugins_of(Some(&catalog)));
        if !found.is_empty() {
            entry.platforms = found;
        }
    }
    if added {
        settings.marketplaces.push(entry.clone());
    } else if let Some(kept) = settings
        .marketplaces
        .iter_mut()
        .find(|e| e.name == entry.name)
    {
        *kept = entry.clone();
    }
    if (added || entry.platforms != before)
        && let Err(message) = save_settings(&dir, &settings)
    {
        return Some(fail(&message, &[NOTHING_SAVED]));
    }

    let warnings = strings_of(&catalog, "warnings");
    if json {
        let mut refresh = Map::new();
        refresh.insert("ok".into(), json!(true));
        refresh.insert("message".into(), json!("Refreshed from git"));
        if let Some(sha) = catalog.get("sha") {
            refresh.insert("sha".into(), sha.clone());
        }
        if !warnings.is_empty() {
            refresh.insert("warnings".into(), json!(warnings));
        }
        let status = if added { "added" } else { "already_configured" };
        return Some(print_json(
            &json!({ "status": status, "entry": shown(&entry), "refresh": refresh }),
        ));
    }
    let mut out = Printed::styled();
    for warning in warnings {
        out.warn(&undriven(warning));
    }
    let name = undriven(&entry.name);
    if added {
        out.success(&format!("Added marketplace: {name}"));
        out.hint(&undriven(&clone::without_password(&entry.url)));
    } else {
        out.info(&format!("Marketplace already configured: {name}"));
    }
    Some(out)
}

/// The entry as JSON output shows it: without the credentials its URL may hold.
fn shown(entry: &PluginMarketplaceEntry) -> Value {
    let mut value = entry.to_value();
    value["url"] = json!(clone::without_password(&entry.url));
    value
}

fn strings_of<'a>(object: &'a Map<String, Value>, key: &str) -> Vec<&'a str> {
    let list = object.get(key).and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// `marketplace remove` (`handleMarketplaceRemoveCommand`).
pub(super) fn remove(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let dir = harnesstap_dir(ctx);
    if !ctx.answers(!json && uncolored()) || settings_held(&dir) {
        return None;
    }
    let name = super::plugin::first_arg(call)?;
    let mut settings = load_settings(&dir);
    let Some(entry) = settings.marketplaces.iter().find(|e| e.name == name) else {
        return Some(thrown(&format!(
            "Marketplace not found: {}",
            undriven(name)
        )));
    };
    let entry = entry.clone();
    settings.marketplaces.retain(|e| e.name != name);
    if let Err(message) = save_settings(&dir, &settings) {
        return Some(fail(&message, &[]));
    }
    if json {
        return Some(print_json(
            &json!({ "status": "removed", "entry": shown(&entry) }),
        ));
    }
    let mut out = Printed::styled();
    out.success(&format!("Removed marketplace: {}", undriven(&entry.name)));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_from_the_last_segment() {
        for (url, name) in [
            ("https://github.com/o/tools", Some("tools")),
            ("https://github.com/o/tools?x=/y", Some("tools")),
            ("git@github.com:o/tools", Some("tools")),
            ("/tmp/tools/", Some("tools")),
            ("https://example.com", Some("example.com")),
            ("///", None),
        ] {
            assert_eq!(derived_name(url).as_deref(), name, "{url}");
        }
    }

    #[test]
    fn file_urls() {
        for (url, path) in [
            ("file:///a%20b/c", Some("/a b/c")),
            ("file://localhost/a", Some("/a")),
            ("file:/a", Some("/a")),
            ("file://other/a", None),
            ("file:///a%2Fb", None),
            ("file:///a%é", None),
        ] {
            assert_eq!(file_path(url).as_deref(), path, "{url}");
        }
    }
}

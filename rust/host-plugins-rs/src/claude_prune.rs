//! The port of `src/services/claude-plugin-registration-prune.ts` and `claudeChangedMarketplaces`: which of Claude Code's plugin
//! registrations are HarnessTap's and leaving, and taking them out key by key.
//!
//! Data safety: a record, an `enabledPlugins` key or a marketplace entry goes only when
//! HarnessTap wrote it and nothing changed it since; everything else in those files stays.
//!
//! Held (`Held:` error): JSON only `JSON.parse` reads, which the original would prune and this
//! port would take for an unreadable file. Callers hold before their first write.

use crate::claude_marketplaces::{
    CLAUDE_KNOWN_MARKETPLACES_PATH, Owner, claude_marketplace_entry_owner,
};
use crate::js::{exists, join};
use crate::runtime_modules::HELD_PREFIX;
use config_edit_rs::apply_json_object_update_preserving_format;
use emit_rs::js::ordered_entries;
use fs_layer_rs::claude_enabled_keys::is_harness_tap_enabled_key;
use fs_layer_rs::claude_marketplace_registration::{
    harness_tap_claude_marketplace_dir, harness_tap_claude_marketplace_manifest_path,
};
use fs_layer_rs::claude_marketplaces::is_harness_tap_settings_marketplace;
use fs_layer_rs::claude_record_owner::{claude_record_install_path, is_harness_tap_claude_record};
use fs_layer_rs::host_plugin_views::read_host_plugin_view_record;
use fs_layer_rs::relative;
use fs_layer_rs::safe_removal::backup_and_rewrite_file;
use models_rs::Ctx;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// `CLAUDE_INSTALLED_PLUGINS_PATH`.
pub const CLAUDE_INSTALLED_PLUGINS_PATH: &str = ".claude/plugins/installed_plugins.json";
/// `CLAUDE_SETTINGS_PATH`.
pub const CLAUDE_SETTINGS_PATH: &str = ".claude/settings.json";

/// Install folders by plugin ref, in the order the original's `Map` has them.
pub type StaleRecords = Vec<(String, HashSet<String>)>;

/// `isClaudePluginRegistryPath`.
pub fn is_claude_plugin_registry_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    path == CLAUDE_INSTALLED_PLUGINS_PATH || path == CLAUDE_KNOWN_MARKETPLACES_PATH
}

/// `parseObject(raw)`.
fn parse_object(path: &str, raw: Option<&str>) -> Result<Option<Map<String, Value>>, String> {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    match serde_json::from_str(raw) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(_) => Ok(None),
        Err(_) if js_json_rs::only_json_parse_reads(raw) => Err(format!(
            "{HELD_PREFIX}Claude registration prune would read {path}, which only JSON.parse reads"
        )),
        Err(_) => Ok(None),
    }
}

/// `readHomeFile`.
fn read_home_file(home_root: &str, relative_path: &str) -> Option<String> {
    std::fs::read(join(&[home_root, relative_path]))
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

fn home_object(home_root: &str, path: &str) -> Result<Option<Map<String, Value>>, String> {
    parse_object(path, read_home_file(home_root, path).as_deref())
}

/// `marketplaceOf(ref)`.
fn marketplace_of(plugin_ref: &str) -> &str {
    match plugin_ref.rfind('@') {
        Some(at) if at > 0 => &plugin_ref[at + 1..],
        _ => "",
    }
}

fn stale_paths<'a>(stale: &'a StaleRecords, plugin_ref: &str) -> Option<&'a HashSet<String>> {
    stale.iter().find(|(r, _)| r == plugin_ref).map(|(_, p)| p)
}

/// `planStaleClaudeRegistrations`: plugin records HarnessTap wrote whose folders no file in
/// `desired_files` lies in.
pub fn plan_stale_claude_registrations(
    ctx: &Ctx,
    home_root: &str,
    desired_files: &[String],
) -> Result<StaleRecords, String> {
    let installed = read_home_file(home_root, CLAUDE_INSTALLED_PLUGINS_PATH);
    stale_claude_records(ctx, home_root, installed.as_deref(), desired_files)
}

/// `staleHarnessTapClaudeRecords` with `leavingInstallPath(homeRoot, desiredFiles)`.
fn stale_claude_records(
    ctx: &Ctx,
    home_root: &str,
    installed: Option<&str>,
    desired_files: &[String],
) -> Result<StaleRecords, String> {
    let mut stale = StaleRecords::new();
    let installed = parse_object(CLAUDE_INSTALLED_PLUGINS_PATH, installed)?;
    let Some(Value::Object(plugins)) = installed.as_ref().and_then(|i| i.get("plugins")) else {
        return Ok(stale);
    };
    // `folderPaths`: every folder a desired file lies in.
    let dirs: HashSet<&str> = desired_files
        .iter()
        .flat_map(|file| file.match_indices('/').map(|(at, _)| &file[..at]))
        .collect();
    for (plugin_ref, rows) in ordered_entries(plugins) {
        let mut paths = HashSet::new();
        for row in rows.as_array().into_iter().flatten() {
            let Some(path) = claude_record_install_path(home_root, row) else {
                continue;
            };
            if is_harness_tap_claude_record(ctx, home_root, row)
                && !dirs.contains(relative(home_root, &path).as_str())
            {
                paths.insert(path);
            }
        }
        if !paths.is_empty() {
            stale.push((plugin_ref.clone(), paths));
        }
    }
    Ok(stale)
}

/// A folder a plugin the user installed with Claude Code still uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFolder {
    pub folder: String,
    pub plugin_ref: String,
    /// HarnessTap still records the folder as one it set up.
    pub created: bool,
}

/// `UserHeldClaudePlugins`: both in insertion order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UserHeldClaudePlugins {
    pub refs: Vec<String>,
    pub folders: Vec<HeldFolder>,
}

impl UserHeldClaudePlugins {
    fn hold(&mut self, held: HeldFolder) {
        match self.folders.iter_mut().find(|f| f.folder == held.folder) {
            Some(slot) => *slot = held,
            None => self.folders.push(held),
        }
    }

    /// `heldFolderOf(folders, path)`.
    pub fn folder_of(&self, path: &str) -> Option<&HeldFolder> {
        let path = path.replace('\\', "/");
        self.folders.iter().find(|f| {
            path.strip_prefix(&f.folder)
                .is_some_and(|r| r.starts_with('/'))
        })
    }
}

/// `userHeldClaudePlugins`.
pub fn user_held_claude_plugins(
    ctx: &Ctx,
    home_root: &str,
) -> Result<UserHeldClaudePlugins, String> {
    let mut held = UserHeldClaudePlugins::default();
    let installed = home_object(home_root, CLAUDE_INSTALLED_PLUGINS_PATH)?;
    let Some(Value::Object(plugins)) = installed.as_ref().and_then(|i| i.get("plugins")) else {
        return Ok(held);
    };
    let known = home_object(home_root, CLAUDE_KNOWN_MARKETPLACES_PATH)?.unwrap_or_default();
    for (plugin_ref, rows) in ordered_entries(plugins) {
        for row in rows.as_array().into_iter().flatten() {
            if is_harness_tap_claude_record(ctx, home_root, row) {
                continue;
            }
            if !held.refs.contains(plugin_ref) {
                held.refs.push(plugin_ref.clone());
            }
            if let Some(path) = claude_record_install_path(home_root, row) {
                let folder = relative(home_root, &path);
                if !folder.is_empty() && !folder.starts_with("..") {
                    held.hold(HeldFolder {
                        folder,
                        plugin_ref: plugin_ref.clone(),
                        created: read_host_plugin_view_record(ctx, &path)
                            .is_some_and(|r| r.created),
                    });
                }
            }
            let marketplace = marketplace_of(plugin_ref);
            let dir = harness_tap_claude_marketplace_dir(marketplace);
            let location = known
                .get(marketplace)
                .and_then(Value::as_object)
                .and_then(|e| e.get("installLocation"))
                .and_then(Value::as_str);
            if !marketplace.is_empty() && location == Some(join(&[home_root, &dir]).as_str()) {
                held.hold(HeldFolder {
                    folder: dir,
                    plugin_ref: plugin_ref.clone(),
                    created: true,
                });
            }
        }
    }
    Ok(held)
}

/// `holdsOnlyLeavingHarnessTapRegistrations`: only then may a switch remove the whole file.
pub fn holds_only_leaving_harness_tap_registrations(
    ctx: &Ctx,
    home_root: &str,
    relative_path: &str,
    stale: &StaleRecords,
) -> Result<bool, String> {
    let path = relative_path.replace('\\', "/");
    let Some(parsed) = home_object(home_root, &path)? else {
        return Ok(false);
    };
    if path == CLAUDE_KNOWN_MARKETPLACES_PATH {
        let held = user_held_claude_plugins(ctx, home_root)?;
        for (marketplace, entry) in &parsed {
            if held.refs.iter().any(|r| marketplace_of(r) == marketplace)
                || claude_marketplace_entry_owner(ctx.env, home_root, marketplace, entry)?
                    != Owner::HarnessTap
            {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    if path != CLAUDE_INSTALLED_PLUGINS_PATH
        || parsed.keys().any(|k| k != "version" && k != "plugins")
    {
        return Ok(false);
    }
    let Some(Value::Object(plugins)) = parsed.get("plugins") else {
        return Ok(true);
    };
    Ok(plugins.iter().all(|(plugin_ref, rows)| {
        rows.as_array().is_some_and(|rows| {
            rows.iter().all(|row| {
                claude_record_install_path(home_root, row)
                    .is_some_and(|p| stale_paths(stale, plugin_ref).is_some_and(|s| s.contains(&p)))
            })
        })
    }))
}

/// `claudeChangedMarketplaces`: the marketplaces HarnessTap registered whose entry changed since.
pub fn claude_changed_marketplaces(ctx: &Ctx, home_root: &str) -> Result<HashSet<String>, String> {
    let mut changed = HashSet::new();
    let known = home_object(home_root, CLAUDE_KNOWN_MARKETPLACES_PATH)?.unwrap_or_default();
    for (marketplace, entry) in &known {
        if claude_marketplace_entry_owner(ctx.env, home_root, marketplace, entry)?
            == Owner::ClaudeChanged
        {
            changed.insert(marketplace.clone());
        }
    }
    Ok(changed)
}

/// `writtenHarnessTapMarketplaces`: the marketplaces whose HarnessTap manifest is in `files`.
pub fn written_harness_tap_marketplaces(files: &[String]) -> HashSet<String> {
    files
        .iter()
        .filter_map(|file| {
            let name = file
                .strip_prefix(".claude/plugins/marketplaces/")?
                .strip_suffix("/.claude-plugin/marketplace.json")?;
            (!name.is_empty()
                && !name.contains('/')
                && *file == harness_tap_claude_marketplace_manifest_path(name))
            .then(|| name.to_owned())
        })
        .collect()
}

/// `PrunedClaudeRegistrations`, in the original's insertion orders.
#[derive(Default)]
struct Pruned {
    files: Vec<(&'static str, String)>,
    kept_changed: Vec<String>,
    /// Marketplace, then the user's plugin from it.
    kept_user: Vec<(String, String)>,
    /// Marketplace, then the folder Claude Code cloned it to.
    kept_clones: Vec<(String, String)>,
}

/// The texts of the three files to prune.
struct Contents {
    installed: Option<String>,
    settings: Option<String>,
    known: Option<String>,
}

struct PruneOptions<'a> {
    keep: &'a HashSet<String>,
    changed: &'a HashSet<String>,
    leaving: &'a HashSet<String>,
}

/// `pruneClaudeRegistrations` with `stripSettingsMarketplaces`.
fn prune_claude_registrations(
    ctx: &Ctx,
    home_root: &str,
    contents: &Contents,
    stale: &StaleRecords,
    options: &PruneOptions,
) -> Result<Pruned, String> {
    let Contents {
        installed: installed_raw,
        settings: settings_raw,
        known: known_raw,
    } = contents;
    let mut out = Pruned::default();

    let installed = parse_object(CLAUDE_INSTALLED_PLUGINS_PATH, installed_raw.as_deref())?;
    let mut plugins = match installed.as_ref().and_then(|i| i.get("plugins")) {
        Some(Value::Object(plugins)) => plugins.clone(),
        _ => Map::new(),
    };
    if let (Some(installed), Some(raw)) = (&installed, installed_raw) {
        let mut changed = false;
        for (plugin_ref, paths) in stale {
            let Some(Value::Array(rows)) = plugins.get_mut(plugin_ref) else {
                continue;
            };
            let before = rows.len();
            rows.retain(|row| {
                claude_record_install_path(home_root, row).is_none_or(|p| !paths.contains(&p))
            });
            if rows.len() == before {
                continue;
            }
            changed = true;
            if rows.is_empty() {
                plugins.shift_remove(plugin_ref);
            }
        }
        if changed {
            let mut next = installed.clone();
            next.insert("plugins".into(), Value::Object(plugins.clone()));
            out.files.push((
                CLAUDE_INSTALLED_PLUGINS_PATH,
                apply_json_object_update_preserving_format(raw, &next)?,
            ));
        }
    }
    // Also a record that is already out of the file: the switch removed it, or the whole file.
    let gone: HashSet<&str> = stale
        .iter()
        .map(|(r, _)| r.as_str())
        .filter(|r| {
            plugins
                .get(*r)
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        })
        .collect();

    let settings_path = join(&[home_root, CLAUDE_SETTINGS_PATH]);
    let mut stripped: HashSet<String> = HashSet::new();
    if let (Some(mut settings), Some(raw)) = (
        parse_object(CLAUDE_SETTINGS_PATH, settings_raw.as_deref())?,
        settings_raw,
    ) {
        let mut text = raw.clone();
        let mut changed = false;
        // Only a key HarnessTap added: one the user wrote stays, even for a plugin that is gone.
        changed |= drop_keys(&mut settings, "enabledPlugins", |plugin_ref, value| {
            gone.contains(plugin_ref)
                && *value == Value::Bool(true)
                && is_harness_tap_enabled_key(ctx, &settings_path, plugin_ref)
        });
        if changed {
            text = apply_json_object_update_preserving_format(&text, &settings)?;
        }
        // Left in place, Claude Code clones these marketplaces again on its next start. With an
        // `installed_plugins.json` that does not parse, nobody knows which are in use.
        let readable = installed.is_some() || installed_raw.as_deref().is_none_or(str::is_empty);
        if readable {
            let in_use: HashSet<&str> = plugins.keys().map(|r| marketplace_of(r)).collect();
            if drop_keys(&mut settings, "extraKnownMarketplaces", |name, entry| {
                let drop = !options.keep.contains(name)
                    && !in_use.contains(name)
                    && is_harness_tap_settings_marketplace(ctx, &settings_path, name, entry);
                if drop {
                    stripped.insert(name.to_owned());
                }
                drop
            }) {
                text = apply_json_object_update_preserving_format(&text, &settings)?;
                changed = true;
            }
        }
        if changed {
            out.files.push((CLAUDE_SETTINGS_PATH, text));
        }
    }

    let known = parse_object(CLAUDE_KNOWN_MARKETPLACES_PATH, known_raw.as_deref())?;
    if let (Some(known), Some(raw)) = (known, known_raw) {
        let used: HashSet<&str> = plugins.keys().map(|r| marketplace_of(r)).collect();
        // The last ref of each marketplace wins, as in the original's `Map`.
        let mut user_refs: Map<String, Value> = Map::new();
        for (plugin_ref, rows) in ordered_entries(&plugins) {
            if rows.as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| !is_harness_tap_claude_record(ctx, home_root, row))
            }) {
                user_refs.insert(
                    marketplace_of(plugin_ref).to_owned(),
                    plugin_ref.clone().into(),
                );
            }
        }
        let mut next = known.clone();
        for (marketplace, entry) in ordered_entries(&known) {
            if options.keep.contains(marketplace) {
                continue;
            }
            let was_changed = options.changed.contains(marketplace);
            let owner = claude_marketplace_entry_owner(ctx.env, home_root, marketplace, entry)?;
            if let Some(user_ref) = user_refs
                .get(marketplace)
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
                && (was_changed || owner != Owner::Foreign)
            {
                out.kept_user
                    .push((marketplace.clone(), user_ref.to_owned()));
                continue;
            }
            if used.contains(marketplace.as_str()) {
                continue;
            }
            if owner == Owner::ClaudeChanged || was_changed {
                out.kept_changed.push(marketplace.clone());
                continue;
            }
            if owner == Owner::Foreign {
                let location = entry
                    .as_object()
                    .and_then(|e| e.get("installLocation"))
                    .and_then(Value::as_str)
                    .filter(|l| !l.is_empty());
                if (stripped.contains(marketplace) || options.leaving.contains(marketplace))
                    && let Some(location) = location
                    && exists(location)
                {
                    out.kept_clones
                        .push((marketplace.clone(), location.to_owned()));
                }
                continue;
            }
            next.shift_remove(marketplace);
        }
        if next.len() != known.len() {
            out.files.push((
                CLAUDE_KNOWN_MARKETPLACES_PATH,
                apply_json_object_update_preserving_format(raw, &next)?,
            ));
        }
    }
    Ok(out)
}

/// Take the entries `drop` names out of the object at `key`, and the key once it is empty.
fn drop_keys(
    settings: &mut Map<String, Value>,
    key: &str,
    mut drop: impl FnMut(&str, &Value) -> bool,
) -> bool {
    let Some(Value::Object(entries)) = settings.get_mut(key) else {
        return false;
    };
    let before = entries.len();
    entries.retain(|name, value| !drop(name, value));
    let changed = entries.len() != before;
    if changed && entries.is_empty() {
        settings.shift_remove(key);
    }
    changed
}

/// `declaredClaudeMarketplaces`: the marketplaces a profile's Claude config names, declared or
/// through the plugins it enables.
fn declared_claude_marketplaces(config: Option<&Value>) -> HashSet<String> {
    let get = |key: &str| config.and_then(|c| c.get(key));
    let declared = get("marketplaces").and_then(Value::as_object);
    let plugins = get("plugins").and_then(Value::as_array);
    declared
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .chain(
            plugins
                .into_iter()
                .flatten()
                .filter_map(|p| p.get("id")?.as_str())
                .map(|id| marketplace_of(id).to_owned())
                .filter(|m| !m.is_empty()),
        )
        .collect()
}

/// `pruneLeavingClaudeRegistrations(files, homeRoot, declaredClaudeMarketplaces(config))`: the
/// registry files an apply emits, without the records HarnessTap wrote for plugins this apply
/// does not write. Only files the apply writes anyway change here.
pub fn prune_leaving_claude_registrations(
    ctx: &Ctx,
    mut files: Vec<Value>,
    home_root: &str,
    claude_config: Option<&Value>,
) -> Result<Vec<Value>, String> {
    let path_of = |file: &Value| file["path"].as_str().unwrap_or_default().to_owned();
    let paths: Vec<String> = files.iter().map(path_of).collect();
    let pending_or_on_disk = |path: &str| {
        files
            .iter()
            .find(|f| f["path"] == path)
            .and_then(|f| f["content"].as_str().map(str::to_owned))
            .or_else(|| read_home_file(home_root, path))
    };
    let contents = Contents {
        installed: pending_or_on_disk(CLAUDE_INSTALLED_PLUGINS_PATH),
        settings: pending_or_on_disk(CLAUDE_SETTINGS_PATH),
        known: pending_or_on_disk(CLAUDE_KNOWN_MARKETPLACES_PATH),
    };
    let stale = stale_claude_records(ctx, home_root, contents.installed.as_deref(), &paths)?;
    let mut keep = written_harness_tap_marketplaces(&paths);
    keep.extend(declared_claude_marketplaces(claude_config));
    let none = HashSet::new();
    let pruned = prune_claude_registrations(
        ctx,
        home_root,
        &contents,
        &stale,
        &PruneOptions {
            keep: &keep,
            changed: &none,
            leaving: &none,
        },
    )?;
    for (path, content) in pruned.files {
        for file in files.iter_mut().filter(|f| f["path"] == path) {
            file["content"] = content.clone().into();
        }
    }
    Ok(files)
}

/// How [`prune_stale_claude_registrations_on_disk`] runs.
pub struct PruneOnDiskOptions<'a> {
    pub apply_id: &'a str,
    pub snapshot_id: Option<&'a str>,
    pub dry_run: bool,
    /// `claude_changed_marketplaces`, read before HarnessTap's marketplace folders were removed.
    pub changed_marketplaces: &'a HashSet<String>,
    /// HarnessTap marketplaces this switch takes away.
    pub leaving_marketplaces: &'a HashSet<String>,
}

/// What [`prune_stale_claude_registrations_on_disk`] did, or would do on a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrunedOnDisk {
    pub rewritten: Vec<String>,
    pub warnings: Vec<String>,
}

/// `pruneStaleClaudeRegistrationsOnDisk`: each file is backed up before it is rewritten.
pub fn prune_stale_claude_registrations_on_disk(
    ctx: &Ctx,
    home_root: &str,
    stale: &StaleRecords,
    desired_files: &[String],
    options: &PruneOnDiskOptions,
) -> Result<PrunedOnDisk, String> {
    let contents = Contents {
        installed: read_home_file(home_root, CLAUDE_INSTALLED_PLUGINS_PATH),
        settings: read_home_file(home_root, CLAUDE_SETTINGS_PATH),
        known: read_home_file(home_root, CLAUDE_KNOWN_MARKETPLACES_PATH),
    };
    let pruned = prune_claude_registrations(
        ctx,
        home_root,
        &contents,
        stale,
        &PruneOptions {
            keep: &written_harness_tap_marketplaces(desired_files),
            changed: options.changed_marketplaces,
            leaving: options.leaving_marketplaces,
        },
    )?;
    let mut out = PrunedOnDisk::default();
    for (path, content) in &pruned.files {
        // A file this apply writes already holds only what it wants.
        if desired_files.iter().any(|f| f == path) {
            continue;
        }
        if !options.dry_run {
            backup_and_rewrite_file(
                ctx,
                home_root,
                path,
                Some(content.as_bytes()),
                options.apply_id,
                options.snapshot_id,
                None,
            )?;
        }
        out.rewritten.push((*path).to_owned());
    }
    for marketplace in &pruned.kept_changed {
        out.warnings.push(format!(
            "Claude Code changed the entry for marketplace {marketplace} in ~/{CLAUDE_KNOWN_MARKETPLACES_PATH} after HarnessTap registered it, so HarnessTap leaves it as it is. Remove it with `claude plugin marketplace remove {marketplace}` if you no longer use it."
        ));
    }
    for (marketplace, plugin_ref) in &pruned.kept_user {
        if options.leaving_marketplaces.contains(marketplace) {
            out.warnings.push(format!(
                "Kept Claude Code marketplace {marketplace}: you installed {plugin_ref} from it with Claude Code. Run `claude plugin uninstall {plugin_ref}` and `claude plugin marketplace remove {marketplace}` if you no longer need them."
            ));
        }
    }
    if !pruned.kept_clones.is_empty() {
        out.warnings
            .push(kept_claude_clones_message(&pruned.kept_clones));
    }
    Ok(out)
}

/// `keptClaudeClonesMessage`.
fn kept_claude_clones_message(clones: &[(String, String)]) -> String {
    let lines: Vec<String> = clones
        .iter()
        .map(|(marketplace, folder)| {
            format!(
                "  {marketplace}: {folder} ({}), remove with `claude plugin marketplace remove {marketplace}`",
                format_folder_size(folder_size(folder))
            )
        })
        .collect();
    let which = match clones.len() {
        1 => "this marketplace".to_owned(),
        n => format!("these {n} marketplaces"),
    };
    format!(
        "Kept {which} Claude Code cloned while HarnessTap installed plugins from them. Claude Code owns the clones, so HarnessTap does not delete them:\n{}",
        lines.join("\n")
    )
}

/// `folderSize`: links are neither followed nor counted.
fn folder_size(folder: &str) -> u64 {
    let mut total = 0;
    let mut pending = vec![std::path::PathBuf::from(folder)];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => pending.push(entry.path()),
                Ok(t) if t.is_file() => total += entry.metadata().map_or(0, |m| m.len()),
                _ => {}
            }
        }
    }
    total
}

/// `formatFolderSize`: `Math.round`, halves up.
fn format_folder_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * KB;
    if bytes >= MB {
        format!("{} MB", (bytes + MB / 2) / MB)
    } else {
        format!("{} KB", ((bytes + KB / 2) / KB).max(1))
    }
}

//! The port of `src/cli/print-apply-summary.ts`: the lines an apply prints when it is done
//! (or would be, with `--dry-run`). Each function returns the lines in order instead of
//! printing them: `console.log` lines and `ui.warn` messages.
//!
//! The summary reads four values from the process state that host plugin cache refreshes
//! keep (`package-cache/host-plugin-view-policy.ts`, not ported); the caller passes them in
//! as [`HostPluginView`].

/// One line of the summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// `console.log(text)`.
    Log(String),
    /// `ui.warn(text)`.
    Warn(String),
}

/// What host plugin cache refreshes in this process did, as the summary reads it.
#[derive(Clone, Debug, Default)]
pub struct HostPluginView {
    /// `hostPluginViewChangeCounts()`.
    pub replaced: usize,
    pub removed: usize,
    pub added: usize,
    /// `pendingKeptHostPluginViewPaths()`.
    pub pending_kept: Vec<String>,
    /// `allKeptHostPluginViewPaths()`.
    pub all_kept: Vec<String>,
    /// `hostPluginViewForceReplace()`.
    pub force_replace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptReason {
    Modified,
    Unmanaged,
}

/// `ApplyKeptFile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyKeptFile {
    pub path: String,
    pub reason: KeptReason,
    /// False when `--force-remove` would not remove the file either.
    pub forceable: bool,
}

/// One of the payload's `skipped_removals`.
#[derive(Clone, Debug, Default)]
pub struct SkippedRemoval {
    pub path: String,
    pub reason: String,
    pub message: Option<String>,
    /// `forceable`; only an explicit `false` counts.
    pub forceable: Option<bool>,
}

/// The fields of an apply payload `printApplyPayload` reads.
#[derive(Clone, Debug, Default)]
pub struct ApplyPayload {
    pub profile_name: String,
    pub harness_count: usize,
    /// `files.length`.
    pub file_count: usize,
    pub written_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub skipped_removals: Vec<SkippedRemoval>,
    pub snapshot_id: Option<String>,
    pub dry_run: bool,
}

/// `DRY_RUN_NOTHING_CHANGED`, the default dry-run header.
pub const DRY_RUN_NOTHING_CHANGED: &str = "Dry run. Nothing was changed.";

const CLAUDE_INSTALLED_PLUGINS_PATH: &str = ".claude/plugins/installed_plugins.json";
const CLAUDE_KNOWN_MARKETPLACES_PATH: &str = ".claude/plugins/known_marketplaces.json";

/// `isClaudePluginRegistryPath(path)`.
fn is_claude_plugin_registry_path(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized == CLAUDE_INSTALLED_PLUGINS_PATH || normalized == CLAUDE_KNOWN_MARKETPLACES_PATH
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        noun.to_owned()
    } else {
        format!("{noun}s")
    }
}

/// `removalSkipReason(reason)`.
pub fn removal_skip_reason(reason: &str) -> Option<KeptReason> {
    match reason {
        "modified" => Some(KeptReason::Modified),
        "unmanaged" | "preexisting" => Some(KeptReason::Unmanaged),
        _ => None,
    }
}

/// `keptFromSkippedRemovals(skipped)`.
pub fn kept_from_skipped_removals(skipped: &[SkippedRemoval]) -> Vec<ApplyKeptFile> {
    skipped
        .iter()
        .filter_map(|entry| {
            Some(ApplyKeptFile {
                path: entry.path.clone(),
                reason: removal_skip_reason(&entry.reason)?,
                forceable: entry.forceable != Some(false),
            })
        })
        .collect()
}

/// `keptReasonLabel(reason, path)`.
fn kept_reason_label(reason: KeptReason, path: &str) -> &'static str {
    match reason {
        KeptReason::Modified if path.replace('\\', "/").starts_with(".claude/plugins/") => {
            "Claude Code changed it"
        }
        KeptReason::Modified => "you changed it",
        KeptReason::Unmanaged => "not made by HarnessTap",
    }
}

fn kept_line(entry: &ApplyKeptFile) -> Line {
    Line::Log(format!(
        "  {}   {}",
        entry.path,
        kept_reason_label(entry.reason, &entry.path)
    ))
}

/// `applyWroteLine({ wrote, removed, kept, unchanged })`.
fn apply_wrote_line(wrote: usize, removed: usize, kept: usize, unchanged: usize) -> String {
    if wrote == 0 && removed == 0 && kept == 0 {
        return format!("Everything is up to date. {unchanged} unchanged.");
    }
    if wrote == 0 && removed == 0 {
        return if unchanged > 0 {
            format!("Wrote 0, removed 0, kept {kept}, unchanged {unchanged}.")
        } else {
            format!("Wrote 0, removed 0, kept {kept}.")
        };
    }
    let mut parts = Vec::new();
    if wrote > 0 {
        parts.push(format!("Wrote {wrote}"));
    }
    if removed > 0 {
        parts.push(format!(
            "{}emoved {removed}",
            if wrote > 0 { "r" } else { "R" }
        ));
    }
    if kept > 0 {
        parts.push(format!("kept {kept}"));
    }
    if unchanged > 0 {
        parts.push(format!("unchanged {unchanged}"));
    }
    format!("{}.", parts.join(", "))
}

/// `printApplyDryRun({ wouldWrite, wouldRemove, wouldKeep, unchanged, header })`; a `None`
/// header is `header: false`.
pub fn apply_dry_run(
    would_write: &[String],
    would_remove: &[String],
    would_keep: &[ApplyKeptFile],
    unchanged: usize,
    header: Option<&str>,
) -> Vec<Line> {
    let mut lines = Vec::new();
    if let Some(header) = header {
        lines.push(Line::Log(header.to_owned()));
        lines.push(Line::Log(String::new()));
    }
    for (label, paths) in [("write", would_write), ("remove", would_remove)] {
        if !paths.is_empty() {
            lines.push(Line::Log(format!("Would {label} ({})", paths.len())));
            lines.extend(paths.iter().map(|path| Line::Log(format!("  {path}"))));
        }
    }
    if !would_keep.is_empty() {
        lines.push(Line::Log(format!("Would keep ({})", would_keep.len())));
        lines.extend(would_keep.iter().map(kept_line));
    }
    lines.push(Line::Log(String::new()));
    lines.push(Line::Log(format!(
        "Would write {}, remove {}, keep {}. {unchanged} unchanged.",
        would_write.len(),
        would_remove.len(),
        would_keep.len()
    )));
    lines
}

/// `printKeptFiles(kept)`.
pub fn kept_files(kept: &[ApplyKeptFile], view: &HostPluginView) -> Vec<Line> {
    if kept.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![Line::Log(format!(
        "Kept {} {} you changed or that HarnessTap didn't create:",
        kept.len(),
        plural(kept.len(), "file")
    ))];
    lines.extend(kept.iter().map(kept_line));
    // Claude Code's registry entries are kept even with --force-remove.
    if kept
        .iter()
        .all(|entry| is_claude_plugin_registry_path(&entry.path))
    {
        return lines;
    }
    let forceable = kept
        .iter()
        .filter(|entry| entry.forceable && !is_claude_plugin_registry_path(&entry.path))
        .count();
    lines.push(Line::Log(if view.force_replace || forceable == 0 {
        "HarnessTap never removes these, even with --force-remove.".to_owned()
    } else {
        format!(
            "To remove {} too, run the command again with --force-remove.",
            if forceable == 1 { "it" } else { "them" }
        )
    }));
    lines
}

/// The input of `printApplySuccess`.
#[derive(Clone, Debug, Default)]
pub struct ApplySuccess<'a> {
    pub name: &'a str,
    pub harness_count: usize,
    pub wrote: usize,
    pub removed: usize,
    pub kept: &'a [ApplyKeptFile],
    pub unchanged: usize,
    pub snapshot_id: Option<&'a str>,
}

fn unique(paths: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for path in paths {
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// `printApplySuccess(input)`.
pub fn apply_success(input: &ApplySuccess, view: &HostPluginView) -> Vec<Line> {
    let mut lines = vec![Line::Log(format!(
        "Applied \"{}\" to {} {}.",
        input.name,
        input.harness_count,
        if input.harness_count == 1 {
            "harness"
        } else {
            "harnesses"
        }
    ))];
    // Kept files in a plugin cache folder get their own notice; each is listed once.
    let folder_kept = unique(view.pending_kept.iter().cloned());
    let kept: Vec<ApplyKeptFile> = input
        .kept
        .iter()
        .filter(|entry| !folder_kept.contains(&entry.path))
        .cloned()
        .collect();
    let listed = unique(
        folder_kept
            .iter()
            .cloned()
            .chain(kept.iter().map(|entry| entry.path.clone())),
    );
    // Kept files an earlier apply already reported: counted and pointed to, not listed.
    let reported_before = unique(
        view.all_kept
            .iter()
            .filter(|path| !listed.contains(path))
            .cloned(),
    );
    lines.push(Line::Log(apply_wrote_line(
        input.wrote + view.replaced + view.added,
        input.removed + view.removed,
        listed.len() + reported_before.len(),
        input.unchanged,
    )));
    lines.extend(kept_files(&kept, view));
    if !reported_before.is_empty() {
        let count = reported_before.len();
        lines.push(Line::Log(format!(
            "{count} more kept {} in a plugin folder {} listed by an earlier apply. `ht profile status` lists every kept file.",
            plural(count, "file"),
            if count == 1 { "was" } else { "were" }
        )));
    }
    if let Some(id) = input.snapshot_id.filter(|id| !id.is_empty()) {
        lines.push(Line::Log(format!(
            "Snapshot saved. Undo with: ht revert {id}"
        )));
    }
    lines
}

/// `printApplyPayload(payload)`.
pub fn apply_payload(payload: &ApplyPayload, view: &HostPluginView) -> Vec<Line> {
    let kept = kept_from_skipped_removals(&payload.skipped_removals);
    let unchanged = payload
        .file_count
        .saturating_sub(payload.written_files.len());
    let mut lines = if payload.dry_run {
        apply_dry_run(
            &payload.written_files,
            &payload.removed_files,
            &kept,
            unchanged,
            Some(DRY_RUN_NOTHING_CHANGED),
        )
    } else {
        apply_success(
            &ApplySuccess {
                name: &payload.profile_name,
                harness_count: payload.harness_count,
                wrote: payload.written_files.len(),
                removed: payload.removed_files.len(),
                kept: &kept,
                unchanged,
                snapshot_id: payload.snapshot_id.as_deref(),
            },
            view,
        )
    };
    for skipped in &payload.skipped_removals {
        if skipped.reason == "missing"
            || (!kept.is_empty() && removal_skip_reason(&skipped.reason).is_some())
        {
            continue;
        }
        if let Some(message) = skipped.message.as_deref().filter(|m| !m.is_empty()) {
            lines.push(Line::Warn(message.to_owned()));
        }
    }
    lines
}

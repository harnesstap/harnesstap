//! The port of `src/services/legacy-emit-repair.ts`: files earlier HarnessTap versions wrote to
//! places a harness never read (Roo rules concatenated into `.roomodes`, Antigravity workflow
//! folders), backed up and removed, or for an edited `.roomodes` rewritten without HarnessTap's
//! rule sections.
//!
//! The repair is split in two: `plan_legacy_emit_repair` reads and decides, passing every path it
//! would rewrite or remove through a guard, so a caller can refuse paths (a folder above that
//! links out of the root) before anything of the apply is written; `execute_legacy_emit_repair`
//! then writes. The original reads, rewrites and removes as it goes.

use crate::js::join;
use fs_layer_rs::js_bytes::utf8_lossy;
use fs_layer_rs::node_error;
use fs_layer_rs::safe_removal::{
    Ownership, SafeFileRemovalOptions, SkipReason, backup_and_rewrite_file,
    classify_managed_path_ownership, execute_safe_file_removals,
};
use models_rs::Ctx;
use models_rs::preexisting_path::is_preexisting_path;
use models_rs::resource::get_resources_by_ids;
use models_rs::resource_materialization::{
    delete_materializations_for_root_paths, list_materializations_for_root,
};
use std::collections::HashSet;
use std::fs;

type Result<T> = std::result::Result<T, String>;

const WORKFLOW_HINT: &str = "Antigravity no longer reads workflows; run /migrate-workflows in Antigravity to turn it into a skill";
const WORKFLOW_DIRS: [&str; 3] = [
    ".agents/workflows/",
    ".gemini/config/global_workflows/",
    ".gemini/config/workflows/",
];

/// `LegacyEmit`, by its index: 0 is Roo's `.roomodes`, 1 to 3 the Antigravity workflow folders.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Emit(usize);

impl Emit {
    fn unmanaged_dir(self) -> Option<&'static str> {
        (self.0 > 0).then(|| WORKFLOW_DIRS[self.0 - 1])
    }

    fn concatenated_rules(self) -> bool {
        self.0 == 0
    }

    fn hint(self) -> &'static str {
        if self.0 == 0 {
            "Roo rules now live in .roo/rules/"
        } else {
            WORKFLOW_HINT
        }
    }
}

/// `legacyEmitFor`.
fn legacy_emit_for(platform_id: &str, path: &str) -> Option<Emit> {
    match platform_id {
        "roo" if path == ".roomodes" => Some(Emit(0)),
        "antigravity" => WORKFLOW_DIRS
            .iter()
            .position(|dir| path.starts_with(dir))
            .map(|i| Emit(i + 1)),
        _ => None,
    }
}

/// `LegacyEmitRepairResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LegacyEmitRepairResult {
    pub removed: Vec<String>,
    pub rewritten: Vec<String>,
    pub warnings: Vec<String>,
}

/// `listMarkdownFiles`: the `.md` files in `dir`, or none when the folder cannot be read or one
/// `.md` entry cannot be stat'ed (the original's `try` wraps the whole filter).
fn list_markdown_files(dir: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    // `readdirSync`, in the current listing order.
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    emit_rs::listing::arrange(&mut names, |n| n.as_bytes());
    let mut out = Vec::new();
    for name in names {
        if !name.ends_with(".md") {
            continue;
        }
        match fs::metadata(join(&[dir, &name])) {
            Ok(m) if m.is_file() => out.push(name),
            Ok(_) => {}
            Err(_) => return Vec::new(),
        }
    }
    out
}

const NL: u16 = b'\n' as u16;

fn is_line_terminator(u: u16) -> bool {
    matches!(u, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// JavaScript's `WhiteSpace` and `LineTerminator`, which `trim` and `trimEnd` remove.
fn is_js_space(u: u16) -> bool {
    matches!(
        u,
        0x09..=0x0D | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F
            | 0x3000 | 0xFEFF
    )
}

fn trim_end(s: &[u16]) -> &[u16] {
    let end = s
        .iter()
        .rposition(|&u| !is_js_space(u))
        .map_or(0, |i| i + 1);
    &s[..end]
}

fn trim(s: &[u16]) -> &[u16] {
    let s = trim_end(s);
    let start = s.iter().position(|&u| !is_js_space(u)).unwrap_or(s.len());
    &s[start..]
}

/// `topHeadingStarts`: line starts of `#` and `##` headings (`/^#{1,2}(?:[ \t]|$)/gm`), in
/// UTF-16 units.
fn top_heading_starts(content: &[u16]) -> Vec<usize> {
    let mut starts = Vec::new();
    for at in 0..content.len() {
        if at > 0 && !is_line_terminator(content[at - 1]) {
            continue;
        }
        let hashes = content[at..]
            .iter()
            .take_while(|&&u| u == b'#' as u16)
            .count();
        if !(1..=2).contains(&hashes) {
            continue;
        }
        match content.get(at + hashes) {
            None => starts.push(at),
            Some(&u) if u == b' ' as u16 || u == b'\t' as u16 || is_line_terminator(u) => {
                starts.push(at)
            }
            Some(_) => {}
        }
    }
    starts
}

/// `sectionIndex`: where `block` sits as a whole section, or `None`.
fn section_index(content: &[u16], block: &[u16]) -> Option<usize> {
    let span = top_heading_starts(block).len().max(1);
    let starts = top_heading_starts(content);
    let block = trim_end(block);
    for (i, &at) in starts.iter().enumerate() {
        let end = starts.get(i + span).copied().unwrap_or(content.len());
        if trim_end(&content[at..end]) == block {
            return Some(at);
        }
    }
    None
}

/// The content with CRLF read as LF, for finding sections, and where each of its units sits in
/// `content`, so a range found in one can be cut from the other.
fn lf_view(content: &[u16]) -> (Vec<u16>, Vec<usize>) {
    let mut text = Vec::with_capacity(content.len());
    let mut origin = Vec::with_capacity(content.len());
    for (i, &u) in content.iter().enumerate() {
        if u == 0x0D && content.get(i + 1) == Some(&NL) {
            continue;
        }
        text.push(u);
        origin.push(i);
    }
    (text, origin)
}

/// `stripConcatenatedRuleBlocks`: (kept, stripped, skipped). Everything outside the removed
/// sections stays as it was, line endings and blank lines included.
fn strip_concatenated_rule_blocks(
    ctx: &Ctx,
    content: &str,
    resource_ids: &[String],
) -> Result<(String, Vec<String>, Vec<String>)> {
    let mut remaining: Vec<u16> = content.encode_utf16().collect();
    let resources = get_resources_by_ids(ctx, resource_ids)?;
    let mut stripped = Vec::new();
    let mut skipped = Vec::new();
    for resource in &resources {
        let block: Vec<u16> = format!("## {}\n\n{}", resource.name, resource.content)
            .encode_utf16()
            .collect();
        let (text, origin) = lf_view(&remaining);
        let Some(at) = section_index(&text, &block) else {
            skipped.push(resource.name.clone());
            continue;
        };
        let last = at + trim_end(&block).len() - 1;
        let cut_from = origin[at];
        let cut_to = origin.get(last).copied().unwrap_or(0) + 1;
        remaining.drain(cut_from..cut_to);
        stripped.push(resource.name.clone());
    }
    if resources.len() < resource_ids.len() {
        skipped.push("(unknown rule)".to_owned());
    }
    Ok((String::from_utf16_lossy(&remaining), stripped, skipped))
}

/// `kept.trim() !== ""`.
fn has_content(text: &str) -> bool {
    let units: Vec<u16> = text.encode_utf16().collect();
    !trim(&units).is_empty()
}

/// What the repair does to one tracked path, in the original's order.
enum Step {
    /// The file is gone: drop its rows.
    Forget(String),
    /// Back up and rewrite an edited `.roomodes` without HarnessTap's sections, then drop its rows.
    Rewrite(String, String),
}

/// The decided half of `repairLegacyHarnessEmits`: what it will rewrite, remove and forget, and
/// the warnings it prints before its removals. Nothing has been written yet.
pub struct LegacyEmitRepairPlan {
    rows_by_path: Vec<(String, Emit, Vec<String>)>,
    steps: Vec<Step>,
    removable: Vec<String>,
    result: LegacyEmitRepairResult,
}

impl LegacyEmitRepairPlan {
    /// Whether the repair would rewrite, remove or forget nothing.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty() && self.removable.is_empty()
    }

    /// Nothing to change and nothing to warn about.
    pub(crate) fn is_quiet(&self) -> bool {
        self.is_empty() && self.result.warnings.is_empty()
    }
}

/// Plans `repairLegacyHarnessEmits`: reads rows and files, writes nothing. `guard` sees every
/// path the repair would rewrite (`true`) or hand to the safe removal (`false`); its error ends
/// the plan. An error here is the one the original throws, after the caller's earlier steps.
pub fn plan_legacy_emit_repair(
    ctx: &Ctx,
    root_path: &str,
    desired_paths: &[&str],
    guard: &mut dyn FnMut(&str, bool) -> Result<()>,
) -> Result<LegacyEmitRepairPlan> {
    let mut result = LegacyEmitRepairResult::default();
    let desired: HashSet<&str> = desired_paths.iter().copied().collect();
    let mut rows_by_path: Vec<(String, Emit, Vec<String>)> = Vec::new();
    for row in list_materializations_for_root(ctx, root_path) {
        if desired.contains(row.path.as_str()) {
            continue;
        }
        let Some(emit) = legacy_emit_for(&row.platform_id, &row.path) else {
            continue;
        };
        match rows_by_path.iter_mut().find(|(p, _, _)| *p == row.path) {
            Some((_, _, ids)) => {
                if !ids.contains(&row.resource_id) {
                    ids.push(row.resource_id);
                }
            }
            None => rows_by_path.push((row.path, emit, vec![row.resource_id])),
        }
    }

    let mut steps = Vec::new();
    let mut removable: Vec<String> = Vec::new();
    for (path, emit, resource_ids) in &rows_by_path {
        let full_path = join(&[root_path, path]);
        if fs::metadata(&full_path).is_err() {
            steps.push(Step::Forget(path.clone()));
            continue;
        }
        if emit.concatenated_rules()
            && !is_preexisting_path(ctx, root_path, path)
            && classify_managed_path_ownership(ctx, root_path, path) == Ownership::Modified
        {
            let bytes = fs::read(&full_path).map_err(|e| node_error(&e, "open", &full_path))?;
            let (kept, stripped, skipped) =
                strip_concatenated_rule_blocks(ctx, &utf8_lossy(&bytes), resource_ids)?;
            let one = skipped.len() == 1;
            if !skipped.is_empty() {
                result.warnings.push(format!(
                    "kept rule section{} {} in {path}: changed since HarnessTap wrote {} ({})",
                    if one { "" } else { "s" },
                    skipped.join(", "),
                    if one { "it" } else { "them" },
                    emit.hint()
                ));
            }
            let kept_something = has_content(&kept);
            if !stripped.is_empty() && kept_something {
                guard(path, true)?;
                steps.push(Step::Rewrite(path.clone(), kept));
                result.rewritten.push(path.clone());
                result.warnings.push(format!(
                    "removed HarnessTap rules from {path} and kept your content ({})",
                    emit.hint()
                ));
            }
            if !stripped.is_empty() && !kept_something {
                result.warnings.push(format!(
                    "kept {path}: only whitespace changed since HarnessTap wrote it ({})",
                    emit.hint()
                ));
            }
            continue;
        }
        guard(path, false)?;
        removable.push(path.clone());
    }
    Ok(LegacyEmitRepairPlan {
        rows_by_path,
        steps,
        removable,
        result,
    })
}

/// Carries out a planned `repairLegacyHarnessEmits`: forgets, rewrites (backed up), the safe
/// removal, then the warnings about workflow files HarnessTap did not write.
/// As `repairLegacyHarnessEmitsWithWarnings` runs it: a fresh apply id, no snapshot.
pub fn execute_legacy_emit_repair(
    ctx: &Ctx,
    root_path: &str,
    plan: LegacyEmitRepairPlan,
) -> Result<LegacyEmitRepairResult> {
    let LegacyEmitRepairPlan {
        rows_by_path,
        steps,
        removable,
        mut result,
    } = plan;
    let apply_id = ctx.ids.ulid();
    for step in steps {
        match step {
            Step::Forget(path) => {
                delete_materializations_for_root_paths(ctx, root_path, &[path])?;
            }
            Step::Rewrite(path, content) => {
                backup_and_rewrite_file(
                    ctx,
                    root_path,
                    &path,
                    Some(content.as_bytes()),
                    &apply_id,
                    None,
                    None,
                )?;
                delete_materializations_for_root_paths(ctx, root_path, &[path])?;
            }
        }
    }

    if !removable.is_empty() {
        let removal = execute_safe_file_removals(
            ctx,
            root_path,
            &removable,
            &SafeFileRemovalOptions {
                apply_id: Some(apply_id),
                ..SafeFileRemovalOptions::default()
            },
        )?;
        result.removed.extend(removal.removed);
        for skip in removal.skipped {
            if skip.reason == SkipReason::Missing {
                continue;
            }
            let hint = rows_by_path
                .iter()
                .find(|(p, _, _)| *p == skip.path)
                .map(|(_, emit, _)| format!(" ({})", emit.hint()))
                .unwrap_or_default();
            result.warnings.push(format!("{}{hint}", skip.message));
        }
    }

    // Only folders HarnessTap wrote to before, so a user's own workflows do not warn on every
    // apply.
    let tracked: HashSet<&str> = rows_by_path.iter().map(|(p, _, _)| p.as_str()).collect();
    let mut touched: Vec<Emit> = Vec::new();
    for (_, emit, _) in &rows_by_path {
        if !touched.contains(emit) {
            touched.push(*emit);
        }
    }
    for emit in touched {
        let Some(dir) = emit.unmanaged_dir() else {
            continue;
        };
        let unmanaged = list_markdown_files(&join(&[root_path, dir]))
            .into_iter()
            .filter(|name| !tracked.contains(format!("{dir}{name}").as_str()))
            .count();
        if unmanaged == 0 {
            continue;
        }
        result.warnings.push(format!(
            "kept {unmanaged} file{} in {dir} HarnessTap did not write ({})",
            if unmanaged == 1 { "" } else { "s" },
            emit.hint()
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn a_plan_is_empty_without_steps_or_removals() {
        let plan = |steps: Vec<Step>, removable: Vec<String>| LegacyEmitRepairPlan {
            rows_by_path: Vec::new(),
            steps,
            removable,
            result: LegacyEmitRepairResult::default(),
        };
        assert!(plan(Vec::new(), Vec::new()).is_empty());
        assert!(!plan(vec![Step::Forget(".roomodes".into())], Vec::new()).is_empty());
        assert!(!plan(Vec::new(), vec![".roomodes".into()]).is_empty());
    }

    #[test]
    fn legacy_emits_are_the_roo_modes_file_and_the_workflow_folders() {
        assert!(legacy_emit_for("roo", ".roomodes") == Some(Emit(0)));
        assert!(legacy_emit_for("roo", ".roo/rules/a.md").is_none());
        assert!(legacy_emit_for("roo", ".agents/workflows/a.md").is_none());
        assert!(legacy_emit_for("antigravity", ".gemini/config/workflows/a.md") == Some(Emit(3)));
        assert!(legacy_emit_for("antigravity", ".roomodes").is_none());
        assert!(legacy_emit_for("cursor", ".agents/workflows/a.md").is_none());
    }

    #[test]
    fn markdown_listing_keeps_files_and_gives_up_on_a_broken_entry() {
        let dir = std::env::temp_dir().join(format!("ht-legacy-md-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("b.md")).unwrap();
        fs::write(dir.join("c.md"), "c").unwrap();
        fs::write(dir.join("a.txt"), "a").unwrap();
        let d = dir.to_string_lossy().into_owned();
        assert_eq!(list_markdown_files(&d), ["c.md"]);
        std::os::unix::fs::symlink(dir.join("gone"), dir.join("d.md")).unwrap();
        assert!(list_markdown_files(&d).is_empty());
        assert!(list_markdown_files(&format!("{d}/missing")).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_lf_view_drops_only_the_cr_of_a_crlf() {
        let (text, origin) = lf_view(&u("a\r\nb\r\r\nc\rd"));
        assert_eq!(String::from_utf16(&text).unwrap(), "a\nb\r\nc\rd");
        assert_eq!(origin, [0, 2, 3, 4, 6, 7, 8, 9]);
        assert!(lf_view(&[]).0.is_empty());
    }

    #[test]
    fn content_means_something_besides_js_whitespace() {
        assert!(has_content("a"));
        assert!(!has_content(" \n\r\t\u{a0}\u{feff}"));
        assert!(!has_content(""));
    }

    #[test]
    fn heading_starts_follow_the_regex() {
        assert_eq!(
            top_heading_starts(&u("# a\n## b\n### c\n#\n##x\n#\tt")),
            [0, 4, 15, 21]
        );
        assert_eq!(top_heading_starts(&u("x\r# a\u{2028}##")), [2, 6]);
        assert_eq!(top_heading_starts(&u("")), Vec::<usize>::new());
    }

    #[test]
    fn sections_match_up_to_trailing_space() {
        let content = u("## A\n\nbody\n\n## B\n\nother\n");
        assert_eq!(section_index(&content, &u("## A\n\nbody")), Some(0));
        assert_eq!(section_index(&content, &u("## B\n\nother  \n\n")), Some(12));
        assert_eq!(section_index(&content, &u("## A\n\nbod")), None);
        // A block with two headings spans two sections.
        assert_eq!(
            section_index(&content, &u("## A\n\nbody\n\n## B\n\nother")),
            Some(0)
        );
    }
}

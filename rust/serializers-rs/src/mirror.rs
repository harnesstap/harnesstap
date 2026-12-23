//! The writes of `mirror` (`writeAliasFiles` in `services/project-sync.ts`): each alias file is a
//! link to the reference harness's file with the same content, or its own copy.
//!
//! [`plan_alias_writes`] checks everything that can refuse or hold and writes nothing;
//! [`write_alias_files`] then writes. Every path is checked before the first write, and a link
//! that would end up pointing at itself is left alone (ADR-027).

use crate::HELD_PREFIX;
use crate::js::{JsResult, dirname, join, relative, resolve};
use crate::legacy_emit_repair::plan_legacy_emit_repair;
use crate::materialize::{
    assert_materialized_path_is_safe, folder_from_relative, kept_outside_link, link_write_escapes,
    only_json_parse_reads_settings, path_of, semantically_matches_existing, write_serialized_file,
};
use crate::support::node_fs_error;
use apm_rs::path_containment::has_parent_traversal_segment;
use fs_layer_rs::safe_removal::leaf_link_leaves_root;
use models_rs::Ctx;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

/// What [`plan_alias_writes`] found.
pub enum AliasPlan {
    /// A path that leaves the root: the message to refuse with. Nothing is written.
    Refused(String),
    Ready(AliasWrites),
}

/// One alias file, and the reference file it links to when it is not a copy.
struct AliasWrite {
    file: Value,
    link_to: Option<String>,
}

/// The checked writes of one `mirror`.
pub struct AliasWrites {
    root: String,
    writes: Vec<AliasWrite>,
}

impl AliasWrites {
    /// Whether the file at `path` is written with its own copy of the content: neither a link nor
    /// a file that already has it.
    pub fn copies(&self, path: &str) -> bool {
        let full_path = resolve(&[&self.root, path]);
        self.writes.iter().any(|w| {
            w.link_to.is_none()
                && path_of(&w.file) == path
                && !semantically_matches_existing(&full_path, &w.file).unwrap_or(false)
        })
    }
}

/// Whether `path`, once links are followed, is there and not inside `real_root`.
fn resolves_outside(real_root: &Path, path: &Path) -> bool {
    fs::canonicalize(path).is_ok_and(|real| !real.starts_with(real_root))
}

/// The first entry under `dir` that resolves outside `real_root`. Each folder is read once.
pub(crate) fn entry_outside(
    real_root: &Path,
    dir: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Option<PathBuf> {
    if resolves_outside(real_root, dir) {
        return Some(dir.to_owned());
    }
    if !seen.insert(fs::canonicalize(dir).ok()?) {
        return None;
    }
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if resolves_outside(real_root, &path) {
            return Some(path);
        }
        path.is_dir()
            .then(|| entry_outside(real_root, &path, seen))
            .flatten()
    })
}

/// The path `gemini-extension.json` reads its context file from, when it is not inside
/// `real_root` or the manifest cannot be read here.
fn gemini_context_outside(real_root: &Path) -> Option<PathBuf> {
    let manifest = real_root.join("gemini-extension.json");
    let text = String::from_utf8_lossy(&fs::read(&manifest).ok()?).into_owned();
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => {
            let context = join(&[
                &real_root.to_string_lossy(),
                value.get("contextFileName")?.as_str()?,
            ]);
            resolves_outside(real_root, Path::new(&context)).then(|| PathBuf::from(context))
        }
        Err(_) => js_json_rs::only_json_parse_reads(&text).then_some(manifest),
    }
}

/// The first path harness files are read from or written to in the project at `root` that
/// resolves outside it: an entry at its top, or anything in a dot folder or a plugin's folders.
pub fn harness_path_outside(root: &str) -> Option<String> {
    const FOLDERS: [&str; 5] = ["skills", "agents", "commands", "rules", "hooks"];
    let real_root = fs::canonicalize(root).ok()?;
    let mut seen = HashSet::new();
    let found = fs::read_dir(&real_root).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = entry.path();
        if name == ".git" {
            return None;
        }
        if resolves_outside(&real_root, &path) {
            return Some(path);
        }
        if path.is_dir() {
            return (name.starts_with('.') || FOLDERS.contains(&&*name))
                .then(|| entry_outside(&real_root, &path, &mut seen))
                .flatten();
        }
        None
    });
    let found = found.or_else(|| gemini_context_outside(&real_root))?;
    let shown = found.strip_prefix(&real_root).unwrap_or(&found);
    Some(shown.to_string_lossy().into_owned())
}

/// Whether a scanned resource was read, in whole or in part, from outside the project at `root`.
pub fn read_from_outside(root: &str, resource: &Value) -> bool {
    let text = |key: &str| resource.get(key).and_then(Value::as_str).unwrap_or("");
    let Ok(real_root) = fs::canonicalize(root) else {
        return true;
    };
    let source = PathBuf::from(resolve(&[root, text("source")]));
    if text("source").is_empty() || !source.exists() {
        // Not a path of its own: any link out may be where it came from.
        return harness_path_outside(root).is_some();
    }
    if resolves_outside(&real_root, &source) {
        return true;
    }
    let from_skill = resource["metadata"]["skill_command"] == true;
    match text("type") {
        "instruction" | "agent" | "rule" | "mcp_server" => false,
        "command" if !from_skill => false,
        // Read from the whole skill folder; a command's source can be its `scripts` folder's file.
        "skill" | "command" => source.parent().is_none_or(|folder| {
            let skill = match folder.ends_with("scripts") {
                true => folder.parent().unwrap_or(folder),
                false => folder,
            };
            entry_outside(&real_root, skill, &mut HashSet::new()).is_some()
        }),
        // Other types can be read from several files.
        _ => harness_path_outside(root).is_some(),
    }
}

fn held(message: String) -> String {
    format!("{HELD_PREFIX}{message}")
}

fn without_error_prefix(message: String) -> String {
    match message.strip_prefix("Error: ") {
        Some(rest) => rest.to_owned(),
        None => message,
    }
}

/// The file identity behind `path` itself (a link is not followed).
fn identity(path: &str) -> Option<(u64, u64)> {
    fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Whether following `target` passes through the entry at `full_path`: replacing that entry with
/// a link to `target` would lose the only copy and leave a link to itself.
fn target_goes_through(full_path: &str, target: &str) -> bool {
    let Some(entry) = identity(full_path) else {
        return false;
    };
    let mut path = target.to_owned();
    for _ in 0..40 {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        if (meta.dev(), meta.ino()) == entry {
            return true;
        }
        if !meta.file_type().is_symlink() {
            return false;
        }
        let (Ok(link), Ok(folder)) = (fs::read_link(&path), fs::canonicalize(dirname(&path)))
        else {
            return false;
        };
        path = folder.join(link).to_string_lossy().into_owned();
    }
    true
}

/// `relative(dirname(fullPath), target)`, from the real folder when a link leads to it: the text
/// of a link is read from the folder the link is really in.
fn link_text(root: &str, full_path: &str, main_path: &str) -> JsResult<String> {
    let target = resolve(&[root, main_path]);
    let parent = dirname(full_path);
    let real = |p: &str| {
        fs::canonicalize(p)
            .map(|r| r.to_string_lossy().into_owned())
            .map_err(|e| node_fs_error(&e, "realpath", p))
    };
    let (real_root, real_parent) = (real(root)?, real(&parent)?);
    let below_root = parent.strip_prefix(root).unwrap_or_default();
    if real_parent == format!("{real_root}{below_root}") {
        return Ok(relative(&parent, &target));
    }
    Ok(relative(&real_parent, &resolve(&[&real_root, main_path])))
}

/// Checks the alias files of one `mirror` into `root_path` and writes nothing. `main` holds the
/// reference harness's files, `aliases` the other harnesses' files in order. An error starts with
/// [`HELD_PREFIX`]: the caller hands back.
pub fn plan_alias_writes(
    ctx: &Ctx,
    root_path: &str,
    main: &[Value],
    aliases: &[Value],
    links_preferred: bool,
) -> JsResult<AliasPlan> {
    let root = resolve(&[root_path]);
    // The last file with a content wins, as in the original's map.
    let main_by_content: HashMap<&str, &str> =
        main.iter().map(|f| (content_of(f), path_of(f))).collect();
    let mut writes = Vec::with_capacity(aliases.len());
    // Refusals first, so that a hold never hides one.
    for file in aliases {
        let path = path_of(file);
        if let Err(e) = assert_materialized_path_is_safe(&root, path) {
            return Ok(AliasPlan::Refused(without_error_prefix(e)));
        }
        let link_to = main_by_content
            .get(content_of(file))
            .filter(|main_path| links_preferred && **main_path != path)
            .map(|p| (*p).to_owned());
        // Only the text matters here: a link is made to it, nothing is written through it.
        if let Some(main_path) = &link_to
            && (main_path.is_empty()
                || main_path.starts_with('/')
                || has_parent_traversal_segment(main_path))
        {
            return Ok(AliasPlan::Refused(format!(
                "Refusing to materialize path outside root: {main_path}"
            )));
        }
        writes.push(AliasWrite {
            file: file.clone(),
            link_to,
        });
    }
    let mut seen: HashMap<&str, &AliasWrite> = HashMap::new();
    for write in &writes {
        let path = path_of(&write.file);
        let full_path = resolve(&[&root, path]);
        let earlier = seen.insert(path, write);
        if let Some(earlier) = earlier
            && ["content", "encoding", "mode"]
                .iter()
                .any(|key| earlier.file.get(key) != write.file.get(key))
        {
            return Err(held(format!(
                "mirror would write {path} twice, differently"
            )));
        }
        if let Some(main_path) = &write.link_to {
            let target = resolve(&[&root, main_path]);
            if target_goes_through(&full_path, &target) {
                continue;
            }
            // The original only takes out what `existsSync` sees, then fails to make the link.
            let blocked = fs::symlink_metadata(&full_path)
                .is_ok_and(|entry| entry.is_dir() || !Path::new(&full_path).exists());
            if blocked {
                return Err(held(format!(
                    "mirror would replace {path}, a folder or a link to nothing, with a link"
                )));
            }
            if earlier.is_some() && !Path::new(&target).exists() {
                return Err(held(format!(
                    "mirror would link {path} twice to {main_path}, which is not there"
                )));
            }
            continue;
        }
        if folder_from_relative(path).is_some() {
            return Err(held(format!(
                "mirror would write {path}, in a Cursor local plugin it may prune"
            )));
        }
        if only_json_parse_reads_settings(&root, path) {
            return Err(held(format!(
                "mirror would record the keys of {path}, which only JSON.parse reads"
            )));
        }
        semantically_matches_existing(&full_path, &write.file)?;
        // The original repairs older emits before each copy, with that one file as what is wanted.
        let quiet = plan_legacy_emit_repair(ctx, &root, &[path], &mut |_, _| Ok(()))
            .is_ok_and(|plan| plan.is_quiet());
        if !quiet {
            return Err(held(format!(
                "mirror would repair older files before it writes {path}"
            )));
        }
    }
    Ok(AliasPlan::Ready(AliasWrites { root, writes }))
}

fn content_of(file: &Value) -> &str {
    file.get("content").and_then(Value::as_str).unwrap_or("")
}

/// Writes what [`plan_alias_writes`] checked and returns how many files it went through, as the
/// original counts them; the warnings go to `stderr`. An error is the message to fail with: some
/// files may be written by then, so the caller never hands back after it.
pub fn write_alias_files(
    ctx: &Ctx,
    plan: &AliasWrites,
    stderr: &mut Vec<String>,
) -> Result<usize, String> {
    for write in &plan.writes {
        write_one(ctx, &plan.root, write, stderr).map_err(|e| {
            without_error_prefix(e.strip_prefix(HELD_PREFIX).unwrap_or(&e).to_owned())
        })?;
    }
    Ok(plan.writes.len())
}

fn write_one(ctx: &Ctx, root: &str, write: &AliasWrite, stderr: &mut Vec<String>) -> JsResult<()> {
    let path = path_of(&write.file);
    // Checked again before each write: the ones before it may have made a link.
    let full_path = assert_materialized_path_is_safe(root, path)?;
    let Some(main_path) = &write.link_to else {
        if leaf_link_leaves_root(root, &full_path) || link_write_escapes(root, &full_path) {
            stderr.push(kept_outside_link(path));
            return Ok(());
        }
        if semantically_matches_existing(&full_path, &write.file)? {
            return Ok(());
        }
        return write_serialized_file(ctx, root, &full_path, &write.file);
    };
    if target_goes_through(&full_path, &resolve(&[root, main_path])) {
        return Ok(());
    }
    let parent = dirname(&full_path);
    fs::create_dir_all(&parent).map_err(|e| node_fs_error(&e, "mkdir", &parent))?;
    let text = link_text(root, &full_path, main_path)?;
    if fs::symlink_metadata(&full_path).is_ok() {
        fs::remove_file(&full_path).map_err(|e| node_fs_error(&e, "unlink", &full_path))?;
    }
    symlink(&text, &full_path)
        .map_err(|e| format!("{} -> '{full_path}'", node_fs_error(&e, "symlink", &text)))
}

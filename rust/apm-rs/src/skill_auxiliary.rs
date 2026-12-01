//! `skill-auxiliary.ts`: the companion files beside a `SKILL.md`, the `scripts` /
//! `references` metadata built from them, and the files a harness writer emits for them.
//!
//! The original keeps companion bytes in a cache keyed by each file's stat identity, and reads
//! a skill's tree once per status computation (`computationSlot`). Both return what a fresh
//! read returns; the port always reads fresh, as the other ports take the uncached path.

use std::fs;
use std::path::Path;

/// `SkillCompanionEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCompanionEntry {
    pub relative_path: String,
    pub mode: u32,
}

/// `SkillMetadata`: each list is left out when empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillMetadata {
    pub scripts: Option<Vec<String>>,
    pub references: Option<Vec<String>>,
    pub companions: Option<Vec<String>>,
}

const SKILL_ENTRY_FILE: &str = "SKILL.md";

fn is_ignored_dir_name(name: &str) -> bool {
    name.starts_with('.') || name == ".git" || name == "node_modules"
}

/// `readdirSync(dir)`: names in byte order (libuv sorts with `strcmp`).
pub(crate) fn read_dir_sorted(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    Ok(names)
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o777
}

#[cfg(not(unix))]
fn file_mode(meta: &fs::Metadata) -> u32 {
    if meta.permissions().readonly() {
        0o444
    } else {
        0o666
    }
}

fn walk(prefix: &str, current: &Path, out: &mut Vec<SkillCompanionEntry>) {
    let Ok(names) = read_dir_sorted(current) else {
        return;
    };
    for name in names {
        if name.starts_with('.') {
            continue;
        }
        let full = current.join(&name);
        let Ok(meta) = fs::metadata(&full) else {
            continue;
        };
        let relative_path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            if is_ignored_dir_name(&name) {
                continue;
            }
            walk(&relative_path, &full, out);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if relative_path.is_empty() || relative_path == SKILL_ENTRY_FILE {
            continue;
        }
        if relative_path.split('/').any(|s| s.starts_with('.')) {
            continue;
        }
        out.push(SkillCompanionEntry {
            relative_path,
            mode: file_mode(&meta),
        });
    }
}

/// `listSkillCompanionTree(skillDir)`.
pub fn list_skill_companion_tree(skill_dir: &Path) -> Vec<SkillCompanionEntry> {
    if !fs::metadata(skill_dir).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let mut entries = Vec::new();
    walk("", skill_dir, &mut entries);
    entries.sort_by(|a, b| collate_rs::locale_compare(&a.relative_path, &b.relative_path));
    entries
}

/// `Array.prototype.sort()` with no comparator: UTF-16 code unit order.
fn js_default_sort(names: &mut [String]) {
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
}

fn top_level_names_under(companions: &[SkillCompanionEntry], dir_name: &str) -> Vec<String> {
    let prefix = format!("{dir_name}/");
    let mut names: Vec<String> = companions
        .iter()
        .filter_map(|e| e.relative_path.strip_prefix(&prefix))
        .filter(|rest| !rest.is_empty() && !rest.contains('/'))
        .map(str::to_owned)
        .collect();
    js_default_sort(&mut names);
    names
}

/// `listSkillAuxiliaryFiles(skillDir)`: `(scripts, references, companions)`.
pub fn list_skill_auxiliary_files(skill_dir: &Path) -> (Vec<String>, Vec<String>, Vec<String>) {
    let companions = list_skill_companion_tree(skill_dir);
    let scripts = top_level_names_under(&companions, "scripts");
    let mut references: Vec<String> = Vec::new();
    for name in top_level_names_under(&companions, "reference")
        .into_iter()
        .chain(top_level_names_under(&companions, "references"))
    {
        if !references.contains(&name) {
            references.push(name);
        }
    }
    js_default_sort(&mut references);
    let companions = companions.into_iter().map(|e| e.relative_path).collect();
    (scripts, references, companions)
}

/// `skillMetadataFromDir(skillDir)`.
pub fn skill_metadata_from_dir(skill_dir: &Path) -> SkillMetadata {
    let (scripts, references, companions) = list_skill_auxiliary_files(skill_dir);
    let some = |v: Vec<String>| (!v.is_empty()).then_some(v);
    SkillMetadata {
        scripts: some(scripts),
        references: some(references),
        companions: some(companions),
    }
}

/// `Array.prototype.sort()` for `listRelativeFiles`.
fn default_sorted(mut names: Vec<String>) -> Vec<String> {
    js_default_sort(&mut names);
    names
}

/// `listRelativeFiles(dirPath)`: the regular files (links followed) directly in a folder,
/// hidden names left out, in UTF-16 order. Empty when the folder is missing or not a folder.
pub fn list_relative_files(dir_path: &Path) -> Vec<String> {
    if !fs::metadata(dir_path).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let Ok(names) = read_dir_sorted(dir_path) else {
        return Vec::new();
    };
    default_sorted(
        names
            .into_iter()
            .filter(|name| !name.starts_with('.'))
            .filter(|name| fs::metadata(dir_path.join(name)).is_ok_and(|m| m.is_file()))
            .collect(),
    )
}

/// The `content` and `encoding` of a `SerializedFile`: UTF-8 text as it is, anything else as
/// base64 (`encoding: "base64"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerializedContent {
    pub content: String,
    /// `Some("base64")`, or `None` for UTF-8 text.
    pub encoding: Option<&'static str>,
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `serializedContentFromBytes(bytes)`: the bytes as text when they decode as UTF-8 and encode
/// back to the same bytes (exactly when they are valid UTF-8), else base64.
pub fn serialized_content_from_bytes(bytes: &[u8]) -> SerializedContent {
    match std::str::from_utf8(bytes) {
        Ok(text) => SerializedContent {
            content: text.to_owned(),
            encoding: None,
        },
        Err(_) => SerializedContent {
            content: base64(bytes),
            encoding: Some("base64"),
        },
    }
}

/// One file `emitSkillAuxiliaryFiles` returns (a `SerializedFile` with its `mode`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuxiliaryFile {
    pub path: String,
    pub content: SerializedContent,
    pub mode: u32,
}

/// `emitSkillAuxiliaryFiles({ sourceSkillDir, targetPrefix })`: every companion of the source
/// skill (see [`list_skill_companion_tree`]) under `targetPrefix` (one trailing `/` dropped),
/// with its bytes and mode. A companion that cannot be read is left out. Reads only.
pub fn emit_skill_auxiliary_files(
    source_skill_dir: &Path,
    target_prefix: &str,
) -> Vec<AuxiliaryFile> {
    let prefix = target_prefix.strip_suffix('/').unwrap_or(target_prefix);
    list_skill_companion_tree(source_skill_dir)
        .into_iter()
        .filter_map(|entry| {
            let source = entry
                .relative_path
                .split('/')
                .fold(source_skill_dir.to_path_buf(), |path, part| path.join(part));
            fs::metadata(&source).ok()?;
            let bytes = fs::read(&source).ok()?;
            Some(AuxiliaryFile {
                path: format!("{prefix}/{}", entry.relative_path),
                content: serialized_content_from_bytes(&bytes),
                mode: entry.mode,
            })
        })
        .collect()
}

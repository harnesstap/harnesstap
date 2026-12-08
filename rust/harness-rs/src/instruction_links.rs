//! `pairInstructionFiles` from `src/services/instruction-file-links.ts`: when `CLAUDE.md` and
//! `AGENTS.md` would hold the same text, `AGENTS.md` stays the file and the other becomes a
//! link to it. Files are the JSON objects `flattenUniqueFiles` returns (`path`, `content`).
//!
//! `applyInstructionLinks` (which replaces the linked path on disk) is not ported.

use std::collections::HashMap;

use serde_json::Value;

/// The original throws: a file without a string `path` (`path.replace`) or, among the
/// instruction files, without a string `content`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held;

/// `PluginResourceMode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMode {
    Copy,
    Symlink,
    Clone,
}

/// `InstructionLink`: both paths with `/` separators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstructionLink {
    pub path: String,
    pub target: String,
}

/// `PairedInstructionFiles`.
#[derive(Clone, Debug, PartialEq)]
pub struct Paired {
    pub files: Vec<Value>,
    pub links: Vec<InstructionLink>,
}

fn posix_path(file: &Value) -> Result<String, Held> {
    match file.get("path") {
        Some(Value::String(path)) => Ok(path.replace('\\', "/")),
        _ => Err(Held),
    }
}

/// `path.posix.basename`.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or("")
}

fn is_instruction(path: &str) -> bool {
    matches!(basename(path), "AGENTS.md" | "CLAUDE.md")
}

/// `pairInstructionFiles(files, mode)`.
pub fn pair_instruction_files(files: &[Value], mode: LinkMode) -> Result<Paired, Held> {
    let unchanged = || Paired {
        files: files.to_vec(),
        links: Vec::new(),
    };
    if mode == LinkMode::Copy {
        return Ok(unchanged());
    }
    let mut instruction = Vec::new();
    let mut rest = Vec::new();
    for file in files {
        let path = posix_path(file)?;
        if is_instruction(&path) {
            instruction.push((file, path));
        } else {
            rest.push(file.clone());
        }
    }
    if instruction.len() < 2 {
        return Ok(unchanged());
    }
    let mut groups: Vec<Vec<(&Value, String)>> = Vec::new();
    let mut by_content: HashMap<String, usize> = HashMap::new();
    for (file, path) in instruction {
        let Some(Value::String(content)) = file.get("content") else {
            return Err(Held);
        };
        let key = content
            .replace("\r\n", "\n")
            .trim_end_matches('\n')
            .to_owned();
        let index = *by_content.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push((file, path));
    }
    let mut out = rest;
    let mut links = Vec::new();
    for group in groups {
        if group.len() == 1 {
            out.push(group[0].0.clone());
            continue;
        }
        let (canonical, target) = group
            .iter()
            .find(|(_, path)| basename(path) == "AGENTS.md")
            .unwrap_or(&group[0]);
        out.push((*canonical).clone());
        for (_, path) in &group {
            if path != target {
                links.push(InstructionLink {
                    path: path.clone(),
                    target: target.clone(),
                });
            }
        }
    }
    Ok(Paired { files: out, links })
}

//! `resourceKeyFromManagedPath` (`src/services/profile-commit-resource.ts`): the resource a file
//! in a harness folder stands for.

use crate::profile_owned_paths::normalize_managed_path;

#[derive(Clone, Copy)]
enum ManagedDirKind {
    Skills,
    Agents,
    Commands,
    Rules,
}

/// `MANAGED_DIR_PREFIXES`: the registry's folder paths, longest first.
fn managed_dir_prefixes() -> &'static [(String, ManagedDirKind)] {
    static PREFIXES: std::sync::OnceLock<Vec<(String, ManagedDirKind)>> =
        std::sync::OnceLock::new();
    PREFIXES.get_or_init(|| {
        let mut seen = std::collections::HashSet::new();
        let mut entries = Vec::new();
        let mut add = |raw: Option<&str>, kind: ManagedDirKind| {
            // `toManagedDirPrefix`.
            let Some(raw) = raw.filter(|r| !r.is_empty()) else {
                return;
            };
            let prefix = raw.strip_prefix("~/").unwrap_or(raw);
            if prefix.ends_with('/') && seen.insert((kind as u8, prefix.to_lowercase())) {
                entries.push((prefix.to_owned(), kind));
            }
        };
        for platform in platforms_rs::get_all_platforms() {
            for paths in [&platform.project_paths, &platform.global_paths] {
                add(paths.skills, ManagedDirKind::Skills);
                add(paths.agents, ManagedDirKind::Agents);
                add(paths.commands, ManagedDirKind::Commands);
                add(paths.rules, ManagedDirKind::Rules);
                let alternates = paths.path_alternates.as_ref();
                for (list, kind) in [
                    (alternates.and_then(|a| a.skills), ManagedDirKind::Skills),
                    (
                        alternates.and_then(|a| a.commands),
                        ManagedDirKind::Commands,
                    ),
                    (alternates.and_then(|a| a.rules), ManagedDirKind::Rules),
                ] {
                    for raw in list.unwrap_or_default() {
                        add(Some(raw), kind);
                    }
                }
            }
        }
        // A stable sort, by UTF-16 length as `prefix.length`.
        entries.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.encode_utf16().count()));
        entries
    })
}

/// `remainderAfterManagedDir`: offsets found in the lowered text cut the original text, both in
/// UTF-16 units as the original's `slice` does.
fn remainder_after_managed_dir(normalized: &str, prefix: &str) -> Option<String> {
    let units: Vec<u16> = normalized.encode_utf16().collect();
    let lower: Vec<u16> = normalized.to_lowercase().encode_utf16().collect();
    let prefix_lower: Vec<u16> = prefix.to_lowercase().encode_utf16().collect();
    let start = if lower.starts_with(&prefix_lower) {
        prefix.encode_utf16().count()
    } else {
        let embedded: Vec<u16> = std::iter::once(u16::from(b'/'))
            .chain(prefix_lower.iter().copied())
            .collect();
        let index = lower.windows(embedded.len()).position(|w| w == embedded)?;
        index + embedded.len()
    };
    Some(String::from_utf16_lossy(
        units.get(start..).unwrap_or_default(),
    ))
}

/// `resourceKeyFromDirRemainder`: `^([^/]+)<suffix>$`, the suffix without case (ASCII only, as
/// a JS `i` regex without `u`).
fn resource_key_from_dir_remainder(
    kind: ManagedDirKind,
    remainder: &str,
) -> Option<(&'static str, String)> {
    let (resource_type, suffixes): (&str, &[&str]) = match kind {
        ManagedDirKind::Skills => ("skill", &["/SKILL.md"]),
        ManagedDirKind::Agents => ("agent", &[".md", ".toml"]),
        ManagedDirKind::Commands => ("command", &[".md"]),
        ManagedDirKind::Rules => ("rule", &[".md", ".mdc"]),
    };
    suffixes.iter().find_map(|suffix| {
        let cut = remainder.len().checked_sub(suffix.len())?;
        let (name, tail) = (remainder.get(..cut)?, remainder.get(cut..)?);
        (tail.eq_ignore_ascii_case(suffix) && !name.is_empty() && !name.contains('/'))
            .then(|| (resource_type, name.to_owned()))
    })
}

/// `resourceKeyFromManagedPath`: the material resource a managed path maps to one to one.
pub fn resource_key_from_managed_path(path: &str, root: &str) -> Option<(&'static str, String)> {
    let normalized = normalize_managed_path(path, Some(root));
    managed_dir_prefixes().iter().find_map(|(prefix, kind)| {
        let remainder =
            remainder_after_managed_dir(&normalized, prefix).filter(|r| !r.is_empty())?;
        resource_key_from_dir_remainder(*kind, &remainder)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values are the original's `resourceKeyFromManagedPath` on the same inputs.
    #[test]
    fn managed_paths_map_to_resource_keys() {
        let cases = [
            (".claude/skills/Review/skill.MD", Some(("skill", "Review"))),
            ("/x/sub/.CLAUDE/agents/a.toml", Some(("agent", "a"))),
            (".cursor/rules/k.mdc", Some(("rule", "k"))),
            (".claude/skills/a/b/SKILL.md", None),
            ("README.md", None),
            ("/r/.clinerules/x.md", Some(("rule", "x"))),
            ("~/.codex/prompts/p.md", Some(("command", "p"))),
            ("deep/commands/c.md", Some(("command", "c"))),
            (".kiro/steering/s.md", Some(("rule", "s"))),
            (".github/instructions/i.md", Some(("rule", "i"))),
            // Lowering İ adds a unit, so the cut lands before the folder.
            ("a/\u{130}\u{130}/.claude/agents/z.md", None),
            (".claude/agents/.md", None),
            (".claude/skills/x/SKILL.md/extra", None),
            (".opencode/agent/o.md", None),
            (".gemini/config/workflows/w.md", Some(("command", "w"))),
            ("\u{212A}/.claude/rules/r.md", Some(("rule", "r"))),
            (".claude/agents/\u{C9}.md", Some(("agent", "\u{C9}"))),
        ];
        for (path, expected) in cases {
            let mapped = resource_key_from_managed_path(path, "/r");
            assert_eq!(
                mapped.as_ref().map(|(k, n)| (*k, n.as_str())),
                expected,
                "{path}"
            );
        }
    }
}

//! The port of `src/services/shared-emit-paths.ts` that `generateFiles` uses: where each skill
//! tree lands (`pinSkillEmitsToExistingLivePaths`) and the shared instructions files several
//! harnesses write (`mergeSharedInstructionEmits`), plus `preferSharedSkillEmits`,
//! `skillPlacementsFromPaths` and `flattenUniqueFiles`.

use crate::applier::ApplyResult;
use crate::base::SerializerTarget;
use crate::js::{JsResult, join};
use crate::support::HELD_PREFIX;
use models_rs::Ctx;
use models_rs::preexisting_path::is_preexisting_path;
use models_rs::resource_materialization::{
    list_materializations_for_root, list_materializations_for_root_path,
};
use platforms_rs::get_platform;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// `SkillFileRef`: a path inside a `skills/<name>/` tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFileRef {
    pub skills_dir: String,
    pub name: String,
    pub rest: String,
}

fn posix(path: &str) -> String {
    path.replace('\\', "/")
}

/// The characters JavaScript's `.` does not match.
fn has_line_terminator(s: &str) -> bool {
    s.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// `normalizeSkillDir(raw)`.
pub fn normalize_skill_dir(raw: Option<&str>) -> Option<String> {
    let raw = raw.filter(|r| !r.is_empty())?;
    let normalized = posix(raw);
    let normalized = normalized.trim_end_matches('/');
    let normalized = normalized.strip_prefix("~/").unwrap_or(normalized);
    (!normalized.is_empty()).then(|| format!("{normalized}/"))
}

/// `parseSkillEmitPath(path)`: `SKILL_FILE_RE` (`^(.*)\/skills\/([^/]+)\/(.*)$`, the first group
/// greedy) on the POSIX path, none for host plugin trees (`(^|/)plugins/`).
pub fn parse_skill_emit_path(path: &str) -> Option<SkillFileRef> {
    let normalized = posix(path);
    if normalized.starts_with("plugins/") || normalized.contains("/plugins/") {
        return None;
    }
    let marker = "/skills/";
    let mut end = normalized.len();
    while let Some(at) = normalized[..end].rfind(marker) {
        end = at;
        let prefix = &normalized[..at];
        let after = &normalized[at + marker.len()..];
        let Some(slash) = after.find('/') else {
            continue;
        };
        let (name, rest) = (&after[..slash], &after[slash + 1..]);
        if name.is_empty() || has_line_terminator(prefix) || has_line_terminator(rest) {
            continue;
        }
        return Some(SkillFileRef {
            skills_dir: format!("{prefix}/skills/"),
            name: name.to_owned(),
            rest: rest.to_owned(),
        });
    }
    None
}

/// `skillConsumeDirs(platformId, target)`: the skill folders this harness reads.
pub fn skill_consume_dirs(platform_id: &str, target: SerializerTarget) -> Vec<String> {
    let Some(platform) = get_platform(platform_id) else {
        return Vec::new();
    };
    let global = target == SerializerTarget::Global;
    let paths = if global {
        &platform.global_paths
    } else {
        &platform.project_paths
    };
    let mut dirs: Vec<String> = Vec::new();
    let mut add = |raw: Option<&str>| {
        if let Some(n) = normalize_skill_dir(raw)
            && !dirs.contains(&n)
        {
            dirs.push(n);
        }
    };
    add(paths.skills);
    for alternate in paths
        .path_alternates
        .and_then(|a| a.skills)
        .unwrap_or_default()
    {
        add(Some(alternate));
    }
    for related in platform.related_locations.unwrap_or_default() {
        if !related.surfaces.contains(&"skills") {
            continue;
        }
        // The original then adds `projectCompatFromRelated(path)` for a project: the same
        // normalized folder when it is `.claude/skills/` or `.agents/skills/`, already added.
        add(Some(related.path));
    }
    if global
        && let Some(project_skills) = platform.project_paths.skills
        && project_skills.starts_with(".agents/")
    {
        add(Some(project_skills));
    }
    dirs
}

/// `sharedSkillDirRank(dir)`.
pub fn shared_skill_dir_rank(dir: &str) -> u8 {
    match normalize_skill_dir(Some(dir)).as_deref().unwrap_or(dir) {
        ".agents/skills/" => 2,
        ".claude/skills/" => 1,
        _ => 0,
    }
}

fn file_path(file: &Value) -> &str {
    file.get("path").and_then(Value::as_str).unwrap_or_default()
}

fn drop_skill_tree(files: &mut Vec<Value>, name: &str) {
    files.retain(|f| parse_skill_emit_path(file_path(f)).is_none_or(|p| p.name != name));
}

fn skill_relative_path(dir: &str, name: &str) -> String {
    let path = format!("{dir}{name}/SKILL.md");
    path.strip_prefix("./").map(str::to_owned).unwrap_or(path)
}

fn existing_unmanaged_skill_consume_dir<'d>(
    ctx: &Ctx,
    root_path: &str,
    name: &str,
    consume_dirs: &'d [String],
) -> Option<&'d str> {
    let mut best = None;
    let mut best_rank = -1i16;
    for dir in consume_dirs {
        let relative = skill_relative_path(dir, name);
        if !Path::new(&join(&[root_path, &relative])).exists() {
            continue;
        }
        let unmanaged = is_preexisting_path(ctx, root_path, &relative)
            || list_materializations_for_root_path(ctx, root_path, &relative).is_empty();
        if !unmanaged {
            continue;
        }
        let rank = i16::from(shared_skill_dir_rank(dir));
        if rank > best_rank {
            best = Some(dir.as_str());
            best_rank = rank;
        }
    }
    best
}

fn add_skill_placement(placements: &mut HashMap<String, Vec<String>>, name: &str, dir: &str) {
    let dirs = placements.entry(name.to_owned()).or_default();
    if !dirs.iter().any(|d| d == dir) {
        dirs.push(dir.to_owned());
    }
}

/// `collectManagedSkillPlacements(rootPath)`: skill name to the folders its `SKILL.md` was
/// written to, from the materialization rows of this root.
pub fn collect_managed_skill_placements(
    ctx: &Ctx,
    root_path: &str,
) -> HashMap<String, Vec<String>> {
    let mut placements = HashMap::new();
    for row in list_materializations_for_root(ctx, root_path) {
        if let Some(parsed) = parse_skill_emit_path(&row.path)
            && parsed.rest == "SKILL.md"
        {
            add_skill_placement(&mut placements, &parsed.name, &parsed.skills_dir);
        }
    }
    placements
}

/// `skillPlacementsFromPaths(paths)`: skill name to the folders its `SKILL.md` was written to,
/// from a previous apply's lock or materialization paths.
pub fn skill_placements_from_paths<'p>(
    paths: impl IntoIterator<Item = &'p str>,
) -> HashMap<String, Vec<String>> {
    let mut placements = HashMap::new();
    for path in paths {
        if let Some(parsed) = parse_skill_emit_path(path)
            && parsed.rest == "SKILL.md"
        {
            add_skill_placement(&mut placements, &parsed.name, &parsed.skills_dir);
        }
    }
    placements
}

/// `collectSkillTreeByRest(results, name)`: the first file emitted for each path in the tree.
fn collect_skill_tree_by_rest(results: &[ApplyResult], name: &str) -> Vec<(String, Value)> {
    let mut by_rest: Vec<(String, Value)> = Vec::new();
    for file in results.iter().flat_map(|r| &r.files) {
        if let Some(parsed) = parse_skill_emit_path(file_path(file))
            && parsed.name == name
            && !by_rest.iter().any(|(rest, _)| *rest == parsed.rest)
        {
            by_rest.push((parsed.rest, file.clone()));
        }
    }
    by_rest
}

/// Adds the tree under `dest_dir` to the host's files, skipping paths it already has.
fn push_tree(host: &mut ApplyResult, by_rest: &[(String, Value)], dest_dir: &str, name: &str) {
    let mut seen: HashSet<String> = host.files.iter().map(|f| posix(file_path(f))).collect();
    for (rest, file) in by_rest {
        let path = format!("{dest_dir}{name}/{rest}");
        if !seen.insert(path.clone()) {
            continue;
        }
        let mut file = file.clone();
        if let Value::Object(map) = &mut file {
            map.insert("path".into(), Value::String(path));
        }
        host.files.push(file);
    }
}

type Consume = HashMap<String, HashSet<String>>;

fn consumes(consume: &Consume, platform_id: &str, dir: &str) -> bool {
    consume
        .get(platform_id)
        .is_some_and(|dirs| dirs.contains(dir))
}

fn place_skill_on_host(
    results: &mut [ApplyResult],
    host: usize,
    name: &str,
    dest_dir: &str,
    consume: &Consume,
) {
    let by_rest = collect_skill_tree_by_rest(results, name);
    if by_rest.is_empty() {
        return;
    }
    for result in results.iter_mut() {
        if consumes(consume, &result.platform_id, dest_dir) {
            drop_skill_tree(&mut result.files, name);
        }
    }
    push_tree(&mut results[host], &by_rest, dest_dir, name);
}

/// `placeSkillOnDirs`, with the first result as the fallback host.
fn place_skill_on_dirs(
    results: &mut [ApplyResult],
    name: &str,
    dest_dirs: &[String],
    consume: &Consume,
) {
    let mut unique: Vec<&str> = Vec::new();
    for dir in dest_dirs.iter().filter(|d| !d.is_empty()) {
        if !unique.contains(&dir.as_str()) {
            unique.push(dir);
        }
    }
    if unique.is_empty() {
        return;
    }
    let by_rest = collect_skill_tree_by_rest(results, name);
    if by_rest.is_empty() {
        return;
    }
    for result in results.iter_mut() {
        drop_skill_tree(&mut result.files, name);
    }
    for dest_dir in unique {
        let host = results
            .iter()
            .position(|r| consumes(consume, &r.platform_id, dest_dir))
            .unwrap_or(0);
        push_tree(&mut results[host], &by_rest, dest_dir, name);
    }
}

/// `pinSkillEmitsToExistingLivePaths(rootPath, results, platformIds, target, options)`: each
/// skill goes where a previous apply put it, or, the first time, to a skill folder already
/// holding an unmanaged copy of it.
pub fn pin_skill_emits_to_existing_live_paths(
    ctx: &Ctx,
    root_path: &str,
    mut results: Vec<ApplyResult>,
    platform_ids: &[String],
    target: SerializerTarget,
    previous_managed_placements: Option<&HashMap<String, Vec<String>>>,
) -> Vec<ApplyResult> {
    let mut consume_dirs: Vec<String> = Vec::new();
    for dir in platform_ids
        .iter()
        .flat_map(|id| skill_consume_dirs(id, target))
    {
        if !consume_dirs.contains(&dir) {
            consume_dirs.push(dir);
        }
    }
    if consume_dirs.is_empty() {
        return results;
    }
    let consume: Consume = platform_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                skill_consume_dirs(id, target).into_iter().collect(),
            )
        })
        .collect();
    let mut skill_names: Vec<String> = Vec::new();
    for file in results.iter().flat_map(|r| &r.files) {
        if let Some(parsed) = parse_skill_emit_path(file_path(file))
            && !skill_names.contains(&parsed.name)
        {
            skill_names.push(parsed.name);
        }
    }
    let collected;
    let previous = match previous_managed_placements {
        Some(p) => p,
        None => {
            collected = collect_managed_skill_placements(ctx, root_path);
            &collected
        }
    };
    for name in &skill_names {
        let previous_dirs: Vec<String> = previous
            .get(name)
            .into_iter()
            .flatten()
            .filter(|d| consume_dirs.contains(d))
            .cloned()
            .collect();
        if !previous_dirs.is_empty() {
            place_skill_on_dirs(&mut results, name, &previous_dirs, &consume);
            continue;
        }
        let Some(dir) = existing_unmanaged_skill_consume_dir(ctx, root_path, name, &consume_dirs)
        else {
            continue;
        };
        // A skill name comes from a file of some result, so there is a first result.
        let host = results
            .iter()
            .position(|r| consumes(&consume, &r.platform_id, dir))
            .unwrap_or(0);
        place_skill_on_host(&mut results, host, name, dir, &consume);
    }
    results
}

/// `preferredSharedDir(platformIds, target)`: the best-ranked skill folder that two or more of
/// these harnesses read, in first-seen order on a tie.
fn preferred_shared_dir(platform_ids: &[String], target: SerializerTarget) -> Option<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for id in platform_ids {
        let mut seen: Vec<String> = Vec::new();
        for dir in skill_consume_dirs(id, target) {
            if seen.contains(&dir) {
                continue;
            }
            match counts.iter_mut().find(|(d, _)| *d == dir) {
                Some((_, count)) => *count += 1,
                None => counts.push((dir.clone(), 1)),
            }
            seen.push(dir);
        }
    }
    let mut best = None;
    let mut best_rank = 0;
    for (dir, count) in counts {
        if count < 2 {
            continue;
        }
        let rank = shared_skill_dir_rank(&dir);
        if rank > best_rank {
            best = Some(dir);
            best_rank = rank;
        }
    }
    best
}

/// `preferSharedSkillEmits(results, platformIds, target, { skipSkillNames })`: when two or more
/// harnesses read a shared skill folder, each skill is written once there and the native
/// copies of those harnesses are dropped.
pub fn prefer_shared_skill_emits(
    mut results: Vec<ApplyResult>,
    platform_ids: &[String],
    target: SerializerTarget,
    skip_skill_names: Option<&HashSet<String>>,
) -> Vec<ApplyResult> {
    let Some(preferred) = preferred_shared_dir(platform_ids, target) else {
        return results;
    };
    let consume: Consume = platform_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                skill_consume_dirs(id, target).into_iter().collect(),
            )
        })
        .collect();
    let mut skill_names: Vec<String> = Vec::new();
    for file in results.iter().flat_map(|r| &r.files) {
        if let Some(parsed) = parse_skill_emit_path(file_path(file))
            && !skill_names.contains(&parsed.name)
        {
            skill_names.push(parsed.name);
        }
    }
    if results.is_empty() {
        return results;
    }
    let host = results
        .iter()
        .position(|r| consumes(&consume, &r.platform_id, &preferred))
        .unwrap_or(0);
    for name in skill_names {
        if skip_skill_names.is_some_and(|skip| skip.contains(&name)) {
            continue;
        }
        place_skill_on_host(&mut results, host, &name, &preferred, &consume);
    }
    results
}

/// `flattenUniqueFiles(results)`: every file once, by POSIX path; a later file replaces an
/// earlier one in its place.
pub fn flatten_unique_files(results: &[ApplyResult]) -> Vec<Value> {
    let mut files: Vec<Value> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for file in results.iter().flat_map(|r| &r.files) {
        let path = posix(file_path(file));
        let mut file = file.clone();
        if let Value::Object(map) = &mut file {
            map.insert("path".into(), Value::String(path.clone()));
        }
        match index.get(&path) {
            Some(&at) => files[at] = file,
            None => {
                index.insert(path, files.len());
                files.push(file);
            }
        }
    }
    files
}

/// `instructionSinkPaths(platformIds)`: the markdown instructions files of these harnesses.
fn instruction_sink_paths(platform_ids: &[&str]) -> HashSet<String> {
    let mut sinks = HashSet::new();
    for platform in platform_ids.iter().filter_map(|id| get_platform(id)) {
        for raw in [
            platform.project_paths.instructions,
            platform.global_paths.instructions,
        ]
        .into_iter()
        .flatten()
        {
            let normalized = posix(raw);
            let normalized = normalized.strip_prefix("~/").unwrap_or(&normalized);
            let normalized = normalized.strip_prefix("./").unwrap_or(normalized);
            if !normalized.is_empty() && normalized.to_ascii_lowercase().ends_with(".md") {
                sinks.insert(normalized.to_owned());
            }
        }
    }
    sinks
}

/// `joinSharedSections(contents)`: each distinct slice once (one held whole by another dropped),
/// in order, separated by a blank line.
fn join_shared_sections(contents: &[&str]) -> String {
    let mut distinct: Vec<&str> = Vec::new();
    for content in contents {
        if !distinct.contains(content) {
            distinct.push(content);
        }
    }
    let kept: Vec<&str> = distinct
        .iter()
        .copied()
        .filter(|c| !distinct.iter().any(|o| o != c && o.contains(c)))
        .collect();
    kept.iter()
        .enumerate()
        .map(|(i, c)| {
            if i < kept.len() - 1 {
                c.trim_end_matches('\n')
            } else {
                c
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn is_base64(file: &Value) -> bool {
    file.get("encoding").and_then(Value::as_str) == Some("base64")
}

/// `mergeSharedInstructionEmits(results)`: harnesses that write the same instructions file get
/// the same bytes, each distinct slice once.
pub fn merge_shared_instruction_emits(mut results: Vec<ApplyResult>) -> JsResult<Vec<ApplyResult>> {
    let ids: Vec<&str> = results.iter().map(|r| r.platform_id.as_str()).collect();
    let sinks = instruction_sink_paths(&ids);
    if sinks.is_empty() {
        return Ok(results);
    }
    let mut contents_by_path: Vec<(String, Vec<&str>)> = Vec::new();
    for file in results.iter().flat_map(|r| &r.files) {
        let path = posix(file_path(file));
        if !sinks.contains(&path) || is_base64(file) {
            continue;
        }
        let Some(content) = file.get("content").and_then(Value::as_str) else {
            return Err(format!(
                "{HELD_PREFIX}an instructions file with no text content"
            ));
        };
        match contents_by_path.iter_mut().find(|(p, _)| *p == path) {
            Some((_, list)) => list.push(content),
            None => contents_by_path.push((path, vec![content])),
        }
    }
    let merged: HashMap<String, String> = contents_by_path
        .iter()
        .filter(|(_, contents)| contents.iter().collect::<HashSet<_>>().len() > 1)
        .map(|(path, contents)| (path.clone(), join_shared_sections(contents)))
        .collect();
    if merged.is_empty() {
        return Ok(results);
    }
    for file in results.iter_mut().flat_map(|r| &mut r.files) {
        if let Some(content) = merged.get(&posix(file_path(file)))
            && !is_base64(file)
            && let Value::Object(map) = file
        {
            map.insert("content".into(), Value::String(content.clone()));
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_paths_parse_like_the_regex() {
        let p = parse_skill_emit_path(".claude/skills/a/skills/b/SKILL.md").unwrap();
        assert_eq!(
            (p.skills_dir.as_str(), p.name.as_str(), p.rest.as_str()),
            (".claude/skills/a/skills/", "b", "SKILL.md")
        );
        // The last `/skills/<name>/` that leaves a valid rest wins; a name may hold a newline.
        let p = parse_skill_emit_path("x/skills/n\nm/r").unwrap();
        assert_eq!(p.name, "n\nm");
        assert_eq!(parse_skill_emit_path("x/skills/a/b\nc"), None);
        assert_eq!(
            parse_skill_emit_path("a\nb/skills/c/d").map(|p| p.name),
            None
        );
        assert_eq!(
            parse_skill_emit_path("x/skills/a/skills/"),
            Some(SkillFileRef {
                skills_dir: "x/skills/".into(),
                name: "a".into(),
                rest: "skills/".into()
            })
        );
        assert_eq!(parse_skill_emit_path("skills/a/SKILL.md"), None);
        assert_eq!(parse_skill_emit_path("p/plugins/x/skills/a/SKILL.md"), None);
        assert_eq!(
            parse_skill_emit_path("x\\skills\\a\\b").map(|p| p.rest),
            Some("b".into())
        );
    }

    #[test]
    fn shared_sections_drop_slices_another_holds() {
        assert_eq!(join_shared_sections(&["a\n\n", "b\n", "a\n\n"]), "a\n\nb\n");
        assert_eq!(join_shared_sections(&["ab", "b", ""]), "ab");
        assert_eq!(normalize_skill_dir(Some("~/.x\\y//")), Some(".x/y/".into()));
        assert_eq!(normalize_skill_dir(Some("/")), None);
    }
}

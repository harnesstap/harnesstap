//! `add <source>` (`handleAddCommand` in `src/cli/commands/init.ts`): the source
//! (`skill_source`), `--list`, then what the options leave out, asked on a terminal
//! (`src/services/wizards/add-package.ts`), and the install (`add_install`). Also what both
//! that and `plugin create --from` read of a source: `classifyRepo`
//! (`src/services/repo-profile.ts`) and `discoverSkillPackage`
//! (`src/services/skill-discovery.ts`).

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use apm_rs::targets::assert_supported_harness_targets;
use collate_rs::locale_compare;
use emit_rs::js::{trim, truthy};
use models_rs::harness::{get_harness_preference, normalize_registered_harnesses};
use serde_json::{Value, json};
use ui_rs::{Token, render_subheader};

use super::add_install::{Request, install};
use super::clone::without_password;
use super::mcp::{undriven, undriven_lines};
use super::prompt::{Asked, confirm, left, multi_select, select, text, text_or};
use super::resource::wizard;
use super::skill_source::{self, Package};
use super::{Ctx, Printed, fail, print_json, theme, thrown};
use crate::commander::ActionCall;

/// `discoverSkillPackage`'s skill roots.
const SKILL_ROOTS: [&str; 2] = ["skills", ".agents/skills"];

/// `DiscoveredSkill`.
pub(super) struct Skill {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) category: String,
    /// `skillDirRelative`.
    pub(super) dir: String,
}

/// `parseCommaSeparatedList` of an option.
pub(super) fn list(call: &ActionCall, key: &str) -> Option<Vec<String>> {
    let text = call.opts().get(key).and_then(Value::as_str)?;
    let items: Vec<String> = text
        .split(',')
        .map(|e| trim(e).to_owned())
        .filter(|e| !e.is_empty())
        .collect();
    (!items.is_empty()).then_some(items)
}

/// `--project`'s folder (`.` without one).
pub(super) fn project(call: &ActionCall) -> Option<String> {
    match call.opts().get("project") {
        Some(Value::String(path)) => Some(path.clone()),
        Some(Value::Bool(true)) => Some(".".into()),
        _ => None,
    }
}

/// `add <source>` past its option checks.
pub(super) fn add(call: &ActionCall, ctx: &Ctx, source: &str, json: bool) -> Option<Printed> {
    let flag = |key| call.opts().get(key).is_some_and(truthy);
    let opt = |key: &str| call.opts().get(key).and_then(Value::as_str);
    let mut request = Request {
        source: without_password(source),
        names: list(call, "skill"),
        all: flag("all"),
        global: flag("global"),
        project: project(call),
        harnesses: list(call, "harness"),
        copy: opt("method") == Some("copy"),
        create: opt("createPlugin").map(str::to_owned),
        plugin: opt("plugin").map(str::to_owned),
        dry_run: flag("dryRun"),
    };
    let scoped = request.global || request.project.is_some();
    let named = request.all || request.names.is_some();
    let settled = flag("list") || flag("yes") || (scoped && named);
    let asks = !settled && wizard(ctx, json);
    if !ctx.answers(!json) || (asks && !ctx.host.prompts()) {
        return None;
    }
    let package = match skill_source::open(ctx, source) {
        Ok(package) => package,
        Err(out) => return Some(out),
    };
    if flag("list") {
        return Some(listed(&request.source, &package, json));
    }
    super::scan::library(ctx, |db| {
        if request.global && request.project.is_some() {
            return Some(thrown("Pass only one of --global or --project."));
        }
        let harnesses = request.harnesses.as_deref();
        if let Some(Err(e)) = harnesses.map(assert_supported_harness_targets) {
            return Some(thrown(e.message()));
        }
        let model = super::harness::ctx(db, ctx);
        if asks {
            match ask(ctx, &model, &package, &mut request)? {
                Ok(()) => {}
                Err(out) => return Some(out),
            }
        } else if !scoped {
            return Some(thrown("Scope required. Pass --global or --project."));
        }
        Some(install(ctx, db, &package, &request, json).unwrap_or_else(|e| thrown(&e)))
    })
}

/// `buildSkillChoices`: the skills by category, then by name, as a list shows them.
pub(super) fn choices(skills: &[Skill]) -> Vec<(String, &Skill)> {
    let category = |skill: &Skill| match skill.category.as_str() {
        "" => "general".to_owned(),
        category => category.to_owned(),
    };
    let mut sorted: Vec<&Skill> = skills.iter().collect();
    sorted.sort_by(|a, b| {
        locale_compare(&category(a), &category(b)).then_with(|| locale_compare(&a.name, &b.name))
    });
    sorted
        .into_iter()
        .map(|skill| (format!("[{}] {}", category(skill), skill.name), skill))
        .collect()
}

/// Takes the answer of a question, or ends the run of someone who left it.
macro_rules! answer {
    ($asked:expr) => {
        match $asked? {
            Asked::Answer(answer) => answer,
            Asked::Left => return Some(Err(left())),
        }
    };
}

/// The names of the skills to take, or that it is all of them.
type Picked = (Option<Vec<String>>, bool);

/// Asks which skills to take.
pub(super) fn ask_skills(
    ctx: &Ctx,
    message: &str,
    skills: &[Skill],
    checked: impl Fn(&Skill) -> bool,
) -> Option<Result<Picked, Printed>> {
    let choices = choices(skills);
    let labels: Vec<String> = choices.iter().map(|(label, _)| label.clone()).collect();
    let checked: Vec<usize> = (0..choices.len())
        .filter(|i| checked(choices[*i].1))
        .collect();
    let picked = answer!(multi_select(ctx, message, &labels, &checked));
    Some(match picked.len() {
        0 => Err(thrown("No skills selected.")),
        n if n == skills.len() => Ok((None, true)),
        _ => {
            let names = picked.iter().map(|i| choices[*i].1.name.clone());
            Ok((Some(names.collect()), false))
        }
    })
}

/// `runAddPackageWizard` on a terminal: fills in what `request` leaves out.
fn ask(
    ctx: &Ctx,
    model: &models_rs::Ctx,
    package: &Package,
    request: &mut Request,
) -> Option<Result<(), Printed>> {
    if !request.all && request.names.is_none() {
        let message = "Which skills do you want to install?";
        match ask_skills(ctx, message, &package.skills, |_| true)? {
            Ok((names, all)) => (request.names, request.all) = (names, all),
            Err(out) => return Some(Err(out)),
        }
    }
    if request.harnesses.is_none() {
        let platforms = platforms_rs::get_all_platforms();
        let registered = get_harness_preference(model)
            .ok()?
            .map(|p| normalize_registered_harnesses(&p.registered_harnesses))
            .unwrap_or_default();
        let labels: Vec<String> = platforms
            .iter()
            .map(|p| format!("{} ({})", p.name, p.id))
            .collect();
        let checked: Vec<usize> = (0..platforms.len())
            .filter(|i| registered.iter().any(|id| id == platforms[*i].id))
            .collect();
        let message = "Which harnesses should receive the installed skills?";
        let picked = answer!(multi_select(ctx, message, &labels, &checked));
        let picked: Vec<String> = picked.iter().map(|i| platforms[*i].id.to_owned()).collect();
        request.harnesses = (!picked.is_empty()).then_some(picked);
    }
    if !request.global && request.project.is_none() {
        let choices = ["Global (user home)", "Project directory"].map(str::to_owned);
        let scope = answer!(select(ctx, "Where should skills be installed?", &choices));
        request.global = scope == 0;
        if !request.global {
            request.project = Some(answer!(text_or(ctx, "Project directory", ".")));
        }
    }
    let named = |name: &Option<String>| name.as_deref().is_some_and(|n| !n.is_empty());
    if !named(&request.create) && !named(&request.plugin) {
        let choices =
            ["Skip", "Create a new plugin", "Add to an existing plugin"].map(str::to_owned);
        match answer!(select(ctx, "Attach skills to a plugin?", &choices)) {
            0 => {}
            1 => {
                let mut name = String::new();
                for c in package.namespace.chars() {
                    match c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                        true => name.push(c),
                        false if name.ends_with('-') => {}
                        false => name.push('-'),
                    }
                }
                let default = name.trim_matches('-');
                request.create = Some(answer!(text_or(ctx, "New plugin name", default)));
            }
            _ => {
                let plugins = plugin_model_rs::list_plugins(model).ok()?;
                request.plugin = Some(if plugins.is_empty() {
                    answer!(text(ctx, "Existing plugin name"))
                } else {
                    let labels: Vec<String> = plugins
                        .iter()
                        .map(|p| format!("{}@{}", p.name, p.version))
                        .collect();
                    plugins[answer!(select(ctx, "Which plugin?", &labels))]
                        .name
                        .clone()
                });
            }
        }
    }
    if !answer!(confirm(ctx, "Proceed with installation?", true)) {
        let mut out = Printed::styled();
        out.warn("Installation cancelled.");
        return Some(Err(out));
    }
    Some(Ok(()))
}

/// `add <source> --list`.
fn listed(source: &str, package: &Package, json: bool) -> Printed {
    let skills = &package.skills;
    if json {
        let skills: Vec<Value> = skills
            .iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "description": s.description,
                    "category": s.category,
                    "skillDirRelative": s.dir,
                    "skillMdRelative": format!("{}/SKILL.md", s.dir),
                })
            })
            .collect();
        return print_json(&json!({
            "source": source,
            "namespace": package.namespace,
            "primary": "skill-package",
            "skills": skills,
        }));
    }
    let theme = theme();
    let mut out = Printed::ui();
    out.log(&render_subheader(&theme, "DISCOVERED SKILLS"));
    out.log("");
    for skill in skills {
        out.log(&format!(
            "  {} {}",
            theme.style(Token::Accent, &undriven(&skill.name)),
            theme.style(Token::Muted, &format!("[{}]", undriven(&skill.category)))
        ));
        let description = trim(&skill.description);
        if !description.is_empty() {
            out.info(&format!("    {}", undriven_lines(description)));
        }
    }
    out
}

/// A clone that fails.
pub(super) fn unreachable(message: &str) -> Printed {
    fail(
        message,
        &["Check the URL, or sign in with ht github login if it's private."],
    )
}

/// `classifyRepo(root).primary` when it is not `skill-package` (`Err`), else the skills
/// `discoverSkillPackage` finds. `name` is the folder's once in place: `isPluginSourcePath`
/// reads it. `None` as [`discover`].
pub(super) fn classify(
    root: &str,
    name: &str,
    within: &Within,
) -> Option<Result<Vec<Skill>, &'static str>> {
    let skills = discover(root, within)?;
    if !skills.is_empty() {
        return Some(Ok(skills));
    }
    let primary =
        if name == "marketplace.json" || serializers_rs::scanner::has_plugin_source_layout(root) {
            "plugin-source"
        } else if fs::metadata(format!("{root}/apm.yml")).is_ok() {
            "project-config"
        } else if !harness_rs::scanner::detect_platforms(root).is_empty() {
            "harness-project"
        } else {
            "unknown"
        };
    Some(Err(primary))
}

/// Folders deeper than this are not read.
const MAX_DEPTH: usize = 512;
/// How many entries [`discover`] reads in one checkout, hidden ones too, all its plugins
/// together. Each 4 KiB of a `SKILL.md` counts as one more.
const MAX_STEPS: u64 = 100_000;

/// `discoverSkillPackage` of a checkout. A link that stays inside it is followed, any other
/// counts as missing. `None` for a folder that cannot be listed, a name that is not UTF-8, and
/// past the bounds of `within`.
pub(super) fn discover(root: &str, within: &Within) -> Option<Vec<Skill>> {
    let mut found = Vec::new();
    for skill_root in SKILL_ROOTS {
        // `.agents` itself must not be a link either.
        if skill_root == ".agents/skills" && !is_dir(&format!("{root}/.agents"), within) {
            continue;
        }
        let dir = format!("{root}/{skill_root}");
        if !is_dir(&dir, within) {
            continue;
        }
        for entry in entries(&dir, within)? {
            walk(root, &format!("{dir}/{entry}"), &mut found, 1, within)?;
        }
    }
    // A `Map` by name: the last one found wins.
    let mut skills: Vec<Skill> = Vec::new();
    for skill in found {
        match skills.iter_mut().find(|s| s.name == skill.name) {
            Some(slot) => *slot = skill,
            None => skills.push(skill),
        }
    }
    skills.sort_by(|a, b| locale_compare(&a.name, &b.name));
    Some(skills)
}

/// `isDirectory` (`statSync`) of a path inside the checkout.
fn is_dir(path: &str, within: &Within) -> bool {
    // By the path itself too: `realpath` may follow more links than a folder opens with.
    real_within(path, &within.real).is_some() && Path::new(path).is_dir()
}

/// A checkout whose links are followed, and how much more of it may be read: links can lead
/// back to a folder above them.
pub(super) struct Within {
    /// The checkout's real path.
    pub(super) real: PathBuf,
    left: Cell<u64>,
}

impl Within {
    pub(super) fn new(real: PathBuf) -> Self {
        Within {
            real,
            left: Cell::new(MAX_STEPS),
        }
    }

    /// Counts `steps`; `None` once the checkout has used all of its own.
    pub(super) fn spend(&self, steps: u64) -> Option<()> {
        self.left.set(self.left.get().checked_sub(steps)?);
        Some(())
    }
}

/// The real path of `path`, when that is inside `root` (itself a real path).
pub(super) fn real_within(path: &str, root: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().filter(|p| p.starts_with(root))
}

/// `readdirSync` without the dot entries, in libuv's byte order.
fn entries(dir: &str, within: &Within) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        within.spend(1)?;
        let name = entry.ok()?.file_name().into_string().ok()?;
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    names.sort();
    Some(names)
}

/// `walkForSkills`.
fn walk(
    root: &str,
    current: &str,
    found: &mut Vec<Skill>,
    depth: usize,
    within: &Within,
) -> Option<()> {
    // A folder that links to one above it ends where the system stops following links.
    if depth > MAX_DEPTH {
        return None;
    }
    if !is_dir(current, within) {
        return Some(());
    }
    if let Some((name, description)) = read_skill_md(current, within)? {
        let dir = current[root.len() + 1..].replace('\\', "/");
        let parts: Vec<&str> = dir.split('/').collect();
        let category = if parts.len() >= 3 && parts[0] == "skills" {
            parts[1]
        } else {
            "general"
        };
        found.push(Skill {
            name,
            description,
            category: category.to_owned(),
            dir,
        });
        return Some(());
    }
    for entry in entries(current, within)? {
        walk(
            root,
            &format!("{current}/{entry}"),
            found,
            depth + 1,
            within,
        )?;
    }
    Some(())
}

/// `readSkillMd`: the name (the folder's when the frontmatter has none) and description, or
/// `Some(None)` when there is no readable `SKILL.md`.
fn read_skill_md(dir: &str, within: &Within) -> Option<Option<(String, String)>> {
    let path = format!("{dir}/SKILL.md");
    if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink())
        && real_within(&path, &within.real).is_none()
    {
        return Some(None);
    }
    if let Ok(file) = fs::metadata(&path) {
        within.spend(file.len() / 4096)?;
    }
    let Ok(bytes) = fs::read(&path) else {
        return Some(None);
    };
    let raw = String::from_utf8_lossy(&bytes);
    let (name, description) = match frontmatter_rs::parse_frontmatter(&raw) {
        Ok(parsed) => {
            let field = |key| match parsed.data.get(key) {
                Some(frontmatter_rs::JsValue::String(s)) => trim(s).to_owned(),
                _ => String::new(),
            };
            (field("name"), field("description"))
        }
        // `---js` too: a frontmatter is never run.
        Err(_) => fallback(&raw),
    };
    let dir_name = dir.rsplit(['/', '\\']).next().unwrap_or("skill");
    let name = if name.is_empty() {
        dir_name.to_owned()
    } else {
        name
    };
    Some(Some((name, description)))
}

/// `parseSkillFrontmatterFallback`'s name and description.
fn fallback(raw: &str) -> (String, String) {
    let (mut name, mut description) = (String::new(), String::new());
    if !raw.starts_with("---") {
        return (name, description);
    }
    let Some(end) = raw[3..].find("\n---").map(|i| i + 3) else {
        return (name, description);
    };
    // `raw.slice(4, end)`: past the first character after `---`.
    let start = 3 + raw[3..].chars().next().map_or(0, char::len_utf8);
    let block = if start <= end { &raw[start..end] } else { "" };
    for line in block.split('\n') {
        let Some(separator) = line.find(':').filter(|i| *i > 0) else {
            continue;
        };
        let key = trim(&line[..separator]);
        let mut value = trim(&line[separator + 1..]);
        if (value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\''))
        {
            value = value.get(1..value.len().saturating_sub(1)).unwrap_or("");
        }
        match key {
            "name" => name = trim(value).to_owned(),
            "description" => description = trim(value).to_owned(),
            _ => {}
        }
    }
    (name, description)
}

#[cfg(test)]
mod tests {
    use super::{Within, discover, fallback, read_skill_md};

    #[test]
    fn a_frontmatter_is_never_run() {
        let dir = std::env::temp_dir().join(format!("ht-add-js-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let within = Within::new(std::fs::canonicalize(&dir).unwrap());
        std::fs::write(dir.join("SKILL.md"), "---js\n{ name: 'x' }\n---\n").unwrap();
        let (name, _) = read_skill_md(dir.to_str().unwrap(), &within)
            .unwrap()
            .unwrap();
        assert!(name.starts_with("ht-add-js-"), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_out_of_the_checkout_is_not_followed() {
        let root = std::env::temp_dir().join(format!("ht-add-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let skill = root.join("skills/a");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "---\nname: a\n---\n").unwrap();
        std::os::unix::fs::symlink("/etc", root.join("skills/out")).unwrap();
        std::os::unix::fs::symlink("skills", root.join(".agents")).unwrap();
        let within = Within::new(std::fs::canonicalize(&root).unwrap());
        let found = discover(root.to_str().unwrap(), &within).unwrap();
        assert_eq!(found.len(), 1);
        std::fs::remove_file(skill.join("SKILL.md")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", skill.join("SKILL.md")).unwrap();
        assert!(
            discover(root.to_str().unwrap(), &within)
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_fallback_reads_flat_lines_like_the_original() {
        let pair = |name: &str, description: &str| (name.to_owned(), description.to_owned());
        let raw = "---\nname: \"a: b\"\ndescription: x: y\n---\nbody";
        assert_eq!(fallback(raw), pair("a: b", "x: y"));
        assert_eq!(fallback("---\nname: \"\n---\n"), pair("", ""));
        assert_eq!(fallback("---é\nname: a\n---\n"), pair("a", ""));
    }
}

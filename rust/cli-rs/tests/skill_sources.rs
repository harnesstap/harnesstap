//! `add` and `plugin create --from` from a folder, a git URL and a GitHub repository, asked on a
//! terminal or not. The remotes are repositories the test makes on disk.

mod stub;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::{Value, json};
use stub::{Home, library, rows, start, version};

/// Someone at a terminal, who gives `answers` to the questions named.
struct Person {
    home: Home,
    answers: Vec<(&'static str, &'static str)>,
}

impl Host for Person {
    fn var(&self, name: &str) -> Option<String> {
        match name {
            "CI" | "HARNESSTAP_NO_INTERACTIVE" => None,
            "GIT_CONFIG_GLOBAL" => Some(self.path("gitconfig").to_str().unwrap().to_owned()),
            "HARNESSTAP_GITHUB_TOKEN" => Some("not-a-token".into()),
            _ => self.home.var(name),
        }
    }
    fn stdout_is_tty(&self) -> bool {
        self.prompts()
    }
    fn stderr_is_tty(&self) -> bool {
        self.prompts()
    }
    fn stdin_is_tty(&self) -> bool {
        self.prompts()
    }
    fn cwd(&self) -> Option<String> {
        self.home.cwd()
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
    fn prompts(&self) -> bool {
        !self.answers.is_empty()
    }
    fn answer(&self, question: &str) -> Option<String> {
        let found = self.answers.iter().find(|(asked, _)| *asked == question);
        let (_, answer) = found.unwrap_or_else(|| panic!("asked: {question}"));
        Some((*answer).to_owned())
    }
}

impl Person {
    fn path(&self, path: &str) -> PathBuf {
        self.home.dir.join(path)
    }

    /// Runs `ht <args>`: what it printed, and its exit code.
    fn run(&mut self, args: &[&str]) -> (String, String, u8) {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        match cli_rs::run(self, "dist/bin.js", &args, &version()) {
            Outcome::Original => panic!("handed back: {args:?}"),
            Outcome::Answer {
                stdout,
                stderr,
                code,
            }
            | Outcome::Acted {
                stdout,
                stderr,
                code,
                ..
            } => (stdout, stderr, code),
        }
    }

    fn json(&mut self, args: &[&str]) -> Value {
        let (stdout, stderr, code) = self.run(&[args, &["--format", "json"]].concat());
        assert_eq!(code, 0, "{stderr}");
        serde_json::from_str(&stdout).unwrap()
    }

    fn refused(&mut self, args: &[&str], message: &str) {
        let (stdout, stderr, code) = self.run(args);
        assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
    }

    fn rows(&self, sql: &str) -> Value {
        rows(&library(&self.home), sql)
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false", "-C"])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit(repo: &Path) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "c"]);
    git(repo, &["rev-parse", "HEAD"])
}

/// A home, and in it `kit`: a repository of the skills `a`, and `b` in the category `team`.
/// Every address the tests name leads to it.
fn person() -> Person {
    let home = start(&json!([]), &json!({})).0;
    let kit = home.dir.join("kit");
    let skill = |name: &str| format!("---\nname: {name}\ndescription: Does {name}\n---\n{name}\n");
    write(kit.join("skills/a/SKILL.md"), &skill("a"));
    write(kit.join("skills/a/scripts/run.sh"), "echo a");
    write(kit.join("skills/team/b/SKILL.md"), &skill("b"));
    git(&kit, &["init", "-q", "-b", "main"]);
    commit(&kit);
    let config: String = [
        "https://github.com/acme/kit",
        "https://git.example/acme/kit",
        "https://git.example/acme/team/kit",
        "https://token@git.example/acme/kit",
    ]
    .iter()
    .map(|url| {
        let kit = kit.display();
        format!("[url \"file://{kit}\"]\n\tinsteadOf = {url}.git\n")
    })
    .collect();
    // An address with a password leads nowhere, without the network, and one with a token to `kit`.
    let nowhere = "[url \"file:///nowhere/\"]\n\tinsteadOf = https://someone:secret@git.example/\n";
    write(home.dir.join("gitconfig"), &(config + nowhere));
    let mut person = Person {
        home,
        answers: Vec::new(),
    };
    let (_, stderr, code) = person.run(&["harness", "set", "--harnesses", "claude-code"]);
    assert_eq!(code, 0, "{stderr}");
    person
}

const SNAPSHOT: &str = "SELECT source_label || ' ' || metadata FROM imported_snapshots";

#[test]
fn a_folder_is_installed_as_links_and_again_as_copies() {
    let mut person = person();
    let args = ["add", "./kit", "--all", "--project", "app"];
    let out = person.json(&[&args[..], &["--harness", "claude-code"]].concat());
    assert_eq!(out["installed"], json!(["a", "b"]));
    assert_eq!(out["namespace"], "kit");
    let link = |path: &str| std::fs::read_link(person.path(path)).unwrap();
    assert_eq!(link("app/.agents/skills/a"), person.path("kit/skills/a"));
    assert_eq!(
        link("app/.claude/skills/b"),
        person.path("app/.agents/skills/b")
    );
    let metadata =
        r#"kit {"categories":{"general":["a"],"team":["b"]},"installed_skill_names":["a","b"]}"#;
    assert_eq!(person.rows(SNAPSHOT), json!([metadata]));
    let origin = "SELECT DISTINCT origin_ref FROM resources";
    assert_eq!(person.rows(origin), json!(["kit@local"]));

    let copy = ["--harness", "claude-code", "--method", "copy"];
    person.json(&[&args[..], &copy].concat());
    for folder in ["app/.agents/skills", "app/.claude/skills"] {
        let skill = person.path(folder).join("a");
        assert!(!skill.is_symlink());
        let script = std::fs::read_to_string(skill.join("scripts/run.sh")).unwrap();
        assert_eq!(script, "echo a");
    }
    // The source is as it was, and a folder is not taken away for a link.
    assert!(person.path("kit/skills/a/SKILL.md").is_file());
    person.refused(&args, "is already there and is not a link");
    assert!(person.path("app/.agents/skills/a/SKILL.md").is_file());
}

#[test]
fn a_git_url_names_its_repository_and_never_shows_a_password() {
    let mut person = person();
    let url = "https://someone:secret@git.example/acme/kit";
    let (stdout, stderr, code) = person.run(&["add", url, "--all", "--global"]);
    assert_eq!(code, 1);
    assert!(!format!("{stdout}{stderr}").contains("secret"), "{stderr}");

    let url = "https://git.example/acme/kit/";
    let out = person.json(&[
        "add",
        url,
        "--skill",
        "a",
        "--global",
        "--create-plugin",
        "p",
    ]);
    assert_eq!(out["namespace"], "git.example/acme/kit");
    assert_eq!(out["plugin"], "p");
    let cache = ".harnesstap/cache/sources/@git.example/acme%2Fkit/skills/a";
    let link = std::fs::read_link(person.path(".agents/skills/a")).unwrap();
    assert_eq!(link, person.path(cache));
    let deep = "https://git.example/acme/team/kit";
    let out = person.json(&["add", deep, "--skill", "b", "--project", "app"]);
    assert_eq!(out["namespace"], "git.example/acme/team/kit");
    let link = std::fs::read_link(person.path("app/.agents/skills/b")).unwrap();
    let cache = ".harnesstap/cache/sources/@git.example/acme%2Fteam%2Fkit/skills/team/b";
    assert_eq!(link, person.path(cache));
    // The name is taken now: nothing is installed.
    let args = [
        "add",
        url,
        "--skill",
        "b",
        "--global",
        "--create-plugin",
        "p",
    ];
    person.refused(&args, "A plugin with that name already exists.");
    assert!(!person.path(".agents/skills/b").exists());
    let sha = git(&person.path("kit"), &["rev-parse", "HEAD"]);
    let origin =
        "SELECT DISTINCT origin_ref FROM resources WHERE origin_ref LIKE 'git.example/acme/kit@%'";
    assert_eq!(
        person.rows(origin),
        json!([format!("git.example/acme/kit@{sha}")])
    );
}

#[test]
fn a_link_out_of_the_source_is_refused_and_leaves_what_was_installed() {
    let mut person = person();
    let args = ["add", "acme/kit", "--all", "--global"];
    person.json(&args);
    write(person.path("private.txt"), "mine");
    let kit = person.path("kit");
    symlink("../../../private.txt", kit.join("skills/a/notes.txt")).unwrap();
    commit(&kit);
    let message = "leads outside its source: skills/a/notes.txt";
    person.refused(&args, message);
    person.refused(&["add", "./kit", "--all", "--global"], message);
    let cached = person.path(".harnesstap/cache/sources/acme/kit/skills/a");
    assert!(cached.join("SKILL.md").is_file());
    assert!(!cached.join("notes.txt").is_symlink());
    let count = "SELECT COUNT(*) FROM imported_snapshots";
    assert_eq!(person.rows(count), json!(["1"]));

    // One that stays inside is followed, and copied as what it leads to.
    std::fs::remove_file(kit.join("skills/a/notes.txt")).unwrap();
    symlink("../team/b/SKILL.md", kit.join("skills/a/notes.txt")).unwrap();
    commit(&kit);
    let copy = ["--project", "app", "--method", "copy"];
    person.json(&[&["add", "acme/kit", "--skill", "a"], &copy[..]].concat());
    let notes = person.path("app/.agents/skills/a/notes.txt");
    assert!(!notes.is_symlink() && notes.is_file());
}

#[test]
fn a_project_folder_that_leads_out_of_the_project_is_refused() {
    let mut person = person();
    std::fs::create_dir_all(person.path("app")).unwrap();
    std::fs::create_dir_all(person.path("other")).unwrap();
    symlink("../other", person.path("app/.agents")).unwrap();
    let args = ["add", "./kit", "--all", "--project", "app"];
    person.refused(&args, "Refusing to install outside the project");
    assert_eq!(std::fs::read_dir(person.path("other")).unwrap().count(), 0);
    assert_eq!(person.rows(SNAPSHOT), json!([]));
}

#[test]
fn a_folder_of_skills_that_links_to_the_shared_one_gets_no_link_to_itself() {
    let mut person = person();
    std::fs::create_dir_all(person.path(".agents/skills")).unwrap();
    std::fs::create_dir_all(person.path(".claude")).unwrap();
    symlink("../.agents/skills", person.path(".claude/skills")).unwrap();
    let args = ["add", "./kit", "--all", "--global"];
    person.json(&[&args[..], &["--harness", "claude-code"]].concat());
    assert!(person.path(".claude/skills/a/SKILL.md").is_file());
}

#[test]
fn what_add_leaves_out_is_asked() {
    let mut person = person();
    let all = [
        ("Which skills do you want to install?", "[team] b"),
        (
            "Which harnesses should receive the installed skills?",
            "Claude Code (claude-code)",
        ),
        ("Where should skills be installed?", "Project directory"),
        ("Project directory", "app"),
        ("Attach skills to a plugin?", "Create a new plugin"),
        ("New plugin name", "mine"),
        ("Proceed with installation?", "no"),
    ];
    person.answers = all.to_vec();
    let (_, stderr, code) = person.run(&["add", "./kit"]);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(person.rows(SNAPSHOT), json!([]));
    person.answers.last_mut().unwrap().1 = "yes";
    let (stdout, stderr, code) = person.run(&["add", "./kit"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Installed 1 skill from kit"), "{stdout}");
    assert!(person.path("app/.claude/skills/b/SKILL.md").is_file());
    assert!(!person.path("app/.claude/skills/a").exists());
    assert_eq!(person.rows("SELECT name FROM plugins"), json!(["mine"]));

    person.answers = vec![("Which skills do you want to install?", "<left>")];
    let (_, _, code) = person.run(&["add", "./kit"]);
    assert_eq!(code, 0);
    let count = "SELECT COUNT(*) FROM imported_snapshots";
    assert_eq!(person.rows(count), json!(["1"]));
}

#[test]
fn a_plugin_is_made_from_a_source_without_a_category_then_merged() {
    let mut person = person();
    let args = ["plugin", "create", "p", "--from", "acme/kit"];
    let all = [&args[..], &["--all", "--exclude-category", "x,team"]].concat();
    let out = person.json(&all);
    assert_eq!(out["attached"], json!(["a"]));
    assert_eq!(out["conflict_policy"], "create");
    let none = ["--all", "--exclude-category", "team,general"];
    let message = "No skills selected after applying category exclusions.";
    person.refused(&[&args[..], &none].concat(), message);
    person.refused(&all, "already exists");

    person.answers = vec![
        ("Which skills should this plugin include?", "[team] b"),
        (
            "Plugin \"p@1.0.0\" already exists. How do you want to proceed?",
            "Merge new skills into existing plugin",
        ),
    ];
    let install = ["--install", "--project", "app", "--method", "copy"];
    let (stdout, stderr, code) = person.run(&[&args[..], &install].concat());
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Updated plugin p@1.0.0"), "{stdout}");
    assert!(person.path("app/.agents/skills/b/SKILL.md").is_file());
    let count = "SELECT COUNT(*) FROM plugin_resources";
    assert_eq!(person.rows(count), json!(["2"]));
}

#[test]
fn a_look_at_a_source_leaves_the_cached_copy() {
    let mut person = person();
    person.json(&["add", "acme/kit", "--all", "--global"]);
    let installed = person.path(".agents/skills/a/SKILL.md");
    let before = std::fs::read_to_string(&installed).unwrap();
    let kit = person.path("kit");
    write(kit.join("skills/a/SKILL.md"), "---\nname: a\n---\nnew\n");
    commit(&kit);
    let list = person.json(&["add", "acme/kit", "--list"]);
    assert_eq!(list["skills"].as_array().unwrap().len(), 2);
    person.json(&["add", "acme/kit", "--all", "--global", "--dry-run"]);
    person.answers = vec![("Which skills do you want to install?", "<left>")];
    person.run(&["add", "acme/kit"]);
    assert_eq!(std::fs::read_to_string(&installed).unwrap(), before);
    let sources = person.path(".harnesstap/cache/sources/acme");
    assert_eq!(std::fs::read_dir(&sources).unwrap().count(), 1);
    person.answers.clear();
    person.json(&["add", "acme/kit", "--all", "--global"]);
    assert_ne!(std::fs::read_to_string(&installed).unwrap(), before);
}

#[test]
fn the_git_folder_of_a_checkout_is_no_part_of_it() {
    let mut person = person();
    let url = "https://token@git.example/acme/kit";
    let (stdout, stderr, code) = person.run(&["add", url, "--all", "--global"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!format!("{stdout}{stderr}").contains("token@"), "{stdout}");
    let cached = person.path(".harnesstap/cache/sources/@git.example/acme%2Fkit");
    let config = std::fs::read_to_string(cached.join(".git/config")).unwrap();
    assert!(config.contains("url = https://git.example/acme/kit.git"));
    assert!(!config.contains("token"), "{config}");
    let stored = "SELECT COUNT(*) FROM imported_snapshots WHERE metadata LIKE '%token%'";
    assert_eq!(person.rows(stored), json!(["0"]));

    let kit = person.path("kit");
    symlink("../../.git/config", kit.join("skills/a/notes.txt")).unwrap();
    commit(&kit);
    let message = "leads outside its source: skills/a/notes.txt";
    person.refused(&["add", "acme/kit", "--all", "--global"], message);
}

#[test]
fn a_name_in_an_error_cannot_drive_the_terminal() {
    let mut person = person();
    let link = person.path("kit/skills/a").join("x\u{1b}[2Jy");
    symlink("/etc/hosts", link).unwrap();
    let (_, stderr, code) = person.run(&["add", "./kit", "--all", "--global"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("leads outside its source"), "{stderr}");
    assert!(!stderr.contains('\u{1b}'), "{stderr}");
}

#[test]
fn a_plugin_of_a_github_repository_is_imported_then_updated() {
    let mut person = person();
    let add = ["plugin", "add", "acme/kit"];
    person.refused(&add, "No plugin.json found at the repository root");
    assert_eq!(person.rows("SELECT name FROM plugins"), json!([]));

    let kit = person.path("kit");
    let manifest = |version: &str| format!(r#"{{"name":"kit","version":"{version}"}}"#);
    write(kit.join("plugin.json"), &manifest("1.0.0"));
    let sha = commit(&kit);
    let out = person.json(&add);
    assert_eq!(
        out,
        json!({
            "name": "kit",
            "version": "1.0.0",
            "origin": "upstream",
            "origin_locator": "https://github.com/acme/kit.git",
            "origin_fingerprint": sha,
            "created": true,
        })
    );
    let skills = "SELECT name FROM resources WHERE type = 'skill' ORDER BY name";
    assert!(!person.rows(skills).as_array().unwrap().is_empty());

    write(kit.join("plugin.json"), &manifest("1.1.0"));
    commit(&kit);
    let (stdout, stderr, code) = person.run(&add);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Updated plugin kit@1.1.0 from https://github.com/acme/kit.git"));
    assert_eq!(person.rows("SELECT version FROM plugins"), json!(["1.1.0"]));
    // A ref that is not there changes nothing.
    let other = ["plugin", "add", "https://github.com/acme/kit/#nope"];
    assert_eq!(person.run(&other).2, 1);
    assert_eq!(person.rows("SELECT version FROM plugins"), json!(["1.1.0"]));
}

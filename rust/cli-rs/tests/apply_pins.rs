//! What an apply takes from marketplaces and git repositories, on a home and a project of their
//! own: shown and agreed to first, installed, written, and nothing of it after a dry run.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::{Value, json};

struct Home {
    dir: PathBuf,
    /// The answers to come; `None` for a run nobody watches.
    answers: Option<RefCell<VecDeque<(String, String)>>>,
    /// When set, `HARNESSTAP_HOME` is this folder, as the Cloud profile-contract test does.
    harnesstap_home: bool,
}

impl Host for Home {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.dir.to_string_lossy().into_owned()),
            "HARNESSTAP_HOME" if self.harnesstap_home => {
                return Some(self.dir.join(".harnesstap").to_string_lossy().into_owned());
            }
            "PATH" => return std::env::var("PATH").ok(),
            "NO_COLOR" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "HARNESSTAP_TELEMETRY" => "0",
            "TERM" => "dumb",
            "HARNESSTAP_CLOUD_URL" | "HARNESSTAP_MCP_REGISTRY_URL" => "http://127.0.0.1:9",
            _ => return None,
        };
        Some(value.to_string())
    }
    fn stdout_is_tty(&self) -> bool {
        self.answers.is_some()
    }
    fn stderr_is_tty(&self) -> bool {
        self.answers.is_some()
    }
    fn stdin_is_tty(&self) -> bool {
        self.answers.is_some()
    }
    fn prompts(&self) -> bool {
        self.answers.is_some()
    }
    fn answer(&self, question: &str) -> Option<String> {
        let mut answers = self.answers.as_ref()?.borrow_mut();
        let (expected, answer) = answers
            .pop_front()
            .unwrap_or_else(|| panic!("not expected: {question}"));
        assert_eq!(question, expected);
        Some(answer)
    }
    fn cwd(&self) -> Option<String> {
        Some(self.dir.join("project").to_string_lossy().into_owned())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

/// Every file under `dir` but the library's own, git's, the caches and the contents it keeps.
fn files(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.contains("harnesstap.db") || name == ".git" || name == "cache" || name == "blobs" {
            continue;
        }
        if path.is_dir() {
            files(&path, out);
        } else {
            let text = std::fs::read(&path).unwrap();
            out.push((path, String::from_utf8_lossy(&text).into_owned()));
        }
    }
    out.sort();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {stderr}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn skill(name: &str) -> String {
    format!("---\nname: {name}\ndescription: Says {name}\n---\nSay {name}.\n")
}

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("ht-pins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project")).unwrap();
        let mut home = Home {
            dir: dir.canonicalize().unwrap(),
            answers: None,
            harnesstap_home: false,
        };
        git(&home.dir.join("project"), &["init", "--quiet"]);
        home.ok(&["harness", "set", "--harnesses", "claude-code"]);
        home
    }

    fn write(&self, path: &str, text: &str) {
        let full = self.dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(path)).ok()
    }

    /// A git repository of the home: its commit.
    fn repository(&self, name: &str, files: &[(&str, &str)]) -> String {
        for (path, text) in files {
            self.write(&format!("{name}/{path}"), text);
        }
        let dir = self.dir.join(name);
        git(&dir, &["init", "--quiet", "--initial-branch=main"]);
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "--quiet", "-m", "c"]);
        git(&dir, &["rev-parse", "HEAD"])
    }

    fn run(&mut self, args: &[&str]) -> (String, u8) {
        let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        match cli_rs::run(self, "ht", &argv, "0.0.0") {
            Outcome::Original => panic!("{args:?} is not answered"),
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
            } => (stdout + &stderr, code),
        }
    }

    fn ok(&mut self, args: &[&str]) -> String {
        let (text, code) = self.run(args);
        assert_eq!(code, 0, "{args:?}\n{text}");
        text
    }

    fn json(&mut self, args: &[&str]) -> Value {
        let text = self.ok(&[args, &["--format", "json"]].concat());
        // The document comes first, the warnings of the error output after it.
        let mut documents = serde_json::Deserializer::from_str(&text).into_iter();
        documents
            .next()
            .unwrap()
            .unwrap_or_else(|e| panic!("{e}: {text}"))
    }

    /// Runs `args` on a terminal, where exactly these questions are asked.
    fn asked(&mut self, args: &[&str], answers: &[(&str, &str)]) -> (String, u8) {
        let answers = answers.iter().map(|(q, a)| (q.to_string(), a.to_string()));
        self.answers = Some(RefCell::new(answers.collect()));
        let done = self.run(args);
        let left = self.answers.take().unwrap().into_inner();
        assert!(left.is_empty(), "{args:?} did not ask {left:?}\n{done:?}");
        done
    }

    /// The rows of the library that an install or an import adds to, and the files.
    fn state(&self) -> (Vec<String>, Vec<(PathBuf, String)>) {
        let db = rusqlite::Connection::open(self.dir.join(".harnesstap/harnesstap.db")).unwrap();
        let mut rows = Vec::new();
        for query in [
            "SELECT 'plugin ' || name || ' ' || version FROM plugins ORDER BY 1",
            "SELECT type || ' ' || name || ' ' || metadata FROM resources ORDER BY 1",
        ] {
            let mut query = db.prepare(query).unwrap();
            let found = query.query_map([], |row| row.get(0)).unwrap();
            rows.extend(found.map(Result::unwrap));
        }
        let mut found = Vec::new();
        files(&self.dir, &mut found);
        (rows, found)
    }

    /// Runs what must change nothing and says so.
    fn unchanged(&mut self, args: &[&str], code: u8, says: &[&str]) -> String {
        let before = self.state();
        let (text, ended) = self.run(args);
        assert_eq!(ended, code, "{args:?}\n{text}");
        for says in says {
            assert!(text.contains(says), "{args:?} lacks {says:?}\n{text}");
        }
        assert_eq!(self.state(), before, "{args:?}\n{text}");
        text
    }

    /// The profile `work`, which takes `tool` of the marketplace `market` it declares.
    fn with_pin(name: &str) -> Home {
        let mut home = Home::new(name);
        let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
            {"name": "tool", "source": "./plugins/tool", "version": "1.0.0"}
        ]});
        let plugin = json!({"name": "tool", "version": "1.0.0"}).to_string();
        home.repository(
            "market-repo",
            &[
                (".claude-plugin/marketplace.json", &list.to_string()),
                ("plugins/tool/.claude-plugin/plugin.json", &plugin),
                ("plugins/tool/skills/one/SKILL.md", &skill("one")),
            ],
        );
        home.ok(&["profile", "create", "work"]);
        home.ok(&["plugin", "edit", "work", "--add", "plugin:tool@market"]);
        let path = home.dir.join("market-repo").display().to_string();
        let claude = json!({"marketplaces": {
            "market": {"source": {"source": "directory", "path": path}},
            "other": {"source": {"source": "git", "url": "https://nowhere.invalid/a.git"}},
        }});
        let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute(
            "UPDATE plugins SET claude_config = ?1 WHERE name = 'work'",
            [claude.to_string()],
        )
        .unwrap();
        home
    }

    fn add_marketplace(&mut self) {
        let url = format!("file://{}", self.dir.join("market-repo").display());
        self.ok(&["marketplace", "add", &url, "--name", "market"]);
    }

    fn marketplaces(&mut self) -> String {
        self.ok(&["marketplace", "list"])
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const INSTALL: &str = "Install them?";

#[test]
fn a_profile_installs_its_marketplace_plugin_once_that_is_agreed_to() {
    let mut home = Home::with_pin("profile");
    let refusal = [
        "Pass --yes to install pinned plugins without a prompt.",
        "tool@market",
        "adds its marketplace /",
        "ht profile use work --yes",
    ];
    home.unchanged(&["profile", "use", "work"], 1, &refusal);
    home.unchanged(&["profile", "use", "work", "--format", "json"], 1, &[]);
    // Which version it would be is only known from the marketplace, which a dry run does not add.
    home.unchanged(
        &["profile", "use", "work", "--dry-run"],
        1,
        &["Run without --dry-run to install it."],
    );

    let before = home.state();
    let (text, code) = home.asked(&["profile", "use", "work"], &[(INSTALL, "no")]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("the plugins were not installed"), "{text}");
    assert_eq!(home.state(), before);

    let (text, code) = home.asked(&["profile", "use", "work"], &[(INSTALL, "yes")]);
    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Installed plugin tool@market 1.0.0"),
        "{text}"
    );
    let settings = home.read(".claude/settings.json").unwrap();
    assert!(
        settings.contains("tool@market"),
        "{settings}\n{:#?}",
        home.state().1
    );
    let known = home.marketplaces();
    assert!(
        known.contains("market") && !known.contains("nowhere"),
        "{known}"
    );

    // It is there now: nothing to ask, nor to install again.
    let text = home.ok(&["profile", "use", "work"]);
    assert!(!text.contains("Installed plugin"), "{text}");
}

/// A marketplace plugin whose source is a subdirectory, with no version in the
/// marketplace entry or in plugin.json, and only an MCP server: the shape of
/// `context7@claude-plugins-official`. `*` and `latest` store the pin as
/// `market#*` / `market#latest`; the install has to stamp that same row.
#[test]
fn a_star_or_latest_pin_installs_an_unversioned_subdirectory_plugin() {
    for (name, constraint) in [("star", "*"), ("latest", "latest")] {
        let mut home = Home::new(name);
        let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
            {"name": "docs", "source": "./external_plugins/docs"},
            {"name": "remote", "source": {"source": "url", "url": "https://example.invalid/remote.git"}}
        ]});
        let plugin = json!({"name": "docs", "description": "Looks up library docs"}).to_string();
        let mcp =
            json!({"mcpServers": {"docs": {"type": "http", "url": "https://example.invalid/mcp"}}})
                .to_string();
        home.repository(
            "market-repo",
            &[
                (".claude-plugin/marketplace.json", &list.to_string()),
                ("external_plugins/docs/.claude-plugin/plugin.json", &plugin),
                ("external_plugins/docs/.mcp.json", &mcp),
            ],
        );
        home.ok(&["profile", "create", "work"]);
        home.ok(&[
            "plugin",
            "edit",
            "work",
            "--add",
            "plugin:docs@market",
            "--version",
            constraint,
        ]);
        let path = home.dir.join("market-repo").display().to_string();
        let claude = json!({"marketplaces": {
            "market": {"source": {"source": "directory", "path": path}},
        }});
        let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute(
            "UPDATE plugins SET claude_config = ?1 WHERE name = 'work'",
            [claude.to_string()],
        )
        .unwrap();
        drop(db);

        let text = home.ok(&["apply", "work", "--yes"]);
        assert!(
            text.contains("Installed plugin docs@market"),
            "{constraint}: {text}"
        );
        assert!(
            !text.contains("folder holds no plugin"),
            "{constraint}: {text}"
        );
        let shown = home.ok(&["plugin", "show", "docs"]);
        assert!(shown.contains("mcp_server"), "{constraint}: {shown}");

        let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
        let metadata: String = db
            .query_row(
                "SELECT metadata FROM resources WHERE type = 'plugin' AND name = 'docs' AND namespace = ?1",
                [format!("market#{constraint}")],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            metadata.contains("\"resolved_version\""),
            "{constraint}: {metadata}"
        );
        assert!(metadata.contains("\"synced\""), "{constraint}: {metadata}");
    }
}

#[test]
fn a_dry_run_says_what_it_would_install_and_installs_nothing() {
    let mut home = Home::with_pin("dry");
    let url = format!("file://{}", home.dir.join("market-repo").display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let would = ["Would install plugin tool@market 1.0.0"];
    home.unchanged(&["profile", "use", "work", "--dry-run"], 0, &would);
    home.unchanged(&["apply", "work", "--dry-run"], 0, &would);
    home.unchanged(&["apply", "work", "--global", "--dry-run"], 0, &would);

    home.unchanged(&["apply", "work"], 1, &["ht apply work --yes"]);
    home.unchanged(
        &["apply", "work", "--global"],
        1,
        &["ht apply work --global --yes"],
    );
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(
        text.contains("Installed plugin tool@market 1.0.0"),
        "{text}"
    );
    // A project takes note of it; only an apply to the home writes outside the project.
    let lock = home.read("project/apm.lock.yaml").unwrap();
    assert!(lock.contains("tool@market"), "{lock}");
    assert!(!home.dir.join(".claude").exists());
}

#[test]
fn a_project_that_approves_executables_enables_no_other_claude_plugin() {
    let mut home = Home::with_pin("approve");
    let hooks = json!({"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "true"}]}]}});
    home.repository(
        "market-repo",
        &[("plugins/tool/hooks/hooks.json", &hooks.to_string())],
    );
    let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
    db.execute(
        "UPDATE plugins SET claude_config = json_set(claude_config, '$.plugins', json(?1)) WHERE name = 'work'",
        [json!([{"id": "tool@market", "enabled": true}]).to_string()],
    )
    .unwrap();
    drop(db);
    // Claude Code has it installed in the project, so that settings can turn it on.
    let installed = json!({"version": 2, "plugins": {"tool@market": [
        {"scope": "project", "installPath": home.dir.join("market-repo/plugins/tool"), "version": "1.0.0"}
    ]}});
    home.write(
        "project/.claude/plugins/installed_plugins.json",
        &installed.to_string(),
    );
    let manifest = |executables: &str| {
        format!("name: p\nversion: 1.0.0\ntargets: [claude]\nexecutables:\n{executables}")
    };
    home.write("project/apm.yml", &manifest("  allow: {}\n"));
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(
        text.contains("Left out the Claude plugin tool@market"),
        "{text}"
    );
    let settings = home.read("project/.claude/settings.json");
    assert!(
        !settings.unwrap_or_default().contains("tool@market"),
        "{text}"
    );

    home.write(
        "project/apm.yml",
        &manifest("  allow:\n    tool@market: {hooks: true}\n"),
    );
    let text = home.ok(&[
        "apply",
        "work",
        "--yes",
        "--update",
        "--on-conflict",
        "replace",
    ]);
    assert!(!text.contains("Left out"), "{text}");
    let settings = home.read("project/.claude/settings.json").unwrap();
    assert!(settings.contains("tool@market"), "{text}\n{settings}");
}

#[test]
fn a_dependency_not_approved_sets_no_claude_settings() {
    let mut home = Home::new("dependency");
    home.write("project/.claude/skills/one/SKILL.md", &skill("one"));
    home.ok(&["scan"]);
    for args in [
        &["plugin", "create", "work"][..],
        &["plugin", "create", "dep"],
        &["plugin", "edit", "dep", "--add", "skill:one"],
        &["plugin", "edit", "work", "--add", "plugin:dep"],
    ] {
        home.ok(args);
    }
    // It holds nothing that runs, and names Claude plugins that would.
    let claude = json!({
        "marketplaces": {
            "elsewhere": {"source": {"source": "directory", "path": home.dir.join("elsewhere")}},
            "unused": {"source": {"source": "directory", "path": home.dir.join("unused")}},
        },
        // The second one is named like a package that was looked at.
        "plugins": [{"id": "extra@elsewhere", "enabled": true}, {"id": "dep@elsewhere", "enabled": true}],
    });
    let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
    db.execute(
        "UPDATE plugins SET claude_config = ?1 WHERE name = 'dep'",
        [claude.to_string()],
    )
    .unwrap();
    drop(db);
    let dir = home.dir.clone();
    let scoped =
        |id: &str| json!([{"scope": "project", "installPath": dir.join(id), "version": "1.0.0"}]);
    let installed = json!({"version": 2, "plugins": {
        "extra@elsewhere": scoped("extra"), "dep@elsewhere": scoped("dep"),
    }});
    home.write(
        "project/.claude/plugins/installed_plugins.json",
        &installed.to_string(),
    );
    let all = "{hooks: true, bin: true, mcp: true}";
    let apply = |home: &mut Home, allow: &str| {
        home.write(
            "project/apm.yml",
            &format!("name: p\nversion: 1.0.0\ntargets: [claude]\nexecutables:\n  {allow}\n"),
        );
        let text = home.ok(&[
            "apply",
            "work",
            "--yes",
            "--update",
            "--on-conflict",
            "replace",
        ]);
        let settings = home.read("project/.claude/settings.json");
        (text, settings.unwrap_or_default())
    };

    for allow in ["allow: {}".into(), format!("deny:\n    dep: {all}")] {
        let (text, settings) = apply(&mut home, &allow);
        for left in [
            "plugin extra@elsewhere",
            "plugin dep@elsewhere",
            "marketplace unused",
        ] {
            assert!(
                text.contains(&format!("Left out the Claude {left}")),
                "{text}"
            );
        }
        assert!(!settings.contains("elsewhere"), "{settings}");
        assert!(!settings.contains("unused"), "{settings}");
    }
    // Approving the dependency does not approve what it names.
    let (text, settings) = apply(&mut home, &format!("allow:\n    dep: {all}"));
    assert!(text.contains("plugin extra@elsewhere"), "{text}");
    assert!(text.contains("plugin dep@elsewhere"), "{text}");
    assert!(!settings.contains("extra@elsewhere"), "{settings}");
    let (text, settings) = apply(
        &mut home,
        &format!("allow:\n    dep: {all}\n    extra@elsewhere: {all}"),
    );
    assert!(!text.contains("plugin extra@elsewhere"), "{text}");
    assert!(text.contains("plugin dep@elsewhere"), "{text}");
    assert!(settings.contains("extra@elsewhere"), "{text}\n{settings}");
    assert!(!settings.contains("dep@elsewhere"), "{settings}");
    // What is approved is the plugin the settings will name.
    let official = "extra@claude-plugins-official";
    home.write(
        ".claude/plugins/installed_plugins.json",
        &json!({"version": 2, "plugins": {official: [{"scope": "user", "installPath": home.dir.join("extra"), "version": "1.0.0"}]}})
            .to_string(),
    );
    let mut both = installed.clone();
    both["plugins"][official] = scoped("extra");
    home.write(
        "project/.claude/plugins/installed_plugins.json",
        &both.to_string(),
    );
    let (text, settings) = apply(
        &mut home,
        &format!("allow:\n    dep: {all}\n    extra@elsewhere: {all}"),
    );
    assert!(text.contains("plugin extra@elsewhere"), "{text}");
    assert!(!settings.contains(official), "{settings}");
    let allowed = format!("allow:\n    dep: {all}\n    {official}: {all}");
    let (text, settings) = apply(&mut home, &allowed);
    assert!(!text.contains("plugin extra@elsewhere"), "{text}");
    assert!(settings.contains(official), "{text}\n{settings}");
    let denied = format!("{allowed}\n  deny:\n    extra@elsewhere: {all}");
    let (text, _) = apply(&mut home, &denied);
    assert!(text.contains("plugin extra@elsewhere"), "{text}");
}

#[test]
fn a_git_package_of_the_manifest_is_applied_and_locked() {
    let mut home = Home::new("package");
    let commit = home.repository("pkg", &[("skills/one/SKILL.md", &skill("one"))]);
    let url = format!("file://{}", home.dir.join("pkg").display());
    let manifest = format!(
        "name: demo\nversion: 1.0.0\ntargets: [claude]\ndependencies:\n  apm:\n    - git: {url}\n      ref: main\n"
    );
    home.write("project/apm.yml", &manifest);

    let shown = home.unchanged(
        &["apply", "--dry-run"],
        0,
        &["Dry run. Nothing was changed."],
    );
    assert!(shown.contains("SKILL.md"), "{shown}");
    home.ok(&["apply"]);
    let written = home.read("project/.claude/skills/one/SKILL.md").unwrap();
    assert!(written.contains("Say one."));
    let lock = home.read("project/apm.lock.yaml").unwrap();
    assert!(lock.contains(&commit), "{lock}");

    home.write(
        "project/apm.yml",
        &manifest.replace("ref: main", "ref: gone"),
    );
    home.unchanged(&["apply", "--update"], 1, &["gone"]);
}

#[test]
fn a_plugin_is_applied_to_the_home() {
    let mut home = Home::new("home");
    home.write("project/.claude/skills/one/SKILL.md", &skill("one"));
    home.ok(&["scan"]);
    home.ok(&["plugin", "create", "kit"]);
    home.ok(&["plugin", "edit", "kit", "--add", "skill:one"]);
    let one = ".claude/skills/one/SKILL.md";

    for (args, why) in [
        (
            &["apply", "--global"][..],
            "Provide exactly one plugin name",
        ),
        (
            &["apply", "kit", "b", "--global"],
            "accepts exactly one plugin",
        ),
        (&["apply", "nope", "--global"], "Plugin not found: nope"),
    ] {
        home.unchanged(args, 1, &[why]);
    }
    home.unchanged(
        &["apply", "kit", "--global", "--dry-run"],
        0,
        &["machine home"],
    );
    // A file that was there before is asked about, or left alone when nobody can be asked.
    home.write(one, "mine");
    home.unchanged(
        &["apply", "kit", "--global"],
        1,
        &["Apply cancelled", "--on-conflict replace"],
    );
    let question = "What should HarnessTap do?";
    let (text, code) = home.asked(&["apply", "kit", "--global"], &[(question, "Cancel")]);
    assert_eq!(
        (code, home.read(one).as_deref()),
        (1, Some("mine")),
        "{text}"
    );
    // A file HarnessTap did not write is never overwritten, whatever the answer.
    let replace = [(question, "Replace it")];
    let (text, _) = home.asked(&["apply", "kit", "--global"], &replace);
    assert_eq!(home.read(one).as_deref(), Some("mine"), "{text}");
    assert!(text.contains("kit is not a profile plugin"), "{text}");
    // Nor is one it wrote that was changed since.
    std::fs::remove_file(home.dir.join(one)).unwrap();
    home.ok(&["apply", "kit", "--global"]);
    assert!(home.read(one).unwrap().contains("Say one."));
    home.write(one, "changed");
    let text = home.ok(&["apply", "kit", "--global", "--on-conflict", "replace"]);
    assert!(text.contains("you changed it"), "{text}");
    assert_eq!(home.read(one).as_deref(), Some("changed"));
    assert!(home.read(".harnesstap/active-profile.json").is_none());

    let payload = home.json(&["apply", "kit", "--global", "--explain"]);
    assert_eq!(payload["scope"], "global", "{payload}");
    assert_eq!(payload["explain"]["root"]["name"], "kit", "{payload}");
}

#[test]
fn a_conflict_in_the_project_is_asked_about() {
    let mut home = Home::new("conflict");
    let one = ".claude/skills/one/SKILL.md";
    let there = format!("project/{one}");
    home.write(&there, &skill("one"));
    home.ok(&["scan"]);
    home.ok(&["plugin", "create", "kit"]);
    home.ok(&["plugin", "edit", "kit", "--add", "skill:one"]);
    home.write(&there, "mine");

    home.unchanged(&["apply", "kit"], 1, &["Apply cancelled"]);
    let question = "What should HarnessTap do?";
    let keep = [(question, "Keep it as it is")];
    let (text, _) = home.asked(&["apply", "kit"], &keep);
    assert_eq!(home.read(&there).as_deref(), Some("mine"), "{text}");
    // A file HarnessTap did not write is never overwritten, whatever the answer.
    let (text, _) = home.asked(&["apply", "kit"], &[(question, "Replace it")]);
    assert_eq!(home.read(&there).as_deref(), Some("mine"), "{text}");
    std::fs::remove_file(home.dir.join(&there)).unwrap();
    home.ok(&["apply", "kit"]);
    assert!(home.read(&there).unwrap().contains("Say one."));
}

#[test]
fn a_server_is_added_to_the_manifest_only_when_the_apply_goes_through() {
    let mut home = Home::new("mcp");
    home.write(
        "project/apm.yml",
        "name: demo\nversion: 1.0.0\ntargets: [claude]\n",
    );
    // The registry does not answer here.
    let manifest = home.read("project/apm.yml");
    let install = ["install", "--mcp", "io.example/server"];
    for args in [&install[..], &[&install[..], &["--dry-run"]].concat()] {
        let (text, code) = home.run(args);
        assert_eq!(
            (code, home.read("project/apm.yml")),
            (1, manifest.clone()),
            "{text}"
        );
        assert!(home.read("project/apm.lock.yaml").is_none());
    }
}

#[test]
fn a_sync_installs_what_a_plugin_depends_on() {
    let mut home = Home::with_pin("sync");
    let sync = ["resource", "sync", "plugin:tool@market"];
    let dry = [&sync[..], &["--dry-run"]].concat();
    home.unchanged(&dry, 0, &["1 stale", "install path not found"]);
    home.unchanged(
        &[&dry[..], &["--check"]].concat(),
        1,
        &["1 linked resource is stale."],
    );
    for (selector, says) in [
        ("plugin:x@nowhere", "marketplace nowhere is not configured."),
        ("plugin:x@market", "marketplace market is not configured."),
        ("skill:none", "Resource not found: \"skill:none\"."),
    ] {
        home.unchanged(&["resource", "sync", selector], 1, &[says]);
    }
    home.unchanged(
        &["resource", "sync", "--on-conflict", "x"],
        1,
        &["Invalid --on-conflict value: x."],
    );
    home.unchanged(
        &["resource", "sync", "--format", "x"],
        1,
        &["Invalid --format"],
    );

    // A marketplace a plugin declares is named, never added.
    home.unchanged(
        &sync,
        1,
        &["marketplace market is not configured (", " says it is at /"],
    );
    home.add_marketplace();
    let text = home.ok(&sync);
    assert!(text.contains("Checked 2 resources"), "{text}");
    let known = home.marketplaces();
    assert!(!known.contains("nowhere"), "{known}");
    home.unchanged(
        &["resource", "sync", "plugin:x@market"],
        1,
        &["Plugin x not found in marketplace market"],
    );
    let again = home.json(&["resource", "sync"]);
    assert_eq!(again["unchanged"][0]["name"], "one", "{again}");
    assert_eq!(again.get("failed"), None, "{again}");
}

#[test]
fn a_sync_replaces_a_definition_only_when_told() {
    let mut home = Home::with_pin("sync-changed");
    home.add_marketplace();
    home.ok(&["resource", "sync", "plugin:tool@market"]);
    let db = home.dir.join(".harnesstap/harnesstap.db");
    let content = || -> String {
        let db = rusqlite::Connection::open(&db).unwrap();
        let sql = "SELECT content FROM resources WHERE type = 'skill' AND name = 'one'";
        db.query_row(sql, [], |row| row.get(0)).unwrap()
    };
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE resources SET content = 'mine', content_hash = 'x' WHERE type = 'skill' AND name = 'one'",
            [],
        )
        .unwrap();
    home.unchanged(&["resource", "sync"], 1, &["Resource conflict"]);
    home.ok(&["resource", "sync", "--on-conflict", "skip"]);
    assert_eq!(content(), "mine");
    home.unchanged(
        &["resource", "sync", "--overwrite", "--dry-run"],
        0,
        &["updated"],
    );
    home.ok(&["resource", "sync", "--overwrite"]);
    assert!(content().contains("Say one."), "{}", content());
}

/// A marketplace plugin whose source is `./`: the plugin lives at the marketplace root.
/// Catalog plugins such as `andrej-karpathy-skills@karpathy-skills` use that shape.
#[test]
fn a_root_marketplace_plugin_installs_at_the_pinned_version() {
    let mut home = Home::new("root-pin");
    let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "guidelines", "source": "./", "version": "1.0.0"}
    ]});
    let plugin = json!({"name": "guidelines", "version": "1.0.0"}).to_string();
    home.repository(
        "market-repo",
        &[
            (".claude-plugin/marketplace.json", &list.to_string()),
            (".claude-plugin/plugin.json", &plugin),
            ("skills/one/SKILL.md", &skill("one")),
        ],
    );
    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "plugin",
        "edit",
        "work",
        "--add",
        "plugin:guidelines@market",
        "--version",
        "1.0.0",
    ]);
    let url = format!("file://{}", home.dir.join("market-repo").display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(
        text.contains("Installed plugin guidelines@market 1.0.0"),
        "{text}"
    );
}

/// The marketplace head moved past the pin: 1.6.3 walked git history for the old version.
#[test]
fn a_pinned_version_is_taken_from_marketplace_history() {
    let mut home = Home::new("history-pin");
    let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "tool", "source": "./plugins/tool", "version": "1.0.0"}
    ]});
    let plugin = |version: &str| json!({"name": "tool", "version": version}).to_string();
    home.repository(
        "market-repo",
        &[
            (".claude-plugin/marketplace.json", &list.to_string()),
            ("plugins/tool/.claude-plugin/plugin.json", &plugin("1.0.0")),
            ("plugins/tool/skills/one/SKILL.md", &skill("one")),
        ],
    );
    let repo = home.dir.join("market-repo");
    let newer = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "tool", "source": "./plugins/tool", "version": "2.0.0"}
    ]});
    home.write(
        "market-repo/.claude-plugin/marketplace.json",
        &newer.to_string(),
    );
    home.write(
        "market-repo/plugins/tool/.claude-plugin/plugin.json",
        &plugin("2.0.0"),
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "2"]);

    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "plugin",
        "edit",
        "work",
        "--add",
        "plugin:tool@market",
        "--version",
        "1.0.0",
    ]);
    let url = format!("file://{}", repo.display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(
        text.contains("Installed plugin tool@market 1.0.0"),
        "{text}"
    );
    let cached = home.dir.join(
        ".harnesstap/cache/packages/host-plugin/market/tool/1.0.0/.claude-plugin/plugin.json",
    );
    let manifest = std::fs::read_to_string(&cached).unwrap_or_default();
    assert!(manifest.contains("\"1.0.0\""), "{manifest}");
}

/// An MCP server of an installed plugin needs `~/.harnesstap/plugin-data/<name>`. Apply makes it
/// before generateFiles, which itself stays read-only.
#[test]
fn apply_makes_the_plugin_data_folder_an_mcp_server_needs() {
    let mut home = Home::new("plugin-data");
    let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "docs", "source": "./plugins/docs", "version": "1.0.0"}
    ]});
    let plugin = json!({"name": "docs", "version": "1.0.0"}).to_string();
    let mcp = json!({"mcpServers": {"docs": {
        "command": "node",
        "args": ["${PLUGIN_ROOT}/server.js"],
        "env": {"DATA": "${PLUGIN_DATA}"}
    }}})
    .to_string();
    home.repository(
        "market-repo",
        &[
            (".claude-plugin/marketplace.json", &list.to_string()),
            ("plugins/docs/.claude-plugin/plugin.json", &plugin),
            ("plugins/docs/.mcp.json", &mcp),
            ("plugins/docs/server.js", "console.log('docs')\n"),
        ],
    );
    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "plugin",
        "edit",
        "work",
        "--add",
        "plugin:docs@market",
        "--version",
        "1.0.0",
    ]);
    let url = format!("file://{}", home.dir.join("market-repo").display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(!text.contains("data folder of the plugin"), "{text}");
    assert!(
        home.dir.join(".harnesstap/plugin-data/docs").is_dir(),
        "{text}"
    );
}

/// A host plugin whose files use `${PLUGIN_DATA}` is copied on apply. Recording
/// `plugin-data/<name>` must use the apply connection: a second connection waits on
/// the project-apply write lock and fails with "database is locked" on a fresh HOME.
#[test]
fn first_apply_records_a_host_plugin_data_folder_without_locking() {
    let mut home = Home::new("plugin-data-lock");
    home.harnesstap_home = true;
    let ht = home.dir.join(".harnesstap");
    // Serializers still open the process environment's database today; point it at this HOME
    // so the first apply hits the same file the apply connection holds.
    let previous_home = std::env::var("HOME").ok();
    let previous_ht = std::env::var("HARNESSTAP_HOME").ok();
    unsafe {
        std::env::set_var("HOME", &home.dir);
        std::env::set_var("HARNESSTAP_HOME", &ht);
    }
    // Marketplace name and plugin.json name differ, as with chrome-devtools-mcp /
    // chrome-devtools: apply records the package folder first, then host-plugin emit
    // records the manifest name on a second connection.
    let list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "docs-mcp", "source": "./plugins/docs-mcp", "version": "1.0.0"}
    ]});
    let plugin = json!({
        "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
        "name": "docs",
        "version": "1.0.0"
    })
    .to_string();
    let mcp = json!({"mcpServers": {"docs": {
        "command": "node",
        "args": ["${PLUGIN_ROOT}/server.js"],
        "env": {"DATA": "${PLUGIN_DATA}"}
    }}})
    .to_string();
    home.repository(
        "market-repo",
        &[
            (".claude-plugin/marketplace.json", &list.to_string()),
            ("plugins/docs-mcp/plugin.json", &plugin),
            ("plugins/docs-mcp/.claude-plugin/plugin.json", &plugin),
            ("plugins/docs-mcp/.mcp.json", &mcp),
            ("plugins/docs-mcp/server.js", "console.log('docs')\n"),
        ],
    );
    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "plugin",
        "edit",
        "work",
        "--add",
        "plugin:docs-mcp@market",
        "--version",
        "1.0.0",
    ]);
    let url = format!("file://{}", home.dir.join("market-repo").display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let (text, code) = home.run(&["apply", "work", "--yes"]);
    unsafe {
        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_ht {
            Some(value) => std::env::set_var("HARNESSTAP_HOME", value),
            None => std::env::remove_var("HARNESSTAP_HOME"),
        }
    }
    assert_eq!(code, 0, "{text}");
    assert!(
        !text.contains("database is locked"),
        "first apply locked the library:\n{text}"
    );
    assert!(
        home.dir.join(".harnesstap/plugin-data/docs").is_dir(),
        "{text}"
    );
    let db = rusqlite::Connection::open(home.dir.join(".harnesstap/harnesstap.db")).unwrap();
    let recorded: String = db
        .query_row(
            "SELECT path FROM plugin_data_dirs WHERE plugin_name = 'docs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        recorded,
        home.dir
            .join(".harnesstap/plugin-data/docs")
            .to_string_lossy()
    );
}

/// The plugin lived at the marketplace root when the pin was published, then moved
/// into a subdirectory. The tag still holds the old tree.
#[test]
fn a_pin_resolves_when_the_plugin_moved_from_the_marketplace_root() {
    let mut home = Home::new("moved-pin");
    let old_list = json!({"name": "market", "owner": {"name": "o"}, "plugins": [
        {"name": "tool", "source": "./", "version": "1.0.0"}
    ]});
    home.repository(
        "market-repo",
        &[
            (".claude-plugin/marketplace.json", &old_list.to_string()),
            (
                ".claude-plugin/plugin.json",
                &json!({"name": "tool", "version": "1.0.0"}).to_string(),
            ),
            ("skills/one/SKILL.md", &skill("one")),
        ],
    );
    let repo = home.dir.join("market-repo");
    git(&repo, &["tag", "v1.0.0"]);
    std::fs::create_dir_all(repo.join("plugins/tool/.claude-plugin")).unwrap();
    std::fs::rename(
        repo.join(".claude-plugin/plugin.json"),
        repo.join("plugins/tool/.claude-plugin/plugin.json"),
    )
    .unwrap();
    std::fs::create_dir_all(repo.join("plugins/tool/skills")).unwrap();
    std::fs::rename(
        repo.join("skills/one"),
        repo.join("plugins/tool/skills/one"),
    )
    .unwrap();
    home.write(
        "market-repo/.claude-plugin/marketplace.json",
        &json!({"name": "market", "owner": {"name": "o"}, "plugins": [
            {"name": "tool", "source": "./plugins/tool", "version": "2.0.0"}
        ]})
        .to_string(),
    );
    home.write(
        "market-repo/plugins/tool/.claude-plugin/plugin.json",
        &json!({"name": "tool", "version": "2.0.0"}).to_string(),
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "--quiet", "-m", "moved"]);

    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "plugin",
        "edit",
        "work",
        "--add",
        "plugin:tool@market",
        "--version",
        "1.0.0",
    ]);
    let url = format!("file://{}", repo.display());
    home.ok(&["marketplace", "add", &url, "--name", "market"]);
    let text = home.ok(&["apply", "work", "--yes"]);
    assert!(
        text.contains("Installed plugin tool@market 1.0.0"),
        "{text}"
    );
}

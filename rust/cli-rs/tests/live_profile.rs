//! `profile add-resource` … `detach`, `profile duplicate` and `resource directories` on a home of
//! their own: what each prints, writes and refuses.

use std::path::Path;

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::Value;

struct Home(String);

impl Host for Home {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.0.clone()),
            "PATH" => return std::env::var("PATH").ok(),
            "NO_COLOR" | "CI" | "HARNESSTAP_NO_INTERACTIVE" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "HARNESSTAP_TELEMETRY" => "0",
            "TERM" => "dumb",
            "HARNESSTAP_CLOUD_URL" => "http://127.0.0.1:9",
            _ => return None,
        };
        Some(value.to_string())
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        Some(self.0.clone())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("ht-live-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir.canonicalize().unwrap().to_string_lossy().into_owned())
    }

    fn write(&self, path: &str, text: &str) {
        let full = Path::new(&self.0).join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(Path::new(&self.0).join(path)).unwrap()
    }

    /// Runs `ht <args>`: stdout, stderr and the exit code.
    fn run(&mut self, args: &[&str]) -> (String, String, u8) {
        let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        match cli_rs::run(self, "ht", &argv, "0.0.0") {
            Outcome::Original => panic!("{args:?} is handed back"),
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

    /// The stdout of a run that succeeds.
    fn ok(&mut self, args: &[&str]) -> String {
        let (stdout, stderr, code) = self.run(args);
        assert_eq!(code, 0, "{args:?}\n{stdout}{stderr}");
        stdout
    }

    /// What a run that fails prints.
    fn refused(&mut self, args: &[&str]) -> String {
        let (stdout, stderr, code) = self.run(args);
        assert_eq!(code, 1, "{args:?}\n{stdout}{stderr}");
        stdout + &stderr
    }

    fn json(&mut self, args: &[&str]) -> Value {
        let args = [args, &["--format", "json"]].concat();
        serde_json::from_str(&self.ok(&args)).unwrap()
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SKILL: &str = ".claude/skills/hello/SKILL.md";
const TEXT: &str = "---\nname: hello\ndescription: Says hello\n---\nSay hello.\n";

fn with_profile(name: &str) -> Home {
    let mut home = Home::new(name);
    home.write(SKILL, TEXT);
    home.ok(&["harness", "set", "--harnesses", "claude-code"]);
    home.ok(&["profile", "create", "work"]);
    home.ok(&[
        "profile",
        "add-resource",
        "work",
        "--selector",
        "skill:hello",
        "--scope",
        "home",
    ]);
    home
}

#[test]
fn a_live_file_is_added_committed_compared_and_restored() {
    let mut home = with_profile("file");
    let file = ["--path", SKILL, "--scope", "home"];
    let on_file = |verb: &'static str| [&["profile", verb, "work"], &file[..]].concat();

    home.write(SKILL, &TEXT.replace("Say hello.", "Say hi."));
    let diff = home.ok(&on_file("file-diff"));
    assert!(diff.contains("-Say hi.\n+Say hello."), "{diff}");

    // Nobody can be asked, and nothing said yes.
    let refusal = home.refused(&on_file("restore-file"));
    assert!(refusal.contains("Pass -y to confirm."), "{refusal}");
    assert!(home.read(SKILL).contains("Say hi."));

    home.ok(&[&on_file("restore-file")[..], &["-y"]].concat());
    assert_eq!(home.read(SKILL), TEXT);
    assert!(
        home.ok(&on_file("file-diff"))
            .contains("(no content differences)")
    );

    home.write(SKILL, &TEXT.replace("Say hello.", "Say hey."));
    home.ok(&on_file("commit-resource"));
    let kept = home.json(&on_file("file-diff"));
    assert_eq!(kept["expected"], kept["current"]);
    assert!(kept["expected"].as_str().unwrap().contains("Say hey."));
}

#[test]
fn a_removed_resource_leaves_the_profile_once_confirmed() {
    let mut home = with_profile("remove");
    let remove = [
        "profile",
        "remove-resource",
        "work",
        "--selector",
        "skill:hello",
    ];
    assert!(home.refused(&remove).contains("Pass -y to confirm."));
    assert!(
        home.json(&["profile", "show", "work"])
            .to_string()
            .contains("hello")
    );
    let said = home.ok(&[&remove[..], &["-y"]].concat());
    assert!(
        said.contains("Removed skill:hello from profile work."),
        "{said}"
    );
    assert!(
        !home
            .json(&["profile", "show", "work"])
            .to_string()
            .contains("\"hello\"")
    );
}

#[test]
fn missing_arguments_are_named() {
    let mut home = with_profile("args");
    for (args, missing) in [
        (
            &[
                "add-resource",
                "work",
                "--selector",
                "hello",
                "--scope",
                "home",
            ][..],
            "selector",
        ),
        (
            &["add-all-resources", "work", "--scope", "project"],
            "project",
        ),
        (&["commit-resource", "work", "--scope", "home"], "path"),
    ] {
        let refusal = home.refused(&[&["profile"], args].concat());
        let want = format!("missing required argument '{missing}'");
        assert!(refusal.contains(&want), "{args:?}: {refusal}");
    }
}

/// A path that leaves the home, by `..` or through a link, is not read or written.
#[test]
fn a_path_outside_the_scope_is_refused() {
    let mut home = with_profile("outside");
    let outside = format!("{}-outside", home.0);
    std::fs::create_dir_all(&outside).unwrap();
    let secret = format!("{outside}/SKILL.md");
    std::fs::write(&secret, "outside").unwrap();
    let up = format!("../{}/SKILL.md", outside.rsplit('/').next().unwrap());
    let mut at = |path: &str| {
        for verb in ["restore-file", "commit-resource", "file-diff"] {
            let mut args = vec!["profile", verb, "work", "--path", path, "--scope", "home"];
            if verb == "restore-file" {
                args.push("-y");
            }
            let refusal = home.refused(&args);
            assert!(refusal.contains("Error: "), "{refusal}");
        }
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), "outside");
    };
    at(&up);
    at(&secret);
    let folder = format!("{}/.claude/skills/hello", home.0);
    std::fs::remove_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();
    let args = ["profile", "restore-file", "work", "--path", SKILL];
    home.run(&[&args[..], &["--scope", "home", "-y"]].concat());
    let kept = std::fs::read_to_string(&secret).unwrap();
    std::fs::remove_dir_all(&outside).unwrap();
    assert_eq!(kept, "outside");
}

#[test]
fn a_duplicate_follows_its_source_until_detached() {
    let mut home = with_profile("copy");
    let made = home.json(&["profile", "duplicate", "work", "mine"]);
    assert_eq!(made["mode"], "inherit");
    let again = home.refused(&["profile", "duplicate", "work", "mine"]);
    assert!(
        again.contains("ht profile duplicate work <name>"),
        "{again}"
    );
    let copy = home.json(&["profile", "duplicate", "work", "apart", "--copy"]);
    assert_eq!(copy["mode"], "copy");

    let detached = home.json(&["profile", "detach", "mine"]);
    assert_eq!(detached["materialized"], 1);
    assert_eq!(detached["upstream"]["kind"], "fork");
    let shown = home.json(&["profile", "show", "mine"]).to_string();
    assert!(shown.contains("hello"), "{shown}");
    let again = home.refused(&["profile", "detach", "mine"]);
    assert!(again.contains("there is nothing to detach"), "{again}");
    assert!(
        home.refused(&["profile", "detach", "nope"])
            .contains("Plugin not found: nope")
    );
}

#[test]
fn a_folder_is_tracked_rescanned_and_dropped() {
    let mut home = Home::new("folders");
    home.write(&format!("shared/{SKILL}"), TEXT);
    let added = home.json(&["resource", "directories", "add", "shared"]);
    assert_eq!(added["directory"]["path"], format!("{}/shared", home.0));
    assert_eq!(added["imported_count"], 1);
    let again = home.refused(&["resource", "directories", "add", "shared"]);
    assert!(again.contains("Directory already tracked"), "{again}");

    let listed = home.json(&["resource", "directories", "list"]);
    assert_eq!(listed.as_array().unwrap().len(), 2);
    let table = home.ok(&["resource", "directories", "list"]);
    assert!(table.contains("2 tracked directories"), "{table}");
    assert!(
        home.ok(&["resource", "directories", "rescan"])
            .contains("Rescanned 2 directories")
    );

    let gone = home.json(&["resource", "directories", "remove", "shared"]);
    assert_eq!(gone["removed"], true);
    let again = home.refused(&["resource", "directories", "remove", "shared"]);
    assert!(again.contains("Directory not tracked"), "{again}");
    assert_eq!(home.read(&format!("shared/{SKILL}")), TEXT);
}

/// A shared config is committed whole: what it holds joins the profile, what it lost leaves.
#[test]
fn a_shared_config_is_committed_whole() {
    let mut home = with_profile("shared");
    let servers = |names: &[&str]| {
        let entries: Vec<String> = names
            .iter()
            .map(|n| format!(r#""{n}":{{"command":"{n}"}}"#))
            .collect();
        format!(r#"{{"mcpServers":{{{}}}}}"#, entries.join(","))
    };
    let commit = ["profile", "commit-resource", "work", "--scope", "home"];
    let commit = [&commit[..], &["--path", ".claude.json"]].concat();
    home.write(".claude.json", &servers(&["one", "two"]));
    assert_eq!(home.json(&commit)["resources"].as_array().unwrap().len(), 2);
    home.write(".claude.json", &servers(&["two"]));
    home.ok(&commit);
    let shown = home.json(&["profile", "show", "work"]).to_string();
    assert!(!shown.contains(r#""one""#), "{shown}");
    assert!(shown.contains(r#""two""#), "{shown}");
}

/// Two applied profiles, `work` active and its skill edited since.
fn edited(name: &str) -> Home {
    let mut home = with_profile(name);
    home.ok(&["profile", "create", "other"]);
    // The file is HarnessTap's only when an apply writes it.
    std::fs::remove_file(Path::new(&home.0).join(SKILL)).unwrap();
    home.ok(&["profile", "use", "work"]);
    home.write(SKILL, &TEXT.replace("Say hello.", "Say hi."));
    home
}

#[test]
fn unsaved_changes_are_saved_to_the_profile_left() {
    let mut home = edited("save");
    let refusal = home.refused(&["profile", "use", "other"]);
    assert!(
        refusal.contains("\"work\" has 1 unsaved change."),
        "{refusal}"
    );
    assert!(home.read(SKILL).contains("Say hi."));

    let said = home.ok(&["profile", "use", "other", "--changes", "save"]);
    assert!(said.contains("Saved 1 change to \"work\"."), "{said}");
    // A changed file is not removed; the profile holds it too.
    assert!(said.contains("Kept 1 file"), "{said}");
    std::fs::remove_file(Path::new(&home.0).join(SKILL)).unwrap();
    home.ok(&["profile", "use", "work"]);
    assert!(home.read(SKILL).contains("Say hi."));
}

#[test]
fn unsaved_changes_are_stashed_and_come_back() {
    let mut home = edited("stash");
    let said = home.ok(&["profile", "use", "other", "--changes", "stash"]);
    assert!(
        said.contains("Stashed 1 change. Bring it back with"),
        "{said}"
    );
    assert!(!Path::new(&home.0).join(SKILL).exists(), "{said}");

    let listed = home.ok(&["profile", "stash", "list"]);
    assert!(listed.contains("stash@{0}: work ("), "{listed}");
    // An option typed after the subcommand counts.
    let would = home.ok(&["profile", "stash", "pop", "--dry-run"]);
    assert!(would.contains(SKILL) && !Path::new(&home.0).join(SKILL).exists());
    home.ok(&["profile", "stash", "apply"]);
    assert!(home.read(SKILL).contains("Say hi."));
    let popped = home.json(&["profile", "stash", "pop"]);
    assert_eq!(popped["removed"], true);
    assert_eq!(
        home.json(&["profile", "stash", "ls"])["entries"],
        serde_json::json!([])
    );
    assert!(
        home.refused(&["profile", "stash", "pop"])
            .contains("No stashed profile")
    );
}

/// What cannot be saved or stashed stops the switch before it is replaced.
#[test]
fn a_change_that_cannot_be_kept_stops_the_switch() {
    let mut home = edited("lost");
    let path = Path::new(&home.0).join(SKILL);
    let bytes = [TEXT.as_bytes(), &[0xff, 0xfe]].concat();
    std::fs::write(&path, &bytes).unwrap();
    home.refused(&["profile", "use", "other", "--changes", "stash"]);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let shown = home.json(&["profile", "list"]).to_string();
    assert!(shown.contains("work"), "{shown}");
}

#[test]
fn untracked_resources_are_stashed() {
    let mut home = with_profile("untracked");
    assert!(
        home.refused(&["profile", "stash"])
            .contains("No active profile")
    );
    home.ok(&["profile", "use", "work"]);
    let extra = ".claude/skills/extra/SKILL.md";
    home.write(extra, &TEXT.replace("hello", "extra"));
    let would = home.ok(&["profile", "stash", "--dry-run"]);
    assert!(
        would.contains("Would stash 1 change from \"work\"."),
        "{would}"
    );
    assert!(home.read(extra).contains("extra"));
    let said = home.ok(&["profile", "stash"]);
    assert!(
        said.contains("Stashed 1 untracked resource for profile work."),
        "{said}"
    );
    assert!(!Path::new(&home.0).join(extra).exists() && Path::new(&home.0).join(SKILL).exists());
    home.ok(&["profile", "stash", "pop"]);
    assert!(home.read(extra).contains("extra"));
    let refusal = home.refused(&["profile", "stash", "pop", "--on-conflict", "never"]);
    assert!(
        refusal.contains("Invalid --on-conflict value: never."),
        "{refusal}"
    );
}

#[test]
fn a_profile_is_created_from_each_source_and_a_preview_writes_nothing() {
    let mut home = with_profile("create");
    home.ok(&["plugin", "create", "kit"]);
    home.write(
        "work/.claude/skills/there/SKILL.md",
        &TEXT.replace("hello", "there"),
    );

    let names = |home: &mut Home| home.ok(&["profile", "list", "--format", "json"]);
    let before = names(&mut home);
    for source in [
        &[
            "--compose",
            "--plugins",
            "kit",
            "--resources",
            "skill:hello",
        ][..],
        &["--from-home"],
        &["--from-project", "work"],
    ] {
        for look in ["--preview", "--dry-run"] {
            let shown = home.ok(&[&["profile", "create", "next"], source, &[look]].concat());
            assert!(shown.contains("Would create profile next from"), "{shown}");
        }
    }
    assert_eq!(names(&mut home), before);

    let composed = home.json(&[
        "profile",
        "create",
        "composed",
        "--compose",
        "--plugins",
        "kit",
        "--resources",
        "skill:hello",
    ]);
    assert_eq!(composed["profile"]["name"], "composed");
    let shown = home.ok(&["profile", "create", "there", "--from-project", "work"]);
    assert!(
        shown.contains("Created profile there • 1 imported"),
        "{shown}"
    );
    assert!(
        shown.contains("Switch to it with ht profile use there"),
        "{shown}"
    );

    for (args, why) in [
        (&["bad", "--compose"][..], "at least one plugin or resource"),
        (
            &["bad", "--compose", "--plugins", "nope"],
            "Plugin not found: nope",
        ),
        (&["bad", "--from-home", "--compose"], "Pass only one of"),
        (
            &["bad", "--from-home", "--on-conflict", "prompt"],
            "Use skip or replace.",
        ),
        (&["bad", "--harness", "nope"], "nope"),
        (&["bad", "--use", "--on-conflict-use", "nope"], "nope"),
        (&["a/b"], "isn't a valid profile name"),
        (&["empty"], "reserved profile name"),
    ] {
        let refusal = home.refused(&[&["profile", "create"], args].concat());
        assert!(refusal.contains(why), "{args:?}: {refusal}");
    }
    assert!(!names(&mut home).contains("\"bad\""));
}

#[test]
fn a_profile_created_from_the_cli_has_its_installed_plugins() {
    let mut home = Home::new("create-installed");
    home.ok(&["harness", "set", "--harnesses", "claude-code"]);
    home.write(".claude/CLAUDE.md", "Be kind\n");
    let dir = ".claude/plugins/cache/mk/alpha/1.0.0";
    home.write(
        &format!("{dir}/.claude-plugin/plugin.json"),
        r#"{"name":"alpha"}"#,
    );
    home.write(
        &format!("{dir}/skills/alpha-mk/SKILL.md"),
        "---\nname: alpha-mk\ndescription: d\n---\nDo it\n",
    );
    let installed = format!(
        r#"{{"version":2,"plugins":{{"alpha@mk":[{{"scope":"user","installPath":"{}/{}","version":"1.0.0"}}]}}}}"#,
        home.0, dir
    );
    home.write(".claude/plugins/installed_plugins.json", &installed);

    let created = home.ok(&["profile", "create", "snap", "--from-home"]);
    assert!(created.contains("Created profile snap"), "{created}");
    let preview = home.json(&["profile", "preview", "snap"]);
    assert_eq!(preview["missing_plugins"], Value::Null, "{preview}");
    assert_eq!(preview["warning"], Value::Null, "{preview}");
    let plugins = home.json(&["plugin", "list", "--local-only"]);
    let names: Vec<&str> = plugins
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|plugin| plugin["name"].as_str())
        .collect();
    assert!(names.contains(&"alpha"), "{plugins}");
}

#[test]
fn a_created_profile_is_applied_then_deleted() {
    let mut home = with_profile("create-use");
    home.write(
        "pack/skills/extra/SKILL.md",
        &TEXT.replace("hello", "extra"),
    );
    let create = ["profile", "create", "packed", "--from", "./pack", "--all"];

    let shown = home.ok(&[&create[..], &["--dry-run"]].concat());
    assert!(
        shown.contains("would create profile packed with 1 skill"),
        "{shown}"
    );
    assert!(
        home.refused(&["profile", "show", "packed"])
            .contains("packed")
    );

    let applied = home.json(&[&create[..], &["--use"]].concat());
    assert_eq!(applied["apply"]["profile_name"], "packed", "{applied}");
    assert!(
        home.read(".claude/skills/extra/SKILL.md")
            .contains("Say extra.")
    );
    let shown = home.ok(&["profile", "create", "packed"]);
    assert!(shown.contains("already active and in sync"), "{shown}");

    // A change of the active profile is not overwritten.
    home.write(
        ".claude/skills/extra/SKILL.md",
        &TEXT.replace("Say hello.", "Mine."),
    );
    let refusal = home.refused(&["profile", "create", "other", "--use"]);
    assert!(refusal.contains("unsaved change"), "{refusal}");
    assert!(!refusal.contains("--changes"), "{refusal}");
    assert!(home.read(".claude/skills/extra/SKILL.md").contains("Mine."));

    let shown = home.ok(&["profile", "delete", "packed"]);
    assert!(shown.contains("Demoted profile packed"), "{shown}");
    assert!(shown.contains("Cleared active profile pointer."), "{shown}");
    assert!(shown.contains("ht plugin delete packed"), "{shown}");
    assert!(home.ok(&["plugin", "list"]).contains("packed"));
    assert!(
        home.refused(&["profile", "delete", "packed"])
            .contains("not tagged as a profile")
    );
    let deleted = home.json(&["profile", "delete", "other", "--plugin"]);
    assert_eq!(deleted["plugin_deleted"], true);
    assert!(!home.ok(&["plugin", "list"]).contains("other"));
}

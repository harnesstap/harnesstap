//! The questions a run asks for what its arguments leave out, answered by the test.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::Value;

struct Home {
    dir: String,
    /// The questions to come and their answers; `None` for a run nobody watches.
    answers: Option<RefCell<VecDeque<(String, String)>>>,
}

impl Host for Home {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.dir.clone()),
            "PATH" => return std::env::var("PATH").ok(),
            "NO_COLOR" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "HARNESSTAP_TELEMETRY" => "0",
            "TERM" => "dumb",
            "HARNESSTAP_CLOUD_URL" => "http://127.0.0.1:9",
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
        Some(self.dir.clone())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("ht-ask-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut home = Home {
            dir: dir.canonicalize().unwrap().to_string_lossy().into_owned(),
            answers: None,
        };
        for skill in ["hello", "bye"] {
            let text = format!("---\nname: {skill}\ndescription: Says {skill}\n---\nSay it.\n");
            let path = Path::new(&home.dir).join(format!(".claude/skills/{skill}/SKILL.md"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        home.ok(&["harness", "set", "--harnesses", "claude-code"]);
        home.ok(&["scan"]);
        home.ok(&["plugin", "create", "tools"]);
        home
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

    /// What a run that nobody watches prints.
    fn ok(&mut self, args: &[&str]) -> String {
        self.answers = None;
        let (text, code) = self.run(args);
        assert_eq!(code, 0, "{args:?}\n{text}");
        text
    }

    fn json(&mut self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ok(&[args, &["--format", "json"]].concat())).unwrap()
    }

    /// Runs `args` on a terminal, where exactly these questions are asked in this order.
    fn asked(&mut self, args: &[&str], answers: &[(&str, &str)]) -> (String, u8) {
        let answers = answers.iter().map(|(q, a)| (q.to_string(), a.to_string()));
        self.answers = Some(RefCell::new(answers.collect()));
        let done = self.run(args);
        let left = self.answers.take().unwrap().into_inner();
        assert!(left.is_empty(), "{args:?} did not ask {left:?}\n{done:?}");
        done
    }

    fn contents(&mut self, plugin: &str) -> String {
        self.ok(&["plugin", "show", plugin])
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_missing_name_is_picked_from_the_library() {
    let mut home = Home::new("pick");
    let ask = "Which plugin do you want to show?";
    let (text, code) = home.asked(&["plugin", "show"], &[(ask, "tools@1.0.0")]);
    assert!(code == 0 && text.contains("tools"), "{text}");
    let ask = "Which resource do you want to show?";
    let (text, code) = home.asked(&["resource", "show"], &[(ask, "skill:hello@project")]);
    assert!(code == 0 && text.contains("Says hello"), "{text}");
}

#[test]
fn a_delete_is_confirmed_first() {
    let mut home = Home::new("delete");
    let which = "Which plugin do you want to delete?";
    let held = |home: &mut Home| home.ok(&["plugin", "list"]).contains("tools");
    for answers in [
        &[(which, "<left>")][..],
        &[(which, "tools@1.0.0"), ("Delete tools@1.0.0?", "no")],
        &[(which, "tools@1.0.0"), ("Delete tools@1.0.0?", "<left>")],
    ] {
        home.asked(&["plugin", "delete"], answers);
        assert!(held(&mut home), "{answers:?}");
    }
    let yes = [(which, "tools@1.0.0"), ("Delete tools@1.0.0?", "yes")];
    let (text, code) = home.asked(&["plugin", "delete"], &yes);
    assert_eq!(code, 0, "{text}");
    assert!(!held(&mut home));
}

#[test]
fn a_plugin_holds_what_is_left_checked() {
    let mut home = Home::new("edit");
    let what = "What should the plugin contain?";
    let edit = ["plugin", "edit", "tools"];
    let (text, code) = home.asked(&edit, &[(what, "skill:hello@project|skill:bye@project")]);
    assert_eq!(code, 0, "{text}");
    let text = home.contents("tools");
    assert!(text.contains("hello") && text.contains("bye"), "{text}");

    let (text, _) = home.asked(&edit, &[(what, "<left>")]);
    assert!(home.contents("tools").contains("bye"), "{text}");
    let (text, _) = home.asked(&edit, &[(what, "skill:hello@project|skill:bye@project")]);
    assert!(text.contains("Nothing changed."), "{text}");

    let (text, code) = home.asked(&edit, &[(what, "skill:hello@project")]);
    assert_eq!(code, 0, "{text}");
    let text = home.contents("tools");
    assert!(text.contains("hello") && !text.contains("bye"), "{text}");
}

#[test]
fn the_harnesses_are_checked_in_a_list() {
    let mut home = Home::new("harness");
    let ask = "Which harnesses do you use?";
    let set = ["harness", "set"];
    let registered = |home: &mut Home| home.json(&["harness", "status"]).to_string();
    let before = registered(&mut home);
    home.asked(&set, &[(ask, "<left>")]);
    let (text, code) = home.asked(&set, &[(ask, "")]);
    assert!(
        code == 1 && text.contains("Pick at least one harness."),
        "{text}"
    );
    assert_eq!(registered(&mut home), before);
    let (text, code) = home.asked(&set, &[(ask, "Claude Code|Cursor")]);
    assert_eq!(code, 0, "{text}");
    assert!(registered(&mut home).contains("cursor"));
}

#[test]
fn an_environment_is_created_then_edited_by_questions() {
    let mut home = Home::new("environment");
    let from = "What should the environment start from?";
    let create = ["environment", "create", "staging"];
    home.asked(&create, &[(from, "<left>")]);
    assert!(!home.ok(&["environment", "list"]).contains("staging"));
    let (text, code) = home.asked(&create, &[(from, "Nothing: start empty")]);
    assert_eq!(code, 0, "{text}");

    let what = "What do you want to change?";
    let edit = ["environment", "edit"];
    let set = [
        ("Which environment do you want to edit?", "staging"),
        (what, "Set a variable"),
        ("Variable (KEY=VALUE)", "A=1"),
        (what, "Set the default model"),
        ("Model name", "opus"),
    ];
    home.asked(&edit, &[&set[..], &[(what, "<left>")]].concat());
    let shown = |home: &mut Home| home.json(&["environment", "show", "staging"]).to_string();
    assert!(!shown(&mut home).contains("opus"));
    let (text, code) = home.asked(&edit, &[&set[..], &[(what, "Save")]].concat());
    assert_eq!(code, 0, "{text}");
    let text = shown(&mut home);
    assert!(text.contains("opus") && text.contains("\"A\""), "{text}");
}

#[test]
fn a_publish_list_is_only_replaced_by_another_one() {
    let mut home = Home::new("bindings");
    for catalog in ["acme/one", "acme/two", "acme/three"] {
        home.ok(&["plugin", "catalog", "register", catalog]);
    }
    let bindings = ["plugin", "catalog", "bindings", "tools"];
    home.ok(&[&bindings[..], &["--add", "acme/one"]].concat());
    let before = home.json(&bindings);
    let ask = [&bindings[..], &["--interactive"]].concat();
    let where_to = "Where should it be published?";
    for answer in ["acme/one", "<left>", ""] {
        home.asked(&ask, &[(where_to, answer)]);
        assert_eq!(home.json(&bindings), before, "{answer}");
    }
    // Every catalog of today is a list too: one registered later is not part of it.
    let (text, code) = home.asked(&ask, &[(where_to, "acme/one|acme/two|acme/three")]);
    assert_eq!(code, 0, "{text}");
    home.ok(&["plugin", "catalog", "register", "acme/later"]);
    let after = home.json(&bindings);
    assert!(after.to_string().contains("\"two\""), "{after}");
    assert!(!after["effective"].to_string().contains("later"), "{after}");
}

#[test]
fn an_export_asks_what_goes_in() {
    let mut home = Home::new("export");
    let answers = [
        ("What should be exported?", "Plugin"),
        ("Which plugin do you want to export?", "tools@1.0.0"),
    ];
    let (text, code) = home.asked(&["migrate", "export"], &answers);
    assert_eq!(code, 0, "{text}");
}

#[test]
fn a_plugin_goes_back_only_after_a_yes() {
    let mut home = Home::new("rollback");
    home.ok(&["plugin", "cut", "tools", "--version", "2.0.0"]);
    let versions = home.ok(&["plugin", "versions", "tools"]);
    let args = ["plugin", "rollback", "tools", "--to", "1.0.0"];
    let ask = "Restore tools@1.0.0 onto 2.0.0?";
    let (text, _) = home.asked(&args, &[(ask, "no")]);
    assert!(!text.contains("Rolled back"), "{text}");
    assert_eq!(home.ok(&["plugin", "versions", "tools"]), versions);
    let (text, code) = home.asked(&args, &[(ask, "yes")]);
    assert_eq!(code, 0, "{text}");

    let ask = "Update every plugin that has a newer version?";
    let (text, _) = home.asked(&["plugin", "update", "--all"], &[(ask, "no")]);
    assert!(!text.contains("updated"), "{text}");
}

#[test]
fn a_doctor_without_a_name_asks_which_plugin() {
    let mut home = Home::new("doctor");
    let answers = [("Which plugin do you want to check?", "tools@1.0.0")];
    let (text, _) = home.asked(&["plugin", "doctor"], &answers);
    assert!(text.contains("tools"), "{text}");
}

#[test]
fn a_scan_asks_before_it_replaces_a_stored_resource() {
    let mut home = Home::new("conflict");
    let skill = Path::new(&home.dir).join(".claude/skills/hello/SKILL.md");
    let edited = "---\nname: hello\ndescription: Says it louder\n---\nSay it.\n";
    std::fs::write(&skill, edited).unwrap();
    let held = |home: &mut Home| home.ok(&["resource", "show", "skill:hello"]);
    let before = held(&mut home);
    let ask = "The library has another version of skill hello. How should HarnessTap handle these conflicts?";
    for (answer, changed) in [
        ("Cancel scan", false),
        ("Keep existing library copies", false),
        ("Replace library copies", true),
    ] {
        let (text, _) = home.asked(&["scan"], &[(ask, answer)]);
        assert_eq!(held(&mut home) != before, changed, "{answer} {text}");
    }
    assert!(held(&mut home).contains("Says it louder"));
}

#[test]
fn a_detached_profile_keeps_what_it_showed_of_its_parent() {
    let mut home = Home::new("detach");
    let both = ["skill:hello", "skill:bye"];
    let edit = [
        "plugin", "edit", "tools", "--add", both[0], "--add", both[1],
    ];
    home.ok(&edit);
    home.ok(&["profile", "duplicate", "tools", "mine", "--inherit"]);
    home.ok(&["plugin", "edit", "mine", "--hide", both[1]]);
    let detached = home.json(&["profile", "detach", "mine"]);
    assert_eq!(detached["materialized"], 1, "{detached}");
    assert_eq!(detached["upstream"]["kind"], "fork");
    // What the parent does next no longer shows.
    home.ok(&["plugin", "edit", "tools", "--remove", both[0]]);
    let mine = home.contents("mine");
    assert!(mine.contains("hello") && !mine.contains("bye"), "{mine}");
    home.answers = None;
    let (text, code) = home.run(&["profile", "detach", "mine"]);
    assert!(code == 1 && text.contains("nothing to detach"), "{text}");
}

#[test]
fn a_config_makes_the_default_profile_out_of_the_one_there_is() {
    let pointer = |home: &Home| {
        std::fs::read_to_string(Path::new(&home.dir).join(".harnesstap/active-profile.json"))
    };
    // The earlier name of the default profile, active.
    let mut home = Home::new("rename");
    home.ok(&["profile", "create", "default"]);
    let file = Path::new(&home.dir).join(".harnesstap/active-profile.json");
    std::fs::write(file, r#"{"name":"default"}"#).unwrap();
    home.ok(&["config", "init"]);
    assert!(pointer(&home).unwrap().contains("\"global default\""));
    let profiles = home.json(&["profile", "list"]).to_string();
    assert!(!profiles.contains("\"default\""), "{profiles}");
    // A plugin with that name becomes the profile and keeps its resources.
    let mut home = Home::new("tagged");
    home.ok(&["plugin", "create", "global default"]);
    let edit = ["plugin", "edit", "global default", "--add", "skill:hello"];
    home.ok(&edit);
    home.ok(&["config", "init"]);
    let profiles = home.json(&["profile", "list"]).to_string();
    assert!(profiles.contains("global default"), "{profiles}");
    assert!(home.contents("global default").contains("hello"));
}

#[test]
fn a_table_shows_control_characters_and_keeps_its_columns() {
    let mut home = Home::new("table");
    home.ok(&[
        "plugin",
        "create",
        "wide",
        "--description",
        "日本 \u{1b}[2Jend",
    ]);
    let text = home.ok(&["plugin", "list"]);
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(text.contains("日本 \\u{1b}[2Jend"), "{text}");
}

//! The CLI keeps Node's listing order (`emit_rs::listing`'s default): `ht init` stores
//! `~/.claude/skills` sorted by name, whatever order the file system lists the folder in.

use std::path::Path;

use cli_rs::{Host, Outcome, ProfileNames};

const NAMES: [&str; 6] = ["mango", "zebra", "apple", "quince", "cherry", "xigua"];

struct InHome {
    home: String,
}

impl Host for InHome {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HARNESSTAP_TELEMETRY" | "FORCE_COLOR" => "0",
            "NO_COLOR" | "CI" | "HARNESSTAP_NO_INTERACTIVE" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "TERM" => "dumb",
            "TZ" => "UTC",
            "HOME" => &self.home,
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
        Some(self.home.clone())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

fn raw_listing(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn init_stores_skills_in_byte_order() {
    let root = std::env::temp_dir().join(format!("cli-rs-listing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let skills = home.join(".claude/skills");
    for name in NAMES {
        let dir = skills.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n\nBody.\n"),
        )
        .unwrap();
    }
    let disk = raw_listing(&skills);
    let mut sorted = disk.clone();
    sorted.sort();
    assert_ne!(
        disk, sorted,
        "the file system listed the skills sorted; nothing to tell apart"
    );

    let mut host = InHome {
        home: home.to_string_lossy().into_owned(),
    };
    let args = ["init", "--format", "json"].map(String::from);
    let outcome = cli_rs::run(&mut host, "ht", &args, "0.0.0");
    assert!(
        !matches!(outcome, Outcome::Original),
        "init was handed back"
    );
    let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
    let mut statement = db
        .prepare("SELECT name FROM resources WHERE type = 'skill' ORDER BY rowid")
        .unwrap();
    let stored: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(stored, sorted);
    let _ = std::fs::remove_dir_all(&root);
}

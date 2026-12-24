//! `migrate export` and `migrate import`, from one library to another.

use std::path::{Path, PathBuf};

use cli_rs::{Host, Outcome, ProfileNames};
use serde_json::Value;

/// A folder with the homes `from` and `to`; a command runs in the folder, with one of them.
struct Place {
    dir: PathBuf,
    home: &'static str,
}

impl Host for Place {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.at(self.home)),
            "PATH" => return std::env::var("PATH").ok(),
            "TMPDIR" => return Some(self.at("tmp")),
            "NO_COLOR" | "HARNESSTAP_SKIP_UPDATE_CHECK" => "1",
            "HARNESSTAP_TELEMETRY" => "0",
            "TERM" => "dumb",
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
    fn cwd(&self) -> Option<String> {
        Some(self.at("work"))
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

impl Place {
    fn new(name: &str) -> Place {
        let dir = std::env::temp_dir().join(format!("ht-migrate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["from", "to", "tmp", "work"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        Place { dir, home: "from" }
    }

    fn at(&self, path: &str) -> String {
        self.dir.join(path).to_string_lossy().into_owned()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Runs `args` with the library of `home`: standard output, standard error, the exit code.
    fn run(&mut self, home: &'static str, args: &[&str]) -> (String, String, u8) {
        self.home = home;
        let argv: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let done = match cli_rs::run(self, "ht", &argv, "0.0.0") {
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
            } => (stdout, stderr, code),
        };
        let left = std::fs::read_dir(self.dir.join("tmp")).unwrap().count();
        assert_eq!(left, 0, "{args:?} leaves a temporary folder");
        done
    }

    fn ok(&mut self, home: &'static str, args: &[&str]) -> String {
        let (out, err, code) = self.run(home, args);
        assert_eq!(code, 0, "{args:?}\n{out}{err}");
        out + &err
    }

    fn json(&mut self, home: &'static str, args: &[&str]) -> Value {
        let (out, err, code) = self.run(home, &[args, &["--format", "json"]].concat());
        assert_eq!(code, 0, "{args:?}\n{out}{err}");
        serde_json::from_str(&out).unwrap()
    }

    fn plugins(&mut self, home: &'static str) -> Vec<String> {
        let list = self.json(home, &["plugin", "list"]);
        let list = list.as_array().or(list["plugins"].as_array()).unwrap();
        let name = |p: &Value| p["name"].as_str().unwrap().to_owned();
        list.iter().map(name).collect()
    }

    /// Two plugins in the library of `from`: `tools`, and `more` with the skill `hello`.
    fn filled(name: &str) -> Place {
        let mut place = Place::new(name);
        let skill = "---\nname: hello\ndescription: Says hello\n---\nSay it.\n";
        place.write("work/.claude/skills/hello/SKILL.md", skill);
        for args in [
            &["harness", "set", "--harnesses", "claude-code"][..],
            &["scan"],
            &["plugin", "create", "tools"],
            &["plugin", "create", "more"],
            &["plugin", "edit", "more", "--add", "skill:hello"],
        ] {
            place.ok("from", args);
        }
        std::fs::remove_dir_all(place.dir.join("work/.claude")).unwrap();
        place
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_plugin_goes_to_another_library() {
    let mut place = Place::filled("plugin");
    let (_, err, code) = place.run("from", &["migrate", "export", "--plugin", "more"]);
    assert!(code == 1 && err.contains("unpublished edits"), "{err}");
    place.ok("from", &["plugin", "cut", "more", "--version", "1.1.0"]);
    for (extra, file) in [
        (&[][..], "more"),
        (&["--single-file"], "more.ap.json"),
        (&["--archive"], "more.zip"),
    ] {
        let args = [&["migrate", "export", "--plugin", "more"], extra].concat();
        let text = place.ok("from", &args);
        assert!(text.contains("Exported plugin more"), "{text}");
        assert!(place.dir.join("work").join(file).exists(), "{file}\n{text}");
        let text = place.ok("to", &["migrate", "import", file]);
        assert!(text.contains("Imported plugin more"), "{text}");
        assert!(text.contains("skill 1 of 1"), "{text}");
        // Once more: the library has it.
        let (_, err, code) = place.run("to", &["migrate", "import", file]);
        assert_eq!(code, 1);
        assert!(err.contains("is already in the library"), "{err}");
        assert_eq!(place.plugins("to"), ["more"]);
        std::fs::remove_dir_all(place.dir.join("to")).unwrap();
        std::fs::create_dir(place.dir.join("to")).unwrap();
    }
}

#[test]
fn a_workspace_goes_to_another_library() {
    let mut place = Place::filled("workspace");
    let export = ["migrate", "export", "all.tar.gz", "--workspace"];
    let text = place.ok("from", &export);
    assert!(text.contains("Exported migration archive"), "{text}");
    place.ok("to", &["plugin", "create", "tools"]);
    let text = place.ok("to", &["migrate", "import", "all.tar.gz"]);
    let kept = "tools@1.0.0 is already in the library, which keeps its own.";
    assert!(text.contains(kept), "{text}");
    assert!(text.contains("1 plugin,"), "{text}");
    let mut plugins = place.plugins("to");
    plugins.sort();
    assert_eq!(plugins, ["more", "tools"]);
    let again = place.json("to", &["migrate", "import", "all.tar.gz"]);
    assert_eq!(again["plugins_imported"], 0);
    assert_eq!(again["plugins_kept"].as_array().unwrap().len(), 2);
}

#[test]
fn a_refused_export_writes_nothing() {
    let mut place = Place::filled("refused-export");
    for (args, message) in [
        (&["--plugin", "more,tools"][..], "holds one plugin"),
        (&["--plugin", "nope"], "nope"),
        (&["--resource", "skill:nope"], "nope"),
        (&["--workspace"], "Output path is required"),
        (&["out"], "Specify export scope"),
        (
            &["x.zip", "--plugin", "more", "--single-file"],
            "Choose a package directory",
        ),
    ] {
        let (_, err, code) = place.run("from", &[&["migrate", "export"], args].concat());
        assert_eq!(code, 1, "{args:?}");
        assert!(err.contains(message), "{args:?} {err}");
        let written = std::fs::read_dir(Path::new(&place.dir).join("work")).unwrap();
        assert_eq!(written.count(), 0, "{args:?}");
    }
}

#[test]
fn an_import_leaves_files_out_only_when_told() {
    let mut place = Place::filled("skipped");
    place.write(
        "work/pkg/plugin.json",
        r#"{"name":"pkg","version":"1.0.0"}"#,
    );
    let skill = "---\nname: one\ndescription: One.\n---\nSay it.\n";
    place.write("work/pkg/skills/one/SKILL.md", skill);
    place.write("work/pkg/skills/two/SKILL.md", "---\nname: [\n---\n");
    let before = place.plugins("from");
    let (out, err, code) = place.run("from", &["migrate", "import", "pkg"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("Not imported: 1 file"), "{out}{err}");
    let (out, _, code) = place.run("from", &["migrate", "import", "pkg", "--format", "json"]);
    let refusal: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, refusal["skipped"].as_array().unwrap().len()), (1, 1));
    for args in [&["--workspace"][..], &["--resource"]] {
        let (_, err, code) = place.run("from", &[&["migrate", "import", "pkg"], args].concat());
        assert_eq!(code, 1);
        assert!(err.contains("looks like plugin data"), "{err}");
    }
    let (_, err, code) = place.run("from", &["migrate", "import", "missing.zip"]);
    assert_eq!(code, 1);
    assert!(err.contains("File not found"), "{err}");
    assert_eq!(place.plugins("from"), before);

    let text = place.ok("from", &["migrate", "import", "pkg", "--no-strict"]);
    assert!(text.contains("skipped skills/two"), "{text}");
    assert!(text.contains("1 file not imported"), "{text}");
    assert_eq!(place.plugins("from").len(), before.len() + 1);
}

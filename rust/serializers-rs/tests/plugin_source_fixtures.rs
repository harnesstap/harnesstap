//! Replays the calls `make-plugin-source-fixtures.mjs` recorded against the original's
//! `plugin-source-import.ts` (`scanPluginSource`, `scanPluginSourceForMerge`,
//! `readPluginVersionFromInstallRoot`) over trees rebuilt at the same ROOT and OUTSIDE, with
//! `new Date()` pinned to the recorded time. Results compare as `JSON.stringify` prints them,
//! errors as `${name}: ${message}`. A `Held:` error is accepted only in a tree the recorder
//! marked `mayHold`; every other call must match.

use models_rs::Clock;
use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::plugin_source::{
    read_plugin_version_from_install_root, scan_plugin_source, scan_plugin_source_for_merge,
};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

struct Fixed(String);

impl Clock for Fixed {
    fn now_iso(&self) -> String {
        self.0.clone()
    }
}

fn chmod(path: &str, mode: u32) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

fn build(root: &str, outside: &str, scenario: &Value) {
    for dir in [root, outside] {
        let _ = fs::remove_dir_all(dir);
    }
    for op in scenario["outside"].as_array().unwrap() {
        let path = format!("{outside}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        fs::write(&path, op[2].as_str().unwrap()).unwrap();
    }
    fs::create_dir_all(root).unwrap();
    for op in scenario["tree"].as_array().unwrap() {
        let path = format!("{root}/{}", op[1].as_str().unwrap());
        let parent = Path::new(&path).parent().unwrap();
        match op[0].as_str().unwrap() {
            "dir" => fs::create_dir_all(&path).unwrap(),
            "file" => {
                fs::create_dir_all(parent).unwrap();
                fs::write(&path, op[2].as_str().unwrap()).unwrap();
            }
            "link" => {
                fs::create_dir_all(parent).unwrap();
                symlink(op[2].as_str().unwrap(), &path).unwrap();
            }
            "chmod" => chmod(&path, 0o000),
            other => panic!("unknown op {other}"),
        }
    }
}

fn restore(root: &str, scenario: &Value) {
    for op in scenario["tree"].as_array().unwrap() {
        if op[0] == "chmod" {
            chmod(&format!("{root}/{}", op[1].as_str().unwrap()), 0o755);
        }
    }
}

fn call(f: &str, source: &str, clock: &Fixed) -> Result<Value, String> {
    match f {
        "scanPluginSource" => scan_plugin_source(source, clock).map(Value::from),
        "scanPluginSourceForMerge" => scan_plugin_source_for_merge(source, clock).map(Value::from),
        "readPluginVersionFromInstallRoot" => read_plugin_version_from_install_root(source)
            .map(|v| v.map_or(Value::Null, Value::from)),
        other => panic!("unknown call {other}"),
    }
}

/// The kind of a held error, for the summary.
fn held_kind(error: &str) -> &'static str {
    if error.contains("outside the plugin tree") {
        "a read out of the tree"
    } else if error.contains("loadSpecPackage") {
        "an Agent Plugins package"
    } else if error.contains("JSON.parse") {
        "JSON"
    } else {
        "frontmatter or an agent"
    }
}

#[test]
fn replays_the_recorded_plugin_source_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/plugin-source.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let root = fixture["root"].as_str().unwrap();
    let outside = fixture["outside"].as_str().unwrap();
    let clock = Fixed(fixture["now"].as_str().unwrap().to_owned());
    let (mut checked, mut matched, mut resources) = (0, 0, 0);
    let mut held: BTreeMap<&str, usize> = BTreeMap::new();
    let mut failures = Vec::new();
    for (index, scenario) in fixture["scenarios"].as_array().unwrap().iter().enumerate() {
        build(root, outside, scenario);
        let may_hold = scenario.get("mayHold").is_some();
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let source = c["args"][0].as_str().unwrap();
            let got = call(f, source, &clock);
            checked += 1;
            if let Err(e) = &got
                && e.starts_with(HELD_PREFIX)
            {
                if may_hold {
                    *held.entry(held_kind(e)).or_default() += 1;
                } else if failures.len() < 10 {
                    failures.push(format!(
                        "#{index} {f}({source}): held outside a mayHold tree: {e}"
                    ));
                }
                continue;
            }
            let want = match c.get("error") {
                Some(e) => Err(e.as_str().unwrap().to_owned()),
                None => Ok(emit_rs::json::stringify(&c["result"], "")),
            };
            let got = got.map(|v| emit_rs::json::stringify(&v, ""));
            if got == want {
                matched += 1;
                if f == "scanPluginSource"
                    && let Some(results) = c["result"].as_array()
                {
                    resources += results
                        .iter()
                        .map(|r| r["resources"].as_array().map_or(0, Vec::len))
                        .sum::<usize>();
                }
            } else if failures.len() < 10 {
                failures.push(format!(
                    "#{index} {f}({source}):\n  want {want:?}\n  got  {got:?}"
                ));
            }
        }
        restore(root, scenario);
    }
    for dir in [root, outside] {
        let _ = fs::remove_dir_all(dir);
    }
    println!("{checked} calls, {matched} match ({resources} resources), held: {held:?}");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(matched + held.values().sum::<usize>(), checked);
    assert!(held.len() == 4 && resources > 300);
}

fn tree(root: &str, files: &[(&str, &str)]) {
    let _ = fs::remove_dir_all(root);
    for (path, content) in files {
        let path = format!("{root}/{path}");
        fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

/// A folder linked out of the plugin is held, where the original reads what it points to; the
/// same link pointing inside the plugin reads.
#[test]
fn holds_a_symlinked_folder_out_of_the_plugin() {
    let (root, outside) = (
        "/tmp/ht-plugin-source-link",
        "/tmp/ht-plugin-source-link-out",
    );
    tree(
        root,
        &[
            (".claude-plugin/plugin.json", r#"{"name":"p"}"#),
            ("extra/SKILL.md", "Body\n"),
        ],
    );
    tree(outside, &[("SKILL.md", "Secret\n")]);
    let clock = Fixed("2026-01-01T00:00:00.000Z".into());
    fs::create_dir_all(format!("{root}/skills")).unwrap();
    symlink(outside, format!("{root}/skills/out")).unwrap();
    let held = scan_plugin_source(root, &clock);
    fs::remove_file(format!("{root}/skills/out")).unwrap();
    symlink("../extra", format!("{root}/skills/in")).unwrap();
    let read = scan_plugin_source(root, &clock).unwrap();
    for dir in [root, outside] {
        let _ = fs::remove_dir_all(dir);
    }
    assert!(
        matches!(held, Err(e) if e.starts_with(HELD_PREFIX) && e.contains("outside the plugin tree"))
    );
    assert_eq!(read[0]["resources"][0]["source"], "skills/in/SKILL.md");
}

/// What the helpers read is checked first: a companion folder linked out of the skill, a skill
/// command whose reference path climbs out, and a manifest path with `..` are held.
#[test]
fn holds_helper_reads_and_manifest_paths_out_of_the_plugin() {
    let (root, outside) = (
        "/tmp/ht-plugin-source-helpers",
        "/tmp/ht-plugin-source-helpers-out",
    );
    let clock = Fixed("2026-01-01T00:00:00.000Z".into());
    let manifest = (".claude-plugin/plugin.json", r#"{"name":"p"}"#);
    let skill = ("skills/s/SKILL.md", "Body\n");
    let held = |files: &[(&str, &str)], link: Option<&str>| {
        tree(root, files);
        tree(
            outside,
            &[
                ("secret.txt", "x\n"),
                ("ref.md", "Secret\n"),
                ("cmds/c.md", "Run\n"),
            ],
        );
        if let Some(link) = link {
            symlink(outside, format!("{root}/{link}")).unwrap();
        }
        let got = scan_plugin_source(root, &clock);
        for dir in [root, outside] {
            let _ = fs::remove_dir_all(dir);
        }
        matches!(&got, Err(e) if e.starts_with(HELD_PREFIX) && e.contains("outside the plugin tree"))
    };
    assert!(held(&[manifest, skill], Some("skills/s/linked")));
    assert!(held(
        &[
            manifest,
            skill,
            (
                "skills/s/scripts/command-metadata.json",
                r#"{"../../../../ht-plugin-source-helpers-out/ref":{}}"#
            ),
        ],
        None
    ));
    assert!(held(
        &[(
            ".claude-plugin/plugin.json",
            r#"{"name":"p","commands":"../ht-plugin-source-helpers-out/cmds"}"#
        )],
        None
    ));
    // the same skill with nothing out of the tree reads
    assert!(!held(&[manifest, skill], None));
}

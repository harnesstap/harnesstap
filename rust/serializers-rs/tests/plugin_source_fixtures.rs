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
    is_refused, path_outside, read_plugin_version_from_install_root, scan_plugin_source,
    scan_plugin_source_for_merge,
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
    if is_refused(error) {
        "a read out of the tree"
    } else if error.contains("is an Agent Plugins package") {
        "an Agent Plugins package"
    } else if error.contains("holds JSON") {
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
                && (e.starts_with(HELD_PREFIX) || is_refused(e))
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

/// A folder linked out of the plugin is refused; the
/// same link pointing inside the plugin reads.
#[test]
fn refuses_a_symlinked_folder_out_of_the_plugin() {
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
        matches!(&held, Err(e) if is_refused(e) && e.ends_with(": skills/out")),
        "{held:?}"
    );
    assert_eq!(read[0]["resources"][0]["source"], "skills/in/SKILL.md");
}

/// What the helpers read is checked first: a companion folder linked out of the skill, a skill
/// command whose reference path climbs out, and a manifest path with `..` are refused.
#[test]
fn refuses_helper_reads_and_manifest_paths_out_of_the_plugin() {
    let (root, outside) = (
        "/tmp/ht-plugin-source-helpers",
        "/tmp/ht-plugin-source-helpers-out",
    );
    let clock = Fixed("2026-01-01T00:00:00.000Z".into());
    let manifest = (".claude-plugin/plugin.json", r#"{"name":"p"}"#);
    let skill = ("skills/s/SKILL.md", "Body\n");
    let refused = |files: &[(&str, &str)], link: Option<&str>| {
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
        matches!(&got, Err(e) if is_refused(e))
    };
    assert!(refused(&[manifest, skill], Some("skills/s/linked")));
    assert!(refused(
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
    assert!(refused(
        &[(
            ".claude-plugin/plugin.json",
            r#"{"name":"p","commands":"../ht-plugin-source-helpers-out/cmds"}"#
        )],
        None
    ));
    // a source the reader holds for another reason (frontmatter it does not read as the original)
    // is refused too when it leads out, wherever the link is
    let agent_package = (
        "plugin.json",
        r#"{"$schema":"https://agent-plugins.org/schemas/1.0.0/plugin.schema.json","name":"p","version":"1.0.0"}"#,
    );
    assert!(!refused(&[agent_package], None));
    assert!(refused(&[agent_package], Some("zz-last")));
    assert!(refused(
        &[
            agent_package,
            (
                ".claude-plugin/plugin.json",
                r#"{"name":"p","skills":["../ht-plugin-source-helpers-out"]}"#
            ),
        ],
        None
    ));
    // the same skill with nothing out of the tree reads
    assert!(!refused(&[manifest, skill], None));
}

/// A manifest's paths start from the path that leads to it, here through a link in the plugin.
#[test]
fn finds_a_manifest_path_out_of_the_plugin_behind_an_inner_link() {
    let base = "/tmp/ht-plugin-source-inner-link";
    let root = &format!("{base}/plug");
    let _ = fs::remove_dir_all(base);
    let reads = |key: &str| {
        let text = format!(r#"{{"{key}":{{}}}}"#);
        tree(base, &[("other/go.md", "Outside\n")]);
        tree(root, &[("z/scripts/command-metadata.json", &text)]);
        fs::create_dir_all(format!("{root}/skills/g/h")).unwrap();
        symlink("../../../z", format!("{root}/skills/g/h/foo")).unwrap();
        // A loop, which ends.
        symlink("..", format!("{root}/skills/g/up")).unwrap();
        let found = path_outside(root);
        fs::remove_dir_all(base).unwrap();
        found
    };
    assert_eq!(
        reads("../../../../../../other/go").as_deref(),
        Some("z/scripts/command-metadata.json")
    );
    // From the folder the loop leads to, one level deeper than any folder of the plugin.
    assert_eq!(
        reads("../../../../../../../../other/go").as_deref(),
        Some("z/scripts/command-metadata.json")
    );
    assert_eq!(reads("go"), None);
    assert_eq!(reads("../go"), None);
}

/// A manifest's paths start from the source as given, here a link to the plugin's folder.
#[test]
fn finds_a_manifest_path_out_of_a_plugin_given_by_a_link() {
    let base = "/tmp/ht-plugin-source-given-link";
    let _ = fs::remove_dir_all(base);
    let manifest = r#"{"name":"p","skills":["../skills-out"]}"#;
    tree(
        &format!("{base}/a/b/plug"),
        &[(".claude-plugin/plugin.json", manifest)],
    );
    tree(
        &format!("{base}/given/skills-out"),
        &[("SKILL.md", "Outside\n")],
    );
    symlink("../a/b/plug", format!("{base}/given/plug")).unwrap();
    let by_link = path_outside(&format!("{base}/given/plug"));
    let direct = path_outside(&format!("{base}/a/b/plug"));
    fs::remove_dir_all(base).unwrap();
    assert_eq!(by_link.as_deref(), Some(".claude-plugin/plugin.json"));
    assert_eq!(direct, None);
}

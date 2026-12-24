//! A revert writes and removes nothing through a link that leads out of the root (ADR-024).
#![cfg(unix)]

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use fs_layer_rs::capture::{SerializedFile, SnapshotLink, as_restore_file};
use fs_layer_rs::snapshot_revert::{
    RevertKind, RevertOptions, RevertPlan, RevertResult, execute_revert, revert_leaves_root,
};
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

struct Fixed;
impl Clock for Fixed {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".into()
    }
}
impl Ids for Fixed {
    fn ulid(&self) -> String {
        ulid::Ulid::new().to_string()
    }
}

/// Every path below a folder: a file's content, a link's target, or nothing for a folder.
fn tree(dir: &Path, out: &mut BTreeMap<String, String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let key = path.to_string_lossy().into_owned();
        let kind = fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_symlink() {
            let to = fs::read_link(&path).unwrap();
            out.insert(key, format!("-> {}", to.display()));
        } else if kind.is_dir() {
            out.insert(key, String::new());
            tree(&path, out);
        } else {
            out.insert(key, fs::read_to_string(&path).unwrap());
        }
    }
}

struct Case {
    name: &'static str,
    /// `(link, target)`, the target relative to the folder that holds `root` and `outside`.
    link: (&'static str, &'static str),
    file: Option<(&'static str, &'static str)>,
    /// Links to put back, `(path, target)`.
    restore_links: &'static [(&'static str, &'static str)],
    absent: Option<&'static str>,
    /// The skipped path; `None` when the revert goes through.
    skipped: Option<&'static str>,
}

const PLAIN: Case = Case {
    name: "",
    link: ("", ""),
    file: None,
    restore_links: &[],
    absent: None,
    skipped: None,
};

fn run(case: &Case, base: &Path, dry_run: bool) -> (RevertResult, bool, bool) {
    let _ = fs::remove_dir_all(base);
    let (root, outside) = (base.join("root"), base.join("outside"));
    fs::create_dir_all(root.join(".claude/real")).unwrap();
    fs::create_dir_all(outside.join("m/plugins/gone")).unwrap();
    fs::create_dir_all(base.join("ht/cache")).unwrap();
    fs::write(outside.join("keep.md"), "mine").unwrap();
    fs::write(outside.join("settings.json"), r#"{"mine":true}"#).unwrap();
    let link = root.join(case.link.0);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    symlink(base.join(case.link.1), &link).unwrap();

    let ht = base.join("ht").to_string_lossy().into_owned();
    let home = base.join("home").to_string_lossy().into_owned();
    let env = move |k: &str| match k {
        "HARNESSTAP_HOME" => Some(ht.clone()),
        "HOME" => Some(home.clone()),
        _ => None,
    };
    let conn = Connection::open_in_memory().unwrap();
    initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
    let db = Db::from_connection(conn, ":memory:");
    let ctx = Ctx {
        db: &db,
        env: &env,
        clock: &Fixed,
        ids: &Fixed,
    };
    let plan = RevertPlan {
        kind: RevertKind::Project,
        id: "s1".into(),
        root_path: root.to_string_lossy().into_owned(),
        label: "l".into(),
        created_at: "t".into(),
        restore_files: case
            .file
            .iter()
            .map(|(path, content)| {
                as_restore_file(&SerializedFile {
                    path: (*path).into(),
                    content: (*content).into(),
                    encoding: None,
                    managed_keys: None,
                    managed_entries: None,
                })
            })
            .collect(),
        restore_links: case
            .restore_links
            .iter()
            .map(|(path, target)| SnapshotLink {
                path: (*path).into(),
                target: (*target).into(),
            })
            .collect(),
        absent_paths: case.absent.iter().map(|p| (*p).into()).collect(),
        has_captured_state: true,
    };
    let leaves = revert_leaves_root(&plan);
    let mut before = BTreeMap::new();
    tree(&outside, &mut before);
    let options = RevertOptions {
        dry_run,
        force_remove: true,
        ..RevertOptions::default()
    };
    let got = execute_revert(&ctx, &plan, &options).unwrap();
    let mut after = BTreeMap::new();
    tree(&outside, &mut after);
    (got, before == after, leaves)
}

#[test]
fn revert_goes_through_no_link_out_of_the_root() {
    let base = std::env::temp_dir().join(format!("ht-revert-links-{}", std::process::id()));
    let cases = [
        Case {
            name: "a file in a folder linked outside",
            link: (".claude/skills", "outside"),
            file: Some((".claude/skills/new/SKILL.md", "x")),
            skipped: Some(".claude/skills/new/SKILL.md"),
            ..PLAIN
        },
        Case {
            name: "a file linked to an outside path that does not exist",
            link: (".claude/a.md", "outside/new.md"),
            file: Some((".claude/a.md", "x")),
            skipped: Some(".claude/a.md"),
            ..PLAIN
        },
        Case {
            name: "settings linked outside, which a revert merges",
            link: (".claude/settings.json", "outside/settings.json"),
            file: Some((".claude/settings.json", r#"{"theirs":true}"#)),
            skipped: Some(".claude/settings.json"),
            ..PLAIN
        },
        Case {
            name: "a removal in a folder linked outside",
            link: (".claude/skills", "outside"),
            absent: Some(".claude/skills/keep.md"),
            skipped: Some(".claude/skills/keep.md"),
            ..PLAIN
        },
        Case {
            name: "a link in a folder linked outside",
            link: (".claude/skills", "outside"),
            restore_links: &[(".claude/skills/l", "elsewhere")],
            skipped: Some(".claude/skills/l"),
            ..PLAIN
        },
        Case {
            name: "a removal written with backslashes",
            link: (".claude/skills", "outside"),
            absent: Some(".claude\\skills\\keep.md"),
            skipped: Some(".claude\\skills\\keep.md"),
            ..PLAIN
        },
        Case {
            name: "a file below a link the revert puts back",
            link: ("unrelated", "outside"),
            restore_links: &[(".claude/skills", "../../outside")],
            file: Some((".claude/skills/keep.md", "x")),
            skipped: Some(".claude/skills/keep.md"),
            ..PLAIN
        },
        Case {
            name: "a file below two links the revert puts back",
            link: ("unrelated", "outside"),
            restore_links: &[(".claude/skills", "b"), (".claude/b", "../../outside")],
            file: Some((".claude/skills/keep.md", "x")),
            skipped: Some(".claude/skills/keep.md"),
            ..PLAIN
        },
        Case {
            name: "a removal below a link the revert puts back",
            link: ("unrelated", "outside"),
            restore_links: &[(".claude/skills", "../../outside")],
            absent: Some(".claude/skills/keep.md"),
            skipped: Some(".claude/skills/keep.md"),
            ..PLAIN
        },
        Case {
            name: "a link below a link the revert puts back",
            link: ("unrelated", "outside"),
            restore_links: &[
                (".claude/skills", "../../outside"),
                (".claude/skills/l", "x"),
            ],
            skipped: Some(".claude/skills/l"),
            ..PLAIN
        },
        Case {
            name: "marketplace trees linked outside",
            link: (".claude/plugins/marketplaces/m", "outside/m"),
            file: Some((".claude/settings.json", "{}")),
            skipped: Some(".claude/plugins/marketplaces"),
            ..PLAIN
        },
        Case {
            name: "a file below a link inside the root the revert puts back",
            link: ("unrelated", "outside"),
            restore_links: &[(".claude/skills", "real")],
            file: Some((".claude/skills/new/SKILL.md", "x")),
            ..PLAIN
        },
        Case {
            name: "a file linked to an inside path that does not exist",
            link: (".claude/a.md", "root/.claude/new.md"),
            file: Some((".claude/a.md", "x")),
            ..PLAIN
        },
        Case {
            name: "a file linked outside through a link that leads to nothing",
            link: (".claude/a.md", "root/unmade/../../outside/new.md"),
            file: Some((".claude/a.md", "x")),
            skipped: Some(".claude/a.md"),
            ..PLAIN
        },
        Case {
            name: "a folder linked inside the root",
            link: (".claude/skills", "root/.claude/real"),
            file: Some((".claude/skills/new/SKILL.md", "x")),
            ..PLAIN
        },
    ];
    for case in &cases {
        let mut warnings = Vec::new();
        for dry_run in [true, false] {
            let (got, unchanged, leaves) = run(case, &base, dry_run);
            assert!(unchanged, "{}: the outside changed", case.name);
            assert_eq!(leaves, case.skipped.is_some(), "{}", case.name);
            let skipped: Vec<&str> = got.skipped.iter().map(|s| s.path.as_str()).collect();
            assert_eq!(skipped, Vec::from_iter(case.skipped), "{}", case.name);
            assert_eq!(
                got.warnings
                    .iter()
                    .any(|w| w.contains("out of this folder")),
                case.skipped.is_some(),
                "{}: {:?}",
                case.name,
                got.warnings
            );
            warnings.push(got.warnings);
        }
        assert_eq!(warnings[0], warnings[1], "{}: dry run", case.name);
    }
    // The last case went through.
    let written = base.join("root/.claude/real/new/SKILL.md");
    assert_eq!(fs::read_to_string(written).unwrap(), "x");
    let _ = fs::remove_dir_all(&base);
}

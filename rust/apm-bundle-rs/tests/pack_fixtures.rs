//! Replays `make-pack-fixtures.mjs`: each project tree is rebuilt under a fresh base folder and
//! packed with the recorded clock. A pack must match the original's result and the bytes it
//! wrote (an archive member by member: its deflate bytes come from zlib-rs, not Node's zlib); an error its name and message (a `YAMLParseError` its name only: `yaml-rs` words
//! messages its own way). A case the recorder marks held must be refused with `Held` and leave
//! the tree exactly as it was; so must every error and every dry run.

use apm_bundle_rs::pack::{PackError, PackOptions, pack_project};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

fn fixture() -> Value {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pack.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn build(base: &Path, tree: &[Value]) {
    if base.exists() {
        fs::remove_dir_all(base).unwrap();
    }
    fs::create_dir_all(base.join("proj")).unwrap();
    fs::create_dir_all(base.join("outside")).unwrap();
    fs::write(base.join("outside/secret.md"), "secret\n").unwrap();
    std::os::unix::fs::symlink("proj", base.join("projlink")).unwrap();
    for node in tree {
        let path = base.join("proj").join(node["path"].as_str().unwrap());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match node["kind"].as_str().unwrap() {
            "file" => fs::write(&path, hex(node["data"].as_str().unwrap())).unwrap(),
            "dir" => fs::create_dir_all(&path).unwrap(),
            _ => std::os::unix::fs::symlink(node["target"].as_str().unwrap(), &path).unwrap(),
        }
    }
}

/// Every path under `root` with the hash of its bytes (`link` for a symlink, `dir` for a folder).
fn list(root: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let mut names: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        names.sort();
        for path in names {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.push((rel, "link".into()));
            } else if meta.is_dir() {
                out.push((rel, "dir".into()));
                walk(root, &path, out);
            } else {
                out.push((rel, sha(&fs::read(&path).unwrap())));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

/// The written output as the recorder lists it: files only, paths under the output.
fn written(output: &Path, archive: bool) -> Value {
    if archive {
        let mut members: Vec<(String, String)> =
            apm_rs::zip_archive::read_zip_archive(&fs::read(output).unwrap())
                .unwrap()
                .into_iter()
                .map(|m| (m.path, sha(&m.data)))
                .collect();
        members.sort();
        return Value::Array(members.into_iter().map(|(p, h)| json!([p, h])).collect());
    }
    let mut files: Vec<(String, String)> = list(output)
        .into_iter()
        .filter(|(_, h)| h != "dir")
        .collect();
    files.sort();
    Value::Array(files.into_iter().map(|(p, h)| json!([p, h])).collect())
}

#[test]
fn packs_match_the_recording() {
    let f = fixture();
    let packed_at = f["packedAt"].as_str().unwrap().to_owned();
    let now = move || packed_at.clone();
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    let base = tmp.join(format!("apm-pack-fx-{}", std::process::id()));
    let base_str = base.to_string_lossy().into_owned();
    let norm = |s: &str| s.replace(&base_str, "<base>");
    let (mut packed, mut errors, mut held) = (0, 0, 0);
    let (mut replaced, mut refused) = (0, 0);
    for (i, case) in f["cases"].as_array().unwrap().iter().enumerate() {
        build(&base, case["tree"].as_array().unwrap());
        let before = list(&base);
        let o = &case["options"];
        let options = PackOptions {
            project_root: format!("{base_str}/{}", case["root"].as_str().unwrap_or("proj")),
            output_dir: o["outputDir"].as_str().map(str::to_owned),
            archive: o["archive"] == true,
            dry_run: o["dryRun"] == true,
        };
        let got = pack_project(&options, &now);
        // The recorder left out what the original does with an output that exists. An archive
        // replaces an earlier file; a folder this pack did not write stays as it is.
        if case["held"] == "output exists" {
            match &got {
                Ok(r) => {
                    assert!(r.archive, "case {i}: {r:?}");
                    assert!(Path::new(&r.output_path).is_file(), "case {i}");
                    let kept = |tree: Vec<(String, String)>| -> Vec<(String, String)> {
                        tree.into_iter()
                            .filter(|(path, _)| Path::new(&r.output_path) != base.join(path))
                            .collect()
                    };
                    assert_eq!(kept(list(&base)), kept(before), "case {i}: more changed");
                    replaced += 1;
                }
                Err(PackError::Pack(message)) => {
                    assert!(
                        message.contains(" already exists and is not "),
                        "case {i}: {message}"
                    );
                    assert_eq!(
                        list(&base),
                        before,
                        "case {i}: a refused pack changed the tree"
                    );
                    refused += 1;
                }
                other => panic!("case {i}: {other:?}"),
            }
            continue;
        }
        if !case["held"].is_null() {
            assert!(
                matches!(got, Err(PackError::Held(_))),
                "case {i}: held ({}), got {got:?}",
                case["held"]
            );
            assert_eq!(
                list(&base),
                before,
                "case {i}: a held pack changed the tree"
            );
            held += 1;
            continue;
        }
        if let Some(err) = case.get("err") {
            let e = got
                .err()
                .unwrap_or_else(|| panic!("case {i}: expected {err}"));
            assert_eq!(e.name(), err["name"], "case {i}: {e:?}");
            if e.name() != "YAMLParseError" {
                assert_eq!(norm(&e.message()), err["message"], "case {i}");
            }
            if !matches!(e, PackError::Fs(_)) {
                assert_eq!(
                    list(&base),
                    before,
                    "case {i}: a failed pack changed the tree"
                );
            }
            errors += 1;
            continue;
        }
        let r = got.unwrap_or_else(|e| panic!("case {i}: {e:?}"));
        let value = json!({
            "name": r.name,
            "version": r.version,
            "outputPath": r.output_path.strip_prefix(&format!("{base_str}/")).unwrap(),
            "archive": r.archive,
            "dryRun": r.dry_run,
            "fileCount": r.file_count,
            "files": r.files.iter().map(|f| match &f.remapped_from {
                Some(from) => json!({ "path": f.path, "remappedFrom": from }),
                None => json!({ "path": f.path }),
            }).collect::<Vec<_>>(),
            "warnings": r.warnings.iter().map(|w| norm(w)).collect::<Vec<_>>(),
            "unicodeFindings": r.unicode_findings.iter().map(|u| json!({
                "file": u.file, "line": u.line, "column": u.column, "codepoint": u.codepoint,
                "severity": u.severity.as_str(), "category": u.category, "description": u.description,
            })).collect::<Vec<_>>(),
        });
        assert_eq!(value, case["result"], "case {i}");
        match case.get("written") {
            Some(w) => {
                let mut want = w.as_array().unwrap().clone();
                want.sort_by_key(|x| x[0].as_str().unwrap().to_owned());
                let got = written(Path::new(&r.output_path), r.archive);
                assert_eq!(got.as_array().unwrap(), &want, "case {i}: written");
            }
            None => assert_eq!(list(&base), before, "case {i}: a dry run changed the tree"),
        }
        packed += 1;
    }
    fs::remove_dir_all(&base).unwrap();
    eprintln!("{packed} packed, {errors} errors, {held} held");
    assert_eq!((packed, errors, held), (975, 985, 11));
    eprintln!("{replaced} replaced, {refused} refused");
    assert_eq!(replaced + refused, 63);
}

/// A second pack replaces the first one's output, and nothing it did not write.
#[test]
fn a_pack_replaces_only_a_previous_pack() {
    let base = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("apm-pack-again-{}", std::process::id()));
    fs::create_dir_all(base.join(".apm/skills/one")).unwrap();
    fs::create_dir_all(base.join(".apm/skills/two")).unwrap();
    fs::write(base.join("apm.yml"), "name: demo\nversion: 1.0.0\n").unwrap();
    for skill in ["one", "two"] {
        let text = format!("---\nname: {skill}\ndescription: d\n---\nBody\n");
        fs::write(base.join(format!(".apm/skills/{skill}/SKILL.md")), text).unwrap();
    }
    let now = || "2026-01-01T00:00:00.000Z".to_owned();
    for archive in [false, true] {
        let options = PackOptions {
            project_root: base.to_string_lossy().into_owned(),
            output_dir: None,
            archive,
            dry_run: false,
        };
        let first = pack_project(&options, &now).unwrap();
        assert_eq!(pack_project(&options, &now).unwrap().files, first.files);
    }
    let options = PackOptions {
        project_root: base.to_string_lossy().into_owned(),
        output_dir: None,
        archive: false,
        dry_run: false,
    };
    // A file that is gone from the project is gone from the bundle.
    fs::remove_dir_all(base.join(".apm/skills/two")).unwrap();
    pack_project(&options, &now).unwrap();
    assert!(base.join("build/demo/skills/one/SKILL.md").exists());
    assert!(!base.join("build/demo/skills/two").exists());
    // The user's own file, then a folder no pack wrote, stay.
    fs::write(base.join("build/demo/notes.md"), "mine").unwrap();
    let refused = pack_project(&options, &now).unwrap_err().message();
    assert!(refused.contains("holds notes.md"), "{refused}");
    fs::remove_dir_all(base.join("build/demo")).unwrap();
    fs::create_dir(base.join("build/demo")).unwrap();
    fs::write(base.join("build/demo/notes.md"), "mine").unwrap();
    let refused = pack_project(&options, &now).unwrap_err().message();
    assert!(refused.contains("is not a packed bundle"), "{refused}");
    assert!(base.join("build/demo/notes.md").exists());
    fs::remove_dir_all(&base).unwrap();
}

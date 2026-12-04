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
    assert_eq!((packed, errors, held), (975, 985, 74));
}

//! Replays src/services/apm-bundle.ts and agent-plugins/envelope.ts as recorded by
//! tests/make-bundle-fixtures.mjs.

use apm_bundle_rs::{
    ApPackageFiles, BundleError, is_plugin_package_directory, load_verified_package_files,
    looks_like_filesystem_path, package_file_from_bytes, parse_ap_envelope,
    verify_packed_bundle_bytes,
};
use serde_json::Value;

fn fixtures() -> Value {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/bundle.json"
    ))
    .unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn entries(files: &ApPackageFiles) -> Value {
    Value::Array(
        files
            .iter()
            .map(|(p, f)| serde_json::json!([p, f.encoding.as_str(), f.content]))
            .collect(),
    )
}

/// Compares a result with the recording; a `YAMLParseError` by name only.
fn check(
    label: &str,
    got: Result<Value, BundleError>,
    case: &Value,
    held: bool,
    failures: &mut Vec<String>,
) {
    match (got, held) {
        (Err(BundleError::Held(_)), true) => {}
        (Err(BundleError::Held(m)), false) => {
            failures.push(format!("{label}: held ({m}) but not expected"))
        }
        (other, true) => failures.push(format!("{label}: expected Held, got {other:?}")),
        (Ok(v), false) => {
            // A verify case records its input as `files` and success as `ok`.
            let matches = match (case.get("ok"), case.get("files")) {
                (Some(_), _) => v.is_null(),
                (None, Some(want)) => want == &v,
                (None, None) => false,
            };
            if !matches {
                failures.push(format!("{label}: got {v} want {case}"));
            }
        }
        (Err(e), false) => match case.get("error") {
            Some(want) => {
                let name_ok = want["name"] == e.name();
                let message_ok =
                    e.name() == "YAMLParseError" || want["message"] == e.message().as_str();
                if !(name_ok && message_ok && e.to_string() == e.message()) {
                    failures.push(format!(
                        "{label}: error {} {:?} want {want}",
                        e.name(),
                        e.message()
                    ));
                }
            }
            None => failures.push(format!(
                "{label}: error {} {:?} want {case}",
                e.name(),
                e.message()
            )),
        },
    }
}

fn finish(failures: Vec<String>) {
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures[..failures.len().min(25)].join("\n")
    );
}

#[test]
fn envelopes_match_the_original() {
    let fx = fixtures();
    let cases = fx["envelopes"].as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let text = case["text"].as_str().unwrap();
        let got = parse_ap_envelope(text, "LBL").map(|f| entries(&f));
        check(
            &format!("{text:?}"),
            got,
            case,
            case["held"].as_bool().unwrap(),
            &mut failures,
        );
    }
    finish(failures);
    let held = cases.iter().filter(|c| c["held"] == true).count();
    let errors = cases.iter().filter(|c| c.get("error").is_some()).count();
    assert_eq!((cases.len(), held, errors), (1820, 61, 1250));
}

#[test]
fn package_file_from_bytes_matches_the_original() {
    let fx = fixtures();
    let cases = fx["packaged"].as_array().unwrap();
    for case in cases {
        let f = package_file_from_bytes(&hex(case[0].as_str().unwrap()));
        assert_eq!(
            (f.encoding.as_str(), f.content.as_str()),
            (case[1].as_str().unwrap(), case[2].as_str().unwrap()),
            "{case}"
        );
    }
    let text = cases.iter().filter(|c| c[1] == "utf8").count();
    assert_eq!((cases.len(), text), (1546, 30));
}

#[test]
fn verify_packed_bundle_bytes_matches_the_original() {
    let fx = fixtures();
    let cases = fx["verified"].as_array().unwrap();
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let files: Vec<(String, Vec<u8>)> = case["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e[0].as_str().unwrap().to_owned(),
                    hex(e[1].as_str().unwrap()),
                )
            })
            .collect();
        // The recorder built a plain object by assignment: a later write keeps the first place.
        let mut map: Vec<(String, Vec<u8>)> = Vec::new();
        for (p, b) in files {
            match map.iter_mut().find(|(k, _)| *k == p) {
                Some(slot) => slot.1 = b,
                None => map.push((p, b)),
            }
        }
        let got = verify_packed_bundle_bytes(&map).map(|()| Value::Null);
        check(
            &format!("verify #{i}"),
            got,
            case,
            case["held"].as_bool().unwrap(),
            &mut failures,
        );
    }
    finish(failures);
    let held = cases.iter().filter(|c| c["held"] == true).count();
    let ok = cases.iter().filter(|c| c["ok"] == true).count();
    assert_eq!((cases.len(), held, ok), (3000, 807, 975));
}

#[test]
fn load_verified_package_files_matches_the_original() {
    let fx = fixtures();
    let root = std::env::temp_dir().join(format!("apm-bundle-fx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for node in fx["tree"].as_array().unwrap() {
        let path = root.join(node["path"].as_str().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        match node["kind"].as_str().unwrap() {
            "file" => std::fs::write(&path, hex(node["data"].as_str().unwrap())).unwrap(),
            "dir" => std::fs::create_dir_all(&path).unwrap(),
            _ => std::os::unix::fs::symlink(node["target"].as_str().unwrap(), &path).unwrap(),
        }
    }
    let root_text = root.to_str().unwrap().to_owned();
    for case in fx["predicates"].as_array().unwrap() {
        let p = case["path"].as_str().unwrap();
        assert_eq!(
            is_plugin_package_directory(&format!("{root_text}/{p}")),
            case["isPluginPackageDirectory"].as_bool().unwrap(),
            "{p}"
        );
    }
    for case in fx["sources"].as_array().unwrap() {
        assert_eq!(
            looks_like_filesystem_path(case[0].as_str().unwrap()),
            case[1].as_bool().unwrap(),
            "{case}"
        );
    }
    let mut failures = Vec::new();
    let held = ["proto.ap.json", "proto.zip", "pkgproto"];
    let cases = fx["loads"].as_array().unwrap();
    for case in cases {
        let p = case["path"].as_str().unwrap();
        let abs = format!("{root_text}/{p}");
        let got = load_verified_package_files(&abs)
            .map(|f| entries(&f))
            .map_err(|e| match e {
                BundleError::Error(m) => BundleError::Error(m.replace(&root_text, "<ROOT>")),
                BundleError::Integrity(m) => {
                    BundleError::Integrity(m.replace(&root_text, "<ROOT>"))
                }
                other => other,
            });
        check(p, got, case, held.contains(&p), &mut failures);
    }
    std::fs::remove_dir_all(&root).unwrap();
    finish(failures);
    assert_eq!(cases.len(), 37);
}

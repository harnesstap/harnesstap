//! Replays tests/fixtures/claude-marketplaces.json, recorded from the original
//! `emitClaudeMarketplaceRegistrations` by tests/make-claude-marketplaces-fixtures.mjs:
//! each case's home is rebuilt at its recorded path. The registered
//! marketplaces, the files (known_marketplaces.json merged entry by entry, the
//! marketplace manifests) and the warnings must match; a held case must be one
//! the recorder marked `mayHold`.

use host_plugins_rs::claude_marketplaces::{
    ClaudeMarketplacePlugin, emit_claude_marketplace_registrations,
};
use host_plugins_rs::runtime_modules::HELD_PREFIX;
use models_rs::Clock;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const ROOT: &str = "/tmp/ht-claude-marketplaces";

struct FixedClock;
impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        "2026-01-01T00:00:00.000Z".to_owned()
    }
}

#[test]
fn replays_emit_claude_marketplace_registrations() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/claude-marketplaces.json")).unwrap();
    assert_eq!(cases.len(), 2300);
    let _ = fs::remove_dir_all(ROOT);
    let env = |_: &str| None;
    let mut bad = Vec::new();
    let mut held = 0;
    for (i, c) in cases.iter().enumerate() {
        let home = c["home"].as_str().unwrap();
        let entries = c["entries"].as_array().unwrap();
        for e in entries {
            let path = e["path"].as_str().unwrap();
            fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
            if e["kind"] == "dir" {
                fs::create_dir_all(path).unwrap();
            } else {
                fs::write(path, e["text"].as_str().unwrap()).unwrap();
            }
        }
        for e in entries.iter().filter(|e| e["kind"] == "file") {
            let mode = e["mode"].as_u64().unwrap() as u32;
            fs::set_permissions(
                e["path"].as_str().unwrap(),
                fs::Permissions::from_mode(mode),
            )
            .unwrap();
        }
        let mut files: Vec<Value> = c["files"].as_array().unwrap().clone();
        let by_marketplace: Vec<(String, Vec<ClaudeMarketplacePlugin>)> = c["byMarketplace"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| {
                let plugins = pair[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| ClaudeMarketplacePlugin {
                        name: p["name"].as_str().unwrap().to_owned(),
                        version: p["version"].clone(),
                        relative_root: p["relativeRoot"].as_str().unwrap().to_owned(),
                    })
                    .collect();
                (pair[0].as_str().unwrap().to_owned(), plugins)
            })
            .collect();
        let mut warnings = Vec::new();
        let got = match emit_claude_marketplace_registrations(
            &env,
            &FixedClock,
            &mut files,
            home,
            &by_marketplace,
            &mut warnings,
        ) {
            Ok(registered) => {
                json!({ "registered": registered, "files": files, "warnings": warnings })
            }
            Err(e) => json!({ "error": e }),
        };
        let is_held = got["error"]
            .as_str()
            .is_some_and(|e| e.starts_with(HELD_PREFIX));
        if is_held && c["mayHold"] == true {
            held += 1;
        } else if got != c["out"] {
            bad.push(format!("case {i}: want {}\n got {got}", c["out"]));
        }
        for e in entries.iter().filter(|e| e["kind"] == "file") {
            let _ = fs::set_permissions(
                e["path"].as_str().unwrap(),
                fs::Permissions::from_mode(0o644),
            );
        }
        let _ = fs::remove_dir_all(home);
    }
    let _ = fs::remove_dir_all(ROOT);
    assert!(
        bad.is_empty(),
        "{} bad:\n{}",
        bad.len(),
        bad[..bad.len().min(5)].join("\n")
    );
    assert_eq!(held, 75);
}

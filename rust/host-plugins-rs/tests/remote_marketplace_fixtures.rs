//! Replays tests/fixtures/remote-marketplace.json, recorded from the original
//! `remoteMarketplaceUrl` by tests/make-remote-marketplace-fixtures.mjs: each
//! case's settings file is rebuilt at its recorded path.

use host_plugins_rs::install_root::remote_marketplace_url;
use serde_json::Value;
use std::fs;

const ROOT: &str = "/tmp/ht-remote-marketplace";

#[test]
fn replays_remote_marketplace_url() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/remote-marketplace.json")).unwrap();
    assert_eq!(cases.len(), 1800);
    let _ = fs::remove_dir_all(ROOT);
    let mut bad = Vec::new();
    for (i, c) in cases.iter().enumerate() {
        let home = c["home"].as_str().unwrap();
        let ht_env = c["htEnv"].as_str().map(str::to_owned);
        let ht = ht_env
            .clone()
            .unwrap_or_else(|| format!("{home}/.harnesstap"));
        if let (Some(file), Some(config)) = (c["file"].as_str(), c["config"].as_str()) {
            fs::create_dir_all(&ht).unwrap();
            fs::write(format!("{ht}/{file}"), config).unwrap();
        }
        let env = move |k: &str| {
            if k == "HARNESSTAP_HOME" {
                ht_env.clone()
            } else {
                None
            }
        };
        let got = match remote_marketplace_url(&env, home, c["marketplace"].as_str().unwrap()) {
            Ok(url) => Value::from(url),
            Err(e) => serde_json::json!({ "error": e }),
        };
        if got != c["out"] {
            bad.push(format!("case {i}: want {}, got {got}", c["out"]));
        }
        let _ = fs::remove_dir_all(home);
    }
    let _ = fs::remove_dir_all(ROOT);
    assert!(bad.is_empty(), "{} bad:\n{}", bad.len(), bad.join("\n"));
}

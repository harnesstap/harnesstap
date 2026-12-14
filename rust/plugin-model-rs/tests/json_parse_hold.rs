//! Claude's files that only `JSON.parse` reads hold instead of reading as no installs.

use plugin_model_rs::claude_pins::{ClaudeHost, FsClaudeHost};
use std::fs;

#[test]
fn claude_files_only_json_parse_reads_hold() {
    let home = format!(
        "{}/ht-pins-hold-{}",
        std::env::temp_dir().display(),
        std::process::id()
    );
    let plugins = format!("{home}/.claude/plugins");
    let manifest = format!("{plugins}/marketplaces/m/.claude-plugin");
    fs::create_dir_all(&manifest).unwrap();
    let nest = format!("{}1{}", "[".repeat(129), "]".repeat(129));
    let big = "9".repeat(400);
    for odd in [r#""\ud800""#, "1e400", big.as_str(), nest.as_str()] {
        let text = format!(r#"{{"plugins":{{}},"x":{odd}}}"#);
        fs::write(format!("{plugins}/installed_plugins.json"), &text).unwrap();
        fs::write(format!("{manifest}/marketplace.json"), &text).unwrap();
        let got = FsClaudeHost.installed_ref_scopes(&home);
        assert!(
            matches!(&got, Err(e) if e.starts_with("Held: ")),
            "{odd}: {got:?}"
        );
        let got = FsClaudeHost.marketplace_plugin_names(&home, "m");
        assert!(
            matches!(&got, Err(e) if e.starts_with("Held: ")),
            "{odd}: {got:?}"
        );
    }
    // Text neither reads is still no installs.
    fs::write(format!("{plugins}/installed_plugins.json"), "{").unwrap();
    fs::write(format!("{manifest}/marketplace.json"), "{").unwrap();
    assert_eq!(FsClaudeHost.installed_ref_scopes(&home), Ok(Vec::new()));
    assert_eq!(FsClaudeHost.marketplace_plugin_names(&home, "m"), Ok(None));
    let _ = fs::remove_dir_all(&home);
}

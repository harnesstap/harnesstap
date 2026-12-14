//! A harness config only `JSON.parse` reads (a lone surrogate escape, a number past `f64`,
//! nesting past 128) holds the scan instead of reading the file as absent; nothing is written.

use serializers_rs::HELD_PREFIX;
use serializers_rs::platform_serializers::get_platform_serializer;
use std::path::Path;

fn snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push((path.display().to_string(), std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// Scans `relative` holding each refused text under a fresh root, and reads `{` as no file.
fn check(name: &str, platform: &str, relative: &str, global: bool) {
    let nest = format!("{}1{}", "[".repeat(129), "]".repeat(129));
    let texts = [
        r#"{"mcpServers":{"a":{"command":"\ud800"}}}"#.to_owned(),
        r#"{"mcpServers":{"a":{"command":"x","n":1e400}}}"#.to_owned(),
        format!(r#"{{"mcpServers":{{}},"n":{}}}"#, "9".repeat(400)),
        format!(r#"{{"mcpServers":{{}},"n":{nest}}}"#),
        "{".to_owned(),
    ];
    let serializer = get_platform_serializer(platform).unwrap();
    for (i, text) in texts.iter().enumerate() {
        let root =
            std::env::temp_dir().join(format!("ht-user-json-{name}-{}-{i}", std::process::id()));
        let file = root.join(relative);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        let before = snapshot(&root);
        let root_str = root.to_str().unwrap();
        let got = if global {
            serializer.scan_global(root_str)
        } else {
            serializer.scan(root_str)
        };
        if text == "{" {
            let got = got.unwrap();
            assert!(
                !got.iter().any(|r| r["type"] == "mcp_server"),
                "{name}: {got:?}"
            );
        } else {
            let e = got.unwrap_err();
            assert!(e.starts_with(HELD_PREFIX), "{name} {i}: {e}");
        }
        assert_eq!(snapshot(&root), before, "{name} {i}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[test]
fn claude_user_json_only_json_parse_reads_holds() {
    check("claude", "claude-code", ".claude.json", true);
}

#[test]
fn cursor_mcp_json_only_json_parse_reads_holds() {
    check("cursor", "cursor", ".cursor/mcp.json", false);
}

#[test]
fn codex_hooks_json_only_json_parse_reads_holds() {
    check("codex", "codex", ".codex/hooks.json", false);
}

#[test]
fn roo_mcp_json_only_json_parse_reads_holds() {
    check("roo", "roo", ".roo/mcp.json", false);
}

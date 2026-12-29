//! Hermes Agent detection, path resolution, nested skills, and MCP config shape.

use harness_rs::scanner::detect_platforms;
use serde_json::json;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::hermes_agent::{
    HermesAgentSerializer, default_hermes_home_relative, resolve_hermes_home,
};
use serializers_rs::scanner::{detect_home_platforms, resolve_configured_path};
use std::fs;
use std::path::Path;

fn write(path: &str, content: &str) {
    fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn temp_root(name: &str) -> String {
    let root = format!("/tmp/ht-hermes-agent-{name}");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn default_home_is_dot_hermes_off_windows() {
    if cfg!(windows) {
        assert_eq!(default_hermes_home_relative(), "AppData/Local/hermes");
    } else {
        assert_eq!(default_hermes_home_relative(), ".hermes");
    }
}

#[test]
fn resolve_prefers_existing_posix_home_then_windows_default() {
    let home = temp_root("resolve");
    assert_eq!(
        resolve_hermes_home(&home, None),
        format!("{home}/{}", default_hermes_home_relative())
    );
    fs::create_dir_all(format!("{home}/.hermes")).unwrap();
    assert_eq!(resolve_hermes_home(&home, None), format!("{home}/.hermes"));
    let _ = fs::remove_dir_all(format!("{home}/.hermes"));
    fs::create_dir_all(format!("{home}/AppData/Local/hermes")).unwrap();
    assert_eq!(
        resolve_hermes_home(&home, None),
        format!("{home}/AppData/Local/hermes")
    );
    assert_eq!(
        resolve_hermes_home(&home, Some("/custom/hermes")),
        "/custom/hermes"
    );
}

#[test]
fn configured_paths_resolve_under_home() {
    let home = "/tmp/ht-hermes-home";
    assert_eq!(
        resolve_configured_path(home, "~/.hermes/config.yaml"),
        "/tmp/ht-hermes-home/.hermes/config.yaml"
    );
    assert_eq!(
        resolve_configured_path(home, "~/AppData/Local/hermes"),
        "/tmp/ht-hermes-home/AppData/Local/hermes"
    );
    assert_eq!(
        resolve_configured_path("/proj", ".hermes/skills/"),
        "/proj/.hermes/skills/"
    );
}

#[test]
fn project_detects_hermes_markers_and_ignores_shared_agents_md() {
    let root = temp_root("detect-project");
    write(&format!("{root}/AGENTS.md"), "shared\n");
    write(
        &format!("{root}/.agents/skills/demo/SKILL.md"),
        "---\nname: demo\n---\nBody\n",
    );
    let detected = detect_platforms(&root);
    assert!(
        !detected.contains(&"hermes-agent"),
        "shared AGENTS.md and .agents/skills must not count as Hermes: {detected:?}"
    );

    write(&format!("{root}/.hermes.md"), "Hermes project\n");
    let detected = detect_platforms(&root);
    assert!(detected.contains(&"hermes-agent"), "{detected:?}");
}

#[test]
fn home_detects_posix_and_windows_data_dirs() {
    let home = temp_root("detect-home");
    fs::create_dir_all(format!("{home}/.hermes/skills")).unwrap();
    let found = detect_home_platforms(&home).unwrap();
    assert!(
        found.iter().any(|p| p.platform_id == "hermes-agent"),
        "{found:?}"
    );

    let win = temp_root("detect-home-win");
    fs::create_dir_all(format!("{win}/AppData/Local/hermes")).unwrap();
    let found = detect_home_platforms(&win).unwrap();
    assert!(
        found.iter().any(|p| p.platform_id == "hermes-agent"),
        "{found:?}"
    );
}

#[test]
fn scan_reads_nested_skills_and_mcp_servers() {
    let root = temp_root("scan");
    write(
        &format!("{root}/.hermes.md"),
        "Use Hermes project instructions.\n",
    );
    write(
        &format!("{root}/.hermes/skills/mlops/axolotl/SKILL.md"),
        "---\nname: axolotl\ndescription: Train\n---\nTrain a model.\n",
    );
    let serializer = HermesAgentSerializer::with_hermes_home_env(None);
    let scanned = serializer.scan(&root).unwrap();
    assert!(scanned.iter().any(|r| r["type"] == "instruction"
        && r["source"] == ".hermes.md"
        && r["content"] == "Use Hermes project instructions.\n"));
    assert!(scanned.iter().any(|r| r["type"] == "skill"
        && r["name"] == "axolotl"
        && r["source"] == ".hermes/skills/mlops/axolotl/SKILL.md"));

    let home = temp_root("scan-home");
    write(
        &format!("{home}/.hermes/config.yaml"),
        "model: test\nmcp_servers:\n  filesystem:\n    command: npx\n    args: [\"-y\", \"server\"]\n  remote:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer x\n",
    );
    write(
        &format!("{home}/.hermes/skills/notes/SKILL.md"),
        "---\nname: notes\ndescription: Notes\n---\nTake notes.\n",
    );
    let scanned = serializer.scan_global(&home).unwrap();
    let names: Vec<_> = scanned
        .iter()
        .filter(|r| r["type"] == "mcp_server")
        .map(|r| r["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"filesystem".into()), "{names:?}");
    assert!(names.contains(&"remote".into()), "{names:?}");
    let filesystem = scanned
        .iter()
        .find(|r| r["type"] == "mcp_server" && r["name"] == "filesystem")
        .unwrap();
    assert_eq!(filesystem["metadata"]["command"], "npx");
    assert_eq!(filesystem["source"], "~/.hermes/config.yaml");
}

#[test]
fn serialize_merges_mcp_servers_and_keeps_other_config_keys() {
    let home = temp_root("serialize");
    write(
        &format!("{home}/.hermes/config.yaml"),
        "model: keep-me\nmcp_servers:\n  keep:\n    command: old\n    timeout: 9\n  filesystem:\n    command: stale\n    args: [\"-y\"]\n    env:\n      KEEP: \"1\"\n",
    );
    let serializer = HermesAgentSerializer::with_hermes_home_env(None);
    let resources = vec![json!({
        "type": "mcp_server",
        "name": "filesystem",
        "description": "",
        "content": "",
        "metadata": {
            "transport": "stdio",
            "command": "npx",
            "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
        },
        "source": "",
    })];
    let options = SerializeOptions {
        target: Some(SerializerTarget::Global),
        project_root: Some(&home),
        ..SerializeOptions::default()
    };
    let files = serializer.serialize(&resources, &home, &options).unwrap();
    let config = files
        .iter()
        .find(|f| f["path"] == ".hermes/config.yaml")
        .expect("config.yaml written");
    let text = config["content"].as_str().unwrap();
    assert!(text.contains("model: keep-me"), "{text}");
    assert!(text.contains("keep:"), "{text}");
    assert!(text.contains("timeout: 9"), "{text}");
    assert!(
        text.contains("command: npx") || text.contains("command: \"npx\""),
        "{text}"
    );
    assert!(text.contains("KEEP"), "{text}");
    assert!(!text.contains("mcpServers"), "{text}");
    let parsed = yaml_rs_parse(text);
    assert_eq!(parsed["model"], "keep-me");
    assert_eq!(parsed["mcp_servers"]["keep"]["command"], "old");
    assert_eq!(parsed["mcp_servers"]["filesystem"]["command"], "npx");
}

#[test]
fn serialize_leaves_unreadable_config_alone() {
    let home = temp_root("unreadable");
    write(&format!("{home}/.hermes/config.yaml"), ": : not yaml [[[");
    let serializer = HermesAgentSerializer::with_hermes_home_env(None);
    let warnings = std::cell::RefCell::new(Vec::new());
    let resources = vec![json!({
        "type": "mcp_server",
        "name": "filesystem",
        "description": "",
        "content": "",
        "metadata": { "transport": "stdio", "command": "npx" },
        "source": "",
    })];
    let options = SerializeOptions {
        target: Some(SerializerTarget::Global),
        surface_warnings: Some(&warnings),
        ..SerializeOptions::default()
    };
    let files = serializer.serialize(&resources, &home, &options).unwrap();
    assert!(
        files.iter().all(|f| f["path"] != ".hermes/config.yaml"),
        "{files:?}"
    );
    assert_eq!(warnings.borrow()[0]["category"], "unreadable-config");
}

fn yaml_rs_parse(text: &str) -> serde_json::Value {
    yaml_rs::parse(text).expect("merged config parses")
}

//! Whether a path a request names stays inside its scope (the home or the project folder) once
//! the links on its way are followed.

use std::path::Path;

/// The refusal of a path outside the scope.
pub(crate) fn outside(path: &str) -> String {
    format!("Path is outside the scope: {path}")
}

/// Whether `full` is inside `root` once links are followed. The part of `full` that does not
/// exist yet is judged by the nearest folder that does; a dangling link is refused.
pub(crate) fn stays_inside(root: &str, full: &str) -> bool {
    let Ok(root) = std::fs::canonicalize(root) else {
        return false;
    };
    let full = db_rs::paths::posix_resolve("/", full);
    for probe in Path::new(&full).ancestors() {
        if let Ok(real) = std::fs::canonicalize(probe) {
            return real.starts_with(&root);
        }
        if std::fs::symlink_metadata(probe).is_ok() {
            return false;
        }
    }
    false
}

/// Whether something exists at `full` and it is not inside `root`.
pub(crate) fn leaves(root: &str, full: &str) -> bool {
    std::fs::symlink_metadata(full).is_ok() && !stays_inside(root, full)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn links_and_parent_segments_are_followed() {
        let base = std::env::temp_dir().join(format!("agent-rs-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("root/dir")).unwrap();
        std::fs::create_dir_all(base.join("out")).unwrap();
        std::fs::write(base.join("out/file"), "x").unwrap();
        let link = |target: &str, at: &str| {
            std::os::unix::fs::symlink(base.join(target), base.join(at)).unwrap();
        };
        link("out/file", "root/leaf");
        link("out", "root/folder");
        link("out/missing", "root/dangling");
        link("root/dir", "root/within");
        let root = base.join("root").to_string_lossy().into_owned();
        let inside = |path: &str| stays_inside(&root, &format!("{root}/{path}"));
        for path in ["new", "dir/new/deep", "within/new"] {
            assert!(inside(path), "{path}");
        }
        for path in [
            "leaf",
            "folder/new",
            "dangling",
            "../out/file",
            "../rootless",
        ] {
            assert!(!inside(path), "{path}");
        }
        assert!(leaves(&root, &format!("{root}/leaf")));
        assert!(!leaves(&root, &format!("{root}/new")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// The routes that read, write or import a live file a request names refuse one a link leads
    /// out of the scope, in a project and in the home folder.
    #[test]
    fn the_file_routes_refuse_a_path_that_leaves_the_scope() {
        let base = std::env::temp_dir().join(format!("agent-rs-leaves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let base = std::fs::canonicalize(&base).unwrap();
        let (home, project, out) = (base.join("home"), base.join("project"), base.join("out"));
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("helper.md"), "KEPT\n").unwrap();
        let servers = r#"{"mcpServers":{"kept":{"command":"KEPT"}}}"#;
        std::fs::write(out.join("mcp.json"), servers).unwrap();
        for root in [&home, &project] {
            std::fs::create_dir_all(root.join(".claude/agents")).unwrap();
            let link = |target: &str, at: &str| {
                std::os::unix::fs::symlink(out.join(target), root.join(at)).unwrap();
            };
            link("helper.md", ".claude/agents/helper.md");
            link("mcp.json", ".mcp.json");
        }
        let home_str = home.to_string_lossy().into_owned();
        let env = |name: &str| (name == "HOME").then(|| home_str.clone());
        crate::boot::boot(&env).unwrap();
        let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
        db.execute_batch(
            "INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, \
             tags, dirty, created_at, updated_at) VALUES ('01JDT000000000000000000001', 'work', \
             '1.0.0', '', '', 'authored', '', '[\"profile\"]', 0, '', ''); \
             INSERT INTO resources (id, type, name, namespace, metadata, content, created_at, \
             updated_at) VALUES ('a9', 'agent', 'helper', 'test', '{}', 'Help.', '', ''); \
             INSERT INTO plugin_resources (plugin_id, resource_id, \"order\") \
             VALUES ('01JDT000000000000000000001', 'a9', 0); \
             INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) \
             VALUES ('default', '[\"claude-code\"]', '');",
        )
        .unwrap();
        let state = Default::default();
        let ctx = crate::Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &state,
            env: &env,
        };
        let project = project.to_string_lossy();
        let agent = ".claude/agents/helper.md";
        for (route, path) in [
            ("restore-file", agent),
            ("file-diff", agent),
            ("commit-resource", ".mcp.json"),
        ] {
            for scope in ["project", "home"] {
                let request = crate::Request {
                    method: "POST".into(),
                    target: format!("/v1/profiles/work/{route}"),
                    headers: vec![("Authorization".into(), "Bearer t".into())],
                    body: serde_json::to_vec(&serde_json::json!({
                        "scope": scope,
                        "projectPath": project,
                        "path": path,
                    }))
                    .unwrap(),
                };
                let response = crate::handle(&request, &ctx).unwrap();
                let body = String::from_utf8(response.body).unwrap();
                assert_eq!(response.status, 400, "{route} {scope}: {body}");
                assert!(body.contains(&outside(path)), "{route} {scope}: {body}");
            }
        }
        let read = |name: &str| std::fs::read_to_string(out.join(name)).unwrap();
        assert_eq!(
            (read("helper.md").as_str(), read("mcp.json").as_str()),
            ("KEPT\n", servers)
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

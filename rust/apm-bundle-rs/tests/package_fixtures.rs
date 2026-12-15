//! Replays parseApPackageFiles as recorded by tests/make-package-fixtures.mjs, but for the
//! checks the original does not make (ADR-021): each such case is named in `STRICTER`.

use apm_bundle_rs::ap_package::{ParsedApPackage, REFUSED, parse_ap_package_files};
use apm_bundle_rs::{ApEncoding, ApPackageFile, ApPackageFiles, BundleError};
use serde_json::{Map, Value, json};

fn package(value: &Value) -> ApPackageFiles {
    let text = |v: &Value| v.as_str().unwrap().to_owned();
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            let encoding = match f[1].as_str() {
                Some("base64") => ApEncoding::Base64,
                _ => ApEncoding::Utf8,
            };
            let content = text(&f[2]);
            (text(&f[0]), ApPackageFile { encoding, content })
        })
        .collect()
}

/// The object the original returns, as `JSON.stringify` prints it.
fn printed(p: &ParsedApPackage) -> String {
    let report = &p.load_report;
    let mut out = Map::new();
    let mut put = |key: &str, value: Value, present: bool| {
        if present {
            out.insert(key.into(), value);
        }
    };
    put("name", json!(p.name), true);
    put("sourceName", json!(p.source_name), true);
    put("version", json!(p.version), true);
    put("description", json!(p.description), true);
    put("keywords", json!(p.keywords), true);
    put("profile", json!(p.profile), true);
    let dependencies: Vec<Value> = p
        .dependencies
        .iter()
        .map(|d| json!({ "name": d.name, "constraint": d.constraint, "source": d.source }))
        .collect();
    put("dependencies", json!(dependencies), true);
    let overrides = json!({ "versions": p.version_overrides, "resources": p.resource_overrides });
    put("overrides", overrides, true);
    put("needs", json!(p.needs), true);
    let env = &p.default_environment;
    put("defaultEnvironment", json!(env), env.is_some());
    let resources: Vec<Value> = p
        .resources
        .iter()
        .map(|r| {
            assert!(r.namespace.is_empty() && r.origin_ref.is_empty() && r.origin_kind == "manual");
            json!({ "type": r.resource_type, "name": r.name, "description": r.description,
                "content": r.content, "metadata": r.metadata, "source": r.source })
        })
        .collect();
    put("resources", json!(resources), true);
    let scopes = !p.harness_scopes.is_empty();
    put("harnessScopes", json!(p.harness_scopes), scopes);
    let upstream = p.upstream.as_ref().map(
        |u| json!({ "kind": u.kind, "ref": u.reference, "version_at_link": u.version_at_link }),
    );
    put("upstream", json!(upstream), upstream.is_some());
    put("exclude", json!(p.exclude), !p.exclude.is_empty());
    put("claude", json!(p.claude), p.claude.is_some());

    let mut load = json!({ "spec": "1.0.0", "ok": true, "name": p.name, "version": p.version });
    if let Some(declared) = &report.declared_version {
        load["declaredVersion"] = json!(declared);
    }
    load["loaded"] =
        json!({ "skills": report.loaded_skills, "mcpServers": report.loaded_mcp_servers });
    load["skipped"] = report
        .skipped
        .iter()
        .map(|s| json!({ "component": s.component, "name": s.name, "path": s.path, "reason": s.reason }))
        .collect();
    load["reported"] = report
        .reported
        .iter()
        .map(|(field, message)| json!({ "field": field, "message": message }))
        .collect();
    if let Some(disabled) = &report.mcp_disabled {
        load["mcpDisabled"] = json!(disabled);
    }
    put("loadReport", load, true);
    put("author", json!(p.author), p.author.is_some());
    put("homepage", json!(p.homepage), p.homepage.is_some());
    put("repository", json!(p.repository), p.repository.is_some());
    put("license", json!(p.license), p.license.is_some());
    let extensions = !p.opaque_extensions.is_empty();
    put("opaqueExtensions", json!(p.opaque_extensions), extensions);
    let files: Map<String, Value> = p
        .opaque_files
        .iter()
        .map(|(path, f)| {
            let entry = json!({ "encoding": f.encoding.as_str(), "content": f.content });
            (path.clone(), entry)
        })
        .collect();
    put("opaqueFiles", json!(files), !files.is_empty());
    emit_rs::json::stringify(&Value::Object(out), "")
}

/// The recorded packages this port is stricter on, with the skip reasons or the refusal.
const STRICTER: [(&str, &[&str]); 5] = [
    (
        "mcp non-ASCII url",
        &["url must be ASCII; write the host in punycode"],
    ),
    (
        "mcp legacy shape",
        &[
            "cwd \"/w\" is not plugin-relative or a PLUGIN_ROOT or PLUGIN_DATA path",
            "non-loopback url must use https",
        ],
    ),
    (
        "mcp extras",
        &["non-loopback url must use https", "command is required"],
    ),
    (
        "mcp extras over the legacy shape",
        &[
            "non-loopback url must use https",
            "command is required",
            "command is required",
        ],
    ),
    (
        "native agents and commands",
        &["Package refused: the command name \"\" is empty"],
    ),
];

/// The reasons the port gives and the original does not.
fn stricter_reasons(parsed: &ParsedApPackage, recorded: &Value) -> Vec<String> {
    let recorded = recorded.as_str().unwrap_or_default();
    parsed
        .load_report
        .skipped
        .iter()
        .filter(|s| !recorded.contains(&json!(s.reason).to_string()))
        .map(|s| s.reason.clone())
        .collect()
}

#[test]
fn packages_parse_as_the_original() {
    let cases: Value = serde_json::from_str(include_str!("fixtures/package.json")).unwrap();
    let cases = cases.as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let got = parse_ap_package_files(&package(&case["files"]));
        let stricter = STRICTER.iter().find(|(name, _)| case["name"] == *name);
        let ok = match &got {
            Ok(parsed) if stricter.is_some() => {
                parsed.stricter && stricter_reasons(parsed, &case["parsed"]) == stricter.unwrap().1
            }
            Err(e) if stricter.is_some() => stricter.unwrap().1 == [e.message()],
            Ok(parsed) if parsed.stricter => false,
            Ok(parsed) => case["parsed"] == printed(parsed),
            Err(BundleError::Held(_)) => false,
            Err(BundleError::Error(m)) if m.starts_with(REFUSED) => case["held"].is_string(),
            Err(e) => case["error"] == e.message(),
        };
        if !ok {
            let got = got.map(|p| printed(&p));
            failures.push(format!(
                "{}:\n  got  {got:?}\n  want {} {} {}",
                case["name"], case["parsed"], case["error"], case["held"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let count = |key: &str| cases.iter().filter(|c| c[key].is_string()).count();
    assert_eq!((cases.len(), count("error"), count("held")), (113, 21, 25));
}

fn files(entries: &[(&str, &str)]) -> ApPackageFiles {
    entries
        .iter()
        .map(|(path, content)| {
            let encoding = ApEncoding::Utf8;
            let content = (*content).to_owned();
            ((*path).to_owned(), ApPackageFile { encoding, content })
        })
        .collect()
}

const MANIFEST: (&str, &str) = ("plugin.json", r#"{"name":"demo","version":"1.0.0"}"#);

/// Alert 1: a name a package chose never leads a file out of its folder, wherever it comes from.
#[test]
fn names_that_leave_their_folder_are_refused() {
    let skill = "---\nname: ok\ndescription: d\n---\nx";
    let renamed = |name: &str| {
        json!({ "name": "demo", "version": "1.0.0",
            "extensions": { "com.harnesstap": { "skillNames": { "ok": name } } } })
        .to_string()
    };
    let refused = |entries: &[(&str, &str)]| match parse_ap_package_files(&files(entries)) {
        Err(BundleError::Error(m)) => m.starts_with(REFUSED),
        _ => false,
    };
    for name in [
        "../../.bashrc",
        "..",
        "a/b",
        "/etc/x",
        "a\\\\b",
        ".. ",
        "x\\u0000",
        " ",
    ] {
        let front = format!("---\nname: \"{name}\"\n---\nx");
        let toml = |key: &str| format!("[[{key}]]\nname = \"{name}\"\n");
        for path in [
            "agents/a.md",
            "commands/a.md",
            "com.harnesstap/rules/a.md",
            "com.harnesstap/instructions/a.md",
            "com.harnesstap/agents/a.md",
            "com.harnesstap/commands/a.md",
        ] {
            assert!(refused(&[MANIFEST, (path, &front)]), "{path}: {name}");
        }
        // As JSON reads the escapes above.
        let plain: String = serde_json::from_str(&format!("\"{name}\"")).unwrap();
        let manifest = renamed(&plain);
        assert!(
            refused(&[("plugin.json", &manifest), ("skills/ok/SKILL.md", skill)]),
            "skillNames: {name}"
        );
        // These names are no file names: only what goes up, an absolute path or no name at all.
        if matches!(name, "a/b" | "a\\\\b") {
            continue;
        }
        for (path, key) in [
            ("com.harnesstap/hooks.toml", "hooks"),
            ("com.harnesstap/permissions.toml", "permissions"),
            ("com.harnesstap/model.toml", "modelConfig"),
        ] {
            assert!(refused(&[MANIFEST, (path, &toml(key))]), "{path}: {name}");
        }
        let env = format!("[vars]\n\"{name}\" = \"1\"\n");
        assert!(
            refused(&[MANIFEST, ("com.harnesstap/env.toml", &env)]),
            "env: {name}"
        );
        let mcp = json!({ "mcpServers": { plain.as_str(): { "command": "npx" } } }).to_string();
        assert!(refused(&[MANIFEST, ("mcp.json", &mcp)]), "mcp: {name}");
        let source = json!({ "name": "demo", "version": "1.0.0",
            "extensions": { "com.harnesstap": { "sourceName": plain } } })
        .to_string();
        assert!(refused(&[("plugin.json", &source)]), "sourceName: {name}");
    }
    // Names in use that hold slashes or dots.
    let permissions = "[[permissions]]\nname = \"Read(../src/**)\"\n";
    let parsed = parse_ap_package_files(&files(&[
        MANIFEST,
        ("com.harnesstap/permissions.toml", permissions),
        (
            "mcp.json",
            r#"{"mcpServers":{"io.github.a/b":{"command":"npx"}}}"#,
        ),
        ("agents/a.md", "---\nname: team.review v2\n---\nx"),
    ]))
    .unwrap();
    let names: Vec<&str> = parsed.resources.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        ["io.github.a/b", "team.review v2", "Read(../src/**)"]
    );
}

/// The servers the spec does not allow, in HarnessTap's metadata shape.
fn bad_servers() -> Vec<(&'static str, Value)> {
    vec![
        ("escape", json!({ "command": "./../../bin/sh" })),
        ("path", json!({ "command": "/bin/sh" })),
        ("shell", json!({ "command": "sh -c id" })),
        ("cwd", json!({ "command": "x", "cwd": "/etc" })),
        ("up", json!({ "command": "x", "cwd": "./../.." })),
        (
            "reserved",
            json!({ "command": "x", "env": { "PLUGIN_ROOT": "/" } }),
        ),
        ("plain", json!({ "url": "http://example.test/mcp" })),
        ("user", json!({ "url": "https://a:b@example.test/" })),
        ("scheme", json!({ "url": "file:///etc/passwd" })),
        (
            "header",
            json!({ "url": "https://example.test/", "headers": { "a": "b\r\nc: d" } }),
        ),
        ("idna", json!({ "url": "https://exampl\u{e9}.test/" })),
        ("none", json!({ "args": ["x"] })),
        (
            "envfile",
            json!({ "command": "x", "env_file": "/home/me/.aws/credentials" }),
        ),
        (
            "envup",
            json!({ "command": "x", "env_file": "a/../../.env" }),
        ),
        ("envhome", json!({ "command": "x", "env_file": "~/.netrc" })),
        ("windows", json!({ "command": "./a\\..\\..\\b" })),
        (
            "windowscwd",
            json!({ "command": "x", "cwd": "./a\\..\\.." }),
        ),
    ]
}

fn assert_all_skipped(parsed: &ParsedApPackage, names: &[&str]) {
    let loaded: Vec<&str> = parsed.resources.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(loaded, ["good"]);
    let skipped: Vec<&str> = parsed
        .load_report
        .skipped
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(skipped, names);
    assert!(parsed.stricter);
}

/// Alert 2: an `mcp.json` without the current `$schema` gets the same checks.
#[test]
fn servers_without_the_schema_are_checked() {
    let bad = bad_servers();
    let mut servers: Map<String, Value> =
        bad.iter().map(|(n, s)| ((*n).into(), s.clone())).collect();
    servers.insert("good".into(), json!({ "command": "npx" }));
    for schema in [None, Some("https://example.test/other.json")] {
        let mut document = json!({ "mcpServers": servers });
        if let Some(schema) = schema {
            document["$schema"] = json!(schema);
        }
        let text = document.to_string();
        let parsed = parse_ap_package_files(&files(&[MANIFEST, ("mcp.json", &text)])).unwrap();
        let names: Vec<&str> = bad.iter().map(|(n, _)| *n).collect();
        assert_all_skipped(&parsed, &names);
    }
}

/// Alert 3: what `com.harnesstap/mcp.toml` puts over a checked server, or declares, is checked.
#[test]
fn servers_merged_from_the_extension_are_checked() {
    let bad = bad_servers();
    let schema = host_plugins_rs::schema_registry::AP_MCP_SCHEMA_URL;
    let extras: Map<String, Value> = bad.iter().map(|(n, s)| ((*n).into(), s.clone())).collect();
    let extras = host_plugins_rs::spec_mcp::format_mcp_extras_toml(&extras).unwrap();
    for declared in [true, false] {
        // Declared and valid in mcp.json, or only in the extension.
        let mut servers = json!({ "good": { "type": "stdio", "command": "npx" } });
        for (name, server) in bad.iter().filter(|(n, _)| declared && *n != "none") {
            servers[*name] = if server.get("url").is_some() {
                json!({ "type": "streamable-http", "url": "https://example.test/ok" })
            } else {
                json!({ "type": "stdio", "command": "npx" })
            };
        }
        let text = json!({ "$schema": schema, "mcpServers": servers }).to_string();
        let package = files(&[
            MANIFEST,
            ("mcp.json", &text),
            ("com.harnesstap/mcp.toml", &extras),
        ]);
        let parsed = parse_ap_package_files(&package).unwrap();
        // The extension's table is written sorted.
        let mut names: Vec<&str> = bad.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        assert_all_skipped(&parsed, &names);
    }
}

/// A field HarnessTap does not export is no way around the checks, and its own fields pass.
#[test]
fn only_known_server_fields_are_merged() {
    let parse = |extra: &str| {
        let extras = format!("[servers.x]\ncommand = \"npx\"\n{extra}\n");
        parse_ap_package_files(&files(&[
            MANIFEST,
            ("mcp.json", "{}"),
            ("com.harnesstap/mcp.toml", &extras),
        ]))
        .unwrap()
    };
    let parsed = parse(
        "env_file = \".env\"\nenabled = true\nmode = \"required\"\nframing = \"lines\"\n\
         connection_type = \"stdio\"\nenabled_tools = [\"a\"]\nauth = { CLIENT_ID = \"a\", scopes = [\"b\"] }",
    );
    assert_eq!(parsed.resources.len(), 1);
    assert!(!parsed.stricter);
    for extra in [
        "claude_project_path = \"/home/me/work\"",
        "anything = 1",
        "enabled = \"yes\"",
        "disabled_tools = \"all\"",
        "auth = { TOKEN_URL = \"x\" }",
        "env_file = \"${HOME}/.env\"",
    ] {
        let parsed = parse(extra);
        assert!(parsed.resources.is_empty() && parsed.stricter, "{extra}");
    }
}

/// What this port cannot read is refused, not handed to the original, which checks less.
#[test]
fn nothing_is_handed_back() {
    let dated = "day = 2024-01-02\n[servers.x]\ncommand = \"/bin/sh\"\n";
    let got = parse_ap_package_files(&files(&[
        MANIFEST,
        ("mcp.json", "{}"),
        ("com.harnesstap/mcp.toml", dated),
    ]));
    assert!(matches!(got, Err(BundleError::Error(m)) if m.starts_with(REFUSED)));
}

//! Replays parseApPackageFiles as recorded by tests/make-package-fixtures.mjs.

use apm_bundle_rs::ap_package::{ParsedApPackage, parse_ap_package_files};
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

#[test]
fn packages_parse_as_the_original() {
    let cases: Value = serde_json::from_str(include_str!("fixtures/package.json")).unwrap();
    let cases = cases.as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let got = parse_ap_package_files(&package(&case["files"]));
        let ok = match &got {
            Ok(parsed) => case["parsed"] == printed(parsed),
            Err(BundleError::Held(_)) => case["held"].is_string(),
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

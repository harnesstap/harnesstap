//! The commands that install from a catalog, or list it: what is asked, what is stored, and
//! that a package or an answer that cannot be used leaves the library as it was. The catalog is
//! a server of the test on 127.0.0.1.

mod stub;

use serde_json::{Value, json};
use stub::{Home, cli, library, rows, start};

const ORGS: &str = "org=harnesstap-cloud&org=harnessdeck-cloud&org=acme";
const SKILL: &str = "---\nname: a\ndescription: b\n---\nc\n";

fn row(catalog: &str, slug: &str, version: &str) -> Value {
    json!({ "orgSlug": "acme", "catalogSlug": catalog, "slug": slug, "latestVersion": version })
}

fn page(rows: Value) -> Value {
    json!([{ "body": json!({ "plugins": rows, "nextCursor": null }).to_string() }])
}

/// A package of `name` 1.4.0 with a skill, `manifest` added to its plugin.json.
fn package(name: &str, manifest: Value, files: Value) -> Value {
    let mut plugin = json!({ "name": name, "version": "1.4.0" });
    let plugin = plugin.as_object_mut().unwrap();
    plugin.extend(manifest.as_object().unwrap().clone());
    let text = |content: String| json!({ "encoding": "utf8", "content": content });
    let mut all = json!({
        "plugin.json": text(json!(plugin).to_string()),
        "skills/a/SKILL.md": text(SKILL.to_owned()),
    });
    let all = all.as_object_mut().unwrap();
    all.extend(files.as_object().unwrap().clone());
    let body = json!({ "schema": "urn:harnesstap:ap-package:v1", "files": all }).to_string();
    json!([{ "body": body }])
}

/// The part of a manifest that needs `name` 1.4.0 from its catalog.
fn needing(name: &str) -> Value {
    let dependency = json!({ "name": name, "constraint": "1.4.0", "source": "catalog" });
    let ours = json!({ "dependencies": [dependency] });
    json!({ "extensions": { "com.harnesstap": ours } })
}

fn package_url(slug: &str) -> String {
    format!("GET /api/public/acme/tools/{slug}/versions/1.4.0/package")
}

/// A home that connects the org `acme`.
fn connected(plugins: &Value, stub: &Value) -> (Home, stub::Seen) {
    let (home, seen) = start(plugins, stub);
    let config = r#"{"catalog":{"connectedOrgs":["acme"]}}"#;
    std::fs::write(home.dir.join(".harnesstap/config.jsonc"), config).unwrap();
    (home, seen)
}

fn plugins(home: &Home) -> Value {
    let sql = "SELECT name, version, origin, origin_locator, tags FROM plugins ORDER BY name";
    rows(&library(home), sql)
}

fn requests(seen: &stub::Seen) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let asked = seen.iter().map(|r| r["request"].as_str().unwrap());
    asked.map(str::to_owned).collect()
}

#[test]
fn a_plugin_is_pulled_with_what_it_depends_on() {
    let needs = needing("acme/tools/base");
    let stub = json!({
        package_url("solo"): package("solo", needs, json!({})),
        package_url("base"): package("base", json!({}), json!({})),
    });
    let args = ["plugin", "pull", "acme/tools/solo@1.4.0"];
    let (mut home, seen) = connected(&json!([]), &stub);
    let out = cli(&mut home, &args).expect("answered");
    assert_eq!(out.2, 0, "{out:?}");
    let line = "Installed plugin solo from acme/tools/solo\n";
    assert!(out.0.contains(line), "{out:?}");
    assert_eq!(
        plugins(&home),
        json!([
            "base|1.4.0|catalog|acme/tools/base|[]",
            "solo|1.4.0|catalog|acme/tools/solo|[]"
        ])
    );
    let asked = requests(&seen);
    let listed =
        "GET /api/public/plugins?catalog=tools&limit=50&org=acme&selector=acme%2Ftools%2Fbase";
    assert_eq!(asked, [&package_url("solo"), listed, &package_url("base")]);
    // Installed already: nothing changes.
    let again = cli(&mut home, &[&args[..], &["--format", "json"]].concat()).expect("answered");
    let again: Value = serde_json::from_str(&again.0).unwrap();
    assert_eq!(
        again,
        json!({ "plugin_name": "solo", "org_slug": "acme", "catalog_slug": "tools", "plugin_slug": "solo", "version": "1.4.0" })
    );
    assert_eq!(plugins(&home).as_array().unwrap().len(), 2);
}

#[test]
fn a_bare_name_is_looked_for_in_the_catalogs() {
    let list = |name: &str| format!("GET /api/public/plugins?q={name}&limit=100&sort=name&{ORGS}");
    let stub = json!({
        list("solo"): page(json!([row("tools", "solo", "1.4.0"), row("tools", "solo-two", "2.0.0")])),
        list("twin"): page(json!([row("tools", "twin", "1.4.0"), row("other", "twin", "1.4.0")])),
        list("none"): page(json!([])),
        list("odd"): page(json!([row("tools;touch x", "odd", "1.4.0"), row("tools", "odd", "1$(touch x)")])),
        package_url("solo"): package("solo", json!({}), json!({})),
    });
    let (mut home, seen) = connected(&json!([]), &stub);
    let twin = cli(&mut home, &["plugin", "pull", "twin"]).expect("answered");
    let none = cli(&mut home, &["plugin", "pull", "none"]).expect("answered");
    assert_eq!((twin.2, none.2), (1, 1), "{:?}", requests(&seen));
    assert!(
        twin.1.contains("acme/tools/twin") && twin.1.contains("acme/other/twin"),
        "{twin:?}"
    );
    assert!(none.1.contains("Plugin not found: none"), "{none:?}");
    let odd = cli(&mut home, &["plugin", "pull", "odd"]).expect("answered");
    assert_eq!(odd.2, 1);
    assert!(!format!("{odd:?}").contains("touch"), "{odd:?}");
    assert_eq!(plugins(&home), json!([]));
    let solo = cli(&mut home, &["profile", "pull", "solo"]).expect("answered");
    assert_eq!(solo.2, 0, "{solo:?} {:?}", requests(&seen));
    let tagged = r#"solo|1.4.0|catalog|acme/tools/solo|["profile"]"#;
    assert_eq!(plugins(&home), json!([tagged]));
}

#[test]
fn what_cannot_be_installed_leaves_the_library_alone() {
    let mine = json!([{ "name": "solo", "version": "1.4.0", "origin": "authored" }]);
    let text = json!({ "encoding": "utf8", "content": "x" });
    let good = package("solo", json!({}), json!({}));
    for (label, held, answer) in [
        ("a name of the library", &mine, good),
        (
            "a path out",
            &json!([]),
            package("solo", json!({}), json!({ "../x": text })),
        ),
        ("not a package", &json!([]), json!([{ "body": "{}" }])),
        (
            "yanked",
            &json!([]),
            json!([{ "status": 410, "body": r#"{"reason":"bad \u001b[2J"}"# }]),
        ),
    ] {
        let gone = json!([{ "status": 404, "body": "{}" }]);
        let stub = json!({ package_url("solo"): answer, package_url("gone"): gone });
        let (mut home, _seen) = connected(held, &stub);
        let before = plugins(&home);
        let resources = "SELECT name FROM resources";
        let kept = rows(&library(&home), resources);
        let out = cli(&mut home, &["plugin", "pull", "acme/tools/solo@1.4.0"]).expect("answered");
        assert_eq!((out.2, out.0.as_str()), (1, ""), "{label}: {out:?}");
        assert!(
            !out.1.contains('\u{1b}') && out.1.len() > 5,
            "{label}: {out:?}"
        );
        assert_eq!(plugins(&home), before, "{label}");
        assert_eq!(rows(&library(&home), resources), kept, "{label}");
    }
}

#[test]
fn a_catalog_is_connected_whether_it_is_known_or_not() {
    let org = |org: &str| format!("GET /api/public/plugins?limit=1&org={org}");
    let one = "GET /api/public/plugins?limit=1&selector=acme%2Ftools%2Fsolo";
    let stub = json!({
        org("acme"): page(json!([row("tools", "solo", "1.4.0")])),
        org("nobody"): page(json!([])),
        one: page(json!([row("tools", "solo", "1.4.0")])),
    });
    let (mut home, seen) = start(&json!([]), &stub);
    for (args, said) in [
        (["org", "Acme"], "Connected catalog org acme"),
        (
            ["org", "nobody"],
            "No public plugins found for org nobody yet",
        ),
        (
            ["plugin", "acme/tools/solo"],
            "Connected catalog plugin acme/tools/solo",
        ),
    ] {
        let args = [&["plugin", "catalog", "connect"][..], &args].concat();
        let out = cli(&mut home, &args).expect("answered");
        let all = format!("{}{}", out.0, out.1);
        assert!(
            out.2 == 0 && all.contains(said),
            "{out:?} {:?}",
            requests(&seen)
        );
    }
    let config = std::fs::read_to_string(home.dir.join(".harnesstap/config.jsonc")).unwrap();
    let config: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(
        config["catalog"]["connectedOrgs"],
        json!(["acme", "nobody"])
    );
    assert_eq!(
        config["catalog"]["connectedPlugins"],
        json!(["acme/tools/solo"])
    );
    // A server that fails: nothing is saved.
    let out = cli(&mut home, &["plugin", "catalog", "connect", "org", "other"]).expect("answered");
    assert_eq!(out.2, 1, "{out:?}");
    let after = std::fs::read_to_string(home.dir.join(".harnesstap/config.jsonc")).unwrap();
    assert!(!after.contains("other"), "{after}");
}

#[test]
fn remote_plugins_are_listed_page_by_page() {
    let first = format!("GET /api/public/plugins?limit=50&{ORGS}");
    let next = format!("GET /api/public/plugins?limit=50&cursor=n&{ORGS}");
    let mut named = row("tools", "solo", "1.4.0");
    named["name"] = json!("S\u{f6}lo \u{1b}[2J");
    let stub = json!({
        first: [{ "body": json!({ "plugins": [named], "nextCursor": "n" }).to_string() }],
        next: [{ "status": 500, "body": "{}" }],
    });
    let mine = json!([{ "name": "m\u{ef}ne", "version": "1.0.0", "origin": "authored" }]);
    let (mut home, seen) = connected(&mine, &stub);
    let out = cli(&mut home, &["plugin", "list", "--remote"]).expect("answered");
    assert_eq!(out.2, 0, "{out:?}");
    for part in [
        "m\u{ef}ne",
        "acme/tools/solo",
        "S\u{f6}lo",
        "1 local · 1 remote plugin across 1 source",
    ] {
        assert!(
            out.0.contains(part),
            "{part}: {out:?} {:?}",
            requests(&seen)
        );
    }
    assert!(
        !out.0.contains('\u{1b}') && out.0.contains("public plugins: 500"),
        "{out:?}"
    );
    let out = cli(
        &mut home,
        &["plugin", "list", "--remote", "--format", "json"],
    )
    .unwrap();
    let out: Value = serde_json::from_str(&out.0).unwrap();
    assert_eq!(out["local"][0]["name"], "m\u{ef}ne");
    assert_eq!(out["remote"][0]["slug"], "solo");
    assert_eq!(out["sources"][0]["pluginCount"], 1);
    assert!(out["sources"][0]["error"].is_string());
}

#[test]
fn a_missing_profile_is_pulled_before_it_is_used() {
    let stub = json!({ package_url("solo"): package("solo", json!({}), json!({})) });
    let (mut home, seen) = connected(&json!([]), &stub);
    let asked = "acme/tools/solo@1.4.0";
    let stopped = cli(&mut home, &["profile", "use", asked, "--no-pull"]).expect("answered");
    assert!(stopped.2 == 1 && requests(&seen).is_empty(), "{stopped:?}");
    let out = cli(
        &mut home,
        &["profile", "use", asked, "--harness", "claude-code"],
    )
    .expect("answered");
    assert_eq!(out.2, 0, "{out:?}");
    assert!(
        out.0
            .contains("Pulled profile solo from acme/tools/solo@1.4.0\n"),
        "{out:?}"
    );
    assert!(
        plugins(&home)[0]
            .as_str()
            .unwrap()
            .starts_with("solo|1.4.0|catalog")
    );
    let out = cli(&mut home, &["profile", "use", "acme/tools/gone@1.4.0"]).expect("answered");
    assert!(
        out.2 == 1 && out.1.contains("pulling acme/tools/gone@1.4.0 failed"),
        "{out:?}"
    );
}

#[test]
fn apply_installs_the_plugin_it_names() {
    let stub = json!({ package_url("solo"): package("solo", json!({}), json!({})) });
    let (mut home, _seen) = connected(&json!([]), &stub);
    let args = ["apply", "acme/tools/solo@1.4.0", "--harness", "claude-code"];
    let out = cli(&mut home, &args).expect("answered");
    assert_eq!(out.2, 0, "{out:?}");
    assert!(
        out.0.contains("Fetched acme/tools/solo@1.4.0 from catalog"),
        "{out:?}"
    );
    assert!(
        home.dir.join(".claude/skills/a/SKILL.md").exists(),
        "{out:?}"
    );
}

/// The files called SKILL.md under `folder`.
fn skills(folder: &std::path::Path) -> usize {
    let entries = std::fs::read_dir(folder).unwrap().flatten();
    entries
        .map(|entry| match entry.file_type().unwrap().is_dir() {
            true => skills(&entry.path()),
            false => usize::from(entry.file_name() == "SKILL.md"),
        })
        .sum()
}

#[test]
fn a_dry_run_leaves_nothing_of_what_it_would_install() {
    let stub = json!({ package_url("solo"): package("solo", json!({}), json!({})) });
    let (mut home, seen) = connected(&json!([]), &stub);
    let args = ["apply", "acme/tools/solo@1.4.0", "--harness", "claude-code"];
    let shown = cli(&mut home, &[&args[..], &["--dry-run"]].concat()).expect("answered");
    assert!(shown.0.contains("Would write"), "{shown:?}");
    assert_eq!(requests(&seen), [package_url("solo")]);
    assert_eq!(plugins(&home), json!([]));
    assert_eq!(skills(&home.dir), 0);
    // The apply itself keeps them: the check above looks in the right place.
    assert!(cli(&mut home, &args).is_some());
    assert!(skills(&home.dir) > 1);
}

#[test]
fn a_pulled_profile_that_cannot_be_applied_here_says_so() {
    let pinned = json!({ "name": "linter@market", "constraint": "*", "source": "marketplace" });
    let needs = json!({ "extensions": { "com.harnesstap": { "dependencies": [pinned] } } });
    let stub = json!({ package_url("solo"): package("solo", needs, json!({})) });
    let (mut home, seen) = connected(&json!([]), &stub);
    let args = ["profile", "use", "acme/tools/solo@1.4.0", "--harness"];
    let args = [&args[..], &["claude-code"]].concat();
    let out = cli(&mut home, &args).expect("answered: the library has changed");
    assert!(
        out.2 == 1
            && out.1.contains("Pass --yes to install pinned plugins")
            && out.1.contains("linter@market")
            && out
                .0
                .contains("Pulled profile solo from acme/tools/solo@1.4.0"),
        "{out:?}"
    );
    assert_eq!(plugins(&home).as_array().unwrap().len(), 1);
    assert_eq!(requests(&seen), [package_url("solo")]);
    // Asked again, it is a profile of the library: nothing is pulled.
    let args = ["profile", "use", "solo", "--harness", "claude-code"];
    assert_eq!(cli(&mut home, &args).expect("answered").2, 1);
    assert_eq!(requests(&seen).len(), 1);
}

#[test]
fn apply_takes_the_url_or_the_file_of_a_package() {
    let body = package("solo", json!({}), json!({}));
    let stub = json!({ "GET /solo.ap.json": body });
    let (mut home, seen) = connected(&json!([]), &stub);
    let accounts = json!({ "default_account": "me", "accounts": { "me": {
        "cloudBaseUrl": home.root, "accessToken": "fake-1",
    } } });
    let store = home.dir.join(".harnesstap/cloud-accounts.json");
    std::fs::write(store, accounts.to_string()).unwrap();
    let url = format!("{}/solo.ap.json", home.root);
    let out = cli(&mut home, &["apply", &url, "--harness", "claude-code"]).expect("answered");
    assert_eq!(out.2, 0, "{out:?}");
    assert!(home.dir.join(".claude/skills/a/SKILL.md").exists());
    let asked = seen.lock().unwrap()[0].clone();
    assert!(asked.get("authorization").is_none(), "{asked}");
    let stored = plugins(&home);
    assert_eq!(stored.as_array().unwrap().len(), 1, "{stored}");

    let (mut home, _seen) = connected(&json!([]), &json!({}));
    let file = home.dir.join("solo.ap.json");
    std::fs::write(&file, body[0]["body"].as_str().unwrap()).unwrap();
    let file = file.to_str().unwrap();
    for _ in 0..2 {
        // The second time, the plugin of the library is used.
        let out = cli(&mut home, &["apply", file, "--harness", "claude-code"]).expect("answered");
        assert_eq!(out.2, 0, "{out:?}");
    }
    assert_eq!(plugins(&home), stored);
    let out = cli(&mut home, &["apply", file, "solo"]).expect("answered");
    assert!(out.2 == 1 && out.1.contains("cannot be mixed"), "{out:?}");
}

#[test]
fn a_package_url_that_cannot_be_used_leaves_nothing() {
    let text = json!({ "encoding": "utf8", "content": "x" });
    let elsewhere = json!([{ "status": 302, "headers": { "location": "http://127.0.0.1:1/x" } }]);
    let stub = json!({
        "GET /out": package("solo", json!({}), json!({ "../x": text })),
        "GET /text": [{ "body": "<html>" }],
        "GET /gone": [{ "status": 404, "body": "no" }],
        "GET /moved": elsewhere,
    });
    let (mut home, seen) = connected(&json!([]), &stub);
    let root = home.root.clone();
    let at = |path: &str| format!("{root}/{path}");
    for (url, said) in [
        (at("out"), ""),
        (at("text"), ""),
        (at("gone"), "Failed to fetch plugin export (404)"),
        (at("moved"), "redirects somewhere else"),
        ("http://package.invalid/x".to_owned(), "over https"),
    ] {
        let out = cli(&mut home, &["apply", &url, "--harness", "claude-code"]).expect("answered");
        assert!(out.2 == 1 && out.1.contains(said), "{url}: {out:?}");
        assert_eq!(plugins(&home), json!([]), "{url}");
        assert_eq!(skills(&home.dir), 0, "{url}");
    }
    let secret = "https://me:hidden@package.invalid/x";
    let out = cli(&mut home, &["apply", secret]).expect("answered");
    assert!(out.2 == 1 && !out.1.contains("hidden"), "{out:?}");
    assert_eq!(requests(&seen).len(), 4);
}

#[test]
fn a_package_that_is_not_what_it_says_is_refused() {
    let text = |content: &str| json!({ "encoding": "utf8", "content": content });
    let lock = "pack:\n  bundle_files:\n    plugin.json: 0000\n    skills/a/SKILL.md: 0000\n";
    let odd = json!({ "mcpServers": { "s": { "command": "run", "cwd": "./a\\..\\.." } } });
    let changed = json!({ "skills/a/SKILL.md": text(&format!("{SKILL}More.\n")) });
    let stub = json!({
        "GET /solo": package("solo", json!({}), json!({})),
        "GET /other": package("solo", json!({}), changed),
        "GET /hash": package("hash", json!({}), json!({ "apm.lock.yaml": text(lock) })),
        "GET /part": package("part", json!({}), json!({ "mcp.json": text(&odd.to_string()) })),
    });
    let (mut home, _seen) = connected(&json!([]), &stub);
    let root = home.root.clone();
    let apply = |home: &mut Home, path: &str| {
        let url = format!("{root}/{path}");
        cli(home, &["apply", &url, "--harness", "claude-code"]).expect("answered")
    };
    for _ in 0..2 {
        let out = apply(&mut home, "solo");
        assert_eq!(out.2, 0, "{out:?}");
    }
    let before = skills(&home.dir);
    for (path, said) in [
        ("other", "already in the library with other content"),
        ("hash", "Bundle hash mismatch"),
        ("part", "does not import"),
    ] {
        let out = apply(&mut home, path);
        assert!(out.2 == 1 && out.1.contains(said), "{path}: {out:?}");
    }
    assert_eq!(plugins(&home).as_array().unwrap().len(), 1);
    assert_eq!(skills(&home.dir), before);
}

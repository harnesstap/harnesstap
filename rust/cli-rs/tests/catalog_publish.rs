//! `plugin publish`, its plan and `profile publish`: what is sent, what the library holds after,
//! and that a plugin that cannot be published leaves both as they were. The cloud is a server of
//! the test on 127.0.0.1, with a made-up account.

mod stub;

use serde_json::{Value, json};
use stub::{Home, Seen, cli, hold, library, rows, start};

const ORGS: &str = "GET /api/me/orgs";
const LIST: &str = "GET /api/plugins?orgId=o1";
const CREATE: &str = "POST /api/plugins";
const PUBLISH: &str = "PATCH /api/plugins";
const RENEW: &str = "POST /api/cli/token/refresh";

fn body(value: &Value) -> Value {
    json!({ "body": value.to_string() })
}

fn refusal(status: u16, value: &Value) -> Value {
    json!({ "status": status, "body": value.to_string() })
}

/// A cloud with the org `acme`, `plugins` in it, and `more` answers.
fn cloud(plugins: &Value, more: &Value) -> Value {
    let mut stub = json!({
        ORGS: [body(&json!({ "orgs": [{ "id": "o1", "slug": "acme" }] }))],
        LIST: [body(&json!({ "plugins": plugins }))],
        CREATE: [body(&json!({ "plugin": { "id": "p9", "slug": "solo" } }))],
        PUBLISH: [body(&json!({ "version": { "version": "1.4.1" } }))],
    });
    let more = more.as_object().unwrap().clone();
    stub.as_object_mut().unwrap().extend(more);
    stub
}

fn solo(more: &Value) -> Value {
    let mut plugin = json!({
        "name": "solo", "version": "1.4.0", "description": "Does it", "origin": "authored",
        "org_slug": "", "catalog_slug": "",
    });
    let more = more.as_object().unwrap().clone();
    plugin.as_object_mut().unwrap().extend(more);
    plugin
}

/// A home with `plugins`, a skill in the first one, signed in, and `acme/tools` registered.
fn signed_in(plugins: &Value, stub: &Value) -> (Home, Seen) {
    let mut resources = json!([{
        "type": "skill", "name": "a", "description": "b", "content": "c\n",
        "metadata": "{}", "plugins": [0],
    }]);
    // The first plugin needs the second one, when there is one.
    if let Some(needed) = plugins.get(1) {
        resources.as_array_mut().unwrap().push(json!({
            "type": "plugin", "name": needed["name"], "description": "", "content": "",
            "metadata": "{}", "plugins": [0],
        }));
    }
    signed_in_with(plugins, &resources, stub)
}

fn signed_in_with(plugins: &Value, resources: &Value, stub: &Value) -> (Home, Seen) {
    let (home, seen) = start(plugins, stub);
    hold(&home, resources);
    let accounts = json!({ "default_account": "me", "accounts": { "me": {
        "cloudBaseUrl": home.root, "accessToken": "fake-1", "refreshToken": "fake-r1",
    } } });
    let config = json!({ "catalog": { "registered": [{ "org": "acme", "catalog": "tools" }] } });
    for (name, value) in [("cloud-accounts.json", accounts), ("config.jsonc", config)] {
        let path = home.dir.join(".harnesstap").join(name);
        std::fs::write(path, value.to_string()).unwrap();
    }
    (home, seen)
}

fn requests(seen: &Seen) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let request = |r: &Value| r["request"].as_str().unwrap().to_owned();
    seen.iter().map(request).collect()
}

fn sent(seen: &Seen, request: &str) -> Value {
    let seen = seen.lock().unwrap();
    let last = seen.iter().rev().find(|r| r["request"] == request).unwrap();
    serde_json::from_str(last["body"].as_str().unwrap()).unwrap()
}

fn held(home: &Home) -> Value {
    let sql = "SELECT name, version, org_slug, catalog_slug FROM plugins ORDER BY name, version";
    rows(&library(home), sql)
}

#[test]
fn a_new_plugin_is_made_then_published() {
    let stub = cloud(&json!([]), &json!({}));
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &stub);
    let run = cli(&mut home, &["plugin", "publish", "solo"]).expect("answered");
    assert_eq!(run.2, 0, "{run:?}");
    assert!(
        run.0.contains("Published solo to acme/tools/solo@1.4.1"),
        "{run:?}"
    );
    assert_eq!(requests(&seen), [ORGS, LIST, CREATE, PUBLISH]);
    let made = json!({
        "orgId": "o1", "name": "solo", "slug": "solo", "summary": "Does it", "catalogSlug": "tools",
    });
    assert_eq!(sent(&seen, CREATE), made);
    let published = sent(&seen, PUBLISH);
    assert_eq!(
        (&published["pluginId"], &published["version"]),
        (&json!("p9"), &json!("1.0.0"))
    );
    assert!(published["package"]["files"]["skills/a/SKILL.md"].is_object());
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|r| r["authorization"] == "Bearer fake-1")
    );
    assert_eq!(held(&home), json!(["solo|1.4.1|acme|tools"]));
}

#[test]
fn a_known_plugin_gets_its_next_version_with_a_renewed_token() {
    let known =
        json!([{ "id": "p1", "slug": "solo", "catalogSlug": "tools", "latestVersion": "2.0.9" }]);
    let renewed = body(&json!({ "access_token": "fake-2", "refresh_token": "fake-r2" }));
    let done = body(&json!({ "version": { "version": "2.0.10" } }));
    let stub = cloud(
        &known,
        &json!({ RENEW: [renewed], PUBLISH: [refusal(401, &json!({})), done] }),
    );
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &stub);
    let args = [
        "plugin",
        "publish",
        "solo",
        "acme/tools",
        "--format",
        "json",
    ];
    let run = cli(&mut home, &args).expect("answered");
    assert_eq!(run.2, 0, "{run:?}");
    let printed: Value = serde_json::from_str(&run.0).unwrap();
    let row = json!({ "org": "acme", "catalog": "tools", "ok": true, "version": "2.0.10" });
    assert_eq!(printed, json!({ "plugin": "solo", "results": [row] }));
    assert_eq!(requests(&seen), [ORGS, LIST, PUBLISH, RENEW, PUBLISH]);
    assert_eq!(sent(&seen, PUBLISH)["version"], "2.0.10");
    assert_eq!(seen.lock().unwrap()[4]["authorization"], "Bearer fake-2");
}

#[test]
fn what_cannot_be_published_sends_nothing_and_changes_nothing() {
    let needs = json!([solo(&json!({})), solo(&json!({ "name": "base" }))]);
    let one = |more: Value| json!([solo(&more)]);
    for (plugins, args, said) in [
        (
            one(json!({ "dirty": "1" })),
            vec![],
            "has unpublished edits",
        ),
        (
            one(json!({ "origin": "catalog" })),
            vec![],
            "ht plugin fork solo",
        ),
        (one(json!({})), vec!["--version", "1.4.0"], "must differ"),
        (
            one(json!({})),
            vec!["--version", "2.0.0", "--org", "a", "--format", "xml"],
            "format",
        ),
        (
            one(json!({})),
            vec!["not-a-target", "--version", "2.0.0"],
            "org/catalog",
        ),
        (needs, vec![], "not in a catalog: base"),
    ] {
        let (mut home, seen) = signed_in(&plugins, &cloud(&json!([]), &json!({})));
        let before = held(&home);
        let args = [vec!["plugin", "publish", "solo"], args].concat();
        let run = cli(&mut home, &args).unwrap_or_else(|| panic!("handed back: {args:?}"));
        assert_eq!(run.2, 1, "{args:?} {run:?}");
        assert!(run.1.contains(said), "{args:?} {run:?}");
        assert_eq!((requests(&seen), held(&home)), (vec![], before), "{args:?}");
    }
}

#[test]
fn a_refused_publish_fails_and_is_not_sent_again() {
    let long = "x".repeat(2000);
    let hidden = json!({ "error": { "code": "invalid_exclude", "entry": "skill:a;touch x" } });
    for (more, args, said, sent) in [
        (
            json!({ CREATE: [refusal(409, &json!({}))] }),
            vec![],
            "already exists in that catalog",
            1,
        ),
        (
            json!({ PUBLISH: [refusal(500, &json!({ "error": { "code": "c", "message": "no\u{1b}[2J" } }))] }),
            vec![],
            "publish failed: 500 no\\u{1b}[2J",
            1,
        ),
        (
            json!({ PUBLISH: [refusal(400, &json!({ "error": { "code": "c", "message": long } }))] }),
            vec![],
            "xxx...",
            1,
        ),
        (
            json!({ PUBLISH: [refusal(400, &hidden)] }),
            vec![],
            "hidden item",
            1,
        ),
        (
            json!({ ORGS: [body(&json!({ "orgs": [] }))] }),
            vec![],
            "Organization not found: acme",
            0,
        ),
        (
            json!({}),
            vec!["--account", "other"],
            "No cloud account configured for acme/tools",
            0,
        ),
        (
            json!({ PUBLISH: [body(&json!({ "version": { "version": "1\u{1b}" } }))] }),
            vec![],
            "cannot be read",
            1,
        ),
    ] {
        let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &cloud(&json!([]), &more));
        let args = [vec!["plugin", "publish", "solo"], args].concat();
        let run = cli(&mut home, &args).expect("answered");
        assert_eq!(run.2, 1, "{run:?}");
        assert!(
            run.1.contains(said) && !run.1.contains('\u{1b}') && !run.1.contains("--unhide"),
            "{said}: {run:?}"
        );
        let changes = requests(&seen).iter().filter(|r| *r == CREATE).count();
        assert_eq!(changes, sent, "{said}");
        assert_eq!(held(&home), json!(["solo|1.4.0||"]), "{said}");
    }
}

#[test]
fn a_cut_version_stays_when_the_server_refuses() {
    let stub = cloud(&json!([]), &json!({ PUBLISH: [refusal(500, &json!({}))] }));
    let (mut home, _) = signed_in(&json!([solo(&json!({ "dirty": "1" }))]), &stub);
    let run = cli(
        &mut home,
        &["plugin", "publish", "solo", "--version", "1.5.0"],
    )
    .unwrap();
    assert_eq!(run.2, 1, "{run:?}");
    assert!(
        held(&home).to_string().contains("solo|1.5.0"),
        "{}",
        held(&home)
    );
}

#[test]
fn a_plan_names_the_next_version_and_changes_nothing() {
    let known =
        json!([{ "id": "p1", "slug": "solo", "catalogSlug": "tools", "latestVersion": "1.4.2" }]);
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &cloud(&known, &json!({})));
    let run = cli(&mut home, &["plugin", "publish", "plan", "solo"]).expect("answered");
    assert_eq!(
        (run.0.as_str(), run.2),
        ("acme/tools/solo (account: me) → 1.4.3\n", 0),
        "{run:?}"
    );
    let args = ["plugin", "publish", "plan", "solo", "--format", "json"];
    let run = cli(&mut home, &args).expect("answered");
    let plan = json!({
        "target": { "org": "acme", "catalog": "tools" }, "account": "me", "nextVersion": "1.4.3", "ok": true,
    });
    let printed: Value = serde_json::from_str(&run.0).unwrap();
    assert_eq!(printed, json!({ "plugin": "solo", "plans": [plan] }));
    assert_eq!(requests(&seen), [ORGS, LIST, ORGS, LIST]);
    assert_eq!(held(&home), json!(["solo|1.4.0||"]));
}

#[test]
fn a_profile_is_published_with_a_word_on_what_it_lacks() {
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &cloud(&json!([]), &json!({})));
    let args = [
        "profile",
        "publish",
        "solo",
        "--org",
        "ACME",
        "--catalog",
        "tools",
    ];
    let run = cli(&mut home, &args).expect("answered");
    assert_eq!(run.2, 0, "{run:?}");
    assert!(
        run.0.contains("Published solo to acme/tools/solo@1.4.1"),
        "{run:?}"
    );
    let all = format!("{}{}", run.0, run.1);
    assert!(
        all.contains("Plugin \"solo\" is not tagged as a profile."),
        "{run:?}"
    );
    assert_eq!(requests(&seen).len(), 4);
}

/// A name the package cannot keep is told, and stops a strict publish.
#[test]
fn what_a_package_changes_is_told() {
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &cloud(&json!([]), &json!({})));
    let db = library(&home);
    db.execute("UPDATE resources SET name = 'My Skill'", [])
        .unwrap();
    drop(db);
    let run = cli(&mut home, &["plugin", "publish", "solo"]).expect("answered");
    assert_eq!(run.2, 0, "{run:?}");
    assert!(run.1.contains("was renamed to \"my-skill\""), "{run:?}");
    let strict = cli(&mut home, &["plugin", "publish", "solo", "--strict"]).expect("answered");
    assert_eq!(strict.2, 1, "{strict:?}");
    assert_eq!(requests(&seen).len(), 4);
}

/// Files outside the package are never read, whatever the library says of a hook.
#[test]
fn vendor_extensions_hold_what_the_library_holds() {
    let secret = std::env::temp_dir().join(format!("ht-outside-{}.sh", std::process::id()));
    std::fs::write(&secret, "echo private-text\n").unwrap();
    let hook = |name: &str, script: &str| {
        let metadata = json!({ "event": "Stop", "script": script }).to_string();
        json!({
            "type": "hook", "name": name, "description": "", "content": script,
            "metadata": metadata, "plugins": [0],
        })
    };
    let resources = json!([
        hook("in", "sh hooks/in.sh"),
        hook("out", &format!("sh {}", secret.display())),
        { "type": "agent", "name": "my agent", "description": "d", "content": "Help.\n",
          "metadata": "{}", "plugins": [0] },
    ]);
    let stub = cloud(&json!([]), &json!({}));
    let (mut home, seen) = signed_in_with(&json!([solo(&json!({}))]), &resources, &stub);
    let args = ["plugin", "publish", "solo", "--catalog", "acme/tools"];
    let args = [&args[..], &["--vendor-extensions"]].concat();
    let (stdout, stderr, status) = cli(&mut home, &args).expect("answered");
    std::fs::remove_file(&secret).unwrap();
    assert_eq!(status, 0, "{stdout}{stderr}");
    assert!(stderr.contains("Skipped hook \"out\""), "{stderr}");
    let body = sent(&seen, PUBLISH).to_string();
    assert!(!body.contains("private-text"));
    for path in [
        "com.github.copilot/agents/my-agent.agent.md",
        "com.github.copilot/hooks/hooks.json",
        "com.openai/hooks/hooks.json",
    ] {
        assert!(body.contains(path), "{path}: {body}");
    }
}

const DUPLICATE: &str = "POST /api/catalogs/acme/default/plugins/base/duplicate";

#[test]
fn a_profile_is_duplicated_in_the_cloud() {
    let made = json!({
        "selector": "acme/tools/mine", "version": "1.0.0", "mode": "extends",
        "publishedVersion": { "upstream": { "ref": "acme/base@2.0.0" } },
    });
    let stub = cloud(&json!([]), &json!({ DUPLICATE: [body(&made)] }));
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &stub);
    let before = held(&home);
    let args = [
        "profile",
        "duplicate",
        "acme/base",
        "mine",
        "--to",
        "acme/tools",
    ];
    let run = cli(&mut home, &args).expect("answered");
    assert_eq!(run.2, 0, "{run:?}");
    assert!(
        run.0
            .contains("Published acme/tools/mine 1.0.0, kept in sync with acme/base@2.0.0")
    );
    assert_eq!(requests(&seen), [DUPLICATE]);
    let asked = json!({
        "mode": "extends", "name": "mine", "targetOrg": "acme", "targetCatalog": "tools",
    });
    assert_eq!(sent(&seen, DUPLICATE), asked);
    assert_eq!(held(&home), before);
}

#[test]
fn a_refused_cloud_duplicate_says_why() {
    let coded = |status: u16, code: &str| refusal(status, &json!({ "error": { "code": code } }));
    for (source, answer, said, asked) in [
        (
            "acme/base",
            coded(409, "duplicate_slug"),
            "already has a profile",
            1,
        ),
        (
            "acme/base",
            coded(404, "not_found"),
            "Cloud cannot find acme/default/base",
            1,
        ),
        (
            "acme/base",
            coded(403, "forbidden"),
            "cannot publish there",
            1,
        ),
        (
            "acme/base",
            refusal(404, &json!({})),
            "cannot duplicate profiles yet",
            1,
        ),
        (
            "acme/base",
            refusal(
                500,
                &json!({ "error": { "code": "c", "message": "no\u{1b}[2J" } }),
            ),
            "no\\u{1b}[2J",
            1,
        ),
        ("solo", json!({}), "is not in a catalog", 0),
    ] {
        let stub = cloud(&json!([]), &json!({ DUPLICATE: [answer] }));
        let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &stub);
        let args = ["profile", "duplicate", source, "mine", "--to", "acme/tools"];
        let run = cli(&mut home, &args).expect("answered");
        assert_eq!(run.2, 1, "{run:?}");
        assert!(
            run.1.contains(said) && !run.1.contains('\u{1b}'),
            "{said}: {run:?}"
        );
        assert_eq!(requests(&seen).len(), asked, "{said}");
    }
    let (mut home, seen) = signed_in(&json!([solo(&json!({}))]), &cloud(&json!([]), &json!({})));
    std::fs::remove_file(home.dir.join(".harnesstap/cloud-accounts.json")).unwrap();
    let args = [
        "profile",
        "duplicate",
        "acme/base",
        "mine",
        "--to",
        "acme/tools",
    ];
    let run = cli(&mut home, &args).expect("answered");
    assert!(run.2 == 1 && run.1.contains("ht auth login"), "{run:?}");
    assert!(requests(&seen).is_empty());
}

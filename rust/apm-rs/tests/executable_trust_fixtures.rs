//! `src/services/executable-trust.ts`, recorded by `make-executable-trust-fixtures.ts`: grant
//! matching and parsing, the layered decision, and project trees through the context, the
//! installed reports and both grant writers. A write the port holds must leave every file as
//! it was, and only on input the original would rewrite lossily.

mod common;

use std::fs;
use std::path::Path;

use apm_rs::executable_trust::{self as trust, EXEC_TYPES, ExecutableTrustContext, GrantMap};
use apm_rs::policy::OrgExecutablePolicy;
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::{Clock, Ctx, Ids};
use rusqlite::Connection;
use serde_json::{Value, json};

struct NoClock;
impl Clock for NoClock {
    fn now_iso(&self) -> String {
        unreachable!("the reports only read")
    }
}

struct NoIds;
impl Ids for NoIds {
    fn ulid(&self) -> String {
        unreachable!("the reports only read")
    }
}

fn fixture() -> Value {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/executable-trust.json"
    ))
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

/// A recorded `{ undefined: true }` or `{ value }`.
fn recorded(v: &Value) -> Option<&Value> {
    if v.get("undefined").is_some() {
        None
    } else {
        Some(&v["value"])
    }
}

fn grants_json(g: &GrantMap) -> Value {
    Value::Object(
        g.iter()
            .map(|(k, f)| {
                let flags = f.iter().map(|(t, b)| ((*t).to_owned(), Value::Bool(*b)));
                (k.clone(), Value::Object(flags.collect()))
            })
            .collect(),
    )
}

/// Order-sensitive: `JSON.stringify` and serde with `preserve_order` agree on key order.
fn same(got: &Value, want: &Value) -> bool {
    serde_json::to_string(got).unwrap() == serde_json::to_string(want).unwrap()
}

#[test]
fn matching_matches_the_recording() {
    let f = fixture();
    for case in f["pure"].as_array().unwrap() {
        let s = case["s"].as_str().unwrap();
        assert_eq!(trust::grant_key_base(s), case["base"], "base {s:?}");
        assert_eq!(
            trust::owner_repo_from_identity(s),
            case["ownerRepo"],
            "ownerRepo {s:?}"
        );
    }
    for case in f["exact"].as_array().unwrap() {
        let ids = strs(&case["ids"]);
        let key = case["key"].as_str().unwrap();
        assert_eq!(
            trust::exact_grant_match(key, &ids),
            case["ok"],
            "exact {key:?} {ids:?}"
        );
    }
    let mut errors = 0;
    for case in f["glob"].as_array().unwrap() {
        let ids = strs(&case["ids"]);
        let pattern = case["pattern"].as_str().unwrap();
        match trust::glob_grant_match(pattern, &ids) {
            Ok(hit) => assert_eq!(hit, case["ok"], "glob {pattern:?} {ids:?}"),
            Err(e) => {
                assert_eq!(e.message, case["err"]["message"], "glob {pattern:?}");
                errors += 1;
            }
        }
    }
    assert_eq!(
        (
            f["pure"].as_array().unwrap().len(),
            f["exact"].as_array().unwrap().len(),
            errors
        ),
        (624, 1500, 0)
    );
}

#[test]
fn parsing_matches_the_recording() {
    let (mut ok, mut thrown, mut held) = (0, 0, 0);
    for (i, case) in fixture()["parse"].as_array().unwrap().iter().enumerate() {
        let value = recorded(case);
        let proto = case["proto"].as_bool().unwrap();
        let results = [
            (
                "project",
                trust::parse_project_executables(value).map(|p| {
                    json!({ "present": p.present, "allow": grants_json(&p.allow), "deny": grants_json(&p.deny) })
                }),
            ),
            (
                "user",
                trust::parse_user_executables(value)
                    .map(|u| json!({ "allow": grants_json(&u.allow), "deny": grants_json(&u.deny) })),
            ),
        ];
        for (side, got) in results {
            let want = &case[side];
            match got {
                Ok(v) => {
                    assert!(
                        same(&v, &want["ok"]),
                        "parse {i} {side}: {v} != {}",
                        want["ok"]
                    );
                    ok += 1;
                }
                Err(trust::TrustError::Thrown(m)) => {
                    assert_eq!(m, want["err"]["message"], "parse {i} {side}");
                    thrown += 1;
                }
                Err(trust::TrustError::Held(_)) => {
                    assert!(proto, "parse {i} {side}: held without a __proto__ key");
                    held += 1;
                }
                Err(e) => panic!("parse {i} {side}: {e:?}"),
            }
        }
    }
    assert_eq!((ok, thrown, held), (1970, 860, 170));
}

#[test]
fn decisions_match_the_recording() {
    let (mut decisions, mut errors) = (0, 0);
    for (i, case) in fixture()["evaluate"].as_array().unwrap().iter().enumerate() {
        let org: Option<OrgExecutablePolicy> = match &case["org"] {
            Value::Null => None,
            v => Some(serde_json::from_value(v.clone()).unwrap()),
        };
        let context = ExecutableTrustContext {
            opted_in: true,
            warnings: Vec::new(),
            org,
            bin_deploy_deny_all: case["binDeployDenyAll"].as_bool().unwrap(),
            bin_deploy_deny: strs(&case["binDeployDeny"]),
            project: trust::parse_project_executables(recorded(&case["project"])).unwrap(),
            user: trust::parse_user_executables(recorded(&case["user"])).unwrap(),
        };
        let identities = strs(&case["identities"]);
        for (t, want) in EXEC_TYPES.iter().zip(case["decisions"].as_array().unwrap()) {
            match trust::evaluate_executable_type(&context, &identities, t) {
                Ok(d) => {
                    assert!(
                        same(&d.to_json(), &want["ok"]),
                        "context {i} {t}: {}",
                        d.to_json()
                    );
                    decisions += 1;
                }
                Err(e) => {
                    assert_eq!(e.message, want["err"]["message"], "context {i} {t}");
                    errors += 1;
                }
            }
        }
    }
    assert_eq!((decisions, errors), (3180, 0));
}

fn snapshot(root: &Path, ht: &Path) -> Value {
    let read = |p: &Path| fs::read_to_string(p).map_or(Value::Null, Value::String);
    json!({
        "apm": read(&root.join("apm.yml")),
        "jsonc": read(&ht.join("config.jsonc")),
        "json": read(&ht.join("config.json")),
    })
}

fn restore(root: &Path, ht: &Path, before: &Value) {
    for (key, path) in [
        ("apm", root.join("apm.yml")),
        ("jsonc", ht.join("config.jsonc")),
        ("json", ht.join("config.json")),
    ] {
        match before[key].as_str() {
            Some(text) => fs::write(&path, text).unwrap(),
            None => {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[derive(Default, Debug, PartialEq)]
struct Counts {
    contexts: usize,
    context_errors: usize,
    context_yaml: usize,
    context_held: usize,
    reports: usize,
    writes: usize,
    /// Among them, manifests whose comments the original drops.
    write_comments: usize,
    write_errors: usize,
    write_held: usize,
    write_yaml: usize,
}

/// The manifest written holds what the original wrote, and every comment it had before.
fn same_manifest_with_comments(before: &Value, got: &str, want: &str, at: &str) {
    let parse = |text: &str| -> Value { serde_json::from_str(text).unwrap() };
    let (got, want) = (parse(got), parse(want));
    for key in ["jsonc", "json"] {
        assert_eq!(got[key], want[key], "{at}");
    }
    let (got, want) = (got["apm"].as_str().unwrap(), want["apm"].as_str().unwrap());
    let manifest = |text: &str| yaml_rs::parse(text).unwrap();
    assert_eq!(manifest(got), manifest(want), "{at}");
    let before = before["apm"].as_str().unwrap();
    let comments: Vec<&str> = before
        .lines()
        .filter_map(|line| line.find("# ").map(|i| line[i..].trim_end()))
        .collect();
    assert!(!comments.is_empty(), "{at}: no comment in {before:?}");
    for comment in comments {
        assert!(got.contains(comment), "{at}: {comment:?} lost in {got:?}");
    }
}

#[test]
fn trees_match_the_recording() {
    let base = common::scratch("executable-trust");
    let root = base.join("project");
    let home = base.join("home");
    let ht = home.join(".harnesstap");
    let (root_s, home_s, ht_s) = (
        root.to_str().unwrap().to_owned(),
        home.to_str().unwrap().to_owned(),
        ht.to_str().unwrap().to_owned(),
    );
    let norm = |s: &str| s.replace(&root_s, "[ROOT]").replace(&home_s, "[HOME]");
    let env = |_: &str| None;
    let mut n = Counts::default();
    for (i, tree) in fixture()["trees"].as_array().unwrap().iter().enumerate() {
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&ht).unwrap();
        for (path, text) in tree["files"].as_object().unwrap() {
            let abs = path.replace("[ROOT]", &root_s).replace("[HOME]", &home_s);
            match text.as_str() {
                None => fs::create_dir_all(&abs).unwrap(),
                Some(text) => {
                    fs::create_dir_all(Path::new(&abs).parent().unwrap()).unwrap();
                    fs::write(&abs, text).unwrap();
                }
            }
        }
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        for statement in tree["sql"].as_array().unwrap() {
            conn.execute_batch(statement.as_str().unwrap()).unwrap();
        }
        let db = Db::from_connection(conn, ":memory:");
        let model = Ctx {
            db: &db,
            env: &env,
            clock: &NoClock,
            ids: &NoIds,
        };

        let calls = tree["calls"].as_array().unwrap();
        let at = |what: &str| format!("tree {i} {what}");
        match trust::build_executable_trust_context(&root_s, &ht_s) {
            // yaml-rs words parse errors its own way: the CLI hands those back.
            Err(trust::TrustError::Yaml(_)) => {
                assert!(
                    calls[0].get("err").is_some(),
                    "{}: yaml error",
                    at("context")
                );
                n.context_yaml += 1;
            }
            Err(trust::TrustError::Held(_)) => {
                // Only the policy yaml-rs fails to read; the original continues without it.
                assert_eq!(
                    tree["files"]["[ROOT]/apm-policy.yml"],
                    "executables: [\n",
                    "{}: held",
                    at("context")
                );
                n.context_held += 1;
            }
            Err(e) => {
                let message = match e {
                    trust::TrustError::Thrown(m) => m,
                    trust::TrustError::Policy(p) => p.message,
                    other => panic!("{}: {other:?}", at("context")),
                };
                assert_eq!(
                    norm(&message),
                    calls[0]["err"]["message"],
                    "{}",
                    at("context")
                );
                n.context_errors += 1;
            }
            Ok(context) => {
                let got = trust::context_json(&context);
                assert!(
                    same(
                        &Value::String(norm(&got.to_string())),
                        &Value::String(calls[0]["ok"].to_string())
                    ),
                    "{}: {got} != {}",
                    at("context"),
                    calls[0]["ok"]
                );
                n.contexts += 1;
                let lock = trust::read_lockfile(&root_s).unwrap();
                let reports =
                    trust::installed_trust_reports(&context, lock.as_ref(), Some(&model), &root_s)
                        .unwrap();
                let got = Value::Array(reports.iter().map(|r| r.to_json()).collect());
                assert!(
                    same(&got, &calls[1]["ok"]),
                    "{}: {got} != {}",
                    at("reports"),
                    calls[1]["ok"]
                );
                n.reports += reports.len();
                let require = context
                    .org
                    .as_ref()
                    .map(|o| o.require.clone())
                    .unwrap_or_default();
                let violations: Vec<Value> = trust::find_required_executable_violations(
                    &require,
                    lock.as_ref(),
                    &reports,
                )
                .into_iter()
                .map(|v| json!({ "code": v.code, "subject": v.subject, "message": v.message }))
                .collect();
                assert!(
                    same(&Value::Array(violations), &calls[2]["ok"]),
                    "{}",
                    at("violations")
                );
                assert_eq!(
                    trust::pending_refs(&reports),
                    strs(&calls[3]["ok"]),
                    "{}",
                    at("pending")
                );
                assert_eq!(
                    trust::recommend_refs(context.org.as_ref()),
                    strs(&calls[3]["recommend"]),
                    "{}",
                    at("recommend")
                );
            }
        }

        let write = &tree["write"];
        let side = match write["side"].as_str().unwrap() {
            "allow" => trust::GrantSide::Allow,
            _ => trust::GrantSide::Deny,
        };
        let refs = strs(&write["refs"]);
        let types: Option<Vec<&'static str>> = write.get("types").map(|t| {
            strs(t)
                .iter()
                .map(|s| *EXEC_TYPES.iter().find(|e| **e == s.as_str()).unwrap())
                .collect()
        });
        let before = snapshot(&root, &ht);
        assert_eq!(
            Value::from(norm(&before.to_string())),
            Value::from(write["before"].to_string())
        );
        for result in write["results"].as_array().unwrap() {
            let target = result["target"].as_str().unwrap();
            let got = if target == "project" {
                trust::write_project_executable_grant(&root_s, side, &refs, types.as_deref())
            } else {
                trust::write_user_executable_grant(&ht_s, side, &refs, types.as_deref())
            };
            let after = snapshot(&root, &ht);
            match got {
                Err(trust::TrustError::Held(why)) => {
                    assert_eq!(after, before, "{}: held after writing", at(target));
                    assert!(
                        result.get("err").is_none(),
                        "{}: held where the original fails: {why}",
                        at(target)
                    );
                    n.write_held += 1;
                }
                Err(trust::TrustError::Yaml(_)) => {
                    assert!(result.get("err").is_some(), "{}: yaml error", at(target));
                    assert_eq!(after, before, "{}: wrote and failed", at(target));
                    n.write_yaml += 1;
                }
                Err(e) => {
                    let message = match e {
                        trust::TrustError::Thrown(m) => m,
                        other => panic!("{}: {other:?}", at(target)),
                    };
                    assert_eq!(norm(&message), result["err"]["message"], "{}", at(target));
                    assert_eq!(after, before, "{}: wrote and failed", at(target));
                    n.write_errors += 1;
                }
                Ok(()) => {
                    assert!(
                        result.get("err").is_none(),
                        "{}: wrote where the original failed",
                        at(target)
                    );
                    let (got, want) = (norm(&after.to_string()), result["after"].to_string());
                    if got != want {
                        // The original drops the comments of `apm.yml`; they stay here.
                        assert_eq!(target, "project", "{}", at(target));
                        same_manifest_with_comments(&before, &got, &want, &at(target));
                        n.write_comments += 1;
                    }
                    n.writes += 1;
                }
            }
            restore(&root, &ht, &before);
        }
    }
    let _ = fs::remove_dir_all(&base);
    assert_eq!(
        n,
        Counts {
            contexts: 313,
            context_errors: 42,
            context_yaml: 30,
            context_held: 15,
            reports: 358,
            writes: 428,
            write_comments: 35,
            write_errors: 61,
            write_held: 280,
            write_yaml: 31,
        }
    );
}

/// Cases the recorded callers never reach: a required ref present in the lock alone (every
/// recorded report comes from that lock), and a grant to merge over that is not a mapping.
#[test]
fn hand_written_cases() {
    let base = common::scratch("executable-trust-hand");
    let root = base.to_str().unwrap();
    fs::write(
        base.join("apm.lock.yaml"),
        "lockfile_version: \"1\"\nroot: demo\ngenerated_at: x\nplugins:\n  - name: tools\n    version: \"1.0.0\"\n    repo_url: https://github.com/acme/tools.git\n",
    )
    .unwrap();
    let lock = trust::read_lockfile(root).unwrap();
    let required = ["acme/tools".to_owned(), "other/x".to_owned()];
    let violations = trust::find_required_executable_violations(&required, lock.as_ref(), &[]);
    assert_eq!(
        violations
            .iter()
            .map(|v| v.message.as_str())
            .collect::<Vec<_>>(),
        ["Required package other/x is not installed"]
    );

    // writeUserExecutableGrant: a grant that is not a mapping is replaced, not parsed.
    fs::write(
        base.join("config.json"),
        r#"{"executables":{"allow":{"a/b":"x","c/d":{"bin":true}}}}"#,
    )
    .unwrap();
    let refs = ["a/b".to_owned(), "c/d".to_owned()];
    trust::write_user_executable_grant(root, trust::GrantSide::Allow, &refs, Some(&["hooks"]))
        .unwrap();
    assert_eq!(
        fs::read_to_string(base.join("config.json")).unwrap(),
        "{\n  \"executables\": {\n    \"allow\": {\n      \"a/b\": {\n        \"hooks\": true\n      },\n      \"c/d\": {\n        \"bin\": true,\n        \"hooks\": true\n      }\n    }\n  }\n}\n"
    );
    let _ = fs::remove_dir_all(&base);
}

/// The comments of `apm.yml` stay when a grant is written.
#[test]
fn a_project_grant_keeps_the_comments() {
    let root = std::env::temp_dir().join(format!("apm-grant-comments-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("apm.yml");
    std::fs::write(&path, "# Ours.\nname: demo # the name\nversion: 1.0.0\n").unwrap();
    let refs = ["acme/tools".to_owned()];
    let root_s = root.to_string_lossy().into_owned();
    trust::write_project_executable_grant(&root_s, trust::GrantSide::Allow, &refs, None).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.starts_with("# Ours.\nname: demo # the name\nversion: 1.0.0\n"),
        "{text}"
    );
    assert!(text.contains("acme/tools"), "{text}");
    std::fs::remove_dir_all(&root).unwrap();
}

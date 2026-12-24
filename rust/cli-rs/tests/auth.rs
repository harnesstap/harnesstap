//! `auth login`, `status`, `orgs` and `logout` against a server of the test on 127.0.0.1, with a
//! made-up account.

mod stub;

use serde_json::{Value, json};
use stub::{Home, Seen, cli, start};

const CODE: &str = "POST /api/cli/device/code";
const TOKEN: &str = "POST /api/cli/device/token";
const RENEW: &str = "POST /api/cli/token/refresh";
const ME: &str = "GET /api/me";
const ORGS: &str = "GET /api/me/orgs";

fn body(value: &Value) -> Value {
    json!({ "body": value.to_string() })
}

fn refusal(status: u16, value: &Value) -> Value {
    json!({ "status": status, "body": value.to_string() })
}

fn requests(seen: &Seen) -> Vec<String> {
    let seen = seen.lock().unwrap();
    let request = |r: &Value| r["request"].as_str().unwrap().to_owned();
    seen.iter().map(request).collect()
}

fn accounts(home: &Home) -> Value {
    let text = std::fs::read(home.dir.join(".harnesstap/cloud-accounts.json")).unwrap();
    serde_json::from_slice(&text).unwrap()
}

/// A home signed in as `me`, with another account.
fn signed_in(stub: &Value, more: &Value) -> (Home, Seen) {
    let (home, seen) = start(&json!([]), stub);
    let mut me = json!({
        "cloudBaseUrl": home.root, "accessToken": "fake-1", "refreshToken": "fake-r1",
    });
    let more = more.as_object().unwrap().clone();
    me.as_object_mut().unwrap().extend(more);
    let other = json!({ "cloudBaseUrl": "https://other.example" });
    let store = json!({ "default_account": "me", "accounts": { "me": me, "other": other } });
    let path = home.dir.join(".harnesstap/cloud-accounts.json");
    std::fs::write(path, store.to_string()).unwrap();
    (home, seen)
}

#[test]
fn a_login_saves_the_account_and_prints_no_token() {
    let code =
        json!({ "device_code": "dev-1", "user_code": "AB-CD", "interval": 0, "expires_in": 5 });
    let pending = refusal(
        400,
        &json!({ "error": { "code": "authorization_pending" } }),
    );
    let token = json!({ "access_token": "fake-a", "refresh_token": "fake-r", "expires_in": 3600, "orgId": "o1", "orgSlug": "acme" });
    let stub = json!({ CODE: [body(&code)], TOKEN: [pending, body(&token)] });
    let (mut home, seen) = signed_in(&stub, &json!({}));
    let (stdout, stderr, status) = cli(&mut home, &["auth", "login", "work"]).expect("answered");
    assert_eq!(status, 0, "{stderr}");
    assert!(stdout.contains("Saved cloud account: work"), "{stdout}");
    let shown = format!("{stdout}{stderr}");
    assert!(!shown.contains("fake-") && !shown.contains("dev-1"));
    assert_eq!(requests(&seen), [CODE, TOKEN, TOKEN]);
    let store = accounts(&home);
    assert_eq!(store["default_account"], "work");
    assert_eq!(store["accounts"]["work"]["accessToken"], "fake-a");
    assert_eq!(store["accounts"]["work"]["orgSlug"], "acme");
    assert_eq!(store["accounts"]["work"]["cloudBaseUrl"], home.root);
    assert_eq!(store["accounts"]["me"]["accessToken"], "fake-1");
}

#[test]
fn a_login_that_is_refused_or_has_nowhere_to_go_changes_nothing() {
    let code = json!({ "device_code": "dev-1", "user_code": "AB-CD", "interval": 0 });
    let denied = refusal(
        400,
        &json!({ "error": { "code": "access_denied", "message": "No \u{1b}[2J" } }),
    );
    let stub = json!({ CODE: [body(&code)], TOKEN: [denied] });
    let (mut home, seen) = signed_in(&stub, &json!({}));
    let before = accounts(&home);
    let (_, stderr, status) = cli(&mut home, &["auth", "login"]).expect("answered");
    assert_eq!(status, 1);
    assert!(
        stderr.contains("Failed to poll device token: No"),
        "{stderr}"
    );
    assert!(!stderr.contains('\u{1b}'), "{stderr}");
    assert_eq!(accounts(&home), before);

    // A store it could not write back: nothing is asked.
    let path = home.dir.join(".harnesstap/cloud-accounts.json");
    std::fs::write(&path, r#"{ "accounts": [1] }"#).unwrap();
    let asked = requests(&seen).len();
    let (_, stderr, status) = cli(&mut home, &["auth", "login"]).expect("answered");
    assert_eq!(status, 1);
    assert!(stderr.contains("cannot be used"), "{stderr}");
    assert_eq!(requests(&seen).len(), asked);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{ "accounts": [1] }"#
    );
}

#[test]
fn status_renews_an_expired_token_and_keeps_the_new_one() {
    let me = json!({ "user": { "id": "u1" } });
    let renewed = json!({ "access_token": "fake-2", "refresh_token": "fake-r2" });
    let stub = json!({ ME: [body(&me)], RENEW: [body(&renewed)] });
    let (mut home, seen) = signed_in(&stub, &json!({ "accessTokenExpiresAt": 1 }));
    let args = ["auth", "status", "--format", "json"];
    let (stdout, _, status) = cli(&mut home, &args).expect("answered");
    assert_eq!(status, 0);
    assert_eq!(serde_json::from_str::<Value>(&stdout).unwrap(), me);
    let (stdout, ..) = cli(&mut home, &["auth", "status"]).expect("answered");
    assert!(stdout.contains(r#"{"user":{"id":"u1"}}"#), "{stdout}");
    assert_eq!(requests(&seen), [RENEW, ME, ME]);
    let seen = seen.lock().unwrap();
    assert!(
        seen[1..]
            .iter()
            .all(|r| r["authorization"] == "Bearer fake-2")
    );
    assert_eq!(accounts(&home)["accounts"]["me"]["refreshToken"], "fake-r2");
}

#[test]
fn a_session_that_ended_is_signed_out() {
    let stub = json!({ RENEW: [refusal(401, &json!({}))] });
    let (mut home, _) = signed_in(&stub, &json!({ "accessTokenExpiresAt": 1 }));
    let args = ["auth", "orgs", "--format", "json"];
    let (stdout, stderr, status) = cli(&mut home, &args).expect("answered");
    assert_eq!((stdout.as_str(), status), ("[]\n", 1));
    assert!(stderr.contains("Not authenticated to HarnessTap Cloud."));
    assert!(
        accounts(&home)["accounts"]["me"]
            .get("refreshToken")
            .is_none()
    );
}

#[test]
fn the_orgs_are_listed_and_one_is_chosen() {
    let orgs = json!([
        { "id": "o1", "slug": "acme", "name": "Acme" },
        { "id": 2, "slug": "beta", "name": "Beta \u{1b}[2J" },
        { "id": "o3", "name": "No slug" },
    ]);
    let stub = json!({ ORGS: [body(&json!({ "orgs": orgs }))] });
    let (mut home, _) = signed_in(&stub, &json!({}));
    let (stdout, ..) = cli(&mut home, &["auth", "orgs"]).expect("answered");
    assert!(
        stdout.contains("acme Acme") && stdout.contains("beta Beta"),
        "{stdout}"
    );
    assert!(!stdout.contains('\u{1b}'), "{stdout}");
    let before = accounts(&home);
    for (wanted, says) in [("nope", "Organization not found: nope"), ("o3", "no slug")] {
        let args = ["auth", "orgs", "--switch", wanted];
        let (_, stderr, status) = cli(&mut home, &args).expect("answered");
        assert_eq!(status, 1);
        assert!(stderr.contains(says), "{stderr}");
        assert_eq!(accounts(&home), before);
    }
    let args = ["auth", "orgs", "--switch", "beta", "--format", "json"];
    let (stdout, ..) = cli(&mut home, &args).expect("answered");
    assert_eq!(
        serde_json::from_str::<Value>(&stdout).unwrap()["slug"],
        "beta"
    );
    let me = &accounts(&home)["accounts"]["me"];
    assert_eq!(
        (&me["orgId"], &me["orgSlug"]),
        (&json!("2"), &json!("beta"))
    );
}

#[test]
fn a_logout_removes_the_account_and_asks_nothing() {
    let (mut home, seen) = signed_in(&json!({}), &json!({}));
    let (_, stderr, status) = cli(&mut home, &["auth", "logout"]).expect("answered");
    assert_eq!(status, 0, "{stderr}");
    let store = accounts(&home);
    assert!(store["accounts"].get("me").is_none() && store.get("default_account").is_none());
    assert!(store["accounts"].get("other").is_some());
    assert!(requests(&seen).is_empty());
}

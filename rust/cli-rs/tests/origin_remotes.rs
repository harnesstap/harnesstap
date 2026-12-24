//! `plugin check` and `plugin update` of plugins whose origin is a git repository or a
//! marketplace. The remotes are repositories the test makes on disk: nothing reaches the network.

mod stub;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use stub::{Home, cli, library, rows, start};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
            "-C",
        ])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Writes the plugin `solo` in `dir`: one skill that says `text`.
fn plugin(dir: &Path, version: &str, text: &str) {
    let manifest = json!({ "name": "solo", "version": version }).to_string();
    write(dir.join(".claude-plugin/plugin.json"), &manifest);
    let skill = format!("---\nname: a\ndescription: b\n---\n{text}\n");
    write(dir.join("skills/a/SKILL.md"), &skill);
}

fn commit(repo: &Path) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", "c"]);
    git(repo, &["rev-parse", "HEAD"])
}

fn repository(home: &Home) -> PathBuf {
    let repo = home.dir.join("remote");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    repo
}

/// A home with an empty library.
fn home() -> Home {
    start(&json!([]), &json!({})).0
}

/// Puts the plugin `solo` with this origin in the library.
fn hold(home: &Home, locator: &str) {
    let db = library(home);
    let sql =
        "INSERT INTO plugins (id, name, version, origin, origin_locator, created_at, updated_at)
        VALUES ('P1', 'solo', '1.0.0', 'upstream', ?, '2026-01-01', '2026-01-01')";
    db.execute(sql, [locator]).unwrap();
}

fn url(repo: &Path) -> String {
    format!("file://{}", repo.display())
}

/// The first row `ht <args> --format json` reports.
fn row(home: &mut Home, args: &[&str]) -> Value {
    let args = [args, &["--format", "json"]].concat();
    let (stdout, stderr, _) = cli(home, &args).expect("answered");
    let out: Value = serde_json::from_str(&stdout).unwrap_or_else(|_| panic!("{stdout}{stderr}"));
    out["results"][0].clone()
}

fn check(home: &mut Home) -> Value {
    row(home, &["plugin", "check", "solo"])
}

fn update(home: &mut Home) -> Value {
    row(home, &["plugin", "update", "solo"])
}

/// The plugin with its stored commit, and the text of its skills.
fn stored(home: &Home) -> (String, Value) {
    let db = library(home);
    let sql = "SELECT version || ' ' || COALESCE(origin_fingerprint, '') FROM plugins";
    let plugin = rows(&db, sql)[0].as_str().unwrap().to_owned();
    (plugin, rows(&db, "SELECT trim(content) FROM resources"))
}

#[test]
fn a_git_origin_is_updated_then_current_then_outdated() {
    let mut home = home();
    let repo = repository(&home);
    plugin(&repo, "1.1.0", "one");
    let first = commit(&repo);
    hold(&home, &url(&repo));
    let found = check(&mut home);
    assert_eq!(found["status"], "outdated", "{found}");
    assert_eq!(found["origin_version"], first.as_str());
    assert_eq!(update(&mut home)["status"], "updated");
    let (plugin_row, skills) = stored(&home);
    assert_eq!(plugin_row, format!("1.1.0 {first}"));
    assert!(skills[0].as_str().unwrap().contains("one"), "{skills}");
    assert_eq!(check(&mut home)["status"], "current");
    assert_eq!(update(&mut home)["status"], "skipped");

    // A plugin with the content of the origin and no stored commit gets it.
    let db = library(&home);
    db.execute("UPDATE plugins SET origin_fingerprint = ''", [])
        .unwrap();
    assert_eq!(check(&mut home)["status"], "current");
    assert_eq!(stored(&home).0, format!("1.1.0 {first}"));

    plugin(&repo, "1.2.0", "two");
    let second = commit(&repo);
    assert_eq!(check(&mut home)["status"], "outdated");
    assert_eq!(update(&mut home)["status"], "updated");
    assert_eq!(stored(&home).0, format!("1.2.0 {second}"));
}

#[test]
fn a_git_origin_stays_at_what_it_pins() {
    let mut home = home();
    let repo = repository(&home);
    let mut shas = Vec::new();
    for version in ["1.0.0", "1.4.0", "2.0.0"] {
        plugin(&repo, version, version);
        shas.push(commit(&repo));
        git(&repo, &["tag", &format!("v{version}")]);
    }
    let url = url(&repo);
    hold(&home, &url);
    for (pin, sha) in [
        ("v1.0.0", Ok(&shas[0])),
        ("ref:v1.0.0", Ok(&shas[0])),
        ("^1.0.0", Ok(&shas[1])),
        (shas[1].as_str(), Ok(&shas[1])),
        (&shas[0][..9], Ok(&shas[0])),
        ("main", Ok(&shas[2])),
        ("^3.0.0", Err("No git tag satisfies ^3.0.0")),
        ("ref:gone", Err("Git ref gone was not found")),
        (
            "1234567890123456789012345678901234567890",
            Err("was not found in"),
        ),
        ("ref:--upload-pack=x", Err("Invalid git")),
    ] {
        let db = library(&home);
        let sql = "UPDATE plugins SET origin_locator = ?, origin_fingerprint = ''";
        db.execute(sql, [format!("{url}#{pin}")]).unwrap();
        let found = check(&mut home);
        match sha {
            Ok(sha) => assert_eq!(found["origin_version"], sha.as_str(), "{pin}: {found}"),
            Err(message) => {
                assert_eq!(found["status"], "error", "{pin}: {found}");
                let said = found["message"].as_str().unwrap();
                assert!(said.contains(message), "{pin}: {said}");
            }
        }
    }
    let cached = std::fs::read_dir(home.dir.join(".harnesstap/cache/git-origins")).unwrap();
    assert_eq!(cached.count(), 1, "only the last checkout is left");
}

/// Two pins of one repository share a folder: each plugin gets its own.
#[test]
fn two_pins_of_one_repository_are_updated_together() {
    let mut home = home();
    let repo = repository(&home);
    plugin(&repo, "1.0.1", "old");
    commit(&repo);
    git(&repo, &["tag", "old"]);
    plugin(&repo, "2.0.0", "new");
    commit(&repo);
    let url = url(&repo);
    hold(&home, &format!("{url}#ref:old"));
    let db = library(&home);
    let sql =
        "INSERT INTO plugins (id, name, version, origin, origin_locator, created_at, updated_at)
        VALUES ('P2', 'other', '1.0.0', 'upstream', ?, '2026-01-01', '2026-01-01')";
    db.execute(sql, [&url]).unwrap();
    let (stdout, ..) = cli(&mut home, &["plugin", "update", "--all", "--yes"]).unwrap();
    assert!(stdout.contains("2 updated"), "{stdout}");
    let versions = rows(
        &db,
        "SELECT name || ' ' || version FROM plugins ORDER BY id",
    );
    assert_eq!(versions, json!(["solo 1.0.1", "other 2.0.0"]));
}

#[test]
fn a_plugin_that_links_out_of_its_folder_changes_nothing() {
    let mut home = home();
    let repo = repository(&home);
    plugin(&repo, "1.1.0", "one");
    write(home.dir.join("private.md"), "mine");
    std::fs::create_dir_all(repo.join("skills/b")).unwrap();
    symlink(home.dir.join("private.md"), repo.join("skills/b/SKILL.md")).unwrap();
    commit(&repo);
    hold(&home, &url(&repo));
    let failed = update(&mut home);
    assert_eq!(failed["status"], "failed", "{failed}");
    let said = failed["message"].as_str().unwrap();
    assert!(said.contains("leads outside its folder"), "{said}");
    assert_eq!(stored(&home), ("1.0.0 ".to_owned(), json!([])));
}

#[test]
fn a_repository_that_is_not_there_is_an_error() {
    let mut home = home();
    hold(&home, &url(&home.dir.join("nowhere")));
    let failed = update(&mut home);
    assert_eq!(failed["status"], "failed");
    let said = failed["message"].as_str().unwrap();
    assert!(said.starts_with("Couldn't reach file://"), "{said}");
    assert!(!home.dir.join(".harnesstap/upstream-update.lock").exists());
}

#[test]
fn a_marketplace_origin_is_updated_with_its_cached_package() {
    let mut home = home();
    let repo = repository(&home);
    plugin(&repo.join("plugins/solo"), "1.1.0", "one");
    let listed =
        json!({ "name": "shop", "plugins": [{ "name": "solo", "source": "./plugins/solo" }] });
    let manifest = repo.join(".claude-plugin/marketplace.json");
    write(manifest, &listed.to_string());
    let first = commit(&repo);
    let entry = json!({ "name": "shop", "url": url(&repo), "platforms": ["claude-code"] });
    let config = json!({ "plugins": { "marketplaces": [entry] } }).to_string();
    write(home.dir.join(".harnesstap/config.jsonc"), &config);
    hold(&home, "solo@shop");
    // The copy of this version an apply installed before.
    let package = ".harnesstap/cache/packages/host-plugin/shop/solo/1.1.0";
    let package = home.dir.join(package);
    plugin(&package, "1.1.0", "stale");
    write(package.join("gone.md"), "old");

    let done = update(&mut home);
    assert_eq!(done["status"], "updated", "{done}");
    assert_eq!(done.get("message"), None, "{done}");
    assert_eq!(stored(&home).0, format!("1.1.0 {first}"));
    let skill = std::fs::read_to_string(package.join("skills/a/SKILL.md")).unwrap();
    assert!(skill.contains("one"), "{skill}");
    assert!(!package.join("gone.md").exists());
    let beside = std::fs::read_dir(package.parent().unwrap()).unwrap();
    assert_eq!(beside.count(), 1);

    // The cached catalog is recent: a new commit is seen with `--force` only.
    plugin(&repo.join("plugins/solo"), "1.2.0", "two");
    let second = commit(&repo);
    assert_eq!(check(&mut home)["status"], "current");
    let done = row(&mut home, &["plugin", "update", "solo", "--force"]);
    assert_eq!(done["status"], "updated", "{done}");
    assert_eq!(stored(&home).0, format!("1.2.0 {second}"));
}

#[test]
fn a_marketplace_that_is_not_known_is_an_error() {
    for (locator, message) in [
        ("solo@nowhere", "Marketplace not found: nowhere"),
        ("solo@..", "Marketplace not found: .."),
    ] {
        let mut home = home();
        hold(&home, locator);
        let failed = check(&mut home);
        assert_eq!(failed["message"], message, "{failed}");
    }
}

#[test]
fn a_checkout_is_put_in_place_as_it_is() {
    let mut home = home();
    let repo = repository(&home);
    plugin(&repo, "1.1.0", "one");
    write(repo.join("catalog.json"), "of the first commit");
    commit(&repo);
    hold(&home, &url(&repo));
    assert_eq!(update(&mut home)["status"], "updated");

    let outside = home.dir.join("outside.json");
    std::fs::remove_file(repo.join("catalog.json")).unwrap();
    symlink(&outside, repo.join("catalog.json")).unwrap();
    plugin(&repo, "1.2.0", "two");
    commit(&repo);
    update(&mut home);
    assert!(std::fs::symlink_metadata(&outside).is_err());
}

/// The cached package keeps its content when a link of the new one is not kept inside it.
#[test]
fn a_cached_package_only_gets_links_that_stay_in_it() {
    for (link, kept) in [
        ("a/SKILL.md", true),
        ("nowhere", false),
        ("../../../x", false),
    ] {
        let mut home = home();
        let repo = repository(&home);
        let source = repo.join("plugins/solo");
        plugin(&source, "1.1.0", "one");
        symlink(link, source.join("skills/link.md")).unwrap();
        let listed =
            json!({ "name": "shop", "plugins": [{ "name": "solo", "source": "./plugins/solo" }] });
        let manifest = repo.join(".claude-plugin/marketplace.json");
        write(manifest, &listed.to_string());
        commit(&repo);
        let entry = json!({ "name": "shop", "url": url(&repo), "platforms": ["claude-code"] });
        let config = json!({ "plugins": { "marketplaces": [entry] } }).to_string();
        write(home.dir.join(".harnesstap/config.jsonc"), &config);
        hold(&home, "solo@shop");
        let package = home
            .dir
            .join(".harnesstap/cache/packages/host-plugin/shop/solo/1.1.0");
        plugin(&package, "1.1.0", "stale");

        let done = update(&mut home);
        let skill = std::fs::read_to_string(package.join("skills/a/SKILL.md")).unwrap();
        assert_eq!(skill.contains("one"), kept, "{link}: {done}");
        let linked = std::fs::symlink_metadata(package.join("skills/link.md"));
        assert_eq!(linked.is_ok(), kept, "{link}: {done}");
        let beside = std::fs::read_dir(package.parent().unwrap()).unwrap();
        assert_eq!(beside.count(), 1, "{link}");
    }
}

/// `solo` in a marketplace the settings name, and the authored plugin `mine`.
fn offered() -> (Home, PathBuf) {
    let mut home = home();
    let repo = repository(&home);
    let list = json!({ "name": "market", "owner": { "name": "o" }, "plugins": [
        { "name": "solo", "source": "./solo", "version": "1.0.0" }
    ] });
    write(
        repo.join(".claude-plugin/marketplace.json"),
        &list.to_string(),
    );
    plugin(&repo.join("solo"), "1.0.0", "one");
    commit(&repo);
    git(&repo, &["tag", "v1.0.0"]);
    let config = json!({ "plugins": { "marketplaces": [
        { "name": "market", "url": repo.to_str().unwrap(), "platforms": ["claude-code"] }
    ] } });
    write(
        home.dir.join(".harnesstap/config.jsonc"),
        &config.to_string(),
    );
    let made = cli(&mut home, &["plugin", "create", "mine"]).expect("answered");
    assert_eq!(made.2, 0, "{made:?}");
    (home, repo)
}

const SKILLS: &str = "SELECT trim(content) FROM resources WHERE type = 'skill'";

#[test]
fn an_edit_with_sync_brings_what_the_plugin_holds() {
    let applied = |home: &Home| {
        let spec = json!({ "attachments": [{ "key": "plugin:solo@market", "sync": true }] });
        write(home.dir.join("edit.json"), &spec.to_string());
        home.dir.join("edit.json").display().to_string()
    };
    for from_file in [false, true] {
        let (mut home, _) = offered();
        let file = applied(&home);
        let args = if from_file {
            // A file attaches what the library already knows.
            let add = ["plugin", "edit", "mine", "--add", "plugin:solo@market"];
            cli(&mut home, &add).expect("answered");
            let remove = ["plugin", "edit", "mine", "--remove", "plugin:solo@market"];
            cli(&mut home, &remove).expect("answered");
            vec!["plugin", "edit", "mine", "--apply", &file]
        } else {
            vec![
                "plugin",
                "edit",
                "mine",
                "--add",
                "plugin:solo@market",
                "--sync",
            ]
        };
        assert_eq!(rows(&library(&home), SKILLS), json!([]));
        let dry = [&args[..], &["--dry-run"]].concat();
        assert_eq!(cli(&mut home, &dry).expect("answered").2, 0);
        assert_eq!(rows(&library(&home), SKILLS), json!([]));
        let (stdout, stderr, code) = cli(&mut home, &args).expect("answered");
        assert_eq!((stderr.as_str(), code), ("", 0), "{stdout}");
        let skills = rows(&library(&home), SKILLS);
        assert!(skills[0].as_str().unwrap().contains("one"), "{skills}");
    }
}

#[test]
fn an_edit_whose_sync_cannot_fetch_says_so() {
    let (mut home, repo) = offered();
    std::fs::remove_dir_all(repo).unwrap();
    let args = [
        "plugin",
        "edit",
        "mine",
        "--add",
        "plugin:solo@market",
        "--sync",
    ];
    let (stdout, stderr, code) = cli(&mut home, &args).expect("answered");
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Attached plugin solo@market"), "{stdout}");
    let warned = "Could not fetch solo@market: ";
    assert!(stdout.contains(warned), "{stdout}");
}

#[test]
fn an_edit_whose_sync_is_refused_brings_nothing() {
    let (mut home, repo) = offered();
    symlink("/etc/hosts", repo.join("solo/skills/a/hosts")).unwrap();
    commit(&repo);
    let args = [
        "plugin",
        "edit",
        "mine",
        "--add",
        "plugin:solo@market",
        "--sync",
    ];
    let (stdout, stderr, _) = cli(&mut home, &args).expect("answered");
    assert_eq!(rows(&library(&home), SKILLS), json!([]), "{stdout}{stderr}");
    assert!(stdout.contains("leads outside its folder"), "{stdout}");
}

#[test]
fn an_edit_file_that_cannot_be_read_is_an_error() {
    let (mut home, _) = offered();
    let file = home.dir.join("edit.json");
    let deep = format!(
        "{{\"attachments\":{}1{}}}",
        "[".repeat(9999),
        "]".repeat(9999)
    );
    let odd = r#"{"attachments":[{"key":"plugin:solo@market","version_constraint":1}]}"#;
    for text in [deep.as_str(), odd, "{"] {
        write(file.clone(), text);
        let args = ["plugin", "edit", "mine", "--apply", file.to_str().unwrap()];
        let (stdout, stderr, code) = cli(&mut home, &args).expect("answered");
        assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    }
}

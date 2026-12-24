//! `plugin search --refresh` against the original's recorded runs
//! (`make-marketplace-refresh-fixtures.mjs`): output, exit code and the cached copies. The
//! marketplaces are git repositories on disk; nothing here reaches the network.

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use cli_rs::{Host, Outcome, ProfileNames};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// The recorder's folder: its paths are in the output.
const BASE: &str = "/tmp/ht-cli-marketplace-refresh";

/// One test at a time uses [`BASE`].
static FOLDER: Mutex<()> = Mutex::new(());

#[derive(Deserialize)]
struct Recorded {
    repos: Map<String, Value>,
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    state: String,
    args: Vec<String>,
    files: BTreeMap<String, String>,
    stdout: String,
    stderr: String,
    code: u8,
    cache: BTreeMap<String, String>,
}

struct Home(String);

impl Host for Home {
    fn var(&self, name: &str) -> Option<String> {
        let value = match name {
            "HOME" => return Some(self.0.clone()),
            "GIT_CONFIG_GLOBAL" => return Some(format!("{}/.gitconfig", self.0)),
            "PATH" => return std::env::var("PATH").ok(),
            "GH_TOKEN" => "fake-token",
            "NO_COLOR"
            | "CI"
            | "HARNESSTAP_NO_INTERACTIVE"
            | "HARNESSTAP_SKIP_UPDATE_CHECK"
            | "NODE_USE_ENV_PROXY" => "1",
            "HARNESSTAP_TELEMETRY" | "FORCE_COLOR" => "0",
            // As run-sandboxed.sh: git answers in English.
            "LANG" | "LC_ALL" => "C.UTF-8",
            "TERM" => "dumb",
            "TZ" => "UTC",
            "HARNESSTAP_CLOUD_URL"
            | "HTTP_PROXY"
            | "HTTPS_PROXY"
            | "http_proxy"
            | "https_proxy" => "http://127.0.0.1:9",
            _ => return None,
        };
        Some(value.to_string())
    }
    fn stdout_is_tty(&self) -> bool {
        false
    }
    fn stderr_is_tty(&self) -> bool {
        false
    }
    fn stdin_is_tty(&self) -> bool {
        false
    }
    fn cwd(&self) -> Option<String> {
        let cwd = std::fs::canonicalize(format!("{}/proj", self.0)).ok()?;
        Some(cwd.to_string_lossy().into_owned())
    }
    fn profile_names(&mut self) -> ProfileNames {
        ProfileNames::Names(Vec::new())
    }
    fn telemetry_prologue(&mut self, _: &[String]) {}
}

fn git(dir: &str, args: &[&str]) {
    let status = Command::new("git")
        .envs([
            ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
            ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ])
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "commit.gpgsign=false", "-C", dir])
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

fn write(path: &str, text: &str) {
    std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Makes `name` with its branches, the first one checked out, as the recorder does.
fn make_repo(name: &str, branches: &Map<String, Value>) {
    let dir = format!("{BASE}/repos/{name}.git");
    std::fs::create_dir_all(&dir).unwrap();
    for (i, (branch, files)) in branches.iter().enumerate() {
        if i == 0 {
            git(&dir, &["init", "-q", "-b", branch]);
        } else {
            git(&dir, &["checkout", "-q", "--orphan", branch]);
            git(&dir, &["rm", "-rqf", "."]);
        }
        for (path, content) in files.as_object().unwrap() {
            let full = format!("{dir}/{path}");
            match content.as_str() {
                Some(text) => write(&full, text),
                None => {
                    std::fs::create_dir_all(Path::new(&full).parent().unwrap()).unwrap();
                    symlink(content["link"].as_str().unwrap(), &full).unwrap();
                }
            }
        }
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", branch]);
    }
    git(&dir, &["checkout", "-q", branches.keys().next().unwrap()]);
}

/// The cached files as the recorder lists them.
fn cached(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
    let time = regex::Regex::new(r#"("refreshedAt": ")20([^"]*)"#).unwrap();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().into_string().unwrap();
        let kind = entry.file_type().unwrap();
        if name == ".git" {
            continue;
        }
        if kind.is_dir() {
            cached(&entry.path(), &format!("{prefix}{name}/"), out);
        } else if name == "catalog.json" {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            let text = time.replace_all(&text, |c: &regex::Captures| match &c[2] {
                kept if kept.starts_with("24") => c[0].to_string(),
                _ => format!("{}<ts>", &c[1]),
            });
            out.insert(format!("{prefix}{name}"), text.into_owned());
        } else {
            let kind = if kind.is_symlink() { "link" } else { "file" };
            out.insert(format!("{prefix}{name}"), kind.to_string());
        }
    }
}

fn home_with(files: &BTreeMap<String, String>) -> Home {
    let home = format!("{BASE}/home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(format!("{home}/proj")).unwrap();
    for (path, text) in files {
        write(&format!("{home}/{path}"), text);
    }
    // A test never clones from the network.
    let only_files = "[protocol]\n\tallow = never\n[protocol \"file\"]\n\tallow = always\n";
    let own = files.get(".gitconfig").map_or("", String::as_str);
    write(
        &format!("{home}/.gitconfig"),
        &format!("{own}\n{only_files}"),
    );
    Home(home)
}

fn cache_of(home: &Home) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let dir = format!("{}/.harnesstap/cache/marketplaces", home.0);
    cached(Path::new(&dir), "", &mut out);
    out
}

/// The answer as (stdout, stderr, code), or `None` when handed back.
fn answer(home: &mut Home, args: &[String]) -> Option<(String, String, u8)> {
    let manifest: Value = serde_json::from_str(include_str!("../../../package.json")).unwrap();
    let version = manifest["version"].as_str().unwrap();
    match cli_rs::run(home, "dist/bin.js", args, version) {
        Outcome::Original => None,
        Outcome::Answer {
            stdout,
            stderr,
            code,
        }
        | Outcome::Acted {
            stdout,
            stderr,
            code,
            ..
        } => Some((stdout, stderr, code)),
    }
}

fn args(words: &str) -> Vec<String> {
    words.split(' ').map(str::to_string).collect()
}

#[test]
fn refresh_runs_match_the_original() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let recorded: Recorded =
        serde_json::from_str(include_str!("fixtures/marketplace-refresh-runs.json")).unwrap();
    let _ = std::fs::remove_dir_all(BASE);
    for (name, branches) in &recorded.repos {
        make_repo(name, branches.as_object().unwrap());
    }
    let (mut back, mut failures) = (Vec::new(), Vec::new());
    for run in &recorded.runs {
        let mut home = home_with(&run.files);
        let before = cache_of(&home);
        let got = answer(&mut home, &run.args);
        let after = cache_of(&home);
        let label = format!("{} {}", run.state, run.args.join(" "));
        // The original fails on this manifest; Rust refuses that marketplace alone.
        if run.state == "odd" {
            let (stdout, stderr, code) = got.expect("answered");
            assert_eq!(code, 0, "{stderr}");
            assert!(stdout.contains("builtin"), "{stdout}");
            assert!(
                stderr.contains("odd: The marketplace has content"),
                "{stderr}"
            );
            assert!(
                !after.keys().any(|path| path.starts_with("odd")),
                "{after:?}"
            );
            continue;
        }
        let Some(got) = got else {
            if after != before {
                failures.push(format!("[{label}] handed back after writing"));
            }
            back.push(label);
            continue;
        };
        let want = (run.stdout.clone(), run.stderr.clone(), run.code);
        if got != want {
            failures.push(format!("[{label}]\n  want {want:?}\n  got  {got:?}"));
        }
        for path in run.cache.keys().chain(after.keys()) {
            let (want, got) = (run.cache.get(path), after.get(path));
            if want != got {
                failures.push(format!("[{label}] {path}\n  want {want:?}\n  got  {got:?}"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(BASE);
    let (count, all) = (failures.len(), failures.join("\n"));
    assert!(failures.is_empty(), "{count} mismatches:\n{all}");
    assert_eq!(back, [""; 0]);
}

/// A repository whose content cannot be listed is refused and its cached copy stays, listed
/// when it can be; the run is never handed back for it.
#[test]
fn content_that_cannot_be_read_is_refused() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let fine = json!({ "plugins": [{ "name": "fine" }] }).to_string();
    let odd = json!({ "plugins": [{ "name": "odd", "source": "odd" }] }).to_string();
    let repos = json!({
        "fine": { "marketplace.json": fine },
        "keywords": { "marketplace.json": odd, "odd/plugin.json": r#"{"name":"odd","keywords":"x"}"# },
        "replaced": { "marketplace.json": odd.replace("odd", "a\u{FFFD}") },
        "shipped": { "catalog.json": r#"{"indexVersion":2,"plugins":[{"name":"x","ref":"x@shipped"}]}"# },
        "older": { "catalog.json": r#"{"plugins":[{"name":"old","ref":"old@older"}]}"# },
    });
    let (mut entries, mut files) = (Vec::new(), BTreeMap::new());
    for (name, repo) in repos.as_object().unwrap() {
        make_repo(name, json!({ "main": repo }).as_object().unwrap());
        entries.push(json!({ "name": name, "url": format!("{BASE}/repos/{name}.git"), "platforms": ["claude-code"] }));
        let kept = json!({ "indexVersion": 2, "plugins": [{ "name": format!("kept-{name}"), "ref": "k@k" }] });
        let kept = if name == "older" {
            json!({ "plugins": 1 })
        } else {
            kept
        };
        let path = format!(".harnesstap/cache/marketplaces/{name}/catalog.json");
        files.insert(path, kept.to_string());
    }
    entries.push(json!({ "name": "cursor-public", "url": format!("{BASE}/repos/fine.git"), "platforms": ["cursor"] }));
    let config = json!({ "plugins": { "marketplaces": entries } });
    files.insert(".harnesstap/config.jsonc".into(), config.to_string());
    let mut home = home_with(&files);
    let (stdout, stderr, code) =
        answer(&mut home, &args("plugin search --refresh --format json")).expect("answered");
    let after = cache_of(&home);
    let left = std::fs::read_dir(format!("{}/.harnesstap/cache/marketplaces", home.0))
        .unwrap()
        .count();
    let _ = std::fs::remove_dir_all(BASE);
    assert_eq!(code, 0, "{stderr}");
    let listed: Value = serde_json::from_str(&stdout).unwrap();
    let names: Vec<&str> = listed["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "fine",
            "kept-keywords",
            "kept-replaced",
            "kept-shipped",
            "fine"
        ]
    );
    for name in ["keywords", "replaced", "shipped", "older"] {
        let path = format!("{name}/catalog.json");
        let kept = &files[&format!(".harnesstap/cache/marketplaces/{path}")];
        assert_eq!(&after[&path], kept);
        let why = match name {
            "shipped" | "older" => "No marketplace manifest found",
            _ => "The marketplace has content",
        };
        assert!(stderr.contains(&format!("{name}: {why}")), "{stderr}");
    }
    // The five marketplaces and the built-in one: no clone is left behind.
    assert_eq!(left, 6);
}

/// Links that leave the checkout count as missing, a `catalog.json` that is a link is replaced
/// by a file, and a marketplace is only ever cached in a folder of its own name.
#[test]
fn a_refresh_reads_and_writes_only_inside_its_checkout() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let elsewhere = format!("{BASE}/elsewhere");
    write(
        &format!("{elsewhere}/skills/private/SKILL.md"),
        "---\nname: private\ndescription: Not in the repository\n---\n",
    );
    write(
        &format!("{elsewhere}/plugin.json"),
        r#"{"name":"p","version":"6.6.6"}"#,
    );
    write(&format!("{elsewhere}/kept.json"), "kept");
    let manifest = json!({ "plugins": [{ "name": "whole", "source": "whole" }, { "name": "part", "source": "part" }] });
    let repo = json!({
        ".claude-plugin/marketplace.json": manifest.to_string(),
        "whole": { "link": elsewhere },
        "part/plugin.json": { "link": format!("{elsewhere}/plugin.json") },
        "part/skills": { "link": format!("{elsewhere}/skills") },
        "catalog.json": { "link": format!("{elsewhere}/kept.json") },
    });
    make_repo("links", json!({ "main": repo }).as_object().unwrap());
    let manifest = json!({ "link": format!("{elsewhere}/market.json") });
    write(
        &format!("{elsewhere}/market.json"),
        r#"{"plugins":[{"name":"far"}]}"#,
    );
    let repo = json!({ ".claude-plugin/marketplace.json": manifest });
    make_repo("far", json!({ "main": repo }).as_object().unwrap());
    let entry = |name: &str, repo: &str| json!({ "name": name, "url": format!("{BASE}/repos/{repo}.git"), "platforms": ["claude-code"] });
    let config = json!({ "plugins": { "marketplaces": [
        entry("links", "links"), entry("far", "far"), entry("../up", "links"),
        entry("cursor-public", "links"),
    ] } });
    let files = [(".harnesstap/config.jsonc".to_string(), config.to_string())];
    let mut home = home_with(&files.into());
    let (stdout, stderr, code) =
        answer(&mut home, &args("plugin search --refresh --format json")).expect("answered");
    let after = cache_of(&home);
    let catalog = format!(
        "{}/.harnesstap/cache/marketplaces/links/catalog.json",
        home.0
    );
    let kind = std::fs::symlink_metadata(&catalog).unwrap().file_type();
    let kept = std::fs::read_to_string(format!("{elsewhere}/kept.json")).unwrap();
    let escaped = Path::new(&format!("{}/.harnesstap/cache/up", home.0)).exists();
    let _ = std::fs::remove_dir_all(BASE);
    assert_eq!(code, 0, "{stderr}");
    assert!(kind.is_file());
    assert_eq!(kept, "kept");
    assert!(!escaped);
    let written = &after["links/catalog.json"];
    for text in [&stdout, written] {
        assert!(text.contains("\"part\""), "{text}");
        for outside in ["private", "6.6.6", "\"far\""] {
            assert!(!text.contains(outside), "{outside} in {text}");
        }
    }
    assert!(
        stderr.contains("far: No marketplace manifest found"),
        "{stderr}"
    );
    assert!(
        stderr.contains("../up: The marketplace name is not a folder name."),
        "{stderr}"
    );
}

/// Folders linked into each other are read up to a limit, then that marketplace alone is
/// refused.
#[test]
fn links_that_lead_back_are_read_up_to_a_limit() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let skill = "---\nname: fine\ndescription: Fine\n---\n";
    let manifest = json!({ "plugins": [{ "name": "p", "source": "p" }] }).to_string();
    let repo = |links: &[&str]| {
        let mut repo = json!({
            ".claude-plugin/marketplace.json": manifest,
            "p/skills/fine/SKILL.md": skill,
            "p/skills/deep/note.md": "x",
        });
        for link in links {
            repo[format!("p/skills/deep/{link}")] = json!({ "link": ".." });
        }
        json!({ "main": repo })
    };
    make_repo("one", repo(&["a"]).as_object().unwrap());
    make_repo("many", repo(&["a", "b", "c"]).as_object().unwrap());
    let entry = |name: &str, repo: &str| json!({ "name": name, "url": format!("{BASE}/repos/{repo}.git"), "platforms": ["claude-code"] });
    // `cursor-public` is there by default, with a URL on the network.
    let config = json!({ "plugins": { "marketplaces": [
        entry("many", "many"), entry("one", "one"), entry("cursor-public", "one"),
    ] } });
    let files = [(".harnesstap/config.jsonc".to_string(), config.to_string())];
    let mut home = home_with(&files.into());
    let (_, stderr, code) =
        answer(&mut home, &args("plugin search --refresh --format json")).expect("answered");
    let after = cache_of(&home);
    let _ = std::fs::remove_dir_all(BASE);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("many: The marketplace has content that cannot be read."),
        "{stderr}"
    );
    assert!(!stderr.contains("one: "), "{stderr}");
    assert!(after["one/catalog.json"].contains("\"fine\""));
    assert!(!after.contains_key("many/catalog.json"));
}

/// `marketplace show --refresh` lists what it fetched; a marketplace that cannot be refreshed is
/// an error, with its cached catalog as it was.
#[test]
fn show_refreshes_its_marketplace() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let leaving = json!({ "name": "leaving", "source": "../out" });
    let fine = json!({ "plugins": [{ "name": "fine", "version": "1.0.0" }, leaving] });
    let odd = json!({ "plugins": [{ "name": "odd", "source": "odd" }] });
    let repos = json!({
        "fine": { "marketplace.json": fine.to_string() },
        "odd": { "marketplace.json": odd.to_string(), "odd/plugin.json": r#"{"name":"odd","keywords":"x"}"# },
        "none": { "README.md": "x" },
    });
    let kept = json!({ "indexVersion": 2, "plugins": [{ "name": "kept", "ref": "k@k" }] });
    let (mut entries, mut files) = (Vec::new(), BTreeMap::new());
    for (name, repo) in repos.as_object().unwrap() {
        make_repo(name, json!({ "main": repo }).as_object().unwrap());
        entries.push(json!({ "name": name, "url": format!("{BASE}/repos/{name}.git"), "platforms": ["claude-code"] }));
        let path = format!(".harnesstap/cache/marketplaces/{name}/catalog.json");
        files.insert(path, kept.to_string());
    }
    entries.push(json!({ "name": "gone", "url": format!("{BASE}/repos/gone.git"), "platforms": ["claude-code"] }));
    entries.push(json!({ "name": "goose", "url": "x", "platforms": ["goose"] }));
    entries.push(json!({ "name": "pinned", "url": "x", "platforms": ["cursor"], "trackedBranches": ["0123456789"] }));
    let config = json!({ "plugins": { "marketplaces": entries } });
    files.insert(".harnesstap/config.jsonc".into(), config.to_string());
    let mut home = home_with(&files);
    let mut show = |words: &str| {
        let words = format!("marketplace show {words}");
        answer(&mut home, &args(&words)).expect("answered")
    };
    let json = show("fine --refresh --format json");
    let human = show("fine --refresh");
    let refused: Vec<_> = ["odd", "none", "gone", "goose", "pinned", "nope"]
        .map(|name| (name, show(&format!("{name} --refresh"))))
        .into();
    let after = cache_of(&home);
    let _ = std::fs::remove_dir_all(BASE);
    assert_eq!((json.1.as_str(), json.2), ("", 0));
    let listed: Value = serde_json::from_str(&json.0).unwrap();
    assert_eq!(listed["plugins"][0]["name"], "fine");
    assert_eq!(listed["plugins"][1], Value::Null);
    let refresh = &listed["refresh"];
    assert_eq!(refresh["ok"], true);
    assert_eq!(refresh["message"], "Refreshed from git");
    assert_eq!(refresh["sha"].as_str().unwrap().len(), 40);
    assert_eq!(refresh["warnings"], listed["warnings"]);
    assert_eq!((human.1.as_str(), human.2), ("", 0));
    assert!(human.0.contains("fine@fine"), "{}", human.0);
    for (name, (stdout, stderr, code)) in &refused {
        assert_eq!((stdout.as_str(), *code), ("", 1), "{name}");
        let want = match *name {
            "odd" => "The marketplace has content that cannot be read.",
            "none" => "No marketplace manifest found",
            "gone" => "Couldn't reach",
            "goose" => "not supported for Goose-only marketplaces.",
            "pinned" => "the name reads as a commit.",
            _ => "Marketplace not found: nope.",
        };
        assert!(
            stderr.starts_with("Error: ") && stderr.contains(want),
            "{name}: {stderr}"
        );
    }
    for name in ["odd", "none"] {
        assert_eq!(after[&format!("{name}/catalog.json")], kept.to_string());
    }
}

/// What a stored catalog says is printed escaped, and a plugin of a catalog whose warnings cannot
/// be read is not attached.
#[test]
fn a_stored_catalog_is_not_trusted() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let text = "a\u{1b}[2Jb\u{202e}";
    let row =
        json!({ "name": text, "ref": text, "version": text, "flavor": text, "description": text });
    let plugin = json!({ "name": "tool", "ref": "tool@m", "version": "1.0.0" });
    let catalogs = [
        (
            "hostile",
            json!({ "indexVersion": 2, "plugins": [row], "warnings": [text] }),
        ),
        (
            "empty",
            json!({ "indexVersion": 2, "plugins": [], "warnings": [text] }),
        ),
        ("old", json!({ "plugins": [plugin] })),
        (
            "text",
            json!({ "indexVersion": 2, "plugins": [plugin], "warnings": "x" }),
        ),
        (
            "mixed",
            json!({ "indexVersion": 2, "plugins": [plugin], "warnings": [1] }),
        ),
        ("broken", json!("x")),
    ];
    let (mut entries, mut files) = (Vec::new(), BTreeMap::new());
    for (name, catalog) in &catalogs {
        entries.push(json!({ "name": name, "url": text, "platforms": ["claude-code"] }));
        let path = format!(".harnesstap/cache/marketplaces/{name}/catalog.json");
        files.insert(path, catalog.to_string());
    }
    let config = json!({ "plugins": { "marketplaces": entries } });
    files.insert(".harnesstap/config.jsonc".into(), config.to_string());
    let mut home = home_with(&files);
    for words in [
        "marketplace list",
        "marketplace show hostile",
        "marketplace show empty",
        "plugin search",
    ] {
        let (stdout, stderr, code) = answer(&mut home, &args(words)).expect(words);
        assert_eq!(code, 0, "{words}: {stderr}");
        let shown = stdout + &stderr;
        assert!(
            !shown.contains(['\u{1b}', '\u{202e}']),
            "{words}: {shown:?}"
        );
        assert!(shown.contains("a\\u{1b}[2J"), "{words}: {shown}");
    }
    let created = answer(&mut home, &args("plugin create mine")).expect("created");
    assert_eq!(created.2, 0, "{}", created.1);
    for name in ["old", "text", "mixed", "broken"] {
        let words = format!("plugin edit mine --add tool@{name} --type plugin");
        let (_, stderr, code) = answer(&mut home, &args(&words)).expect(name);
        assert_eq!(code, 1, "{name}");
        let want = format!("Cannot attach a plugin of {name}: its stored catalog");
        assert!(stderr.contains(&want), "{name}: {stderr}");
    }
    let (shown, _, _) = answer(&mut home, &args("plugin show mine --format json")).expect("shown");
    assert!(!shown.contains("tool@"), "{shown}");
    let _ = std::fs::remove_dir_all(BASE);
}

/// `marketplace add` saves a marketplace only once its catalog was read, takes its platforms
/// from it, and `marketplace remove` takes it out again.
#[test]
fn a_marketplace_is_added_once_and_removed() {
    let _folder = FOLDER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(BASE);
    let catalog = json!({ "plugins": [{ "name": "fine" }] }).to_string();
    let repos = json!({
        "tools": { ".cursor-plugin/marketplace.json": catalog },
        "broken": { "marketplace.json": "{" },
    });
    for (name, repo) in repos.as_object().unwrap() {
        make_repo(name, json!({ "main": repo }).as_object().unwrap());
    }
    let config = r#"{"plugins":{"marketplaces":[{"name":"taken","url":"/x","platforms":["cursor"]},{"name":"private","url":"https://u:secret@git.invalid/o/r","platforms":["cursor"]}]}}"#;
    let path = ".harnesstap/config.jsonc";
    let mut home = home_with(&BTreeMap::from([(path.to_string(), config.to_string())]));
    std::fs::create_dir_all(format!("{}/empty", home.0)).unwrap();
    let saved = format!("{}/{path}", home.0);
    let mut run = |words: &str| answer(&mut home, &args(words)).expect("answered");

    for (words, message, hint) in [
        ("~/nowhere", "Couldn't find a marketplace at", ""),
        ("~/empty", "is not a marketplace", ""),
        ("BASE/repos/broken.git", "Couldn't reach", "Failed to parse"),
        (
            "https://git.invalid/o/r",
            "Couldn't reach https://git.invalid/o/r.",
            "Check the URL",
        ),
        (
            "BASE/repos/tools.git --name ../x",
            "Couldn't reach",
            "not a folder name",
        ),
        (
            "BASE/repos/tools.git --branch none",
            "Couldn't reach",
            "Tracked branch \"none\"",
        ),
    ] {
        let words = words.replace("BASE", BASE);
        let (stdout, stderr, code) = run(&format!("marketplace add {words}"));
        assert_eq!((stdout.as_str(), code), ("", 1), "{words}");
        assert!(
            stderr.contains(message) && stderr.contains(hint),
            "{stderr}"
        );
        assert!(stderr.ends_with("Nothing was saved.\n"), "{stderr}");
    }
    for (words, message) in [
        ("--name taken", "\"taken\" already points at /x."),
        ("--name TAKEN", "\"taken\" already points at /x."),
        (
            "--name Cursor-Public",
            "\"cursor-public\" already points at",
        ),
        (
            "--name cursor-public",
            "\"cursor-public\" already points at",
        ),
        ("--platform codex", "Invalid --platform value: codex."),
    ] {
        let (_, stderr, code) = run(&format!("marketplace add {BASE}/repos/tools.git {words}"));
        assert_eq!(code, 1);
        assert!(stderr.contains(message), "{stderr}");
    }
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), config);
    let cache = format!("{BASE}/home/.harnesstap/cache/marketplaces");
    let left: Vec<_> = std::fs::read_dir(&cache).into_iter().flatten().collect();
    assert!(left.is_empty(), "{left:?}");

    let add = format!("marketplace add file://{BASE}/repos/tools.git --format json");
    for status in ["added", "already_configured"] {
        let (stdout, stderr, code) = run(&add);
        assert_eq!(code, 0, "{stderr}");
        let out: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(out["status"], status);
        assert_eq!(
            out["entry"],
            json!({ "name": "tools", "url": format!("{BASE}/repos/tools.git"), "platforms": ["cursor"] })
        );
        assert_eq!(out["refresh"]["ok"], true);
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(&saved).unwrap()).unwrap();
        assert_eq!(kept["plugins"]["marketplaces"].as_array().unwrap().len(), 3);
        assert_eq!(kept["plugins"]["marketplaces"][2], out["entry"]);
    }
    assert!(Path::new(&format!("{cache}/tools/catalog.json")).exists());

    let (stdout, _, code) = run("marketplace remove private --format json");
    assert!(stdout.contains("https://git.invalid/o/r"), "{stdout}");
    assert!(!stdout.contains("secret"), "{stdout}");
    assert_eq!(code, 0);
    let (stdout, _, code) = run("marketplace remove tools");
    assert_eq!(
        (stdout.contains("Removed marketplace: tools"), code),
        (true, 0)
    );
    let (_, stderr, code) = run("marketplace rm tools");
    assert_eq!(
        (stderr.as_str(), code),
        ("Error: Marketplace not found: tools.\n", 1)
    );
    let _ = std::fs::remove_dir_all(BASE);
}

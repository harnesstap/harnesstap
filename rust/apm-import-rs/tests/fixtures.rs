//! Replays the calls `make-fixtures.ts` recorded against the original's
//! apm-graph.ts and apm-git-import.ts and compares results, errors, the host calls and the database
//! they leave, with ULIDs renamed in order of appearance.
//!
//! `Stand` is the same host the recorder swaps in for the git fetch and the
//! scanner. Both use the same fixed HOME, so paths compare as is.

use apm_import_rs::git_import::{self, PluginSourceScanner, ResourceInput, ScannedPluginSource};
use apm_import_rs::graph::{self, ApmGraphHost, FetchedApmGit, MaterializeOptions};
use apm_import_rs::project_plugin::{
    self, ManifestApplyOptions, ProfilePullOptions, ProjectPluginHost, ResolvedMcpDependency,
};
use apm_import_rs::{ApmError, Result};
use apm_rs::dependencies::ParsedMcpDependency;
use apm_rs::dependencies::{ParsedApmDependency, parse_apm_dependency_entry};
use apm_rs::git_resolve::{ApmGitResolution, canonical_apm_repo_url};
use apm_rs::license::read_declared_license;
use apm_rs::path_containment::{has_parent_traversal_segment, is_contained_path};
use apm_rs::project_config::{
    ProjectProfileEntry, ResolvedProjectConfig, find_project_config, get_profile_entry,
};
use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use indexmap::IndexMap;
use lockfile_rs::Lockfile;
use models_rs::{Clock, Ctx, Ids, iso_from_millis};
use plugin_model_rs::{CreatePluginInput, Plugin, create_plugin};
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::fs;

struct StepClock(Cell<i64>);
impl Clock for StepClock {
    fn now_iso(&self) -> String {
        iso_from_millis(self.0.get())
    }
}

struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        let n = u128::from(self.0.get()).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), n).to_string()
    }
}

struct Stand {
    home: String,
    log: RefCell<Vec<String>>,
}

impl Stand {
    fn rel<'a>(&self, p: &'a str) -> &'a str {
        p.strip_prefix(&format!("{}/", self.home)).unwrap_or(p)
    }
    fn push(&self, entry: String) {
        self.log.borrow_mut().push(entry);
    }
}

fn truthy(v: &Option<String>) -> Option<String> {
    v.clone().filter(|s| !s.is_empty())
}

fn read_scanned(root: &str) -> Value {
    serde_json::from_str(&fs::read_to_string(format!("{root}/SCANNED.json")).unwrap()).unwrap()
}

fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::to_owned)
}

impl PluginSourceScanner for Stand {
    fn is_plugin_install_root(&self, source_path: &str) -> bool {
        self.push(format!("installRoot:{}", self.rel(source_path)));
        fs::metadata(format!("{source_path}/SCANNED.json")).is_ok()
    }

    fn scan_plugin_source(&self, _ctx: &Ctx, source_path: &str) -> Result<ScannedPluginSource> {
        self.push(format!("scan:{}", self.rel(source_path)));
        let scanned = read_scanned(source_path);
        if scanned["boom"].as_bool() == Some(true) {
            return Err(format!("scan failed for {}", self.rel(source_path)).into());
        }
        let resources: Vec<ResourceInput> = scanned["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| ResourceInput {
                resource_type: r["type"].as_str().unwrap().to_owned(),
                name: r["name"].as_str().unwrap().to_owned(),
                namespace: opt_str(&r["namespace"]),
                description: r["description"].as_str().unwrap().to_owned(),
                content: r["content"].as_str().unwrap().to_owned(),
                metadata: r["metadata"].clone(),
                source: r["source"].as_str().unwrap().to_owned(),
            })
            .collect();
        self.push(format!("persist:{}", resources.len()));
        Ok(ScannedPluginSource {
            name: opt_str(&scanned["name"]),
            version: opt_str(&scanned["version"]),
            resources,
        })
    }
}

impl ApmGraphHost for Stand {
    fn fetch_git(
        &self,
        dep: &ParsedApmDependency,
        harnesstap_dir: &str,
        update: bool,
        lock: Option<&Lockfile>,
    ) -> Result<FetchedApmGit> {
        self.push(format!(
            "fetch:{}|{}|{}|{}|{}",
            dep.origin_ref,
            dep.path.as_deref().unwrap_or(""),
            self.rel(harnesstap_dir),
            u8::from(update),
            lock.map_or("-", |l| l.root.as_str())
        ));
        if dep.origin_ref.contains("boom") {
            return Err(ApmError::new(
                "ApmGitResolveError",
                format!("git fetch failed for {}", dep.origin_ref),
            ));
        }
        let git_ref = truthy(&dep.git_ref);
        let tagged = git_ref.clone().filter(|r| r.starts_with('v'));
        Ok(FetchedApmGit {
            resolution: ApmGitResolution {
                name: dep.name.clone(),
                clone_url: dep.origin_ref.clone(),
                repo_url: canonical_apm_repo_url(&dep.origin_ref),
                commit: "a".repeat(40),
                resolved_ref: git_ref,
                constraint: tagged.clone(),
                resolved_tag: tagged,
                resolved_at: None,
                virtual_path: truthy(&dep.path),
                replayed: false,
            },
            checkout_root: format!("{}/co/{}", self.home, dep.name),
        })
    }
}

impl ProjectPluginHost for Stand {
    fn resolve_mcp_dependencies(
        &self,
        deps: &[ParsedMcpDependency],
    ) -> Result<Vec<ResolvedMcpDependency>> {
        let names: Vec<&str> = deps.iter().map(|d| d.name.as_str()).collect();
        self.push(format!("mcp:{}", names.join(",")));
        if names.iter().any(|n| n.contains("boom")) {
            return Err("registry unreachable".to_owned().into());
        }
        Ok(deps
            .iter()
            .map(|d| {
                let mut metadata = Map::new();
                metadata.insert("server".into(), json!(d.name));
                if let Some(r) = &d.registry_id {
                    metadata.insert("registry".into(), json!(r));
                }
                ResolvedMcpDependency {
                    name: d.name.clone(),
                    registry_id: d.registry_id.clone(),
                    metadata: Value::Object(metadata),
                }
            })
            .collect())
    }

    fn import_project_config_environments(
        &self,
        _ctx: &Ctx,
        config: &ResolvedProjectConfig,
    ) -> Result<()> {
        self.push(format!("envs:{}", config.config.environments.len()));
        Ok(())
    }

    fn resolve_project_profile_plugin_name(
        &self,
        _ctx: &Ctx,
        _config: &ResolvedProjectConfig,
        entry: &ProjectProfileEntry,
        options: ProfilePullOptions,
    ) -> Result<String> {
        self.push(format!(
            "profile:{}|{}|{}|{}",
            entry.name,
            options.pull,
            options.account.unwrap_or("-"),
            options.base_url.unwrap_or("-")
        ));
        if entry.name.contains("boom") {
            return Err(format!("cannot install {}", entry.name).into());
        }
        Ok(entry
            .selector
            .clone()
            .unwrap_or_else(|| format!("inline-{}", entry.plugin.as_deref().unwrap_or(""))))
    }
}

fn error_value(e: &ApmError) -> Value {
    json!({ "error": { "name": e.name, "message": e.message } })
}

fn result_value(r: Result<Value>) -> Value {
    match r {
        Ok(v) => json!({ "result": v }),
        Err(e) => error_value(&e),
    }
}

fn brief(p: &Plugin) -> Value {
    json!({ "id": p.id, "name": p.name, "version": p.version, "description": p.description })
}

fn resolution(v: &Value) -> ApmGitResolution {
    let s = |k: &str| v[k].as_str().unwrap().to_owned();
    ApmGitResolution {
        name: s("name"),
        clone_url: s("cloneUrl"),
        repo_url: s("repoUrl"),
        commit: s("commit"),
        resolved_ref: opt_str(&v["resolvedRef"]),
        constraint: opt_str(&v["constraint"]),
        resolved_tag: opt_str(&v["resolvedTag"]),
        resolved_at: opt_str(&v["resolvedAt"]),
        virtual_path: opt_str(&v["virtualPath"]),
        replayed: v["replayed"].as_bool().unwrap(),
    }
}

fn materialize(ctx: &Ctx, host: &Stand, a: &[Value]) -> Value {
    let root = format!("{}/{}", host.home, a[0].as_str().unwrap());
    let parsed: std::result::Result<Vec<ParsedApmDependency>, String> = a[1]
        .as_array()
        .unwrap()
        .iter()
        .map(parse_apm_dependency_entry)
        .collect();
    let deps = match parsed {
        Ok(d) => d,
        Err(m) => return error_value(&ApmError::new("Error", m)),
    };
    let options = a.get(2).cloned().unwrap_or(Value::Null);
    let custom = options["harnesstapDir"]
        .as_str()
        .map(|d| format!("{}/{d}", host.home));
    let r = graph::materialize_apm_dependency_graph(
        ctx,
        host,
        &root,
        &deps,
        MaterializeOptions {
            update: options["update"].as_bool().unwrap_or(false),
            harnesstap_dir: custom.as_deref(),
        },
    );
    match r {
        Ok(r) => json!({ "result": {
            "imported": serde_json::to_value(&r.imported).unwrap(),
            "gitLocks": serde_json::to_value(&r.git_locks).unwrap(),
        } }),
        Err(e) => error_value(&e),
    }
}

fn call(ctx: &Ctx, host: &Stand, f: &str, a: &[Value]) -> std::result::Result<Value, String> {
    let s = |i: usize| a[i].as_str().unwrap();
    let path = |i: usize| format!("{}/{}", host.home, s(i));
    Ok(match f {
        "materialize" => materialize(ctx, host, a),
        "identity" => match parse_apm_dependency_entry(&a[0]) {
            Err(m) => error_value(&ApmError::new("Error", m)),
            Ok(dep) => match graph::apm_dependency_identity(ctx, &dep, &path(1)) {
                Ok(v) => json!({ "result": v }),
                Err(e) => error_value(&e),
            },
        },
        "gitDependencyKey" => json!(graph::git_dependency_key(
            s(0),
            a.get(1).and_then(Value::as_str)
        )),
        "readDeclaredLicense" => {
            let p = if s(0).starts_with('/') {
                s(0).to_owned()
            } else {
                path(0)
            };
            json!(read_declared_license(&p))
        }
        "isContainedPath" => json!(is_contained_path(s(0), s(1))),
        "hasParentTraversalSegment" => json!(has_parent_traversal_segment(s(0))),
        "createPlugin" => serde_json::to_value(create_plugin(
            ctx,
            &CreatePluginInput {
                name: s(0).to_owned(),
                version: Some(s(1).to_owned()),
                ..Default::default()
            },
        )?)
        .unwrap(),
        "importLocal" => result_value(
            git_import::import_apm_local_package(
                ctx,
                host,
                &path(0),
                s(1),
                s(2),
                a[3].as_bool().unwrap(),
            )
            .map(|p| brief(&p)),
        ),
        "importGit" => {
            let r = resolution(&a[0]);
            result_value(
                git_import::import_apm_git_checkout(
                    ctx,
                    host,
                    &r,
                    &path(1),
                    a[2].as_bool().unwrap(),
                )
                .map(|p| json!({ "plugin": brief(&p), "same": true })),
            )
        }
        "resolveSelectors" => {
            let o = a.get(1).cloned().unwrap_or(Value::Null);
            result_value(
                project_plugin::resolve_apply_selectors_from_project_manifest(
                    ctx,
                    host,
                    &path(0),
                    ManifestApplyOptions {
                        dry_run: o["dryRun"].as_bool().unwrap_or(false),
                        pull: o["pull"].as_bool(),
                        account: o["account"].as_str(),
                        base_url: o["baseUrl"].as_str(),
                        update: o["update"].as_bool().unwrap_or(false),
                    },
                )
                .map(|r| match r {
                    None => Value::Null,
                    Some(r) => json!({
                        "selectors": r.selectors,
                        "gitLocks": serde_json::to_value(&r.git_locks).unwrap(),
                    }),
                }),
            )
        }
        "projectPlugin" => {
            let config = find_project_config(path(0).as_ref()).unwrap().unwrap();
            let imported: IndexMap<String, graph::ImportedApmPackage> = a[1]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| {
                    (
                        e[0].as_str().unwrap().to_owned(),
                        graph::ImportedApmPackage {
                            name: e[1]["name"].as_str().unwrap().to_owned(),
                            version: e[1]["version"].as_str().unwrap().to_owned(),
                            plugin_id: String::new(),
                        },
                    )
                })
                .collect();
            result_value(
                project_plugin::materialize_apm_project_plugin(ctx, host, &config, &imported)
                    .map(|n| json!(n)),
            )
        }
        "allocateName" => {
            json!(project_plugin::allocate_apm_project_plugin_name(ctx, s(0)).unwrap())
        }
        "expectedName" => {
            let config = find_project_config(path(0).as_ref()).unwrap().unwrap();
            result_value(
                get_profile_entry(&config.config, s(1))
                    .map_err(ApmError::from)
                    .and_then(|entry| {
                        project_plugin::resolve_expected_plugin_name(ctx, &config, entry)
                    })
                    .map(|n| json!(n)),
            )
        }
        "createTagged" => brief(&create_plugin(
            ctx,
            &CreatePluginInput {
                name: s(0).to_owned(),
                version: Some(s(1).to_owned()),
                tags: Some(
                    a[2].as_array()
                        .unwrap()
                        .iter()
                        .map(|t| t.as_str().unwrap().to_owned())
                        .collect(),
                ),
                ..Default::default()
            },
        )?),
        "peek" => result_value(git_import::peek_apm_package_identity(&path(0)).map(|p| {
            let mut m = Map::new();
            if let Some(n) = p.name {
                m.insert("name".into(), json!(n));
            }
            if let Some(v) = p.version {
                m.insert("version".into(), json!(v));
            }
            Value::Object(m)
        })),
        "checkoutPackageRoot" => result_value(
            git_import::git_checkout_package_root(&resolution(&a[0]), &path(1))
                .map(|p| json!(host.rel(&p))),
        ),
        "assertCheckoutPathSafe" => result_value(
            git_import::assert_checkout_path_safe(&path(0), s(1)).map(|p| json!(host.rel(&p))),
        ),
        "__hostLog" => json!(host.log.borrow_mut().drain(..).collect::<Vec<_>>()),
        "__mkdir" => {
            fs::create_dir_all(path(0)).unwrap();
            Value::Null
        }
        "__writeFile" => {
            let p = path(0);
            fs::create_dir_all(std::path::Path::new(&p).parent().unwrap()).unwrap();
            fs::write(&p, s(1)).unwrap();
            Value::Null
        }
        "__symlink" => {
            std::os::unix::fs::symlink(s(0), path(1)).unwrap();
            Value::Null
        }
        "__mkfifo" => {
            let status = std::process::Command::new("mkfifo")
                .arg(path(0))
                .status()
                .unwrap();
            assert!(status.success());
            Value::Null
        }
        "__query" => {
            let mut stmt = ctx.db.conn.prepare(s(0)).unwrap();
            let n = stmt.column_count();
            let rows: Vec<Value> = stmt
                .query_map([], |row| {
                    (0..n)
                        .map(|i| Ok(sql_value(row.get::<_, Sql>(i)?)))
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map(Value::Array)
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            Value::Array(rows)
        }
        other => panic!("unknown fn {other}"),
    })
}

fn sql_value(v: Sql) -> Value {
    match v {
        Sql::Null => Value::Null,
        Sql::Integer(n) => json!(n),
        Sql::Real(f) => json!(f),
        Sql::Text(t) => json!(t),
        Sql::Blob(_) => json!("<blob>"),
    }
}

fn dump(conn: &Connection) -> Value {
    let mut out = Map::new();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for name in tables.into_iter().filter(|n| n != "schema_version") {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{name}\" ORDER BY rowid"))
            .unwrap();
        let cols: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
        let rows: Vec<Value> = stmt
            .query_map([], |row| {
                let mut m = Map::new();
                for (i, c) in cols.iter().enumerate() {
                    m.insert(c.clone(), sql_value(row.get::<_, Sql>(i)?));
                }
                Ok(Value::Object(m))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            out.insert(name, Value::Array(rows));
        }
    }
    Value::Object(out)
}

/// Sorted keys, then ULIDs renamed `<id1>`, `<id2>` in order of appearance.
fn normalize(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&o[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    // Bun names the syscall behind `lstatSync` `statx` on Linux; Node and the
    // port say `lstat`.
    let text = sort(v).to_string().replace(", statx '", ", lstat '");
    let re = regex::Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let mut seen: Vec<String> = Vec::new();
    re.replace_all(&text, |c: &regex::Captures| {
        let id = c[0].to_owned();
        let n = seen.iter().position(|x| *x == id).unwrap_or_else(|| {
            seen.push(id);
            seen.len() - 1
        });
        format!("<id{}>", n + 1)
    })
    .into_owned()
}

#[test]
fn apm_graph_matches_the_original() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/apm-import.json")).unwrap();
    let home = fixture["home"].as_str().unwrap().to_owned();
    let base = 1_767_225_600_000_i64;
    let mut failures = Vec::new();
    let mut calls = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let env = {
            let home = home.clone();
            move |k: &str| matches!(k, "HARNESSTAP_HOME" | "HOME").then(|| home.clone())
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let clock = StepClock(Cell::new(base));
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &clock,
            ids: &ids,
        };
        let host = Stand {
            home: home.clone(),
            log: RefCell::new(Vec::new()),
        };
        let mut actual_calls = Vec::new();
        let mut expected_calls = Vec::new();
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            calls += 1;
            clock.0.set(base + i as i64 * 1000);
            let f = c["fn"].as_str().unwrap();
            let mut actual = json!({ "i": i, "fn": f });
            match call(&ctx, &host, f, c["args"].as_array().unwrap()) {
                Ok(v) => actual["result"] = v,
                Err(e) => actual["error"] = json!(e),
            }
            let mut expected = json!({ "i": i, "fn": f });
            if let Some(e) = c.get("error") {
                expected["error"] = e.clone();
            } else {
                expected["result"] = c["result"].clone();
            }
            actual_calls.push(actual);
            expected_calls.push(expected);
        }
        for (a, e) in actual_calls.iter().zip(&expected_calls) {
            if normalize(a) != normalize(e) {
                failures.push(format!("{name}:\n  actual:   {a}\n  expected: {e}"));
                break;
            }
        }
        let actual = normalize(&json!({ "calls": actual_calls, "dump": dump(&db.conn) }));
        let expected = normalize(&json!({ "calls": expected_calls, "dump": scenario["dump"] }));
        if actual != expected && !failures.iter().any(|f| f.starts_with(&format!("{name}:"))) {
            failures.push(format!(
                "{name}: database differs\n  actual:   {actual}\n  expected: {expected}"
            ));
        }
    }
    let _ = fs::remove_dir_all(&home);
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    assert!(calls > 100, "{calls} calls");
}

//! Replays the calls `make-goose-fixtures.mjs` recorded against the original's `goose.ts`:
//! `scan`, `scanGlobal` and `serialize` (project and global) over trees rebuilt at the same
//! HOME. Results compare as `JSON.stringify` prints them, errors as `${name}: ${message}`,
//! and the `surfaceWarnings` each serialize collects compare too. Plugin packages are read
//! through what `scanPluginSource` returned for them when recorded. A call marked `held`
//! must return a `Held:` error; one marked `mayHold` must match or be held; every other
//! call must match.

use serde_json::Value;
use serializers_rs::HELD_PREFIX;
use serializers_rs::base::{SerializeOptions, SerializerTarget};
use serializers_rs::goose::{GooseSerializer, PluginScanError, PluginSourceScanner};
use std::cell::RefCell;
use std::fs;

fn build_tree(home: &str, ops: &[Value]) {
    let _ = fs::remove_dir_all(home);
    fs::create_dir_all(home).unwrap();
    for op in ops {
        let path = format!("{home}/{}", op[1].as_str().unwrap());
        fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        fs::write(&path, op[2].as_str().unwrap()).unwrap();
    }
}

/// `scanPluginSource` as recorded for the scenario.
struct Recorded(Value);

impl PluginSourceScanner for Recorded {
    fn scan(&self, plugin_root: &str) -> Result<Value, PluginScanError> {
        let record = self
            .0
            .get(plugin_root)
            .unwrap_or_else(|| panic!("no recorded scan for {plugin_root}"));
        match record.get("imports") {
            Some(imports) => Ok(imports.clone()),
            None => Err(PluginScanError::Thrown),
        }
    }
}

fn call(
    serializer: &GooseSerializer,
    f: &str,
    a: &[Value],
    warnings: &RefCell<Vec<Value>>,
) -> Result<Value, String> {
    let root = a[0].as_str().unwrap_or_default();
    Ok(Value::from(match f {
        "scan" => serializer.scan(root)?,
        "scanGlobal" => serializer.scan_global(root)?,
        "serialize" => {
            let o = &a[2];
            let options = SerializeOptions {
                target: Some(if o["target"] == "global" {
                    SerializerTarget::Global
                } else {
                    SerializerTarget::Project
                }),
                project_root: o.get("projectRoot").and_then(Value::as_str),
                skill_source_root: None,
                merge_live_skill_markdown: None,
                surface_warnings: Some(warnings),
                managed_entry_records: o.get("managedEntryRecords").and_then(Value::as_object),
                skill_cursor_mode: None,
            };
            serializer.serialize(a[0].as_array().unwrap(), a[1].as_str().unwrap(), &options)?
        }
        other => panic!("unknown call {other}"),
    }))
}

#[test]
fn replays_the_recorded_goose_calls() {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/goose.json"
    ))
    .unwrap();
    let fixture: Value = serde_json::from_str(&text).unwrap();
    let home = fixture["home"].as_str().unwrap();
    let (mut checked, mut held, mut warned, mut imported, mut mismatched) = (0, 0, 0, 0, 0);
    let (mut may_hold, mut may_held, mut urlless, mut aliased) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    for scenario in fixture["scenarios"].as_array().unwrap() {
        build_tree(home, scenario["tree"].as_array().unwrap());
        let plugins = scenario["plugins"].clone();
        imported += plugins
            .as_object()
            .unwrap()
            .values()
            .filter(|p| p.get("imports").is_some())
            .count();
        let serializer = GooseSerializer::with_plugin_sources(Box::new(Recorded(plugins)));
        for c in scenario["calls"].as_array().unwrap() {
            let f = c["fn"].as_str().unwrap();
            let warnings = RefCell::new(Vec::new());
            let got = call(&serializer, f, c["args"].as_array().unwrap(), &warnings);
            checked += 1;
            let (ok, report) = if c.get("held").is_some() {
                held += 1;
                let ok = matches!(&got, Err(e) if e.starts_with(HELD_PREFIX));
                (ok, format!("want Held, got {got:?}"))
            } else {
                let want = match c.get("error") {
                    Some(e) => Err(e.as_str().unwrap().to_owned()),
                    None => Ok(emit_rs::json::stringify(&c["result"], "")),
                };
                warned += usize::from(c.get("warnings").is_some());
                may_hold += usize::from(c.get("mayHold").is_some());
                urlless += usize::from(c.get("urlless").is_some());
                aliased += usize::from(c.get("aliased").is_some());
                let got = (
                    got.map(|v| emit_rs::json::stringify(&v, "")),
                    Value::Array(warnings.take()),
                );
                let want = (
                    want,
                    c.get("warnings")
                        .cloned()
                        .unwrap_or(Value::Array(Vec::new())),
                );
                let held_instead = c.get("mayHold").is_some()
                    && matches!(&got.0, Err(e) if e.starts_with(HELD_PREFIX));
                may_held += usize::from(held_instead);
                (
                    got == want || held_instead,
                    format!("\n  want {want:?}\n  got  {got:?}"),
                )
            };
            if !ok {
                mismatched += 1;
                if failures.len() < 8 {
                    failures.push(format!("{} {f}: {report}", scenario["name"]));
                }
            }
        }
    }
    let _ = fs::remove_dir_all(home);
    assert_eq!(checked, fixture["total"].as_u64().unwrap());
    assert!(held > 0 && warned > 0 && imported > 0 && urlless > 0 && aliased > 0);
    println!(
        "{checked} calls, {held} held, {may_held} of {may_hold} that may hold held, {urlless} with an http server with no url, {aliased} into a file with aliases"
    );
    assert!(
        mismatched == 0,
        "{mismatched} mismatched\n{}",
        failures.join("\n")
    );
}

/// Without recorded imports, a scan that meets a plugin package is held rather than
/// reading it differently from the original.
#[test]
fn holds_a_scan_that_meets_a_plugin_package() {
    let home = "/tmp/ht-goose-held-plugin";
    build_tree(
        home,
        &[serde_json::json!([
            "file",
            ".agents/plugins/p/plugin.json",
            "{\"name\":\"p\"}"
        ])],
    );
    let got = GooseSerializer::new().scan(home);
    let _ = fs::remove_dir_all(home);
    assert!(matches!(got, Err(e) if e.starts_with(HELD_PREFIX)));
}

/// `scanPluginSource` returning `null`: `imports[0]` throws in the original, so the package's
/// `hooks/hooks.json` is read instead; any other value without resources reads nothing.
#[test]
fn reads_the_hooks_file_when_the_imports_are_null() {
    struct Returns(Value);
    impl PluginSourceScanner for Returns {
        fn scan(&self, _plugin_root: &str) -> Result<Value, PluginScanError> {
            Ok(self.0.clone())
        }
    }
    let home = "/tmp/ht-goose-null-imports";
    build_tree(
        home,
        &[serde_json::json!([
            "file",
            ".agents/plugins/p/hooks/hooks.json",
            "{\"hooks\":{\"Stop\":[{\"hooks\":[{\"type\":\"command\",\"command\":\"s.sh\"}]}]}}"
        ])],
    );
    let scan = |imports: Value| {
        GooseSerializer::with_plugin_sources(Box::new(Returns(imports)))
            .scan(home)
            .unwrap()
    };
    let from_null = scan(Value::Null);
    let from_object = scan(serde_json::json!({}));
    let _ = fs::remove_dir_all(home);
    assert_eq!(from_null.len(), 1);
    assert_eq!(from_null[0]["type"], "hook");
    assert_eq!(from_null[0]["source"], ".agents/plugins/p/hooks/hooks.json");
    assert!(from_object.is_empty());
}

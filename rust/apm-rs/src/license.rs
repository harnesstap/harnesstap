//! `readDeclaredLicense` from `src/services/export/license.ts`. `classifyDeclaredLicense`
//! goes with the SBOM export.

use std::fs;
use std::path::Path;

use serde_json::Value;

fn clean_license(value: Option<&Value>) -> Option<String> {
    let Some(Value::String(s)) = value else {
        return None;
    };
    let stripped = emit_rs::js::trim(s);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

/// `readFileSync(path, "utf8")`, or `None` where it throws.
fn read_text(path: &Path) -> Option<String> {
    fs::read(path)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn from_apm_yml(path: &Path) -> Option<String> {
    match yaml_rs::parse(&read_text(path)?) {
        Ok(Value::Object(map)) => clean_license(map.get("license")),
        _ => None,
    }
}

fn from_plugin_json(path: &Path) -> Option<String> {
    match serde_json::from_str::<Value>(&read_text(path)?) {
        Ok(Value::Object(map)) => clean_license(map.get("license")),
        _ => None,
    }
}

/// Node's `path.dirname` on POSIX.
fn posix_dirname(path: &str) -> String {
    let dir = posix_dirname_uncut(path);
    os_rs::keep_root(path, &dir).to_owned()
}

fn posix_dirname_uncut(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if os_rs::is_absolute(path) {
            "/".into()
        } else {
            ".".into()
        };
    }
    match trimmed.rfind('/') {
        None => ".".into(),
        Some(i) => {
            let head = trimmed[..i].trim_end_matches('/');
            if head.is_empty() {
                "/".into()
            } else {
                head.to_owned()
            }
        }
    }
}

fn manifest_search_root(install_path: &str) -> String {
    match fs::symlink_metadata(install_path) {
        Ok(m) if m.is_dir() => install_path.to_owned(),
        Ok(_) => posix_dirname(install_path),
        Err(_) => install_path.to_owned(),
    }
}

/// `readDeclaredLicense(installPath)`: `license:` in `apm.yml`, else `license` in
/// `plugin.json`. Never reads LICENSE file text.
pub fn read_declared_license(install_path: &str) -> Option<String> {
    let base = Path::new(&manifest_search_root(install_path)).to_path_buf();
    let apm_yml = base.join("apm.yml");
    if apm_yml.exists()
        && let Some(declared) = from_apm_yml(&apm_yml)
    {
        return Some(declared);
    }
    let plugin_json = base.join("plugin.json");
    if plugin_json.exists() {
        return from_plugin_json(&plugin_json);
    }
    None
}

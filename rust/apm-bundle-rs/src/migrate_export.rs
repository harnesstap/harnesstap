//! `exportMigrationState` (`src/services/migrate.ts`): the workspace export, for a library with
//! no plugins and no environments (packing a plugin needs `buildApPackageFiles`, and an
//! environment `formatEnvironmentToml`, neither ported yet).
//!
//! The original fills a `mkdtemp` folder (`plugins/`, `environments/`, `harness.json` when a
//! preference is set, `config.json`, a copy of `active-profile.json` when there is one, then
//! `manifest.json`), creates the output's folder, and either writes a `.json` state file (a path
//! ending in `.json` but not `.ap.json`) or runs `tar -czf "<output>" -C "<work>" .` through
//! `/bin/sh`. Rust does the same in the same order and runs the same `tar -czf` over a tree
//! built the same way (`<mkdtemp>/w`), into `<mkdtemp>/out.tar.gz`, then copies it to an output
//! created with `create_new`: an output is never replaced, nor a link at its path followed, and a
//! failed run removes only an output it created. Two archives of the same tree differ at least
//! in their member times (two runs of the original too), so only their members and content are
//! comparable.
//!
//! Held (`None`, nothing written), see [`prepare`] and [`Prepared::plan`]: an output that exists
//! (the original replaces it), an output directly under `/` (`dirnameSafe` gives `""`, and
//! `mkdirSync("")` throws), an output folder that cannot be created (a file on the way), a temp
//! folder that is not absolute, a `tar` command line holding a character the shell reads inside
//! double quotes (`"`, `$`, a backquote, `\`), an `active-profile.json` that is not a regular file,
//! or, for a `.json` output, not JSON `JSON.parse` reads the same way here (or holding a lone
//! surrogate escape or U+FFFD), a library with plugins
//! or environments, and any library error. [`WorkspaceExport::write`] removes what it made and
//! hands back when a step fails, where the original would throw and leave its temp folder.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Stdio};

use db_rs::paths::posix_join;
use js_json_rs::JsonValue;
use models_rs::Ctx;
use serde_json::{Map, Value, json};

/// `MIGRATE_MANIFEST_VERSION`.
const MANIFEST_VERSION: u32 = 2;

/// Where the original writes a JSON state file instead of an archive (`createArchive`).
fn is_json_state(output: &str) -> bool {
    output.ends_with(".json") && !output.ends_with(".ap.json")
}

/// `os.tmpdir()` on POSIX: `TMPDIR`, `TMP`, `TEMP`, else `/tmp`, without a trailing slash.
pub fn node_tmpdir(var: &dyn Fn(&str) -> Option<String>) -> String {
    let path = ["TMPDIR", "TMP", "TEMP"]
        .iter()
        .find_map(|k| var(k).filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "/tmp".into());
    match path.strip_suffix('/') {
        Some(stripped) if path.len() > 1 => stripped.to_owned(),
        _ => path,
    }
}

/// Whether `text` holds a `\u` escape in `D800`-`DFFF` (an escaped backslash before it is
/// counted too, which only holds more).
fn surrogate_escape(text: &str) -> bool {
    text.as_bytes().windows(4).any(|w| {
        w[0] == b'\\'
            && w[1] == b'u'
            && matches!(w[2], b'd' | b'D')
            && matches!(w[3], b'8'..=b'9' | b'a'..=b'f' | b'A'..=b'F')
    })
}

/// Whether a string (key or value) in `value` holds U+FFFD.
fn holds_fffd(value: &Value) -> bool {
    match value {
        Value::String(s) => s.contains('\u{FFFD}'),
        Value::Array(items) => items.iter().any(holds_fffd),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| k.contains('\u{FFFD}') || holds_fffd(v)),
        _ => false,
    }
}

/// The checks made before the library is read; see [`prepare`].
pub struct Prepared {
    output: String,
    tmp: String,
    profile_path: String,
    /// `existsSync(active-profile.json)`, and for a `.json` output its parsed content.
    profile: Option<Option<Value>>,
}

/// The workspace export of `output` (resolved), up to the library reads: `None` when held.
/// `tmp` is [`node_tmpdir`], `harnesstap_dir` is `getHarnesstapDir()`.
pub fn prepare(output: &str, tmp: &str, harnesstap_dir: &str) -> Option<Prepared> {
    let shell = |s: &str| s.contains(['"', '$', '`', '\\']);
    if !tmp.starts_with('/') || (!is_json_state(output) && (shell(output) || shell(tmp))) {
        return None;
    }
    let parent = &output[..output.rfind('/')?];
    if parent.is_empty()
        || fs::symlink_metadata(output).map_or_else(|e| e.kind() != ErrorKind::NotFound, |_| true)
    {
        return None;
    }
    // `mkdirSync(parent, { recursive: true })` fails on a file on the way.
    let mut ancestor = Path::new(parent);
    loop {
        match fs::metadata(ancestor) {
            Ok(m) if m.is_dir() => break,
            Err(e) if e.kind() == ErrorKind::NotFound => ancestor = ancestor.parent()?,
            _ => return None,
        }
    }
    let profile_path = posix_join(&[harnesstap_dir, "active-profile.json"]);
    let profile = match fs::symlink_metadata(&profile_path) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Ok(m) if m.is_file() => Some(if is_json_state(output) {
            // `JSON.parse(readFileSync(..., "utf-8"))`; a parse error's text differs between
            // engines, and a non-finite number has no JSON form here.
            // A `\uD800`-`\uDFFF` escape (a lone surrogate the original keeps) would read as
            // U+FFFD here.
            let text = String::from_utf8(fs::read(&profile_path).ok()?).ok()?;
            if surrogate_escape(&text) {
                return None;
            }
            let value = js_json_rs::parse_bounded(&text)?
                .ok()
                .as_ref()
                .and_then(JsonValue::to_value)?;
            if holds_fffd(&value) {
                return None;
            }
            Some(value)
        } else {
            None
        }),
        _ => return None,
    };
    Some(Prepared {
        output: output.to_owned(),
        tmp: tmp.to_owned(),
        profile_path,
        profile,
    })
}

/// A planned workspace export: [`WorkspaceExport::manifest`] is what the original returns.
pub struct WorkspaceExport {
    prepared: Prepared,
    pub manifest: Value,
    harness: Option<Value>,
    config: Value,
}

impl Prepared {
    /// Reads the library and the settings: `None` when the library has plugins or environments,
    /// or a read fails. `exported_at` comes from `model.clock`.
    pub fn plan(
        self,
        model: &Ctx,
        harnesstap_dir: &str,
        include_plugins: bool,
    ) -> Option<WorkspaceExport> {
        if !plugin_model_rs::list_plugins(model).ok()?.is_empty()
            || !models_rs::environment::list_environments(model)
                .ok()?
                .is_empty()
        {
            return None;
        }
        let harness = models_rs::harness::get_harness_preference(model)
            .ok()?
            .map(|h| json!({ "registered_harnesses": h.registered_harnesses, "updated_at": h.updated_at }));
        let config = settings_rs::load_settings(harnesstap_dir).to_value();
        let manifest = json!({
            "version": MANIFEST_VERSION,
            "exported_at": model.clock.now_iso(),
            "plugin_count": 0,
            "environment_count": 0,
            "plugins": [],
            "include_plugins": include_plugins,
            "includes_active_profile": self.profile.is_some(),
        });
        Some(WorkspaceExport {
            prepared: self,
            manifest,
            harness,
            config,
        })
    }
}

/// `writeFileSync(path, JSON.stringify(data, null, 2))`.
fn write_json(path: &str, data: &Value) -> std::io::Result<()> {
    fs::write(path, emit_rs::json::stringify(data, "  "))
}

/// `mkdtempSync(prefix)`: six random characters, mode 0700.
pub(crate) fn mkdtemp(prefix: &str) -> std::io::Result<String> {
    use std::hash::{BuildHasher, RandomState};
    use std::os::unix::fs::DirBuilderExt;
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    for attempt in 0u32..100 {
        let mut n = RandomState::new().hash_one(attempt);
        let suffix: String = (0..6)
            .map(|_| {
                let c = CHARS[(n % 62) as usize] as char;
                n /= 62;
                c
            })
            .collect();
        let path = format!("{prefix}{suffix}");
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            other => return other.map(|()| path),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

impl WorkspaceExport {
    /// The original's writes. The archive is built in the private temp folder and the output is
    /// created with `create_new`, so an output that appeared since [`prepare`] (or a link planted
    /// there) is never replaced or followed. On a failure, what this run made (the temp folder,
    /// the output folders, the output if it created it) is removed and `None` hands back.
    pub fn write(&self) -> Option<()> {
        let p = &self.prepared;
        let base = mkdtemp(&posix_join(&[&p.tmp, "harnesstap-migrate-"])).ok()?;
        let mut made: Vec<String> = Vec::new();
        let mut created = false;
        let result = self.fill_and_pack(&base, &mut made).and_then(|bytes| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&p.output)?;
            created = true;
            std::io::Write::write_all(&mut file, &bytes)
        });
        let _ = fs::remove_dir_all(&base);
        if result.is_err() {
            if created {
                let _ = fs::remove_file(&p.output);
            }
            for dir in made.iter().rev() {
                let _ = fs::remove_dir(dir);
            }
        }
        result.ok()
    }

    /// Fills the tree (`<base>/w`, mode 0700 like the original's `mkdtemp` folder), creates the
    /// output's folders, and returns the output's bytes.
    fn fill_and_pack(&self, base: &str, made: &mut Vec<String>) -> std::io::Result<Vec<u8>> {
        use std::os::unix::fs::DirBuilderExt;
        let p = &self.prepared;
        let work = posix_join(&[base, "w"]);
        fs::DirBuilder::new().mode(0o700).create(&work)?;
        let at = |name: &str| posix_join(&[&work, name]);
        fs::create_dir(at("plugins"))?;
        fs::create_dir(at("environments"))?;
        if let Some(harness) = &self.harness {
            write_json(&at("harness.json"), harness)?;
        }
        write_json(&at("config.json"), &self.config)?;
        if p.profile.is_some() {
            // `cpSync` of a file: content and mode.
            fs::copy(&p.profile_path, at("active-profile.json"))?;
        }
        write_json(&at("manifest.json"), &self.manifest)?;
        // `mkdirSync(dirnameSafe(output), { recursive: true })`, noting each folder made.
        let parent = &p.output[..p.output.rfind('/').unwrap_or(0)];
        let mut missing = Vec::new();
        let mut dir = Path::new(parent);
        while !dir.exists() {
            missing.push(dir.to_string_lossy().into_owned());
            dir = dir.parent().unwrap_or(Path::new("/"));
        }
        for dir in missing.into_iter().rev() {
            fs::create_dir(&dir)?;
            made.push(dir);
        }
        if is_json_state(&p.output) {
            return Ok(self.state(p.profile.as_ref().and_then(Option::as_ref)));
        }
        // `execSync(`tar -czf "${output}" -C "${work}" .`)`, written to a file in the private
        // folder (a file, not standard output: libarchive pads a stream it writes to a pipe),
        // then copied to the output.
        let archive = posix_join(&[base, "out.tar.gz"]);
        let status = Command::new("tar")
            .args(["-czf", &archive, "-C", &work, "."])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if status.success() {
            fs::read(&archive)
        } else {
            Err(ErrorKind::Other.into())
        }
    }

    /// The `.json` branch of `createArchive`: what the folder holds, read back as one document.
    fn state(&self, profile: Option<&Value>) -> Vec<u8> {
        let mut state = Map::new();
        state.insert("manifest".into(), self.manifest.clone());
        state.insert(
            "harness".into(),
            self.harness.clone().unwrap_or(Value::Null),
        );
        state.insert("config".into(), self.config.clone());
        state.insert(
            "active_profile".into(),
            profile.cloned().unwrap_or(Value::Null),
        );
        state.insert("plugins".into(), json!([]));
        state.insert("environments".into(), json!([]));
        emit_rs::json::stringify(&Value::Object(state), "  ").into_bytes()
    }
}

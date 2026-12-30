//! `ensurePluginDataDir(pluginName)` of `src/services/plugin-data-dir.ts`: make
//! `~/.harnesstap/plugin-data/<plugin>` when it is missing and record in the database that
//! HarnessTap owns it. Nothing is ever removed or replaced: a path that is not a folder, or a
//! folder HarnessTap does not own, is left in place with a warning.
//!
//! The database opens on first use, as `getDb()` does (making the HarnessTap folder, never the
//! schema). Held (`Held:` error): where the original's message would be the SQLite driver's or
//! Node's own (a database that does not open or answer, a folder `mkdir` cannot make).
//!
//! Apply already holds a write transaction on its own connection. Recording the folder on that
//! same connection (`CtxPluginDataDirs`) keeps a second open from waiting on the lock.

use crate::runtime_modules::HELD_PREFIX;
use crate::spec_emit::PluginDataDirs;
use rusqlite::Connection;
use std::cell::RefCell;

fn held(message: String) -> String {
    format!("{HELD_PREFIX}plugin data folder {message}")
}

/// `SAFE_NAME`: `/^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/`.
fn is_safe_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// `pluginDataDirPath(pluginName)`: the error is the original's message.
pub fn plugin_data_dir_path(
    env: &dyn db_rs::paths::Env,
    plugin_name: &str,
) -> Result<String, String> {
    let safe = models_rs::js_trim(plugin_name);
    if !is_safe_name(safe) {
        return Err(format!(
            "plugin name \"{plugin_name}\" cannot be used as a plugin data directory"
        ));
    }
    Ok(crate::js::join(&[
        &db_rs::paths::harnesstap_dir(env),
        "plugin-data",
        safe,
    ]))
}

/// Make the folder and record it on `conn`.
fn ensure_on(
    env: &dyn db_rs::paths::Env,
    clock: &dyn models_rs::Clock,
    conn: &Connection,
    plugin_name: &str,
) -> Result<(String, Option<String>), String> {
    let path = plugin_data_dir_path(env, plugin_name)?;
    let name = models_rs::js_trim(plugin_name);
    let row: Option<String> = match conn.query_row(
        "SELECT path FROM plugin_data_dirs WHERE plugin_name = ?",
        [name],
        |r| r.get(0),
    ) {
        Ok(path) => Some(path),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(held(format!("would look up {name} in the database ({e})"))),
    };
    if let Ok(meta) = std::fs::metadata(&path) {
        if !meta.is_dir() {
            return Ok((
                path.clone(),
                Some(format!(
                    "plugin data path {path} exists and is not a directory. It was left in place."
                )),
            ));
        }
        if row.is_none() {
            return Ok((
                path.clone(),
                Some(format!(
                    "plugin data directory {path} already exists and is not owned by HarnessTap. It was left in place."
                )),
            ));
        }
        return Ok((path, None));
    }
    if let Err(e) = std::fs::create_dir_all(&path) {
        return Err(held(format!("would make {path} ({e})")));
    }
    if row.is_none()
        && let Err(e) = conn.execute(
            "INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES (?, ?, ?)",
            [name, path.as_str(), clock.now_iso().as_str()],
        )
    {
        return Err(held(format!("would record {name} in the database ({e})")));
    }
    Ok((path, None))
}

/// The folders as the running app makes them: its environment, clock and database.
pub struct DbPluginDataDirs<'a> {
    env: &'a dyn db_rs::paths::Env,
    clock: &'a dyn models_rs::Clock,
    db: RefCell<Option<db_rs::connection::Db>>,
}

impl<'a> DbPluginDataDirs<'a> {
    pub fn new(env: &'a dyn db_rs::paths::Env, clock: &'a dyn models_rs::Clock) -> Self {
        DbPluginDataDirs {
            env,
            clock,
            db: RefCell::new(None),
        }
    }
}

impl PluginDataDirs for DbPluginDataDirs<'_> {
    /// `ensurePluginDataDir`: the path and a warning, or the message it throws.
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        let mut slot = self.db.borrow_mut();
        if slot.is_none() {
            let db_path = db_rs::paths::db_path(self.env);
            match db_rs::connection::open(self.env) {
                Ok(db) => *slot = Some(db),
                // `getDb` in shell-completion mode: its own message.
                Err(e) if e == format!("HarnessTap database not found: {db_path}") => {
                    return Err(e);
                }
                Err(e) => return Err(held(format!("would open the database ({e})"))),
            }
        }
        let db = slot.as_ref().expect("opened above");
        ensure_on(self.env, self.clock, &db.conn, plugin_name)
    }
}

/// The folders recorded on the apply connection, so a write lock that connection already
/// holds does not block a second open of the same database.
pub struct CtxPluginDataDirs<'a, 'b> {
    ctx: &'b models_rs::Ctx<'a>,
}

impl<'a, 'b> CtxPluginDataDirs<'a, 'b> {
    pub fn new(ctx: &'b models_rs::Ctx<'a>) -> Self {
        CtxPluginDataDirs { ctx }
    }
}

impl PluginDataDirs for CtxPluginDataDirs<'_, '_> {
    fn ensure(&self, plugin_name: &str) -> Result<(String, Option<String>), String> {
        ensure_on(self.ctx.env, self.ctx.clock, &self.ctx.db.conn, plugin_name)
    }
}

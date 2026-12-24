//! A throwaway HOME for the route tests that check a hold leaves everything as it was.

use std::path::{Path, PathBuf};

use crate::{Ctx, Request};

pub(crate) struct Home(PathBuf);

/// Every file and folder under `dir` with the files' bytes, the library's own files aside
/// (opening it in WAL mode creates them; its rows are compared instead).
fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.to_string_lossy().contains("harnesstap.db") {
            continue;
        }
        out.push((path.clone(), std::fs::read(&path).ok()));
        if path.is_dir() {
            out.extend(tree(&path));
        }
    }
    out.sort();
    out
}

impl Home {
    pub fn new(name: &str) -> Home {
        let home = std::env::temp_dir().join(format!("agent-rs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".harnesstap")).unwrap();
        Home(home)
    }

    /// `~/.harnesstap`.
    pub fn dot(&self) -> PathBuf {
        self.0.join(".harnesstap")
    }

    pub fn library(&self) -> PathBuf {
        self.dot().join("harnesstap.db")
    }

    fn env(&self) -> impl Fn(&str) -> Option<String> {
        let home = self.0.to_string_lossy().into_owned();
        move |name: &str| (name == "HOME").then(|| home.clone())
    }

    /// Creates the library's tables if needed, then runs `sql` on it.
    pub fn sql(&self, sql: &str) {
        let db = crate::boot::open_library(&self.env()).unwrap();
        db.exec(sql).unwrap();
    }

    /// The status `handle` answers with a valid token, `None` for a hold.
    pub fn call(&self, method: &str, target: &str, body: &str) -> Option<u16> {
        let env = self.env();
        let ctx = Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state: &Default::default(),
            env: &env,
        };
        let request = Request {
            method: method.into(),
            target: target.into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.into(),
        };
        crate::handle(&request, &ctx).map(|r| r.status)
    }

    /// The home folder.
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Runs `f` with a context whose memory is `state`.
    pub fn with<T>(&self, state: &crate::state::AgentState, f: impl FnOnce(&Ctx) -> T) -> T {
        let env = self.env();
        f(&Ctx {
            token: "t",
            port: 0,
            version: "0",
            first_run: false,
            state,
            env: &env,
        })
    }

    /// The status and JSON body answered with a valid token.
    pub fn send(
        &self,
        state: &crate::state::AgentState,
        method: &str,
        target: &str,
        body: &serde_json::Value,
    ) -> (u16, serde_json::Value) {
        let request = Request {
            method: method.into(),
            target: target.into(),
            headers: vec![("Authorization".into(), "Bearer t".into())],
            body: body.to_string().into_bytes(),
        };
        let response = self
            .with(state, |ctx| crate::handle(&request, ctx))
            .expect("the route answers");
        let body = serde_json::from_slice(&response.body).unwrap_or_default();
        (response.status, body)
    }

    /// [`Home::call`], checked to leave every file and every library row as it was.
    pub fn held(&self, method: &str, target: &str, body: &str) -> Option<u16> {
        let before = (tree(&self.0), self.rows());
        let status = self.call(method, target, body);
        assert_eq!(
            (tree(&self.0), self.rows()),
            before,
            "{method} {target} {body}"
        );
        status
    }

    /// Every row of the library. `None` without a library.
    pub fn rows(&self) -> Option<Vec<String>> {
        let library = self.library();
        if !library.exists() {
            return None;
        }
        let db = rusqlite::Connection::open(library).unwrap();
        let mut out = Vec::new();
        let tables: Vec<String> = db
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for table in tables {
            let mut statement = db.prepare(&format!("SELECT * FROM {table}")).unwrap();
            let columns = statement.column_count();
            let mut rows = statement.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                for i in 0..columns {
                    out.push(format!("{table}: {:?}", row.get_ref(i).unwrap()));
                }
            }
        }
        Some(out)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

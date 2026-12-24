//! A throwaway HOME for the route tests that check a hold leaves everything as it was.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use crate::{Ctx, Request};

pub(crate) struct Home(PathBuf, RefCell<Option<String>>);

/// A cloud on 127.0.0.1 that gives `answers` in order, each `(status, body)`. The head and body of
/// every request it got come out of the receiver.
pub(crate) fn cloud(answers: Vec<(u16, String)>) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        for (status, body) in answers {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = Vec::new();
            let mut byte = [0; 1];
            while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                request.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&request).to_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .map_or(0, |n| n.trim().parse().unwrap());
            let mut sent = vec![0; length];
            stream.read_exact(&mut sent).unwrap();
            request.extend(sent);
            let _ = sender.send(String::from_utf8_lossy(&request).into_owned());
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (root, receiver)
}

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
        Home(home, RefCell::new(None))
    }

    /// Requests to the cloud go to `root` from now on.
    pub fn at_cloud(&self, root: &str) {
        *self.1.borrow_mut() = Some(root.to_owned());
    }

    /// [`Home::at_cloud`], signed in there as the account `me`.
    pub fn signed_in(&self, root: &str) {
        self.at_cloud(root);
        let store = serde_json::json!({
            "default_account": "me",
            "accounts": { "me": { "cloudBaseUrl": root, "accessToken": "a1", "refreshToken": "r1" } },
        });
        std::fs::write(self.dot().join("cloud-accounts.json"), store.to_string()).unwrap();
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
        let cloud = self.1.borrow().clone();
        move |name: &str| match name {
            "HOME" => Some(home.clone()),
            "HARNESSTAP_CLOUD_URL" => cloud.clone(),
            _ => None,
        }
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

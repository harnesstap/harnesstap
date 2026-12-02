//! Several processes opening one database at once: each waits for the write
//! lock, then skips the migrations another one already ran.

use db_rs::schema::{InitializeSchemaOptions, SCHEMA_VERSION, initialize_schema};
use rusqlite::Connection;
use std::sync::{Arc, Barrier};

fn open(path: &std::path::Path) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .unwrap();
    conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON")
        .unwrap();
    conn
}

#[test]
fn eight_connections_upgrade_one_v44_database() {
    let dir = std::env::temp_dir().join(format!("db-rs-concurrent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("harnesstap.db");
    let _ = std::fs::remove_file(&path);
    {
        let conn = open(&path);
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        conn.execute_batch(
            "ALTER TABLE resource_materializations DROP COLUMN managed_entries;
             UPDATE schema_version SET version = 44;",
        )
        .unwrap();
    }
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            let path = path.clone();
            std::thread::spawn(move || {
                let conn = open(&path);
                barrier.wait();
                initialize_schema(&conn, InitializeSchemaOptions::default())
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap().unwrap();
    }
    let conn = open(&path);
    let version: i64 = conn
        .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('resource_materializations') WHERE name = 'managed_entries'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(columns, 1);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

//! The sidecar lists folders in the file system's order, as the Bun original does
//! (`emit_rs::listing`): the boot scan stores `~/.claude/skills` in the order `read_dir`
//! returns, not sorted.

use std::path::Path;

const NAMES: [&str; 6] = ["mango", "zebra", "apple", "quince", "cherry", "xigua"];

fn raw_listing(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn the_boot_scan_keeps_the_disk_order() {
    let root = std::env::temp_dir().join(format!("agent-rs-listing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let home = root.join("home");
    let skills = home.join(".claude/skills");
    for name in NAMES {
        let dir = skills.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: d\n---\n\nBody.\n"),
        )
        .unwrap();
    }
    let disk = raw_listing(&skills);
    let mut sorted = disk.clone();
    sorted.sort();
    assert_ne!(
        disk, sorted,
        "the file system listed the skills sorted; nothing to tell apart"
    );

    let home_str = home.to_string_lossy().into_owned();
    let env = |name: &str| (name == "HOME").then(|| home_str.clone());
    agent_rs::boot::boot(&env).unwrap();
    let db = rusqlite::Connection::open(home.join(".harnesstap/harnesstap.db")).unwrap();
    let mut statement = db
        .prepare("SELECT name FROM resources WHERE type = 'skill' ORDER BY rowid")
        .unwrap();
    let stored: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(stored, disk);
    assert_eq!(
        emit_rs::listing::order(),
        emit_rs::listing::ListingOrder::Sorted
    );
    let _ = std::fs::remove_dir_all(&root);
}

//! What the fixture tests that rebuild recorded trees share.
#![allow(dead_code)] // each test file uses its own part

use std::collections::HashMap;

/// Whether this system's disk can hold a recorded tree. The trees were recorded on Linux; the
/// usual macOS volume takes two names that differ only in case for one, and refuses U+FFEF
/// (a character Unicode has not assigned). Elsewhere every tree fits.
pub fn fits<'a>(paths: impl IntoIterator<Item = &'a str>) -> bool {
    if !cfg!(target_os = "macos") {
        return true;
    }
    let mut seen: HashMap<String, &str> = HashMap::new();
    paths.into_iter().all(|path| {
        !path.contains('\u{FFEF}')
            && path
                .match_indices('/')
                .map(|(at, _)| at)
                .chain([path.len()])
                .all(|end| {
                    let part = &path[..end];
                    *seen.entry(part.to_lowercase()).or_insert(part) == part
                })
    })
}

/// Checks that few of the cases were left out, and none away from macOS.
pub fn check_skipped(skipped: usize, cases: usize) {
    println!("{skipped} of {cases} cases do not fit on this disk");
    assert!(skipped == 0 || (cfg!(target_os = "macos") && skipped * 2 < cases));
}

/// Whether the disk under `/tmp` tells `cache` from `CACHE`. The install root lookup tries both
/// spellings, so its recorded answers only hold on such a disk.
pub fn case_sensitive(probe: &str) -> bool {
    let dir = format!("/tmp/{probe}-case-probe");
    std::fs::create_dir_all(&dir).unwrap();
    let sensitive =
        std::fs::symlink_metadata(dir.to_uppercase().replace("/TMP/", "/tmp/")).is_err();
    std::fs::remove_dir(&dir).unwrap();
    if !sensitive {
        println!("not replayed: this disk ignores case");
    }
    sensitive || !cfg!(target_os = "macos")
}

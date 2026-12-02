//! Replays tests/fixtures/zip.json, recorded from `src/utils/zip-archive.ts` under Node
//! (tests/make-zip-fixtures.mjs).
//!
//! Reads match exactly: every member's path and bytes (or its SHA-256 past 64 bytes), or
//! the error's name, message and code. Writes match member by member: every header
//! field and the member's content. Only the deflate bytes may differ, since the port
//! deflates with zlib-rs rather than Node's zlib, so the compressed sizes and the offsets
//! that follow from them are left out, and each member's deflate stream must inflate to
//! the recorded content.

use std::fs;
use std::io::Read;

use apm_rs::zip_archive::{ZipArchiveFile, ZipError, read_zip_archive, write_zip_archive};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn b64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("bad base64 {c}"),
    };
    let bytes: Vec<u8> = s.bytes().filter(|&c| c != b'=').collect();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &c)| acc | u32::from(val(c)) << (18 - 6 * i));
        out.extend(&n.to_be_bytes()[1..chunk.len()]);
    }
    out
}

fn to_b64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &b)| acc | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn enc_err(e: &ZipError) -> Value {
    assert_eq!(e.to_string(), e.message());
    json!({ "name": e.name(), "message": e.message(), "code": e.code() })
}

fn enc_files(files: &[ZipArchiveFile]) -> Value {
    Value::Array(
        files
            .iter()
            .map(|f| {
                if f.data.len() > 64 {
                    let hex: String = Sha256::digest(&f.data)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    json!({ "path": f.path, "sha256": hex })
                } else {
                    json!({ "path": f.path, "data": to_b64(&f.data) })
                }
            })
            .collect(),
    )
}

fn u16_at(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

fn inflate(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(payload)
        .read_to_end(&mut out)
        .expect("inflates");
    out
}

/// An archive the writer made, with the deflate bytes inflated and the fields that
/// depend on their length blanked: every local header, its content, every central
/// header and the end record.
fn canonical(archive: &[u8]) -> Vec<Vec<u8>> {
    let eocd = archive.len() - 22;
    let count = u16_at(archive, eocd + 10);
    let mut cursor = u32_at(archive, eocd + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        let name_len = u16_at(archive, cursor + 28);
        let mut central = archive[cursor..cursor + 46 + name_len].to_vec();
        let compressed = u32_at(&central, 20);
        let local_at = u32_at(&central, 42);
        central[20..24].fill(0);
        central[42..46].fill(0);
        let local_len = 30 + u16_at(archive, local_at + 26) + u16_at(archive, local_at + 28);
        let mut local = archive[local_at..local_at + local_len].to_vec();
        assert_eq!(u32_at(&local, 18), compressed);
        local[18..22].fill(0);
        let content = inflate(&archive[local_at + local_len..local_at + local_len + compressed]);
        out.extend([local, content, central]);
        cursor += 46 + name_len;
    }
    assert_eq!(cursor + 22, archive.len());
    let mut end = archive[eocd..].to_vec();
    end[16..20].fill(0);
    out.push(end);
    out
}

#[test]
fn replays_recorded_zip_archives() {
    let raw = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/zip.json"
    ))
    .expect("fixture");
    let doc: Value = serde_json::from_str(&raw).expect("json");

    let mut written: Vec<Option<Vec<u8>>> = Vec::new();
    let (mut writes, mut identical) = (0, 0);
    for (i, case) in doc["writes"].as_array().expect("writes").iter().enumerate() {
        let files: Vec<ZipArchiveFile> = case["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|f| ZipArchiveFile {
                path: f["path"].as_str().expect("path").to_owned(),
                data: b64(f["data"].as_str().expect("data")),
            })
            .collect();
        let got = write_zip_archive(&files);
        match (&case["out"]["ok"], got) {
            (Value::String(want), Ok(got)) => {
                let want = b64(want);
                assert_eq!(canonical(&got), canonical(&want), "write case {i}");
                identical += usize::from(got == want);
                written.push(Some(want));
            }
            (Value::Null, Err(e)) => {
                assert_eq!(enc_err(&e), case["out"]["err"], "write case {i}");
                written.push(None);
            }
            (want, got) => panic!("write case {i}: want {want:?}, got {got:?}"),
        }
        writes += 1;
    }

    for case in doc["many"].as_array().expect("many") {
        let count = case["count"].as_u64().expect("count");
        let files: Vec<ZipArchiveFile> = (0..count)
            .map(|i| ZipArchiveFile {
                path: format!("f{i}"),
                data: Vec::new(),
            })
            .collect();
        let got = match write_zip_archive(&files) {
            Ok(archive) => {
                let hex: String = Sha256::digest(&archive)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                json!({ "sha256": hex })
            }
            Err(e) => json!({ "err": enc_err(&e) }),
        };
        assert_eq!(got, case["out"], "{count} members");
    }

    let mut reads = 0;
    for (i, case) in doc["reads"].as_array().expect("reads").iter().enumerate() {
        let archive = match case.get("write") {
            Some(w) => written[w.as_u64().expect("index") as usize]
                .clone()
                .expect("archive"),
            None => b64(case["archive"].as_str().expect("archive")),
        };
        let got = match read_zip_archive(&archive) {
            Ok(files) => json!({ "ok": enc_files(&files) }),
            Err(e) => json!({ "err": enc_err(&e) }),
        };
        assert_eq!(got, case["out"], "read case {i}");
        reads += 1;
    }
    assert_eq!((writes, reads), (749, 3260));
    eprintln!("{identical} of the written archives are byte-identical to the original's");
}

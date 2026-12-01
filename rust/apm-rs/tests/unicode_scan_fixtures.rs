//! Replays tests/fixtures/unicode-scan.json, recorded from `src/services/unicode-scan.ts`
//! under Node (tests/make-unicode-scan-fixtures.mjs): findings, summaries, formatted
//! lines, the critical gate, stripping and buffer decoding, and the scanner's emoji test
//! for every code point.

use apm_rs::unicode_scan::{
    CriticalUnicodeError, UnicodeScanFinding, assert_unicode_allowed, format_unicode_finding,
    is_emoji_char, scan_unicode_buffer, scan_unicode_text, strip_hidden_unicode,
    summarize_unicode_findings,
};
use serde_json::{Value, json};

fn enc(f: &UnicodeScanFinding) -> Value {
    json!({
        "file": f.file,
        "line": f.line,
        "column": f.column,
        "codepoint": f.codepoint,
        "severity": f.severity.as_str(),
        "category": f.category,
        "description": f.description,
    })
}

fn gate(result: Result<(), CriticalUnicodeError>) -> Value {
    match result {
        Ok(()) => Value::Null,
        Err(e) => {
            assert_eq!(e.to_string(), e.message());
            json!({ "name": CriticalUnicodeError::NAME, "message": e.message() })
        }
    }
}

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
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &c)| acc | u32::from(val(c)) << (18 - 6 * i));
        out.extend(&n.to_be_bytes()[1..chunk.len()]);
    }
    out
}

#[test]
fn replays_recorded_unicode_scans() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/unicode-scan.json"
    ))
    .expect("fixture");
    let doc: Value = serde_json::from_str(&raw).expect("json");

    let mut ranges = doc["emojiRanges"]
        .as_array()
        .expect("ranges")
        .iter()
        .map(|r| {
            (
                r[0].as_u64().expect("start") as u32,
                r[1].as_u64().expect("end") as u32,
            )
        });
    let mut current = ranges.next();
    for cp in (0..=0x10ffffu32).filter_map(char::from_u32) {
        let n = u32::from(cp);
        while current.is_some_and(|(_, end)| end < n) {
            current = ranges.next();
        }
        let want = current.is_some_and(|(start, _)| start <= n);
        assert_eq!(is_emoji_char(cp), want, "emoji test for U+{n:04X}");
    }

    let texts = doc["texts"].as_array().expect("texts");
    for (i, case) in texts.iter().enumerate() {
        let text = case["text"].as_str().expect("text");
        let filename = case["filename"].as_str().expect("filename");
        let findings = scan_unicode_text(text, filename);
        let [critical, warning, info] = summarize_unicode_findings(&findings);
        let (stripped, removed) = strip_hidden_unicode(text);
        let got = json!({
            "findings": findings.iter().map(enc).collect::<Vec<_>>(),
            "summary": { "critical": critical, "warning": warning, "info": info },
            "formatted": findings.iter().map(format_unicode_finding).collect::<Vec<_>>(),
            "assert": gate(assert_unicode_allowed(&findings, false)),
            "forced": gate(assert_unicode_allowed(&findings, true)),
            "strip": { "text": stripped, "removed": removed },
        });
        let mut want = case.clone();
        let want = want.as_object_mut().expect("case");
        want.remove("text");
        want.remove("filename");
        assert_eq!(got, Value::Object(want.clone()), "text case {i}");
    }

    let buffers = doc["buffers"].as_array().expect("buffers");
    for (i, case) in buffers.iter().enumerate() {
        let bytes = b64(case["buffer"].as_str().expect("buffer"));
        let got: Vec<Value> = scan_unicode_buffer(&bytes, "f.md")
            .iter()
            .map(enc)
            .collect();
        assert_eq!(Value::Array(got), case["findings"], "buffer case {i}");
    }
    assert_eq!((texts.len(), buffers.len()), (3535, 840));
}

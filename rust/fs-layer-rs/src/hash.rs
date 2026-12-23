//! `hashGeneratedContent` (`materialization-ownership.ts`), with
//! `normalizeLineEndingsAndTrailingNewlines` (`file-contents-drift.ts`), and
//! `hashFileContentStreaming` (`streaming-content-hash.ts`).

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;

/// `normalizeLineEndingsAndTrailingNewlines`: CRLF becomes LF, trailing LFs go.
pub fn normalize_line_endings_and_trailing_newlines(value: &str) -> String {
    let unixed = if value.contains("\r\n") {
        value.replace("\r\n", "\n")
    } else {
        value.to_owned()
    };
    unixed.trim_end_matches('\n').to_owned()
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// `createHash("sha256").update(bytes).digest("hex")`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// `hashGeneratedContent`: `sha256:` and the hex digest of the normalized text.
pub fn hash_generated_content(content: &str) -> String {
    let digest = Sha256::digest(normalize_line_endings_and_trailing_newlines(content).as_bytes());
    format!("sha256:{}", hex(&digest))
}

const DEFAULT_CHUNK_BYTES: usize = 64 * 1024;

/// A streaming UTF-8 decoder that replaces invalid sequences as
/// `TextDecoder("utf-8", { ignoreBOM: true })` does (a BOM is kept).
struct Utf8Stream {
    carry: Vec<u8>,
}

impl Utf8Stream {
    fn decode(&mut self, chunk: &[u8], last: bool) -> String {
        let mut bytes = std::mem::take(&mut self.carry);
        bytes.extend_from_slice(chunk);
        let mut out = String::new();
        let mut rest: &[u8] = &bytes;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + n..];
                        }
                        None => {
                            if last {
                                out.push('\u{FFFD}');
                            } else {
                                self.carry = rest[valid..].to_vec();
                            }
                            break;
                        }
                    }
                }
            }
        }
        out
    }
}

/// `hashFileContentStreaming`: the hash `hashGeneratedContent` gives the
/// file read as UTF-8, read in chunks. `None` when the file cannot be read.
pub fn hash_file_content_streaming(full_path: &str) -> Option<String> {
    hash_file_content_streaming_chunks(full_path, DEFAULT_CHUNK_BYTES)
}

/// [`hash_file_content_streaming`] with a chosen chunk size.
pub fn hash_file_content_streaming_chunks(full_path: &str, chunk_bytes: usize) -> Option<String> {
    let mut file = File::open(full_path).ok()?;
    let mut hash = Sha256::new();
    let mut decoder = Utf8Stream { carry: Vec::new() };
    let mut buffer = vec![0u8; chunk_bytes.max(1)];
    let mut held_cr = false;
    let mut pending_lf = 0usize;
    let mut feed = |decoded: String, hash: &mut Sha256| {
        let mut text = if held_cr {
            format!("\r{decoded}")
        } else {
            decoded
        };
        held_cr = false;
        if text.ends_with('\r') {
            held_cr = true;
            text.pop();
        }
        if text.contains("\r\n") {
            text = text.replace("\r\n", "\n");
        }
        let kept = text.trim_end_matches('\n').len();
        if kept == 0 {
            pending_lf += text.len();
            return;
        }
        if pending_lf > 0 {
            hash.update("\n".repeat(pending_lf).as_bytes());
        }
        hash.update(&text.as_bytes()[..kept]);
        pending_lf = text.len() - kept;
    };
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        feed(decoder.decode(&buffer[..read], false), &mut hash);
    }
    feed(decoder.decode(&[], true), &mut hash);
    if held_cr {
        if pending_lf > 0 {
            hash.update("\n".repeat(pending_lf).as_bytes());
        }
        hash.update(b"\r");
    }
    Some(format!("sha256:{}", hex(&hash.finalize())))
}

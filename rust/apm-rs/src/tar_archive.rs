//! A `.tar.gz` read and written in memory: regular files and folders only.
//!
//! The reader refuses a link, a special file, a path that is absolute or has a `..`, a path
//! listed twice and an archive that unpacks to more than [`UNPACKED_LIMIT`].

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;

const BLOCK: usize = 512;
const NAME: usize = 100;
/// The most an archive may unpack to.
pub const UNPACKED_LIMIT: u64 = 256 * 1024 * 1024;

fn header(name: &[u8], size: usize, kind: u8, mode: u32, seconds: u64) -> [u8; BLOCK] {
    let mut block = [0u8; BLOCK];
    block[..name.len()].copy_from_slice(name);
    let mut put =
        |at: usize, text: String| block[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(100, format!("{mode:07o}"));
    put(108, format!("{:07o}", 0));
    put(116, format!("{:07o}", 0));
    put(124, format!("{size:011o}"));
    put(136, format!("{seconds:011o}"));
    put(257, "ustar\0".into());
    put(263, "00".into());
    block[156] = kind;
    let sum = checksum(&block);
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    block
}

/// The sum of a header, its checksum field read as spaces.
fn checksum(block: &[u8]) -> u32 {
    let field = block[148..156].iter().map(|b| u32::from(*b)).sum::<u32>();
    block.iter().map(|b| u32::from(*b)).sum::<u32>() - field + 8 * u32::from(b' ')
}

/// The archive of `entries`, in order; a path that ends in `/` is a folder.
pub fn write_tar_gz(entries: &[(String, Vec<u8>)], seconds: u64) -> std::io::Result<Vec<u8>> {
    let mut out = GzEncoder::new(Vec::new(), Compression::default());
    let mut member = |name: &[u8], data: &[u8], kind: u8, mode: u32| {
        out.write_all(&header(name, data.len(), kind, mode, seconds))?;
        out.write_all(data)?;
        out.write_all(&vec![0; data.len().next_multiple_of(BLOCK) - data.len()])
    };
    for (path, data) in entries {
        let name = path.as_bytes();
        if name.len() > NAME {
            let long = [name, b"\0"].concat();
            member(b"././@LongLink", &long, b'L', 0o644)?;
        }
        let folder = path.ends_with('/');
        let (kind, mode) = if folder { (b'5', 0o755) } else { (b'0', 0o644) };
        member(&name[..name.len().min(NAME)], data, kind, mode)?;
    }
    out.write_all(&[0; 2 * BLOCK])?;
    out.finish()
}

fn text(bytes: &[u8]) -> Result<String, String> {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8(bytes[..end].to_vec())
        .map_err(|_| "The archive has a file name that is not UTF-8.".into())
}

fn octal(field: &[u8]) -> Option<usize> {
    let digits = std::str::from_utf8(field).ok()?;
    let digits = digits.trim_matches(['\0', ' ']);
    if digits.is_empty() {
        return Some(0);
    }
    usize::from_str_radix(digits, 8).ok()
}

/// The `path` and `size` of a pax header: `<length> <key>=<value>\n` records.
fn pax(mut data: &[u8]) -> Option<(Option<String>, Option<usize>)> {
    let (mut path, mut size) = (None, None);
    while !data.is_empty() {
        let space = data.iter().position(|b| *b == b' ')?;
        let length: usize = std::str::from_utf8(&data[..space]).ok()?.parse().ok()?;
        let record = data.get(space + 1..length)?.strip_suffix(b"\n")?;
        let equals = record.iter().position(|b| *b == b'=')?;
        let value = || String::from_utf8(record[equals + 1..].to_vec()).ok();
        match &record[..equals] {
            b"path" => path = Some(value()?),
            b"size" => size = Some(value()?.parse().ok()?),
            _ => {}
        }
        data = &data[length..];
    }
    Some((path, size))
}

/// `path` without `.` parts, `None` when it leads out of the archive.
fn contained(path: &str) -> Option<String> {
    let mut parts = Vec::new();
    if path.starts_with('/') || path.contains('\0') {
        return None;
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The files of an archive as `(path, content)`. macOS `._` companions are left out.
pub fn read_tar_gz(archive: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    read_limited(archive, UNPACKED_LIMIT)
}

fn read_limited(archive: &[u8], limit: u64) -> Result<Vec<(String, Vec<u8>)>, String> {
    let broken = || "The archive is damaged or is not a .tar.gz file.".to_owned();
    let mut tar = Vec::new();
    MultiGzDecoder::new(archive)
        .take(limit + 1)
        .read_to_end(&mut tar)
        .map_err(|_| broken())?;
    if tar.len() as u64 > limit {
        return Err("The archive is too large to import.".into());
    }
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let (mut long_name, mut long_size) = (None, None);
    let mut rest = tar.as_slice();
    loop {
        let block = rest.get(..BLOCK).ok_or_else(broken)?;
        if block.iter().all(|b| *b == 0) {
            return Ok(files);
        }
        if octal(&block[148..156]) != Some(checksum(block) as usize) {
            return Err(broken());
        }
        let kind = block[156];
        let extended = matches!(kind, b'L' | b'K' | b'x' | b'g');
        let listed = octal(&block[124..136]).ok_or_else(broken)?;
        let size = if extended {
            listed
        } else {
            long_size.take().unwrap_or(listed)
        };
        rest = &rest[BLOCK..];
        let data = rest.get(..size).ok_or_else(broken)?;
        rest = rest
            .get(size.next_multiple_of(BLOCK)..)
            .ok_or_else(broken)?;
        match kind {
            b'L' => long_name = Some(text(data)?),
            b'x' => {
                let (path, size) = pax(data).ok_or_else(broken)?;
                long_name = path.or(long_name);
                long_size = size;
            }
            // A link's long target: the link itself is refused below.
            b'g' | b'K' => {}
            _ => {
                let name = match long_name.take() {
                    Some(name) => name,
                    None => {
                        let name = text(&block[..NAME])?;
                        let prefix = if block[257..263] == *b"ustar\0" {
                            text(&block[345..500])?
                        } else {
                            String::new()
                        };
                        if prefix.is_empty() {
                            name
                        } else {
                            format!("{prefix}/{name}")
                        }
                    }
                };
                let path = contained(&name)
                    .ok_or_else(|| format!("The archive has a path outside its folder: {name}"))?;
                let folder = kind == b'5' || name.ends_with('/');
                match kind {
                    _ if folder && matches!(kind, 0 | b'0' | b'5') => {}
                    0 | b'0' => {
                        let base = path.rsplit('/').next().unwrap_or("");
                        if base.is_empty() {
                            return Err(broken());
                        }
                        if base.starts_with("._") {
                            continue;
                        }
                        if !seen.insert(path.clone()) {
                            return Err(format!("The archive lists {path} twice."));
                        }
                        files.push((path, data.to_vec()));
                    }
                    _ => {
                        return Err(format!(
                            "The archive has a link or a special file, which is not supported: {name}"
                        ));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, data: &str) -> (String, Vec<u8>) {
        (path.to_owned(), data.as_bytes().to_vec())
    }

    fn gzip(tar: &[u8]) -> Vec<u8> {
        let mut out = GzEncoder::new(Vec::new(), Compression::default());
        out.write_all(tar).unwrap();
        out.finish().unwrap()
    }

    #[test]
    fn what_is_written_reads_back_and_tar_reads_it() {
        let long = format!("plugins/{}/é/{}.md", "a".repeat(90), "b".repeat(40));
        let entries = [
            entry("./", ""),
            entry("./plugins/", ""),
            entry("./a.txt", "one"),
            entry(&long, &"x".repeat(1024)),
            entry("empty", ""),
        ];
        let archive = write_tar_gz(&entries, 1_700_000_000).unwrap();
        let read = read_tar_gz(&archive).unwrap();
        assert_eq!(
            read,
            [
                entry("a.txt", "one"),
                entries[3].clone(),
                entry("empty", "")
            ]
        );

        let dir = std::env::temp_dir().join(format!("apm-rs-tar-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("a.tar.gz"), &archive).unwrap();
        let tar = |args: &[&str]| {
            let status = std::process::Command::new("tar")
                .current_dir(&dir)
                .env("COPYFILE_DISABLE", "1")
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        tar(&["-xzf", "a.tar.gz", "-C", "out"]);
        assert_eq!(
            std::fs::read_to_string(dir.join("out/a.txt")).unwrap(),
            "one"
        );
        assert_eq!(
            std::fs::read(dir.join("out").join(&long)).unwrap().len(),
            1024
        );
        // The system's own archive of the same tree, long names included.
        tar(&["-czf", "b.tar.gz", "-C", "out", "."]);
        let mut again = read_tar_gz(&std::fs::read(dir.join("b.tar.gz")).unwrap()).unwrap();
        again.sort();
        let mut expected = read;
        expected.sort();
        assert_eq!(again, expected);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn links_paths_outside_and_damaged_archives_are_refused() {
        for path in ["../a", "/a", "a/../../b"] {
            let archive = write_tar_gz(&[entry(path, "x")], 0).unwrap();
            assert!(
                read_tar_gz(&archive)
                    .unwrap_err()
                    .contains("outside its folder"),
                "{path}"
            );
        }
        for kind in [b'1', b'2', b'3', b'6'] {
            let tar = [header(b"a", 0, kind, 0o644, 0).to_vec(), vec![0; 1024]].concat();
            assert!(
                read_tar_gz(&gzip(&tar))
                    .unwrap_err()
                    .contains("a link or a special file")
            );
        }
        let twice = write_tar_gz(&[entry("a", "1"), entry("./a", "2")], 0).unwrap();
        assert!(read_tar_gz(&twice).unwrap_err().contains("twice"));
        let short = header(b"a", 4096, b'0', 0o644, 0);
        let mut wrong = [header(b"a", 0, b'0', 0o644, 0).to_vec(), vec![0; 1024]].concat();
        wrong[0] = b'b';
        for bytes in [
            b"text".to_vec(),
            Vec::new(),
            gzip(&short),
            gzip(&wrong),
            gzip(b""),
        ] {
            assert!(read_tar_gz(&bytes).unwrap_err().contains("damaged"));
        }
        let archive = write_tar_gz(&[entry("a", &"x".repeat(5000))], 0).unwrap();
        assert!(
            read_limited(&archive, 4096)
                .unwrap_err()
                .contains("too large")
        );
    }
}

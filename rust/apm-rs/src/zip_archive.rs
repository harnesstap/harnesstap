//! `src/utils/zip-archive.ts`: the deterministic zip writer the bundles are packed with
//! and the reader that unpacks them.
//!
//! The writer sorts by `localeCompare`, deflates every member (zlib level 6, no
//! timestamps) and marks each one a regular `0644` file. The deflate bytes come from
//! zlib-rs rather than Node's zlib, so a member's compressed bytes can differ while its
//! headers and content match. The reader follows the original step by step, down to
//! Node's `Buffer` bound errors and zlib's messages: members come back in central
//! directory order, directories are skipped, a path that escapes the root or a symlink
//! made on a Unix host is refused, and a single root folder holding `plugin.json` is
//! stripped.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use crate::path_containment::{PathEscapeError, assert_contained_path};

const LOCAL_SIG: u32 = 0x0403_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const UNIX_MADE_BY: u32 = 3 << 8;
const S_IFLNK: u32 = 0o120_000;
const S_IFREG: u32 = 0o100_000;
const MODE_FILE: u32 = S_IFREG | 0o644;

/// `ZipArchiveFile`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipArchiveFile {
    pub path: String,
    pub data: Vec<u8>,
}

/// What the original throws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZipError {
    /// `PathEscapeError` from `assertContainedPath`.
    PathEscape(PathEscapeError),
    /// `ZipSymlinkError`.
    Symlink { entry: String },
    /// A plain `Error` from the reader.
    Invalid(String),
    /// A `RangeError` from a `Buffer` read or write (`code` is Node's error code).
    Range { code: &'static str, message: String },
    /// An `Error` from `inflateRawSync` (`code` is zlib's, such as `Z_DATA_ERROR`).
    Zlib { code: &'static str, message: String },
}

impl ZipError {
    /// The JavaScript error's `name`.
    pub fn name(&self) -> &'static str {
        match self {
            ZipError::PathEscape(_) => "PathEscapeError",
            ZipError::Symlink { .. } => "ZipSymlinkError",
            ZipError::Range { .. } => "RangeError",
            ZipError::Invalid(_) | ZipError::Zlib { .. } => "Error",
        }
    }

    /// The JavaScript error's `code`, when it has one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            ZipError::Range { code, .. } | ZipError::Zlib { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The JavaScript error's `message`.
    pub fn message(&self) -> String {
        match self {
            ZipError::PathEscape(e) => e.message.clone(),
            ZipError::Symlink { entry } => format!("Symlinks are not allowed in a bundle: {entry}"),
            ZipError::Invalid(m)
            | ZipError::Range { message: m, .. }
            | ZipError::Zlib { message: m, .. } => m.clone(),
        }
    }
}

impl std::fmt::Display for ZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for ZipError {}

impl From<PathEscapeError> for ZipError {
    fn from(e: PathEscapeError) -> Self {
        ZipError::PathEscape(e)
    }
}

fn out_of_range(name: &str, range: &str, value: u64) -> ZipError {
    ZipError::Range {
        code: "ERR_OUT_OF_RANGE",
        message: format!(
            "The value of \"{name}\" is out of range. It must be {range}. Received {value}"
        ),
    }
}

/// `buf.readUIntNLE(offset)`'s bound check: `boundsError(offset, buf.length - width)`.
/// The reader only reads buffers of 22 bytes or more, so Node's
/// `ERR_BUFFER_OUT_OF_BOUNDS` (a buffer shorter than the read) cannot happen, and every
/// offset it reads stays below 2^32 for a buffer under 4 GiB, where Node would start
/// writing the received offset with `_` separators.
fn read_le(buffer: &[u8], offset: u64, width: u64) -> Result<u32, ZipError> {
    let len = buffer.len() as u64;
    if offset + width > len {
        return Err(out_of_range(
            "offset",
            &format!(">= 0 and <= {}", len - width),
            offset,
        ));
    }
    let at = offset as usize;
    Ok(buffer[at..at + width as usize]
        .iter()
        .rev()
        .fold(0, |acc, b| (acc << 8) | u32::from(*b)))
}

fn read_u16(buffer: &[u8], offset: u64) -> Result<u32, ZipError> {
    read_le(buffer, offset, 2)
}

fn read_u32(buffer: &[u8], offset: u64) -> Result<u32, ZipError> {
    read_le(buffer, offset, 4)
}

/// `buf.subarray(start, end)`: both ends clamped to the buffer.
fn subarray(buffer: &[u8], start: u64, end: u64) -> &[u8] {
    let len = buffer.len() as u64;
    let start = start.min(len);
    let end = end.clamp(start, len);
    &buffer[start as usize..end as usize]
}

/// `writeU16`: `buf.writeUInt16LE(value)`, which refuses a value past 65535.
fn u16_field(value: usize) -> Result<[u8; 2], ZipError> {
    u16::try_from(value)
        .map(u16::to_le_bytes)
        .map_err(|_| out_of_range("value", ">= 0 and <= 65535", value as u64))
}

/// `writeU32`: `buf.writeUInt32LE(value >>> 0)`.
fn u32_field(value: u64) -> [u8; 4] {
    (value as u32).to_le_bytes()
}

/// `normalizeZipPath`.
fn normalize_zip_path(entry: &str) -> Result<String, PathEscapeError> {
    let slashes = entry.replace('\\', "/");
    let unprefixed = slashes.strip_prefix("./").unwrap_or(&slashes);
    let trimmed = unprefixed.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(String::new());
    }
    // The original then refuses a `..` segment again, which `assertContainedPath`
    // already has.
    assert_contained_path(".", trimmed)?;
    Ok(trimmed.to_owned())
}

/// `deflateRawSync(data)`: zlib's defaults, level 6.
fn deflate_raw(data: &[u8]) -> Vec<u8> {
    let mut compress = Compress::new(Compression::new(6), false);
    let mut out = Vec::with_capacity(data.len() / 2 + 64);
    loop {
        let consumed = compress.total_in() as usize;
        let status = compress
            .compress_vec(&data[consumed..], &mut out, FlushCompress::Finish)
            .expect("deflate cannot fail on a valid stream");
        if status == Status::StreamEnd {
            return out;
        }
        out.reserve(out.capacity().max(64));
    }
}

/// `inflateRawSync(payload)` with Node's errors: zlib's message on bad data, and
/// `unexpected end of file` when the stream stops before its last block. Bytes after
/// the last block are ignored.
fn inflate_raw(payload: &[u8]) -> Result<Vec<u8>, ZipError> {
    let mut inflate = Decompress::new(false);
    let mut out = Vec::with_capacity(payload.len().saturating_mul(2).max(64));
    loop {
        let consumed = inflate.total_in() as usize;
        let before = (inflate.total_in(), inflate.total_out());
        let status = inflate
            .decompress_vec(&payload[consumed..], &mut out, FlushDecompress::Finish)
            .map_err(|e| ZipError::Zlib {
                code: "Z_DATA_ERROR",
                message: e.message().unwrap_or("Zlib error").to_owned(),
            })?;
        if status == Status::StreamEnd {
            return Ok(out);
        }
        if out.len() < out.capacity() && (inflate.total_in(), inflate.total_out()) == before {
            return Err(ZipError::Zlib {
                code: "Z_BUF_ERROR",
                message: "unexpected end of file".into(),
            });
        }
        out.reserve(out.capacity().max(64));
    }
}

/// `writeZipArchive(files)`.
pub fn write_zip_archive(files: &[ZipArchiveFile]) -> Result<Vec<u8>, ZipError> {
    let mut sorted: Vec<&ZipArchiveFile> = files.iter().collect();
    sorted.sort_by(|left, right| collate_rs::locale_compare(&left.path, &right.path));

    let mut locals: Vec<u8> = Vec::new();
    let mut centrals: Vec<u8> = Vec::new();
    let mut count = 0usize;
    for file in sorted {
        let name = normalize_zip_path(&file.path)?;
        if name.is_empty() {
            continue;
        }
        let name = name.as_bytes();
        let compressed = deflate_raw(&file.data);
        let checksum = crc32fast::hash(&file.data);
        let name_len = u16_field(name.len())?;
        let offset = locals.len() as u64;

        locals.extend(LOCAL_SIG.to_le_bytes());
        locals.extend([20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        locals.extend(checksum.to_le_bytes());
        locals.extend(u32_field(compressed.len() as u64));
        locals.extend(u32_field(file.data.len() as u64));
        locals.extend(name_len);
        locals.extend([0, 0]);
        locals.extend(name);
        locals.extend(&compressed);

        centrals.extend(CENTRAL_SIG.to_le_bytes());
        centrals.extend(((UNIX_MADE_BY | 20) as u16).to_le_bytes());
        centrals.extend([20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        centrals.extend(checksum.to_le_bytes());
        centrals.extend(u32_field(compressed.len() as u64));
        centrals.extend(u32_field(file.data.len() as u64));
        centrals.extend(name_len);
        centrals.extend([0; 8]);
        centrals.extend((MODE_FILE << 16).to_le_bytes());
        centrals.extend(u32_field(offset));
        centrals.extend(name);
        count += 1;
    }

    let entries = u16_field(count)?;
    let central_size = centrals.len() as u64;
    let central_offset = locals.len() as u64;
    let mut out = locals;
    out.extend(centrals);
    out.extend(EOCD_SIG.to_le_bytes());
    out.extend([0, 0, 0, 0]);
    out.extend(entries);
    out.extend(entries);
    out.extend(u32_field(central_size));
    out.extend(u32_field(central_offset));
    out.extend([0, 0]);
    Ok(out)
}

/// `findEocdOffset`: the last end of central directory signature within the
/// comment's reach.
fn find_eocd_offset(buffer: &[u8]) -> Result<u64, ZipError> {
    let last = buffer.len() - 22;
    let min = last.saturating_sub(0xffff);
    (min..=last)
        .rev()
        .find(|&i| buffer[i..i + 4] == EOCD_SIG.to_le_bytes())
        .map(|i| i as u64)
        .ok_or_else(|| {
            ZipError::Invalid("Invalid zip archive: missing end of central directory".into())
        })
}

/// `stripSingleRoot`: drop one folder every member sits in when it holds `plugin.json`.
fn strip_single_root(files: Vec<ZipArchiveFile>) -> Vec<ZipArchiveFile> {
    let Some(first) = files.first() else {
        return files;
    };
    let root = first.path.split('/').next().unwrap_or_default();
    if root.is_empty() {
        return files;
    }
    let prefix = format!("{root}/");
    if !files.iter().all(|f| f.path.starts_with(&prefix)) {
        return files;
    }
    let manifest = format!("{prefix}plugin.json");
    if !files.iter().any(|f| f.path == manifest) {
        return files;
    }
    files
        .into_iter()
        .map(|f| ZipArchiveFile {
            path: f.path[prefix.len()..].to_owned(),
            data: f.data,
        })
        .collect()
}

/// `readZipArchive(buffer)`.
pub fn read_zip_archive(buffer: &[u8]) -> Result<Vec<ZipArchiveFile>, ZipError> {
    if buffer.len() < 22 {
        return Err(ZipError::Invalid("Invalid zip archive".into()));
    }
    let eocd = find_eocd_offset(buffer)?;
    let count = read_u16(buffer, eocd + 10)?;
    let central_size = u64::from(read_u32(buffer, eocd + 12)?);
    let central_offset = u64::from(read_u32(buffer, eocd + 16)?);
    if central_offset + central_size > buffer.len() as u64 {
        return Err(ZipError::Invalid(
            "Invalid zip archive: truncated central directory".into(),
        ));
    }

    let mut files = Vec::new();
    let mut cursor = central_offset;
    for _ in 0..count {
        if read_u32(buffer, cursor)? != CENTRAL_SIG {
            return Err(ZipError::Invalid(
                "Invalid zip archive: bad central directory entry".into(),
            ));
        }
        let made_by = read_u16(buffer, cursor + 4)?;
        let compression = read_u16(buffer, cursor + 10)?;
        let compressed_size = u64::from(read_u32(buffer, cursor + 20)?);
        let uncompressed_size = read_u32(buffer, cursor + 24)? as usize;
        let name_length = u64::from(read_u16(buffer, cursor + 28)?);
        let extra_length = u64::from(read_u16(buffer, cursor + 30)?);
        let comment_length = u64::from(read_u16(buffer, cursor + 32)?);
        let external = read_u32(buffer, cursor + 38)?;
        let local_offset = u64::from(read_u32(buffer, cursor + 42)?);
        let name =
            String::from_utf8_lossy(subarray(buffer, cursor + 46, cursor + 46 + name_length));
        cursor += 46 + name_length + extra_length + comment_length;

        let posix_name = name.replace('\\', "/");
        if posix_name.ends_with('/') {
            continue;
        }
        let relative_path = normalize_zip_path(&posix_name)?;
        if relative_path.is_empty() {
            continue;
        }

        if made_by >> 8 == 3 && (external >> 16) & 0o170_000 == S_IFLNK {
            return Err(ZipError::Symlink {
                entry: relative_path,
            });
        }

        if read_u32(buffer, local_offset)? != LOCAL_SIG {
            return Err(ZipError::Invalid(format!(
                "Invalid zip archive: bad local header for {relative_path}"
            )));
        }
        let local_name_length = u64::from(read_u16(buffer, local_offset + 26)?);
        let local_extra_length = u64::from(read_u16(buffer, local_offset + 28)?);
        let data_start = local_offset + 30 + local_name_length + local_extra_length;
        let payload = subarray(buffer, data_start, data_start + compressed_size);
        let data = match compression {
            0 => payload.to_vec(),
            8 => inflate_raw(payload)?,
            other => {
                return Err(ZipError::Invalid(format!(
                    "Unsupported zip compression method {other} for {relative_path}"
                )));
            }
        };
        if data.len() != uncompressed_size {
            return Err(ZipError::Invalid(format!(
                "Zip size mismatch for {relative_path}"
            )));
        }
        files.push(ZipArchiveFile {
            path: relative_path,
            data,
        });
    }

    Ok(strip_single_root(files))
}

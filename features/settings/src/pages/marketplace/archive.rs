//! Safe, bounded `.tar.gz` extraction for verified marketplace artifacts.
//!
//! Only regular files and directories are accepted; symlinks, hardlinks, device/fifo entries,
//! PAX/long-name records, absolute/traversal/drive/UNC paths, duplicate entries and oversized
//! archives are rejected before anything is written outside the caller's fresh staging directory.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;

use super::descriptor::{MAX_ARTIFACT_BYTES, MAX_ARTIFACT_FILES, MAX_EXTRACTED_BYTES, MAX_FILE_BYTES, is_safe_component, is_safe_rel_path, sha256_hex};

#[derive(Clone, Debug)]
pub struct ExtractedFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug)]
pub struct ExtractedArchive {
    pub files: Vec<ExtractedFile>,
    pub total_bytes: u64,
}

pub fn extract_tar_gz(archive: &[u8], strip_prefix: &str, dest: &Path) -> Result<ExtractedArchive, String> {
    if !is_safe_component(strip_prefix) {
        return Err("archive strip prefix is unsafe".to_owned());
    }
    if archive.is_empty() || archive.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("archive is empty or exceeds the size limit".to_owned());
    }
    fs::create_dir_all(dest).map_err(|e| format!("cannot create staging directory: {e}"))?;
    let decoder = GzDecoder::new(std::io::Cursor::new(archive));
    let mut reader = std::io::BufReader::new(decoder);
    let mut header = [0u8; 512];
    let mut files: Vec<ExtractedFile> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    let mut zero_blocks = 0usize;
    loop {
        if !read_block(&mut reader, &mut header)? {
            break;
        }
        if header.iter().all(|b| *b == 0) {
            zero_blocks += 1;
            if zero_blocks >= 2 {
                break;
            }
            continue;
        }
        zero_blocks = 0;
        verify_checksum(&header)?;
        let typeflag = header[156];
        let is_dir = typeflag == b'5';
        let is_file = typeflag == b'0' || typeflag == 0;
        if !is_dir && !is_file {
            return Err("archive contains an unsupported entry type (only regular files and directories are allowed)".to_owned());
        }
        let raw_name = entry_name(&header)?;
        let size = parse_octal(&header[124..136])?;
        if is_dir && size != 0 {
            return Err("archive directory entry carries data".to_owned());
        }
        if size > MAX_FILE_BYTES {
            return Err("archive entry exceeds the per-file size limit".to_owned());
        }
        let components = safe_components(&raw_name, is_dir)?;
        if components.first().map(String::as_str) != Some(strip_prefix) {
            return Err(format!("archive entry is outside the declared `{strip_prefix}` root"));
        }
        let inner = &components[1..];
        if is_file {
            if inner.is_empty() {
                return Err("archive file entry has no path below the strip prefix".to_owned());
            }
            let rel = inner.join("/");
            if !is_safe_rel_path(&rel) {
                return Err(format!("archive entry path `{rel}` is unsafe"));
            }
            if !seen.insert(rel.clone()) {
                return Err(format!("archive contains duplicate entry `{rel}`"));
            }
            if files.len() >= MAX_ARTIFACT_FILES {
                return Err("archive contains too many files".to_owned());
            }
            total = total.checked_add(size).ok_or_else(|| "archive size overflow".to_owned())?;
            if total > MAX_EXTRACTED_BYTES {
                return Err("archive expands beyond the extracted-size limit".to_owned());
            }
            let target = join_relative(dest, inner);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("cannot create archive folder: {e}"))?;
            }
            let mut out = OpenOptions::new().write(true).create_new(true).open(&target).map_err(|_| "archive entry conflicts with an existing path".to_owned())?;
            let mut remaining = size;
            let mut buffer = [0u8; 16 * 1024];
            let mut hasher = Sha256Writer::new();
            while remaining > 0 {
                let want = remaining.min(buffer.len() as u64) as usize;
                reader.read_exact(&mut buffer[..want]).map_err(|_| "archive data is truncated".to_owned())?;
                out.write_all(&buffer[..want]).map_err(|e| format!("cannot write archive entry: {e}"))?;
                hasher.update(&buffer[..want]);
                remaining -= want as u64;
            }
            out.flush().map_err(|e| format!("cannot flush archive entry: {e}"))?;
            let padding = ((512 - (size % 512)) % 512) as usize;
            if padding > 0 {
                let mut pad = [0u8; 512];
                reader.read_exact(&mut pad[..padding]).map_err(|_| "archive padding is truncated".to_owned())?;
            }
            files.push(ExtractedFile { path: rel, sha256: hasher.finish(), size });
        } else {
            if inner.is_empty() {
                continue;
            }
            let rel = inner.join("/");
            if !is_safe_rel_path(&rel) {
                return Err(format!("archive directory `{rel}` is unsafe"));
            }
            let target = join_relative(dest, inner);
            fs::create_dir_all(&target).map_err(|e| format!("cannot create archive folder: {e}"))?;
        }
    }
    if files.is_empty() {
        return Err("archive contains no files".to_owned());
    }
    Ok(ExtractedArchive { files, total_bytes: total })
}

fn join_relative(dest: &Path, components: &[String]) -> PathBuf {
    let mut path = dest.to_path_buf();
    for component in components {
        path.push(component);
    }
    path
}

fn read_block<R: Read>(reader: &mut R, block: &mut [u8; 512]) -> Result<bool, String> {
    let mut filled = 0usize;
    while filled < block.len() {
        match reader.read(&mut block[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err("archive header is truncated".to_owned()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err("archive is not a readable gzip stream".to_owned()),
        }
    }
    Ok(true)
}

fn verify_checksum(header: &[u8; 512]) -> Result<(), String> {
    let expected = parse_octal(&header[148..156])?;
    let mut sum: u64 = 0;
    for (index, byte) in header.iter().enumerate() {
        sum += if (148..156).contains(&index) { u64::from(b' ') } else { u64::from(*byte) };
    }
    if sum != expected {
        return Err("archive header checksum mismatch".to_owned());
    }
    Ok(())
}

fn parse_octal(field: &[u8]) -> Result<u64, String> {
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        return Err("archive uses unsupported base-256 numeric fields".to_owned());
    }
    let mut digits: Vec<u8> = Vec::new();
    for byte in field {
        match byte {
            b'0'..=b'7' => digits.push(*byte),
            b' ' | 0 => {
                if !digits.is_empty() {
                    break;
                }
            }
            _ => return Err("archive header contains a non-octal number".to_owned()),
        }
    }
    if digits.is_empty() {
        return Ok(0);
    }
    let mut value: u64 = 0;
    for digit in digits {
        value = value.checked_mul(8).and_then(|v| v.checked_add(u64::from(digit - b'0'))).ok_or_else(|| "archive header number overflows".to_owned())?;
    }
    Ok(value)
}

fn field_text(field: &[u8]) -> Result<String, String> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    let bytes = &field[..end];
    if bytes.iter().any(|b| *b < 0x20 || *b >= 0x7f) {
        return Err("archive entry name contains control or non-ASCII bytes".to_owned());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| "archive entry name is not UTF-8".to_owned())
}

fn entry_name(header: &[u8; 512]) -> Result<String, String> {
    let name = field_text(&header[0..100])?;
    let prefix = field_text(&header[345..500])?;
    let combined = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
    if combined.is_empty() || combined.len() > 240 {
        return Err("archive entry name is empty or too long".to_owned());
    }
    if combined.contains('\\') || combined.starts_with('/') || combined.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("archive entry name contains unsafe characters".to_owned());
    }
    Ok(combined)
}

fn safe_components(raw: &str, is_dir: bool) -> Result<Vec<String>, String> {
    let trimmed = if is_dir { raw.trim_end_matches('/') } else { raw };
    if trimmed.is_empty() || (!is_dir && raw.ends_with('/')) {
        return Err("archive entry name has an invalid trailing slash".to_owned());
    }
    let mut out: Vec<String> = Vec::new();
    for part in trimmed.split('/') {
        if part.is_empty() {
            return Err("archive entry name contains an empty component".to_owned());
        }
        if !is_safe_component(part) {
            return Err(format!("archive entry path component `{part}` is unsafe"));
        }
        out.push(part.to_owned());
    }
    if out.len() > super::descriptor::MAX_PATH_DEPTH + 1 {
        return Err("archive entry path is too deep".to_owned());
    }
    Ok(out)
}

/// Walks a directory tree (rejecting symlinks/special files) and returns sorted relative files.
pub fn collect_files(root: &Path) -> Result<Vec<ExtractedFile>, String> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("cannot read directory: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot read directory entry: {e}"))?;
            let kind = entry.file_type().map_err(|e| format!("cannot read file type: {e}"))?;
            if kind.is_symlink() {
                return Err("tree contains a symbolic link".to_owned());
            }
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                visited += 1;
                if visited > MAX_ARTIFACT_FILES {
                    return Err("tree contains too many files".to_owned());
                }
                let rel = path.strip_prefix(root).map_err(|_| "tree path escaped its root".to_owned())?;
                let rel_text = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
                if !is_safe_rel_path(&rel_text) {
                    return Err(format!("tree path `{rel_text}` is unsafe"));
                }
                let bytes = fs::read(&path).map_err(|e| format!("cannot read file `{rel_text}`: {e}"))?;
                if bytes.len() as u64 > MAX_FILE_BYTES {
                    return Err(format!("file `{rel_text}` exceeds the per-file size limit"));
                }
                out.push(ExtractedFile { path: rel_text, sha256: sha256_hex(&bytes), size: bytes.len() as u64 });
            } else {
                return Err("tree contains a non-regular file".to_owned());
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

struct Sha256Writer {
    hasher: sha2::Sha256,
}

impl Sha256Writer {
    fn new() -> Self {
        use sha2::Digest;
        Self { hasher: sha2::Sha256::new() }
    }

    fn update(&mut self, bytes: &[u8]) {
        use sha2::Digest;
        self.hasher.update(bytes);
    }

    fn finish(self) -> String {
        use sha2::Digest;
        use std::fmt::Write as _;
        let digest = self.hasher.finalize();
        let mut out = String::with_capacity(64);
        for byte in digest {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }
}

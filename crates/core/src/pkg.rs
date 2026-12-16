// SPDX-License-Identifier: GPL-3.0-or-later

//! Apple flat packages (XAR) and pbzx payloads.
//!
//! XAR is a 28-byte big-endian header, a zlib-compressed XML table of contents
//! and a heap. Every entry's `<offset>` is relative to the first heap byte
//! (`header_size + compressed TOC length`). In `<data>`, `length` is the stored
//! size and `size` the extracted size. `application/x-gzip` is zlib (RFC 1950),
//! not gzip (RFC 1952).
//!
//! pbzx is Apple's chunked container for newer package payloads: `pbzx`, an
//! eight-byte chunk-size hint, then chunks made of big-endian inflated and
//! deflated sizes followed by the deflated bytes. A chunk is an xz stream, or
//! raw bytes when the two sizes match.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use bzip2::read::BzDecoder;
use flate2::read::{GzDecoder, ZlibDecoder};
use md5::Md5;
use sha1::Digest;
use sha2::{Sha256, Sha512};

/// Expected location of the full installer support image inside
/// `InstallAssistant.pkg` (used by the future offline install flow).
pub const INSTALL_ASSISTANT_SHARED_SUPPORT: &str = "Content/SharedSupport/SharedSupport.dmg";

const MAX_TOC_UNCOMPRESSED: u64 = 256 * 1024 * 1024;
const MAX_PBZX_CHUNK: u64 = 512 * 1024 * 1024;

#[derive(Debug)]
pub enum PkgError {
    Io(io::Error),
    Invalid(String),
    Unsupported(String),
}

impl fmt::Display for PkgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O 错误：{error}"),
            Self::Invalid(message) => write!(f, "归档无效：{message}"),
            Self::Unsupported(message) => write!(f, "不支持：{message}"),
        }
    }
}

impl std::error::Error for PkgError {}

impl From<io::Error> for PkgError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn invalid(message: impl Into<String>) -> PkgError {
    PkgError::Invalid(message.into())
}

#[derive(Debug)]
struct Xar {
    toc: String,
    compressed_toc: Vec<u8>,
    checksum_algorithm: u32,
    heap_start: u64,
}

#[derive(Debug)]
struct Entry {
    rel: String,
    kind: EntryKind,
    data: Option<EntryData>,
    id: Option<u64>,
    mode: Option<u32>,
}

#[derive(Debug)]
enum EntryKind {
    File,
    Directory,
    Symlink(String),
    Hardlink(u64),
}

#[derive(Debug)]
struct EntryData {
    offset: u64,
    /// Stored (possibly compressed) size in the heap.
    length: u64,
    /// Expected extracted size, when the TOC provides `<size>`.
    size: Option<u64>,
    encoding: Encoding,
    archived_checksum: Option<Expected>,
    extracted_checksum: Option<Expected>,
}

#[derive(Debug, Clone, Copy)]
enum HashAlg {
    Md5,
    Sha1,
    Sha256,
    Sha512,
}

impl HashAlg {
    fn from_checksum_id(id: u32) -> Option<Self> {
        match id {
            1 => Some(Self::Sha1),
            2 => Some(Self::Md5),
            3 => Some(Self::Sha256),
            4 => Some(Self::Sha512),
            _ => None,
        }
    }

    fn from_style(style: &str) -> Option<Self> {
        match style.to_ascii_lowercase().as_str() {
            "md5" => Some(Self::Md5),
            "sha1" => Some(Self::Sha1),
            "sha256" => Some(Self::Sha256),
            "sha512" => Some(Self::Sha512),
            _ => None,
        }
    }
}

enum Hasher {
    Md5(Md5),
    Sha1(sha1::Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
}

impl Hasher {
    fn new(algorithm: HashAlg) -> Self {
        match algorithm {
            HashAlg::Md5 => Self::Md5(Md5::new()),
            HashAlg::Sha1 => Self::Sha1(sha1::Sha1::new()),
            HashAlg::Sha256 => Self::Sha256(Sha256::new()),
            HashAlg::Sha512 => Self::Sha512(Sha512::new()),
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Md5(hasher) => hasher.update(bytes),
            Self::Sha1(hasher) => hasher.update(bytes),
            Self::Sha256(hasher) => hasher.update(bytes),
            Self::Sha512(hasher) => hasher.update(bytes),
        }
    }

    fn finish(self) -> String {
        match self {
            Self::Md5(hasher) => hex(&hasher.finalize()),
            Self::Sha1(hasher) => hex(&hasher.finalize()),
            Self::Sha256(hasher) => hex(&hasher.finalize()),
            Self::Sha512(hasher) => hex(&hasher.finalize()),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug)]
struct Expected {
    alg: Option<HashAlg>,
    hex: String,
}

#[derive(Debug)]
enum Encoding {
    Raw,
    Zlib,
    Xz,
    Lzma,
    Bzip2,
    Other(String),
}

/// Extracts a XAR archive (for example `InstallAssistant.pkg`) into `dest`.
///
/// Returns the archive-relative paths of extracted files and symlinks.
/// Directories, regular files, symlinks and hard links are supported.
pub fn extract_xar(archive: &Path, dest: &Path) -> Result<Vec<String>, PkgError> {
    extract_xar_selected(archive, dest, |_| true)
}

/// Extracts only entries whose archive-relative path matches `selected`.
/// Hard links are resolved only when their target file was also selected.
pub fn extract_xar_selected<F>(
    archive: &Path,
    dest: &Path,
    selected: F,
) -> Result<Vec<String>, PkgError>
where
    F: Fn(&str) -> bool,
{
    let mut file = File::open(archive)?;
    let archive_len = file.metadata()?.len();
    let (xar, entries) = read_xar_entries(&mut file)?;

    fs::create_dir_all(dest)?;
    let mut directory_modes: Vec<(String, u32)> = Vec::new();
    for entry in &entries {
        if matches!(entry.kind, EntryKind::Directory) && selected(&entry.rel) {
            fs::create_dir_all(dest.join(&entry.rel))?;
            if let Some(mode) = entry.mode {
                directory_modes.push((entry.rel.clone(), mode));
            }
        }
    }

    let mut extracted = Vec::new();
    let mut file_ids: HashMap<u64, String> = HashMap::new();
    let mut hardlinks: Vec<(String, u64)> = Vec::new();
    for entry in &entries {
        match &entry.kind {
            EntryKind::Directory => {}
            EntryKind::File => {
                if !selected(&entry.rel) {
                    continue;
                }
                let target = dest.join(&entry.rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut output = File::create(&target)?;
                if let Some(data) = &entry.data {
                    extract_data(&mut file, xar.heap_start, archive_len, data, &mut output)?;
                }
                if let Some(mode) = entry.mode {
                    apply_mode(&target, mode);
                }
                if let Some(id) = entry.id {
                    file_ids.insert(id, entry.rel.clone());
                }
                extracted.push(entry.rel.clone());
            }
            EntryKind::Symlink(link) => {
                if !selected(&entry.rel) {
                    continue;
                }
                create_symlink_after_files(dest, &entry.rel, link)?;
                extracted.push(entry.rel.clone());
            }
            EntryKind::Hardlink(target) => {
                if selected(&entry.rel) {
                    hardlinks.push((entry.rel.clone(), *target));
                }
            }
        }
    }
    for (rel, target) in hardlinks {
        let canonical = file_ids
            .get(&target)
            .ok_or_else(|| invalid(format!("XAR 硬链接目标 id {target} 不存在：{rel}")))?;
        hard_link_into(dest, canonical, &rel)?;
        extracted.push(rel);
    }
    directory_modes.sort_by_key(|(rel, _)| std::cmp::Reverse(rel.matches('/').count()));
    for (rel, mode) in directory_modes {
        apply_mode(&dest.join(rel), mode);
    }
    Ok(extracted)
}

/// Lists every archive-relative entry path without reading file data.
pub fn list_xar(archive: &Path) -> Result<Vec<String>, PkgError> {
    let mut file = File::open(archive)?;
    let (_xar, entries) = read_xar_entries(&mut file)?;
    Ok(entries.into_iter().map(|entry| entry.rel).collect())
}

fn read_xar_entries(file: &mut File) -> Result<(Xar, Vec<Entry>), PkgError> {
    let xar = read_xar(file)?;
    let entries = {
        let document = roxmltree::Document::parse(&xar.toc)
            .map_err(|error| invalid(format!("TOC XML 解析失败：{error}")))?;
        let toc = document
            .root_element()
            .children()
            .find(|node| node.is_element() && node.tag_name().name() == "toc")
            .ok_or_else(|| invalid("XAR 缺少 toc 元素"))?;
        verify_toc_digest(file, &xar, toc)?;
        let mut entries = Vec::new();
        collect_entries(toc, "", &mut entries)?;
        entries
    };
    Ok((xar, entries))
}

fn read_xar(file: &mut File) -> Result<Xar, PkgError> {
    let mut header = [0_u8; 28];
    file.read_exact(&mut header)?;
    if &header[..4] != b"xar!" {
        return Err(invalid("文件不是 XAR 归档"));
    }
    let header_size = u64::from(u16::from_be_bytes([header[4], header[5]]));
    let version = u16::from_be_bytes([header[6], header[7]]);
    if header_size < 28 || version != 1 {
        return Err(invalid("XAR 头版本或长度不受支持"));
    }
    let toc_compressed = u64::from_be_bytes(header[8..16].try_into().unwrap());
    let toc_uncompressed = u64::from_be_bytes(header[16..24].try_into().unwrap());
    let checksum_algorithm = u32::from_be_bytes(header[24..28].try_into().unwrap());
    if toc_compressed == 0
        || toc_compressed > MAX_TOC_UNCOMPRESSED
        || toc_uncompressed == 0
        || toc_uncompressed > MAX_TOC_UNCOMPRESSED
    {
        return Err(invalid("XAR TOC 大小超出限制"));
    }

    file.seek(SeekFrom::Start(header_size))?;
    let mut compressed = vec![0_u8; toc_compressed as usize];
    file.read_exact(&mut compressed)?;

    let mut decoder = ZlibDecoder::new(&compressed[..]).take(toc_uncompressed + 1);
    let mut toc = Vec::new();
    decoder.read_to_end(&mut toc)?;
    if toc.len() as u64 != toc_uncompressed {
        return Err(invalid("XAR TOC 解压长度与头部不一致"));
    }
    let toc = String::from_utf8(toc).map_err(|_| invalid("XAR TOC 不是 UTF-8"))?;
    let heap_start = header_size
        .checked_add(toc_compressed)
        .ok_or_else(|| invalid("XAR heap 偏移溢出"))?;
    Ok(Xar {
        toc,
        compressed_toc: compressed,
        checksum_algorithm,
        heap_start,
    })
}

fn collect_entries(
    node: roxmltree::Node<'_, '_>,
    parent: &str,
    entries: &mut Vec<Entry>,
) -> Result<(), PkgError> {
    for child in node
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "file")
    {
        let name = last_child_text(child, "name")
            .or_else(|| child_text(child, "name"))
            .ok_or_else(|| invalid("XAR file 条目缺少 name"))?;
        let rel = join_rel(parent, &name)?;
        let id = child
            .attribute("id")
            .and_then(|value| value.parse::<u64>().ok());
        let kind = child_text(child, "type").unwrap_or_else(|| "file".to_string());
        let mode = last_child_text(child, "mode")
            .or_else(|| child_text(child, "mode"))
            .and_then(|value| {
                let value = value.trim();
                u32::from_str_radix(value.strip_prefix("0o").unwrap_or(value), 8).ok()
            });
        match kind.as_str() {
            "directory" => {
                entries.push(Entry {
                    rel: rel.clone(),
                    kind: EntryKind::Directory,
                    data: None,
                    id,
                    mode,
                });
                collect_entries(child, &rel, entries)?;
            }
            "file" => {
                let data = parse_data(child)?;
                entries.push(Entry {
                    rel,
                    kind: EntryKind::File,
                    data,
                    id,
                    mode,
                });
            }
            "hardlink" => {
                let link = child_element(child, "type").and_then(|node| node.attribute("link"));
                match link {
                    Some("original") => {
                        let data = parse_data(child)?;
                        entries.push(Entry {
                            rel,
                            kind: EntryKind::File,
                            data,
                            id,
                            mode,
                        });
                    }
                    Some(target) => {
                        let target = target.parse::<u64>().map_err(|_| {
                            invalid(format!("XAR 硬链接目标无效：{target}（{rel}）"))
                        })?;
                        entries.push(Entry {
                            rel,
                            kind: EntryKind::Hardlink(target),
                            data: None,
                            id,
                            mode,
                        });
                    }
                    None => {
                        return Err(invalid(format!("XAR hardlink 缺少 link 属性：{rel}")));
                    }
                }
            }
            "symlink" => {
                let link = child_text(child, "link")
                    .or_else(|| last_child_text(child, "link"))
                    .ok_or_else(|| invalid("XAR symlink 条目缺少 link"))?;
                entries.push(Entry {
                    rel,
                    kind: EntryKind::Symlink(link),
                    data: None,
                    id,
                    mode,
                });
            }
            other => {
                return Err(PkgError::Unsupported(format!(
                    "XAR 条目类型 {other}（{rel}）"
                )));
            }
        }
    }
    Ok(())
}

fn parse_data(node: roxmltree::Node<'_, '_>) -> Result<Option<EntryData>, PkgError> {
    let Some(data) = child_element(node, "data") else {
        return Ok(None);
    };
    let offset = number(data, "offset")?.ok_or_else(|| invalid("XAR data 缺少 offset"))?;
    let length = number(data, "length")?.ok_or_else(|| invalid("XAR data 缺少 length"))?;
    let size = number(data, "size")?;
    let style = child_attr(data, "encoding", "style")
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let encoding = match style.to_ascii_lowercase().as_str() {
        "" | "application/octet-stream" => Encoding::Raw,
        "application/x-gzip" | "application/zlib" => Encoding::Zlib,
        "application/x-xz" => Encoding::Xz,
        "application/x-lzma" => Encoding::Lzma,
        "application/x-bzip2" => Encoding::Bzip2,
        other => Encoding::Other(other.to_string()),
    };
    let archived_checksum = expected_checksum(data, "archived-checksum")?;
    let extracted_checksum = expected_checksum(data, "extracted-checksum")?;
    Ok(Some(EntryData {
        offset,
        length,
        size,
        encoding,
        archived_checksum,
        extracted_checksum,
    }))
}

fn expected_checksum(
    node: roxmltree::Node<'_, '_>,
    name: &str,
) -> Result<Option<Expected>, PkgError> {
    let Some(element) = child_element(node, name) else {
        return Ok(None);
    };
    let style = element.attribute("style").unwrap_or("");
    let value = element_text(element).ok_or_else(|| invalid(format!("XAR {name} 为空")))?;
    Ok(Some(Expected {
        alg: HashAlg::from_style(style),
        hex: value,
    }))
}

fn hasher_for(expected: &Option<Expected>) -> Option<Hasher> {
    expected
        .as_ref()
        .and_then(|expected| expected.alg)
        .map(Hasher::new)
}

fn verify_checksum(
    label: &str,
    expected: &Option<Expected>,
    actual: Option<String>,
) -> Result<(), PkgError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected.alg.is_none() {
        return Ok(());
    }
    let actual = actual.ok_or_else(|| invalid(format!("XAR {label} 校验和未计算")))?;
    if !actual.eq_ignore_ascii_case(&expected.hex) {
        return Err(invalid(format!("XAR {label} 校验和不匹配")));
    }
    Ok(())
}

struct HashingWriter<W: Write> {
    inner: W,
    hasher: Option<Hasher>,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.inner.write(bytes)?;
        if count > 0
            && let Some(hasher) = &mut self.hasher
        {
            hasher.update(&bytes[..count]);
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn extract_data(
    file: &mut File,
    heap_start: u64,
    archive_len: u64,
    data: &EntryData,
    output: &mut File,
) -> Result<(), PkgError> {
    let start = heap_start
        .checked_add(data.offset)
        .ok_or_else(|| invalid("XAR 数据偏移溢出"))?;
    let end = start
        .checked_add(data.length)
        .ok_or_else(|| invalid("XAR 数据长度溢出"))?;
    if end > archive_len {
        return Err(invalid("XAR 数据超出归档范围"));
    }
    file.seek(SeekFrom::Start(start))?;

    let archived_actual;
    let extracted_actual;
    let written;
    match &data.encoding {
        Encoding::Raw => {
            if let Some(size) = data.size
                && size != data.length
            {
                return Err(invalid("XAR 原始数据 length 与 size 不一致"));
            }
            let mut archived = hasher_for(&data.archived_checksum);
            let mut extracted = hasher_for(&data.extracted_checksum);
            let mut reader = Read::by_ref(file).take(data.length);
            let mut buffer = [0_u8; 64 * 1024];
            let mut total = 0_u64;
            loop {
                let count = reader.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                if let Some(hasher) = &mut archived {
                    hasher.update(&buffer[..count]);
                }
                if let Some(hasher) = &mut extracted {
                    hasher.update(&buffer[..count]);
                }
                output.write_all(&buffer[..count])?;
                total += count as u64;
            }
            if total != data.length {
                return Err(PkgError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "XAR 原始数据不足",
                )));
            }
            written = total;
            archived_actual = archived.map(Hasher::finish);
            extracted_actual = extracted.map(Hasher::finish);
        }
        Encoding::Zlib | Encoding::Bzip2 | Encoding::Xz | Encoding::Lzma => {
            // These decoders do not return their inner reader, so hash the
            // stored bytes first, seek back, then stream-decompress directly
            // from the archive. No compressed-size cap and no 1 GiB Vec.
            file.seek(SeekFrom::Start(start))?;
            let mut archived = hasher_for(&data.archived_checksum);
            let mut remaining = data.length;
            let mut buffer = [0_u8; 64 * 1024];
            while remaining > 0 {
                let want = remaining.min(buffer.len() as u64) as usize;
                let count = file.read(&mut buffer[..want])?;
                if count == 0 {
                    return Err(PkgError::Io(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "XAR 压缩数据不足",
                    )));
                }
                if let Some(hasher) = &mut archived {
                    hasher.update(&buffer[..count]);
                }
                remaining -= count as u64;
            }
            archived_actual = archived.map(Hasher::finish);
            file.seek(SeekFrom::Start(start))?;
            let extracted_hasher = {
                let mut writer = HashingWriter {
                    inner: &mut *output,
                    hasher: hasher_for(&data.extracted_checksum),
                };
                match &data.encoding {
                    Encoding::Zlib => {
                        let mut decoder = ZlibDecoder::new(Read::by_ref(file).take(data.length));
                        io::copy(&mut decoder, &mut writer)?;
                    }
                    Encoding::Bzip2 => {
                        let mut decoder = BzDecoder::new(Read::by_ref(file).take(data.length));
                        io::copy(&mut decoder, &mut writer)?;
                    }
                    Encoding::Xz => {
                        let mut reader = BufReader::new(Read::by_ref(file).take(data.length));
                        lzma_rs::xz_decompress(&mut reader, &mut writer)
                            .map_err(|error| invalid(format!("XAR xz 解压失败：{error}")))?;
                    }
                    Encoding::Lzma => {
                        let mut reader = BufReader::new(Read::by_ref(file).take(data.length));
                        lzma_rs::lzma_decompress(&mut reader, &mut writer)
                            .map_err(|error| invalid(format!("XAR lzma 解压失败：{error}")))?;
                    }
                    _ => unreachable!(),
                }
                writer.hasher.take()
            };
            written = output.metadata()?.len();
            extracted_actual = extracted_hasher.map(Hasher::finish);
        }
        Encoding::Other(style) => {
            return Err(PkgError::Unsupported(format!("XAR 数据编码 {style}")));
        }
    }
    if let Some(expected) = data.size
        && written != expected
    {
        return Err(invalid(format!(
            "XAR 解压长度 {written} 与 size {expected} 不一致"
        )));
    }
    verify_checksum("archived", &data.archived_checksum, archived_actual)?;
    verify_checksum("extracted", &data.extracted_checksum, extracted_actual)?;
    Ok(())
}

fn verify_toc_digest(
    file: &mut File,
    xar: &Xar,
    toc: roxmltree::Node<'_, '_>,
) -> Result<(), PkgError> {
    let Some(algorithm) = HashAlg::from_checksum_id(xar.checksum_algorithm) else {
        return Ok(());
    };
    let Some(checksum) = child_element(toc, "checksum") else {
        return Ok(());
    };
    let (Some(offset), Some(size)) = (number(checksum, "offset")?, number(checksum, "size")?)
    else {
        return Ok(());
    };
    if size == 0 || size > 128 {
        return Err(invalid("XAR TOC 摘要长度无效"));
    }
    let archive_len = file.metadata()?.len();
    let start = xar
        .heap_start
        .checked_add(offset)
        .ok_or_else(|| invalid("XAR TOC 摘要偏移溢出"))?;
    let end = start
        .checked_add(size)
        .ok_or_else(|| invalid("XAR TOC 摘要长度溢出"))?;
    if end > archive_len {
        return Err(invalid("XAR TOC 摘要超出归档范围"));
    }
    file.seek(SeekFrom::Start(start))?;
    let mut stored = vec![0_u8; size as usize];
    file.read_exact(&mut stored)?;
    let mut hasher = Hasher::new(algorithm);
    hasher.update(&xar.compressed_toc);
    let actual = hasher.finish();
    if !actual.eq_ignore_ascii_case(&hex(&stored)) {
        return Err(invalid("XAR TOC 摘要不匹配"));
    }
    Ok(())
}

fn join_rel(parent: &str, name: &str) -> Result<String, PkgError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(invalid("XAR 条目名称为空"));
    }
    for part in name.split(['/', '\\']) {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(':')
            || part.contains('\0')
        {
            return Err(invalid(format!("XAR 含不安全路径：{name}")));
        }
    }
    let name = name.replace('\\', "/");
    let rel = if parent.is_empty() {
        name
    } else {
        format!("{parent}/{name}")
    };
    Ok(rel)
}

fn create_symlink_after_files(dest: &Path, rel: &str, target: &str) -> Result<(), PkgError> {
    let path = dest.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(&path).is_ok() {
        fs::remove_file(&path)?;
    }
    create_symlink(target, &path)?;
    Ok(())
}

#[cfg(unix)]
fn create_symlink(target: &str, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_symlink(target: &str, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

#[cfg(not(any(unix, windows)))]
fn create_symlink(_target: &str, _link: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "symlinks are not supported on this platform",
    ))
}

fn child_element<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

fn child_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    child_element(node, name).and_then(element_text)
}

fn last_child_text(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.children()
        .filter(|child| child.is_element() && child.tag_name().name() == name)
        .filter_map(element_text)
        .next_back()
}

fn element_text(node: roxmltree::Node<'_, '_>) -> Option<String> {
    let value = node
        .children()
        .find(|child| child.is_text())
        .and_then(|child| child.text())?
        .trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn child_attr(node: roxmltree::Node<'_, '_>, element: &str, attribute: &str) -> Option<String> {
    child_element(node, element)
        .and_then(|child| child.attribute(attribute))
        .map(str::to_string)
}

fn number(node: roxmltree::Node<'_, '_>, name: &str) -> Result<Option<u64>, PkgError> {
    match child_text(node, name) {
        Some(text) => text
            .parse::<u64>()
            .map(Some)
            .map_err(|_| invalid(format!("XAR 数值 {name} 无效：{text}"))),
        None => Ok(None),
    }
}

/// Decompresses a pbzx stream to `writer` and returns the number of decoded
/// bytes. The result is usually a cpio payload; this function only handles the
/// pbzx container itself.
pub fn pbzx_decompress<R: Read, W: Write>(mut reader: R, mut writer: W) -> Result<u64, PkgError> {
    let mut magic = [0_u8; 4];
    reader.read_exact(&mut magic)?;
    if &magic != b"pbzx" {
        return Err(invalid("文件不是 pbzx 流"));
    }
    let mut hint = [0_u8; 8];
    reader.read_exact(&mut hint)?;

    let mut total = 0_u64;
    loop {
        let mut header = [0_u8; 16];
        if reader.read(&mut header[..1])? == 0 {
            break;
        }
        reader.read_exact(&mut header[1..])?;
        let inflated = u64::from_be_bytes(header[..8].try_into().unwrap());
        let deflated = u64::from_be_bytes(header[8..].try_into().unwrap());
        if inflated > MAX_PBZX_CHUNK || deflated > MAX_PBZX_CHUNK {
            return Err(invalid("pbzx 块大小超出限制"));
        }
        if deflated == inflated {
            let mut chunk = (&mut reader).take(deflated);
            let copied = io::copy(&mut chunk, &mut writer)?;
            if copied != deflated {
                return Err(PkgError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pbzx 块数据不足",
                )));
            }
        } else {
            let mut data = vec![0_u8; deflated as usize];
            reader.read_exact(&mut data)?;
            let mut input = BufReader::new(&data[..]);
            let mut output = Vec::new();
            lzma_rs::xz_decompress(&mut input, &mut output)
                .map_err(|error| invalid(format!("pbzx xz 解压失败：{error}")))?;
            if output.len() as u64 != inflated {
                return Err(invalid(format!(
                    "pbzx 块解压长度 {} 与 inflated {inflated} 不一致",
                    output.len()
                )));
            }
            writer.write_all(&output)?;
        }
        total = total
            .checked_add(inflated)
            .ok_or_else(|| invalid("pbzx 总长度溢出"))?;
    }
    writer.flush()?;
    Ok(total)
}

/// A streaming reader over a pbzx container. Raw chunks are copied lazily;
/// xz chunks are decoded into a bounded buffer and checked against the
/// inflated size recorded in the chunk header.
struct PbzxReader<R: Read> {
    inner: R,
    remaining: u64,
    buffer: Vec<u8>,
    pos: usize,
}

impl<R: Read> PbzxReader<R> {
    fn new(mut inner: R) -> Result<Self, PkgError> {
        let mut magic = [0_u8; 4];
        inner.read_exact(&mut magic)?;
        if &magic != b"pbzx" {
            return Err(invalid("文件不是 pbzx 流"));
        }
        let mut hint = [0_u8; 8];
        inner.read_exact(&mut hint)?;
        Ok(Self {
            inner,
            remaining: 0,
            buffer: Vec::new(),
            pos: 0,
        })
    }

    fn next_header(&mut self) -> io::Result<Option<(u64, u64)>> {
        let mut header = [0_u8; 16];
        if self.inner.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        self.inner.read_exact(&mut header[1..])?;
        let inflated = u64::from_be_bytes(header[..8].try_into().unwrap());
        let deflated = u64::from_be_bytes(header[8..].try_into().unwrap());
        if inflated > MAX_PBZX_CHUNK || deflated > MAX_PBZX_CHUNK {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pbzx 块大小超出限制",
            ));
        }
        Ok(Some((inflated, deflated)))
    }
}

impl<R: Read> Read for PbzxReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.buffer.len() {
                let count = (self.buffer.len() - self.pos).min(buf.len());
                buf[..count].copy_from_slice(&self.buffer[self.pos..self.pos + count]);
                self.pos += count;
                return Ok(count);
            }
            if self.remaining > 0 {
                let max = usize::try_from(self.remaining)
                    .unwrap_or(usize::MAX)
                    .min(buf.len());
                let count = self.inner.read(&mut buf[..max])?;
                if count == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "pbzx 块数据不足",
                    ));
                }
                self.remaining -= count as u64;
                return Ok(count);
            }
            let Some((inflated, deflated)) = self.next_header()? else {
                return Ok(0);
            };
            if deflated == inflated {
                self.remaining = inflated;
                continue;
            }
            let mut data = vec![0_u8; deflated as usize];
            self.inner.read_exact(&mut data)?;
            let mut output = Vec::new();
            lzma_rs::xz_decompress(&mut BufReader::new(&data[..]), &mut output).map_err(
                |error| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("pbzx xz 解压失败：{error}"),
                    )
                },
            )?;
            if output.len() as u64 != inflated {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "pbzx 块解压长度 {} 与 inflated {inflated} 不一致",
                        output.len()
                    ),
                ));
            }
            self.buffer = output;
            self.pos = 0;
        }
    }
}

/// Extracts an Apple package `Payload`: pbzx, gzip-compressed or plain cpio
/// (newc 070701/070702 or odc 070707). File data is streamed to disk and
/// lengths are checked.
pub fn extract_payload(payload: &Path, dest: &Path) -> Result<Vec<String>, PkgError> {
    let mut file = File::open(payload)?;
    let mut magic = [0_u8; 6];
    let count = file.read(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    if count >= 4 && &magic[..4] == b"pbzx" {
        let reader = PbzxReader::new(BufReader::new(file))?;
        extract_cpio(reader, dest)
    } else if count >= 2 && magic[0] == 0x1f && magic[1] == 0x8b {
        let reader = GzDecoder::new(BufReader::new(file));
        extract_cpio(reader, dest)
    } else if count >= 3 && &magic[..3] == b"BZh" {
        let reader = BzDecoder::new(BufReader::new(file));
        extract_cpio(reader, dest)
    } else if count >= 6 && &magic[..6] == b"\xfd7zXZ\0" {
        extract_xz_payload(file, dest)
    } else if count >= 6
        && (&magic[..6] == b"070701" || &magic[..6] == b"070702" || &magic[..6] == b"070707")
    {
        extract_cpio(BufReader::new(file), dest)
    } else {
        Err(PkgError::Unsupported(
            "payload 不是 pbzx、gzip、bzip2、xz 或 newc/odc cpio".to_string(),
        ))
    }
}

fn extract_xz_payload(file: File, dest: &Path) -> Result<Vec<String>, PkgError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temporary = dest.with_file_name(format!(".idunn-payload-{}-{stamp}.xz.tmp", process_id()));
    let result = (|| {
        let mut output = File::create(&temporary)?;
        let mut input = BufReader::new(file);
        lzma_rs::xz_decompress(&mut input, &mut output)
            .map_err(|error| invalid(format!("xz payload 解压失败：{error}")))?;
        output.flush()?;
        drop(output);
        extract_cpio(BufReader::new(File::open(&temporary)?), dest)
    })();
    let _ = fs::remove_file(&temporary);
    result
}

fn process_id() -> u32 {
    std::process::id()
}

#[derive(Clone, Copy)]
enum CpioFormat {
    Newc,
    Odc,
}

struct CpioEntry {
    name: String,
    mode: u32,
    filesize: u64,
    inode: u64,
    nlink: u64,
    devmajor: u64,
    devminor: u64,
}

fn read_cpio_entry<R: Read>(
    reader: &mut BufReader<R>,
    format: CpioFormat,
) -> Result<Option<CpioEntry>, PkgError> {
    let header_len = match format {
        CpioFormat::Newc => 110,
        CpioFormat::Odc => 76,
    };
    let mut header = vec![0_u8; header_len];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    if header.iter().all(|byte| *byte == 0) {
        return Ok(None);
    }
    let (mode, filesize, inode, nlink, devmajor, devminor, namesize) = match format {
        CpioFormat::Newc => {
            if &header[..6] != b"070701" && &header[..6] != b"070702" {
                return Err(invalid("cpio newc 魔数无效"));
            }
            (
                hex_field(&header[14..22], "mode")?,
                hex_field(&header[54..62], "filesize")?,
                hex_field(&header[6..14], "ino")?,
                hex_field(&header[38..46], "nlink")?,
                hex_field(&header[62..70], "devmajor")?,
                hex_field(&header[70..78], "devminor")?,
                hex_field(&header[94..102], "namesize")?,
            )
        }
        CpioFormat::Odc => {
            if &header[..6] != b"070707" {
                return Err(invalid("cpio odc 魔数无效"));
            }
            (
                octal_field(&header[18..24], "mode")?,
                octal_field(&header[65..76], "filesize")?,
                octal_field(&header[12..18], "ino")?,
                octal_field(&header[36..42], "nlink")?,
                octal_field(&header[6..12], "dev")?,
                0,
                octal_field(&header[59..65], "namesize")?,
            )
        }
    };
    if namesize == 0 || namesize > 65536 {
        return Err(invalid("cpio 条目名称长度无效"));
    }
    let namesize = namesize as usize;
    let mut name_bytes = vec![0_u8; namesize];
    reader.read_exact(&mut name_bytes)?;
    let name = String::from_utf8_lossy(name_bytes.strip_suffix(&[0]).unwrap_or(&name_bytes))
        .trim_end_matches('\0')
        .to_string();
    if matches!(format, CpioFormat::Newc) {
        skip_bytes(reader, ((4 - ((header_len + namesize) % 4)) % 4) as u64)?;
    }
    Ok(Some(CpioEntry {
        name,
        mode: mode as u32,
        filesize,
        inode,
        nlink,
        devmajor,
        devminor,
    }))
}

/// Extracts a cpio stream (newc 070701/070702 or odc 070707) into `dest`.
pub fn extract_cpio<R: Read>(reader: R, dest: &Path) -> Result<Vec<String>, PkgError> {
    let mut reader = BufReader::new(reader);
    let mut magic = [0_u8; 6];
    reader.read_exact(&mut magic)?;
    let format = match &magic {
        b"070701" | b"070702" => CpioFormat::Newc,
        b"070707" => CpioFormat::Odc,
        _ => return Err(invalid("cpio 仅支持 newc/odc 格式")),
    };
    let mut reader = BufReader::new(Cursor::new(magic).chain(reader));

    fs::create_dir_all(dest)?;
    let mut extracted = Vec::new();
    let mut symlinks = Vec::new();
    let mut pending_links: HashMap<(u64, u64, u64), Vec<(String, u32)>> = HashMap::new();
    let mut link_targets: HashMap<(u64, u64, u64), String> = HashMap::new();
    let mut directory_modes: Vec<(String, u32)> = Vec::new();
    while let Some(entry) = read_cpio_entry(&mut reader, format)? {
        if entry.name == "TRAILER!!!" {
            break;
        }
        let rel = cpio_rel_path(&entry.name)?;
        let kind = entry.mode & 0o170000;
        match kind {
            0o040000 => {
                if let Some(rel) = &rel {
                    fs::create_dir_all(dest.join(rel))?;
                    directory_modes.push((rel.clone(), entry.mode));
                }
                skip_bytes(&mut reader, entry.filesize)?;
            }
            0o100000 => {
                let Some(rel) = rel else {
                    return Err(invalid("cpio 文件条目缺少路径"));
                };
                let link_key = (entry.devmajor, entry.devminor, entry.inode);
                let canonical = (entry.nlink > 1)
                    .then(|| link_targets.get(&link_key).cloned())
                    .flatten();
                match canonical {
                    // newc puts data on one member and zero bytes on the rest;
                    // GNU odc repeats data on every member. Once a canonical
                    // file exists, consume duplicate data and link the new
                    // name to it instead of writing a second copy.
                    Some(canonical) => {
                        skip_bytes(&mut reader, entry.filesize)?;
                        hard_link_into(dest, &canonical, &rel)?;
                        extracted.push(rel);
                    }
                    None if entry.nlink > 1 && entry.filesize == 0 => {
                        pending_links
                            .entry(link_key)
                            .or_default()
                            .push((rel, entry.mode));
                    }
                    None => {
                        let target = dest.join(&rel);
                        if let Some(parent) = target.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        let mut output = File::create(&target)?;
                        let mut limited = Read::by_ref(&mut reader).take(entry.filesize);
                        let copied = io::copy(&mut limited, &mut output)?;
                        if copied != entry.filesize {
                            return Err(PkgError::Io(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "cpio 文件数据不足",
                            )));
                        }
                        apply_mode(&target, entry.mode);
                        if entry.nlink > 1 {
                            if let Some(pending) = pending_links.remove(&link_key) {
                                for (path, _) in pending {
                                    hard_link_into(dest, &rel, &path)?;
                                    extracted.push(path);
                                }
                            }
                            link_targets.insert(link_key, rel.clone());
                        }
                        extracted.push(rel);
                    }
                }
            }
            0o120000 => {
                let Some(rel) = rel else {
                    return Err(invalid("cpio 符号链接缺少路径"));
                };
                if entry.filesize > 1024 * 1024 {
                    return Err(invalid("cpio 符号链接目标过长"));
                }
                let mut target = vec![0_u8; entry.filesize as usize];
                reader.read_exact(&mut target)?;
                let target = String::from_utf8(target)
                    .map_err(|_| invalid("cpio 符号链接目标不是 UTF-8"))?;
                symlinks.push((rel, target));
            }
            _ => {
                return Err(PkgError::Unsupported(format!(
                    "cpio 文件类型 {kind:o}（{}）",
                    entry.name
                )));
            }
        }
        if matches!(format, CpioFormat::Newc) {
            skip_bytes(&mut reader, (4 - (entry.filesize % 4)) % 4)?;
        }
    }
    for (rel, target) in symlinks {
        create_symlink_after_files(dest, &rel, &target)?;
        extracted.push(rel);
    }
    // A hard-link group that never carried data still names empty files.
    for paths in pending_links.into_values() {
        let Some((first, mode)) = paths.first() else {
            continue;
        };
        let target = dest.join(first);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        File::create(&target)?;
        apply_mode(&target, *mode);
        extracted.push(first.clone());
        for (rel, _) in paths.iter().skip(1) {
            hard_link_into(dest, first, rel)?;
            extracted.push(rel.clone());
        }
    }
    // Apply directory permissions last, deepest first, so a read-only parent
    // cannot prevent creating entries below it.
    directory_modes.sort_by_key(|(rel, _)| std::cmp::Reverse(rel.matches('/').count()));
    for (rel, mode) in directory_modes {
        apply_mode(&dest.join(rel), mode);
    }
    Ok(extracted)
}

#[cfg(unix)]
fn apply_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    // Preserve owner/group/other rwx bits. Never propagate setuid/setgid
    // from an archive; extracted payloads are inspection artifacts, not
    // privileged installs.
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777));
}

#[cfg(not(unix))]
fn apply_mode(_path: &Path, _mode: u32) {}

fn hard_link_into(dest: &Path, canonical: &str, rel: &str) -> Result<(), PkgError> {
    let source = dest.join(canonical);
    let target = dest.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(&target).is_ok() {
        fs::remove_file(&target)?;
    }
    fs::hard_link(&source, &target)?;
    Ok(())
}

fn hex_field(bytes: &[u8], name: &str) -> Result<u64, PkgError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid(format!("cpio {name} 非 ASCII")))?;
    u64::from_str_radix(text.trim(), 16).map_err(|_| invalid(format!("cpio {name} 无效：{text}")))
}

fn octal_field(bytes: &[u8], name: &str) -> Result<u64, PkgError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid(format!("cpio {name} 非 ASCII")))?;
    u64::from_str_radix(text.trim(), 8).map_err(|_| invalid(format!("cpio {name} 无效：{text}")))
}

fn skip_bytes<R: Read>(reader: &mut R, mut count: u64) -> io::Result<()> {
    let mut buffer = [0_u8; 8192];
    while count > 0 {
        let max = usize::try_from(count)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let read = reader.read(&mut buffer[..max])?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "cpio 数据不足",
            ));
        }
        count -= read as u64;
    }
    Ok(())
}

fn cpio_rel_path(name: &str) -> Result<Option<String>, PkgError> {
    let mut clean = name;
    while let Some(rest) = clean.strip_prefix("./") {
        clean = rest;
    }
    if clean.is_empty() || clean == "." {
        return Ok(None);
    }
    if clean.starts_with('/') {
        return Err(invalid(format!("cpio 含绝对路径：{name}")));
    }
    for part in clean.split(['/', '\\']) {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(':')
            || part.contains('\0')
        {
            return Err(invalid(format!("cpio 含不安全路径：{name}")));
        }
    }
    Ok(Some(clean.replace('\\', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};

    fn newc_entry(name: &str, mode: u32, data: &[u8]) -> Vec<u8> {
        newc_entry_full(name, mode, data, 1, 1)
    }

    fn newc_entry_full(name: &str, mode: u32, data: &[u8], ino: u32, nlink: u32) -> Vec<u8> {
        let namesize = name.len() + 1;
        let header = format!(
            "070701{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
            ino,
            mode,
            0u32,
            0u32,
            nlink,
            0u32,
            data.len() as u32,
            0u32,
            0u32,
            0u32,
            0u32,
            namesize as u32,
            0u32
        );
        let mut entry = header.into_bytes();
        entry.extend_from_slice(name.as_bytes());
        entry.push(0);
        let name_pad = (4 - ((110 + namesize) % 4)) % 4;
        entry.resize(entry.len() + name_pad, 0);
        entry.extend_from_slice(data);
        let data_pad = (4 - (data.len() % 4)) % 4;
        entry.resize(entry.len() + data_pad, 0);
        entry
    }

    fn cpio_archive(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut archive = Vec::new();
        for (name, mode, data) in entries {
            archive.extend_from_slice(&newc_entry(name, *mode, data));
        }
        archive.extend_from_slice(&newc_entry("TRAILER!!!", 0, b""));
        archive
    }

    fn odc_entry(name: &str, mode: u32, data: &[u8], ino: u32, nlink: u32) -> Vec<u8> {
        let namesize = name.len() + 1;
        let header = format!(
            "070707{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}",
            0u32,
            ino,
            mode,
            0u32,
            0u32,
            nlink,
            0u32,
            0u32,
            namesize as u32,
            data.len() as u64
        );
        let mut entry = header.into_bytes();
        entry.extend_from_slice(name.as_bytes());
        entry.push(0);
        entry.extend_from_slice(data);
        entry
    }

    #[test]
    fn extracts_odc_cpio_hardlinks() {
        let mut archive = Vec::new();
        archive.extend_from_slice(&odc_entry("a", 0o100644, b"shared odc", 42, 2));
        archive.extend_from_slice(&odc_entry("b", 0o100644, b"shared odc", 42, 2));
        archive.extend_from_slice(&odc_entry("TRAILER!!!", 0, b"", 0, 1));
        let dir = temp_dir("odc-hardlinks");
        let dest = dir.join("out");
        let files = extract_cpio(&archive[..], &dest).unwrap();
        for name in ["a", "b"] {
            assert_eq!(fs::read(dest.join(name)).unwrap(), b"shared odc");
            assert!(files.iter().any(|file| file == name), "{files:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(dest.join("a")).unwrap().ino(),
                fs::metadata(dest.join("b")).unwrap().ino()
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_odc_cpio_payload() {
        let mut archive = Vec::new();
        archive.extend_from_slice(&odc_entry(".", 0o040755, b"", 1, 1));
        archive.extend_from_slice(&odc_entry("dir", 0o040755, b"", 2, 2));
        archive.extend_from_slice(&odc_entry("dir/file.txt", 0o100644, b"odc payload", 3, 1));
        archive.extend_from_slice(&odc_entry("TRAILER!!!", 0, b"", 0, 1));
        let dir = temp_dir("odc-payload");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, archive).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["dir/file.txt"]);
        assert_eq!(fs::read(dest.join("dir/file.txt")).unwrap(), b"odc payload");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_newc_cpio_files_and_dirs() {
        let archive = cpio_archive(&[
            (".", 0o040755, b""),
            ("dir", 0o040755, b""),
            ("dir/file.txt", 0o100644, b"payload data"),
        ]);
        let dir = temp_dir("cpio");
        let dest = dir.join("out");
        let files = extract_cpio(&archive[..], &dest).unwrap();
        assert_eq!(files, vec!["dir/file.txt"]);
        assert_eq!(
            fs::read(dest.join("dir/file.txt")).unwrap(),
            b"payload data"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_cpio_hardlinks() {
        let mut archive = Vec::new();
        archive.extend_from_slice(&newc_entry_full("a", 0o100644, b"", 42, 3));
        archive.extend_from_slice(&newc_entry_full("b", 0o100644, b"", 42, 3));
        archive.extend_from_slice(&newc_entry_full("c", 0o100644, b"shared data", 42, 3));
        archive.extend_from_slice(&newc_entry("TRAILER!!!", 0, b""));
        let dir = temp_dir("cpio-hardlinks");
        let dest = dir.join("out");
        let files = extract_cpio(&archive[..], &dest).unwrap();
        for name in ["a", "b", "c"] {
            assert_eq!(fs::read(dest.join(name)).unwrap(), b"shared data");
            assert!(files.iter().any(|file| file == name), "{files:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let inode = fs::metadata(dest.join("a")).unwrap().ino();
            for name in ["b", "c"] {
                assert_eq!(fs::metadata(dest.join(name)).unwrap().ino(), inode);
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cpio_rejects_path_traversal() {
        let archive = cpio_archive(&[("../escape.txt", 0o100644, b"bad")]);
        let dir = temp_dir("cpio-traversal");
        assert!(extract_cpio(&archive[..], &dir.join("out")).is_err());
        assert!(!dir.join("escape.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_gzip_cpio_payload() {
        let cpio = cpio_archive(&[("gzip.txt", 0o100644, b"from gzip")]);
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&cpio).unwrap();
        let gzip = encoder.finish().unwrap();
        let dir = temp_dir("gzip-payload");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, gzip).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["gzip.txt"]);
        assert_eq!(fs::read(dest.join("gzip.txt")).unwrap(), b"from gzip");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_raw_pbzx_cpio_payload() {
        let cpio = cpio_archive(&[("raw.txt", 0o100644, b"raw pbzx")]);
        let mut pbzx = b"pbzx".to_vec();
        pbzx.extend_from_slice(&0x100000_u64.to_be_bytes());
        pbzx.extend_from_slice(&(cpio.len() as u64).to_be_bytes());
        pbzx.extend_from_slice(&(cpio.len() as u64).to_be_bytes());
        pbzx.extend_from_slice(&cpio);
        let dir = temp_dir("raw-payload");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, pbzx).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["raw.txt"]);
        assert_eq!(fs::read(dest.join("raw.txt")).unwrap(), b"raw pbzx");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_pbzx_cpio_payload() {
        let cpio = cpio_archive(&[("payload.txt", 0o100644, b"from pbzx")]);
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut BufReader::new(cpio.as_slice()), &mut xz).unwrap();
        let mut pbzx = b"pbzx".to_vec();
        pbzx.extend_from_slice(&0x100000_u64.to_be_bytes());
        pbzx.extend_from_slice(&(cpio.len() as u64).to_be_bytes());
        pbzx.extend_from_slice(&(xz.len() as u64).to_be_bytes());
        pbzx.extend_from_slice(&xz);
        let dir = temp_dir("payload");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, pbzx).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["payload.txt"]);
        assert_eq!(fs::read(dest.join("payload.txt")).unwrap(), b"from pbzx");
        let _ = fs::remove_dir_all(&dir);
    }

    fn md5_hex(bytes: &[u8]) -> String {
        let mut hasher = <md5::Md5 as sha1::Digest>::new();
        sha1::Digest::update(&mut hasher, bytes);
        sha1::Digest::finalize(hasher)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn sha1_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut hasher = <sha1::Sha1 as sha1::Digest>::new();
        sha1::Digest::update(&mut hasher, bytes);
        sha1::Digest::finalize(hasher).to_vec()
    }

    fn sha1_hex(bytes: &[u8]) -> String {
        sha1_bytes(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn xar_bytes(toc: &str, heap: &[u8]) -> Vec<u8> {
        xar_bytes_with_checksum(toc, heap, 0)
    }

    fn xar_bytes_with_checksum(toc: &str, heap: &[u8], checksum_algorithm: u32) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(toc.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut archive = Vec::new();
        archive.extend_from_slice(b"xar!");
        archive.extend_from_slice(&28_u16.to_be_bytes());
        archive.extend_from_slice(&1_u16.to_be_bytes());
        archive.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
        archive.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        archive.extend_from_slice(&checksum_algorithm.to_be_bytes());
        archive.extend_from_slice(&compressed);
        archive.extend_from_slice(heap);
        archive
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    fn temp_dir(name: &str) -> crate::test_support::TestDir {
        let dir = crate::test_support::TestDir::new(&format!("pkg-{name}"));
        let _ = fs::remove_dir_all(&*dir);
        dir
    }

    #[test]
    fn verifies_xar_file_checksums() {
        let data = b"verified content";
        let digest = sha1_hex(data);
        let make = |checksum: &str| {
            format!(
                r#"<xar><toc><file><name>data.txt</name><type>file</type><data>
                <length>{}</length><offset>0</offset><size>{}</size>
                <encoding style="application/octet-stream"/>
                <archived-checksum style="sha1">{checksum}</archived-checksum>
                <extracted-checksum style="sha1">{checksum}</extracted-checksum>
                </data></file></toc></xar>"#,
                data.len(),
                data.len()
            )
        };
        let dir = temp_dir("checksum");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("ok.pkg");
        fs::write(&archive, xar_bytes(&make(&digest), data)).unwrap();
        assert!(extract_xar(&archive, &dir.join("out")).is_ok());

        let bad = dir.join("bad.pkg");
        let zeros = "0".repeat(40);
        fs::write(&bad, xar_bytes(&make(&zeros), data)).unwrap();
        assert!(extract_xar(&bad, &dir.join("out-bad")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verifies_xar_md5_checksums() {
        let data = b"md5 verified";
        let digest = md5_hex(data);
        let toc = format!(
            r#"<xar><toc><checksum style="md5"><offset>0</offset><size>16</size></checksum>
            <file><name>data.txt</name><type>file</type><data>
            <length>{}</length><offset>16</offset><size>{}</size>
            <encoding style="application/octet-stream"/>
            <archived-checksum style="md5">{}</archived-checksum>
            <extracted-checksum style="md5">{}</extracted-checksum>
            </data></file></toc></xar>"#,
            data.len(),
            data.len(),
            digest,
            digest
        );
        let compressed = zlib(toc.as_bytes());
        let mut heap = md5::Md5::new();
        sha1::Digest::update(&mut heap, &compressed);
        let mut bytes = sha1::Digest::finalize(heap).to_vec();
        bytes.extend_from_slice(data);
        let dir = temp_dir("md5");
        fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.pkg");
        fs::write(&good, xar_bytes_with_checksum(&toc, &bytes, 2)).unwrap();
        assert!(extract_xar(&good, &dir.join("out-good")).is_ok());
        let mut corrupt = bytes;
        corrupt[0] ^= 0x01;
        let bad = dir.join("bad.pkg");
        fs::write(&bad, xar_bytes_with_checksum(&toc, &corrupt, 2)).unwrap();
        assert!(extract_xar(&bad, &dir.join("out-bad")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verifies_xar_toc_digest() {
        let data = b"toc digest content";
        let toc = format!(
            r#"<xar><toc><checksum style="sha1"><offset>0</offset><size>20</size></checksum>
            <file><name>data.txt</name><type>file</type><data>
            <length>{}</length><offset>20</offset><size>{}</size>
            <encoding style="application/octet-stream"/></data></file></toc></xar>"#,
            data.len(),
            data.len()
        );
        let compressed = zlib(toc.as_bytes());
        let mut heap = sha1_bytes(&compressed);
        heap.extend_from_slice(data);

        let dir = temp_dir("toc-checksum");
        fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.pkg");
        fs::write(&good, xar_bytes_with_checksum(&toc, &heap, 1)).unwrap();
        assert!(extract_xar(&good, &dir.join("out-good")).is_ok());

        let mut corrupt = heap;
        corrupt[0] ^= 0xff;
        let bad = dir.join("bad.pkg");
        fs::write(&bad, xar_bytes_with_checksum(&toc, &corrupt, 1)).unwrap();
        assert!(extract_xar(&bad, &dir.join("out-bad")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_and_selectively_extracts_xar_entries() {
        let one = b"one";
        let two = b"two";
        let heap = [one.as_slice(), two.as_slice()].concat();
        let toc = r#"<xar><toc>
            <file><name>keep.txt</name><type>file</type><data><length>3</length><offset>0</offset><size>3</size><encoding style="application/octet-stream"/></data></file>
            <file><name>skip.txt</name><type>file</type><data><length>3</length><offset>3</offset><size>3</size><encoding style="application/octet-stream"/></data></file>
            </toc></xar>"#;
        let dir = temp_dir("selective");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("select.pkg");
        fs::write(&archive, xar_bytes(toc, &heap)).unwrap();
        let entries = list_xar(&archive).unwrap();
        assert_eq!(entries, vec!["keep.txt", "skip.txt"]);
        let dest = dir.join("out");
        let files = extract_xar_selected(&archive, &dest, |rel| rel == "keep.txt").unwrap();
        assert_eq!(files, vec!["keep.txt"]);
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), one);
        assert!(!dest.join("skip.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xar_empty_files_and_extended_attributes_are_not_confused() {
        let toc = r#"<xar><toc>
            <file><name>empty.txt</name><type>file</type></file>
            <file><name>withxattr-wrapper</name><mode>755</mode><type>file</type>
              <data><length>5</length><offset>0</offset><size>5</size>
              <encoding style="application/octet-stream"/></data>
              <ea id="1"><name>xattr-name</name>
                <data><length>5</length><offset>5</offset><size>5</size>
                <encoding style="application/octet-stream"/></data>
              </ea>
            </file>
            </toc></xar>"#;
        let dir = temp_dir("xar-xattr");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("xattr.pkg");
        fs::write(&archive, xar_bytes(toc, b"valuexattr")).unwrap();
        let dest = dir.join("out");
        let files = extract_xar(&archive, &dest).unwrap();
        assert_eq!(files, vec!["empty.txt", "withxattr-wrapper"]);
        assert!(fs::read(dest.join("empty.txt")).unwrap().is_empty());
        assert_eq!(fs::read(dest.join("withxattr-wrapper")).unwrap(), b"value");
        assert!(!dest.join("xattr-name").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dest.join("withxattr-wrapper"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn restores_xar_file_and_directory_permissions() {
        let toc = r#"<xar><toc>
            <file><name>dir</name><mode>0750</mode><type>directory</type>
              <file><name>tool</name><mode>0755</mode><type>file</type>
                <data><length>5</length><offset>0</offset><size>5</size>
                <encoding style="application/octet-stream"/></data></file>
              <file><name>readme</name><mode>0640</mode><type>file</type>
                <data><length>4</length><offset>5</offset><size>4</size>
                <encoding style="application/octet-stream"/></data></file>
            </file></toc></xar>"#;
        let dir = temp_dir("xar-modes");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("modes.pkg");
        fs::write(&archive, xar_bytes(toc, b"tool!read")).unwrap();
        let dest = dir.join("out");
        extract_xar(&archive, &dest).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dest.join("dir")), 0o750);
            assert_eq!(mode(&dest.join("dir/tool")), 0o755);
            assert_eq!(mode(&dest.join("dir/readme")), 0o640);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_xar_hardlinks() {
        let data = b"shared xar";
        let toc = format!(
            r#"<xar><toc>
            <file id="2"><name>link.txt</name><type link="1">hardlink</type></file>
            <file id="1"><name>orig.txt</name><type link="original">hardlink</type>
            <data><length>{}</length><offset>0</offset><size>{}</size>
            <encoding style="application/octet-stream"/></data></file>
            </toc></xar>"#,
            data.len(),
            data.len()
        );
        let dir = temp_dir("xar-hardlinks");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("links.pkg");
        fs::write(&archive, xar_bytes(&toc, data)).unwrap();
        let dest = dir.join("out");
        let files = extract_xar(&archive, &dest).unwrap();
        for name in ["orig.txt", "link.txt"] {
            assert_eq!(fs::read(dest.join(name)).unwrap(), data);
            assert!(files.iter().any(|file| file == name), "{files:?}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(
                fs::metadata(dest.join("orig.txt")).unwrap().ino(),
                fs::metadata(dest.join("link.txt")).unwrap().ino()
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_payload_accepts_xz_cpio() {
        let archive = cpio_archive(&[("./xz-tool", 0o100000 | 0o755, b"xz tool")]);
        let mut compressed = Vec::new();
        lzma_rs::xz_compress(&mut BufReader::new(&archive[..]), &mut compressed).unwrap();
        let dir = temp_dir("payload-xz");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, compressed).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["xz-tool"]);
        assert_eq!(fs::read(dest.join("xz-tool")).unwrap(), b"xz tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dest.join("xz-tool"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        assert_eq!(
            fs::read_dir(&dir)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".idunn-payload-"))
                .count(),
            0
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_payload_accepts_bzip2_cpio() {
        use bzip2::Compression;
        use bzip2::write::BzEncoder;
        let archive = cpio_archive(&[("./tool", 0o100000 | 0o755, b"bzip2 tool")]);
        let mut encoder = BzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&archive).unwrap();
        let compressed = encoder.finish().unwrap();
        let dir = temp_dir("payload-bzip2");
        fs::create_dir_all(&dir).unwrap();
        let payload = dir.join("Payload");
        fs::write(&payload, compressed).unwrap();
        let dest = dir.join("out");
        let files = extract_payload(&payload, &dest).unwrap();
        assert_eq!(files, vec!["tool"]);
        assert_eq!(fs::read(dest.join("tool")).unwrap(), b"bzip2 tool");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dest.join("tool"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_cpio_file_and_directory_permissions() {
        let archive = cpio_archive(&[
            ("./bin", 0o040000 | 0o750, b""),
            ("./bin/tool", 0o100000 | 0o755, b"#!/bin/sh\n"),
            ("./docs", 0o040000 | 0o755, b""),
            ("./docs/readme.txt", 0o100000 | 0o640, b"readme"),
        ]);
        let dir = temp_dir("cpio-modes");
        let dest = dir.join("out");
        extract_cpio(&archive[..], &dest).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dest.join("bin")), 0o750);
            assert_eq!(mode(&dest.join("bin/tool")), 0o755);
            assert_eq!(mode(&dest.join("docs")), 0o755);
            assert_eq!(mode(&dest.join("docs/readme.txt")), 0o640);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_xar_xz_and_lzma_entries() {
        let data = b"stream xz and lzma data";
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut BufReader::new(data.as_slice()), &mut xz).unwrap();
        let mut lzma = Vec::new();
        lzma_rs::lzma_compress(&mut BufReader::new(data.as_slice()), &mut lzma).unwrap();
        let mut heap = xz.clone();
        heap.extend_from_slice(&lzma);
        let toc = format!(
            r#"<xar><toc>
            <file><name>a.xz</name><type>file</type><data>
            <length>{}</length><offset>0</offset><size>{}</size>
            <encoding style="application/x-xz"/></data></file>
            <file><name>b.lzma</name><type>file</type><data>
            <length>{}</length><offset>{}</offset><size>{}</size>
            <encoding style="application/x-lzma"/></data></file>
            </toc></xar>"#,
            xz.len(),
            data.len(),
            lzma.len(),
            xz.len(),
            data.len()
        );
        let dir = temp_dir("xar-xz-lzma");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("compressed.pkg");
        fs::write(&archive, xar_bytes(&toc, &heap)).unwrap();
        let dest = dir.join("out");
        extract_xar(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest.join("a.xz")).unwrap(), data);
        assert_eq!(fs::read(dest.join("b.lzma")).unwrap(), data);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_xar_symlink_after_files() {
        let toc = r#"<xar><toc>
            <file><name>target.txt</name><type>file</type><data>
            <length>7</length><offset>0</offset><size>7</size>
            <encoding style="application/octet-stream"/></data></file>
            <file><name>link.txt</name><type>symlink</type>
            <link type="file">target.txt</link></file>
            </toc></xar>"#;
        let dir = temp_dir("xar-symlink");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("symlink.pkg");
        fs::write(&archive, xar_bytes(toc, b"payload")).unwrap();
        let dest = dir.join("out");
        let files = extract_xar(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest.join("target.txt")).unwrap(), b"payload");
        assert!(files.iter().any(|file| file == "link.txt"), "{files:?}");
        #[cfg(unix)]
        assert_eq!(
            fs::read_link(dest.join("link.txt")).unwrap(),
            std::path::PathBuf::from("target.txt")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_xar_bzip2_entry() {
        use bzip2::Compression;
        use bzip2::write::BzEncoder;
        let data = b"bzip2 xar payload";
        let mut encoder = BzEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(data).unwrap();
        let compressed = encoder.finish().unwrap();
        let toc = format!(
            r#"<xar><toc><file><name>bzip.txt</name><type>file</type><data>
            <length>{}</length><offset>0</offset><size>{}</size>
            <encoding style="application/x-bzip2"/>
            <archived-checksum style="sha1">{}</archived-checksum>
            <extracted-checksum style="sha1">{}</extracted-checksum>
            </data></file></toc></xar>"#,
            compressed.len(),
            data.len(),
            sha1_bytes(&compressed)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            sha1_bytes(data)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        );
        let dir = temp_dir("xar-bzip2");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("bzip.pkg");
        fs::write(&archive, xar_bytes(&toc, &compressed)).unwrap();
        let dest = dir.join("out");
        extract_xar(&archive, &dest).unwrap();
        assert_eq!(fs::read(dest.join("bzip.txt")).unwrap(), data);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_raw_zlib_and_nested_entries() {
        let hello = b"hello world";
        let nested = b"compressed content";
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(nested).unwrap();
        let nested_z = encoder.finish().unwrap();
        let mut heap = Vec::new();
        heap.extend_from_slice(hello);
        heap.extend_from_slice(&nested_z);
        let toc = format!(
            r#"<xar><toc>
            <file><name>hello.txt</name><type>file</type><data>
            <length>{}</length><offset>0</offset><size>{}</size>
            <encoding style="application/octet-stream"/></data></file>
            <file><name>dir</name><type>directory</type>
            <file><name>nested.txt</name><type>file</type><data>
            <length>{}</length><offset>{}</offset><size>{}</size>
            <encoding style="application/x-gzip"/></data></file>
            </file></toc></xar>"#,
            hello.len(),
            hello.len(),
            nested_z.len(),
            hello.len(),
            nested.len()
        );
        let dir = temp_dir("extract");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("installer.pkg");
        fs::write(&archive, xar_bytes(&toc, &heap)).unwrap();
        let dest = dir.join("out");

        let files = extract_xar(&archive, &dest).unwrap();
        assert!(files.contains(&"hello.txt".to_string()));
        assert!(files.contains(&"dir/nested.txt".to_string()), "{files:?}");
        assert_eq!(fs::read(dest.join("hello.txt")).unwrap(), hello);
        assert_eq!(fs::read(dest.join("dir/nested.txt")).unwrap(), nested);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_traversal() {
        let toc = r#"<xar><toc><file><name>../escape.txt</name><type>file</type>
            <data><length>3</length><offset>0</offset><size>3</size>
            <encoding style="application/octet-stream"/></data></file></toc></xar>"#;
        let dir = temp_dir("traversal");
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("evil.pkg");
        fs::write(&archive, xar_bytes(toc, b"bad")).unwrap();
        assert!(extract_xar(&archive, &dir.join("out")).is_err());
        assert!(!dir.join("escape.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pbzx_decompresses_raw_and_xz_chunks() {
        let first = b"raw bytes";
        let second = b"xz compressed bytes xz compressed bytes xz compressed bytes";
        let mut xz = Vec::new();
        lzma_rs::xz_compress(&mut BufReader::new(second.as_slice()), &mut xz).unwrap();
        let mut archive = b"pbzx".to_vec();
        archive.extend_from_slice(&0x100000_u64.to_be_bytes());
        archive.extend_from_slice(&(first.len() as u64).to_be_bytes());
        archive.extend_from_slice(&(first.len() as u64).to_be_bytes());
        archive.extend_from_slice(first);
        archive.extend_from_slice(&(second.len() as u64).to_be_bytes());
        archive.extend_from_slice(&(xz.len() as u64).to_be_bytes());
        archive.extend_from_slice(&xz);

        let mut out = Vec::new();
        let total = pbzx_decompress(&archive[..], &mut out).unwrap();
        assert_eq!(total, (first.len() + second.len()) as u64);
        let mut expected = first.to_vec();
        expected.extend_from_slice(second);
        assert_eq!(out, expected);
    }
}

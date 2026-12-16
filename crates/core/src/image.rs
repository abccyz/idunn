// SPDX-License-Identifier: GPL-3.0-or-later

//! macOS installer images: query Apple's Software Update catalog, pick the
//! product matching the target's architecture and release.

use std::cmp::Ordering;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use flate2::read::GzDecoder;
use plist::Value;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::platform::Arch;
use crate::targets::Target;

/// Apple's combined software update catalog covering current macOS releases.
///
/// The release list at the front of the file name grows with new macOS
/// versions (this one covers macOS 26 and later); the tail is historical.
pub const CATALOG_URL: &str = "https://swscan.apple.com/content/catalogs/others/index-26-15-14-13-12-10.16-10.15-10.14-10.13-10.12-10.11-10.10-10.9-mountainlion-lion-snowleopard-leopard.merged-1.sucatalog.gz";

#[derive(Debug)]
pub enum ImageError {
    Http(String),
    Format(String),
    Io(std::io::Error),
    Unsupported(String),
    NoMatch(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageError::Http(message) => write!(f, "网络请求失败：{message}"),
            ImageError::Format(message) => write!(f, "目录格式错误：{message}"),
            ImageError::Io(error) => write!(f, "读写失败：{error}"),
            ImageError::Unsupported(message) => write!(f, "不支持：{message}"),
            ImageError::NoMatch(message) => write!(f, "没有匹配的镜像：{message}"),
        }
    }
}

impl std::error::Error for ImageError {}

impl From<std::io::Error> for ImageError {
    fn from(error: std::io::Error) -> Self {
        ImageError::Io(error)
    }
}

fn http_error(error: ureq::Error) -> ImageError {
    ImageError::Http(error.to_string())
}

/// A catalog product that ships an `InstallAssistant.pkg`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProductCandidate {
    pub product_id: String,
    /// English `.dist` describing the product (title, version, supported devices).
    pub dist_url: String,
    pub package_url: String,
    pub size_bytes: u64,
    /// SHA-1 of the package as published in the catalog.
    pub sha1: Option<String>,
}

/// A resolved macOS installer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Installer {
    pub product_id: String,
    pub title: String,
    pub version: String,
    pub build: String,
    pub package_url: String,
    pub size_bytes: u64,
    pub sha1: Option<String>,
    /// The distribution accepts the x86_64 virtual machine device (`VMM-x86_64`).
    pub supports_x86_64_vm: bool,
}

/// Parses the catalog plist and returns products that carry an
/// `InstallAssistant.pkg`.
pub fn parse_catalog(plist: &[u8]) -> Result<Vec<ProductCandidate>, ImageError> {
    let value = Value::from_reader(Cursor::new(plist))
        .map_err(|error| ImageError::Format(error.to_string()))?;
    let products = value
        .as_dictionary()
        .and_then(|dict| dict.get("Products"))
        .and_then(Value::as_dictionary)
        .ok_or_else(|| ImageError::Format("catalog has no Products dictionary".into()))?;

    let mut candidates = Vec::new();
    for (product_id, product) in products {
        let Some(product) = product.as_dictionary() else {
            continue;
        };
        let Some(packages) = product.get("Packages").and_then(Value::as_array) else {
            continue;
        };
        let Some(package) = packages
            .iter()
            .filter_map(Value::as_dictionary)
            .find(|package| {
                package
                    .get("URL")
                    .and_then(Value::as_string)
                    .is_some_and(|url| url.ends_with("/InstallAssistant.pkg"))
            })
        else {
            continue;
        };
        let Some(dist_url) = product
            .get("Distributions")
            .and_then(Value::as_dictionary)
            .and_then(|dict| dict.get("English"))
            .and_then(Value::as_string)
        else {
            continue;
        };
        let Some(package_url) = package.get("URL").and_then(Value::as_string) else {
            continue;
        };
        candidates.push(ProductCandidate {
            product_id: product_id.clone(),
            dist_url: dist_url.to_string(),
            package_url: package_url.to_string(),
            size_bytes: package
                .get("Size")
                .and_then(Value::as_unsigned_integer)
                .unwrap_or(0),
            sha1: package
                .get("Digest")
                .and_then(Value::as_string)
                .map(str::to_string),
        });
    }
    Ok(candidates)
}

/// Reads title, version, build and VM support out of a product `.dist`.
pub fn parse_dist(candidate: &ProductCandidate, dist: &str) -> Installer {
    Installer {
        product_id: candidate.product_id.clone(),
        title: between(dist, "<title>", "</title>")
            .unwrap_or_default()
            .to_string(),
        version: plist_string_after(dist, "VERSION")
            .unwrap_or_default()
            .to_string(),
        build: plist_string_after(dist, "BUILD")
            .unwrap_or_default()
            .to_string(),
        package_url: candidate.package_url.clone(),
        size_bytes: candidate.size_bytes,
        sha1: candidate.sha1.clone(),
        supports_x86_64_vm: dist.contains("VMM-x86_64"),
    }
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let start = text.find(start)? + start.len();
    let rest = &text[start..];
    let end = rest.find(end)?;
    Some(rest[..end].trim())
}

fn plist_string_after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("<key>{key}</key>");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let start = rest.find("<string>")? + "<string>".len();
    let rest = &rest[start..];
    let end = rest.find("</string>")?;
    Some(rest[..end].trim())
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let mut left = version_key(a);
    let mut right = version_key(b);
    let length = left.len().max(right.len());
    left.resize(length, 0);
    right.resize(length, 0);
    left.cmp(&right)
}

/// Picks the newest installer whose product supports a VM of the target's
/// architecture and whose version matches the target's major release.
pub fn select_installer(
    installers: &[Installer],
    target: &Target,
) -> Result<Installer, ImageError> {
    if target.arch != Arch::X86_64 {
        return Err(ImageError::Unsupported(format!(
            "{}：arm64 macOS 目标使用恢复镜像（IPSW），不走软件更新安装器目录",
            target.id
        )));
    }
    let prefix = format!("{}.", target.release);
    installers
        .iter()
        .filter(|installer| {
            installer.supports_x86_64_vm
                && installer.version.starts_with(&prefix)
                && !installer.title.is_empty()
        })
        .max_by(|a, b| compare_versions(&a.version, &b.version))
        .cloned()
        .ok_or_else(|| {
            ImageError::NoMatch(format!(
                "目录中没有支持 x86_64 虚拟机的 macOS {}.x 安装器",
                target.release
            ))
        })
}

fn tls_connector() -> Result<std::sync::Arc<ureq::native_tls::TlsConnector>, ImageError> {
    let connector = ureq::native_tls::TlsConnector::builder()
        .build()
        .map_err(|error| ImageError::Http(format!("初始化 TLS 连接器失败：{error}")))?;
    Ok(std::sync::Arc::new(connector))
}

fn agent() -> Result<ureq::Agent, ImageError> {
    Ok(ureq::AgentBuilder::new()
        .tls_connector(tls_connector()?)
        .timeout(Duration::from_secs(30))
        .build())
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String, ImageError> {
    let response = agent.get(url).call().map_err(http_error)?;
    response
        .into_string()
        .map_err(|error| ImageError::Http(error.to_string()))
}

fn retry_transient<T>(
    mut operation: impl FnMut() -> Result<T, ImageError>,
) -> Result<T, ImageError> {
    let mut last_error = None;
    for attempt in 0..3_u64 {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) => {
                last_error = Some(error);
                if attempt < 2 {
                    std::thread::sleep(Duration::from_millis(250 * (attempt + 1)));
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| ImageError::Format("瞬时请求重试未产生错误".into())))
}

fn fetch_text_retry(agent: &ureq::Agent, url: &str) -> Result<String, ImageError> {
    retry_transient(|| get_text(agent, url))
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// Verifies that the file at `path` matches the lowercase hex SHA-256
/// `expected`.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<(), ImageError> {
    use sha2::Digest as _;
    let mut reader = std::io::BufReader::new(File::open(path)?);
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected {
        return Err(ImageError::Format(format!(
            "SHA-256 校验失败：期望 {expected}，实际 {actual}"
        )));
    }
    Ok(())
}

/// One-shot HTTPS GET bounded to `cap` bytes, using the configured
/// native-tls connector and transient retries. The crate-level `ureq::get`
/// shortcut must not be used for these requests: with
/// `default-features = false` + `native-tls` the default agent carries no
/// TLS connector, so every HTTPS shortcut call fails with "no TLS backend
/// is configured".
pub fn fetch_bytes(url: &str, cap: u64) -> Result<Vec<u8>, ImageError> {
    let agent = agent()?;
    retry_transient(|| {
        let response = agent.get(url).call().map_err(http_error)?;
        let mut bytes = Vec::new();
        response.into_reader().take(cap).read_to_end(&mut bytes)?;
        Ok(bytes)
    })
}

/// Downloads and parses Apple's software update catalog.
pub fn fetch_catalog() -> Result<Vec<ProductCandidate>, ImageError> {
    let agent = agent()?;
    let response = retry_transient(|| agent.get(CATALOG_URL).call().map_err(http_error))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(128 * 1024 * 1024)
        .read_to_end(&mut bytes)?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoded = Vec::new();
        GzDecoder::new(&bytes[..]).read_to_end(&mut decoded)?;
        bytes = decoded;
    }
    parse_catalog(&bytes)
}

/// Fetches the `.dist` of every candidate (bounded concurrency) and returns
/// the installers that could be resolved.
pub fn fetch_installers(candidates: &[ProductCandidate]) -> Vec<Installer> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let threads = 8.min(candidates.len());
    let chunk = candidates.len().div_ceil(threads).max(1);
    let collected = Mutex::new(Vec::with_capacity(candidates.len()));
    std::thread::scope(|scope| {
        for batch in candidates.chunks(chunk) {
            let collected = &collected;
            scope.spawn(move || {
                let Ok(agent) = agent() else {
                    return;
                };
                let mut local = Vec::new();
                for candidate in batch {
                    if let Ok(dist) = fetch_text_retry(&agent, &candidate.dist_url) {
                        local.push(parse_dist(candidate, &dist));
                    }
                }
                collected.lock().unwrap().extend(local);
            });
        }
    });
    collected
        .into_inner()
        .map_err(|poisoned| poisoned.into_inner())
        .unwrap_or_default()
}

/// Downloads `url` to `dest`, resuming from a `.part` file when present, and
/// verifies the SHA-1 published in the catalog before exposing `dest`.
pub fn download(
    url: &str,
    dest: &Path,
    sha1: Option<&str>,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), ImageError> {
    download_with(url, dest, sha1, &[], on_progress)
}

/// Like [`download`], with extra request headers (cookies for Apple's
/// recovery asset servers).
pub fn download_with(
    url: &str,
    dest: &Path,
    sha1: Option<&str>,
    headers: &[(&str, &str)],
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), ImageError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = partial_path(dest);
    let agent = ureq::AgentBuilder::new()
        .tls_connector(tls_connector()?)
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .build();

    let mut last_error = None;
    for _ in 0..4 {
        match fetch_into(&agent, url, &part, headers, &mut on_progress) {
            Ok(()) => {
                last_error = None;
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(error) = last_error {
        return Err(error);
    }

    verify_sha1(&part, sha1)?;
    fs::rename(&part, dest)?;
    Ok(())
}

pub fn partial_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Size of one Range request. Long single responses can be cut short by a
/// CDN or an intermediary; bounded windows keep progress resumable within a
/// single call.
const RANGE_WINDOW: u64 = 16 * 1024 * 1024;

fn fetch_into(
    agent: &ureq::Agent,
    url: &str,
    part: &Path,
    headers: &[(&str, &str)],
    on_progress: &mut impl FnMut(u64, Option<u64>),
) -> Result<(), ImageError> {
    let mut offset = fs::metadata(part).map(|meta| meta.len()).unwrap_or(0);
    let mut total: Option<u64> = None;
    let mut stalled = 0u32;
    loop {
        let mut request = agent.get(url);
        for (name, value) in headers {
            request = request.set(name, value);
        }
        let window_end = offset.saturating_add(RANGE_WINDOW).saturating_sub(1);
        let response = match request
            .set("Range", &format!("bytes={offset}-{window_end}"))
            .call()
        {
            Ok(response) => response,
            Err(ureq::Error::Status(416, _)) => {
                if total.is_some_and(|total| offset < total) {
                    return Err(ImageError::Http(format!(
                        "服务器在 {offset} 字节处拒绝续传"
                    )));
                }
                return Ok(());
            }
            Err(error) => return Err(http_error(error)),
        };
        let resuming = response.status() == 206;
        if !resuming && offset > 0 {
            // The server ignored Range: start over rather than appending twice.
            File::create(part)?;
            offset = 0;
        }
        total = total_size(&response, if resuming { offset } else { 0 }).or(total);

        let mut file = OpenOptions::new().create(true).append(true).open(part)?;
        let mut reader = response.into_reader();
        let mut buffer = vec![0u8; 256 * 1024];
        let mut written = 0u64;
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    file.write_all(&buffer[..read])?;
                    written += read as u64;
                    offset += read as u64;
                    on_progress(offset, total);
                }
                // A truncated window is recoverable: request the rest below.
                Err(_) if resuming => break,
                Err(error) => return Err(ImageError::Io(error)),
            }
        }
        file.flush()?;

        if !resuming {
            return Ok(());
        }
        if total.is_some_and(|total| offset >= total) {
            return Ok(());
        }
        if written == 0 {
            stalled += 1;
            if stalled >= 4 {
                return Err(ImageError::Http(format!("下载在 {offset} 字节处停滞")));
            }
        } else {
            stalled = 0;
        }
    }
}

fn total_size(response: &ureq::Response, offset: u64) -> Option<u64> {
    if response.status() == 206 {
        if let Some(range) = response.header("content-range")
            && let Some(total) = range.rsplit('/').next().and_then(|t| t.parse::<u64>().ok())
        {
            return Some(total);
        }
        return response
            .header("content-length")
            .and_then(|length| length.parse::<u64>().ok())
            .map(|length| length + offset);
    }
    response
        .header("content-length")
        .and_then(|length| length.parse::<u64>().ok())
}

fn verify_sha1(path: &Path, expected: Option<&str>) -> Result<(), ImageError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let mut file = File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(ImageError::Format(format!(
            "SHA-1 校验失败：期望 {expected}，实际 {actual}"
        )));
    }
    Ok(())
}

/// The whole lookup: catalog -> installers -> newest match for the target.
pub fn latest_installer(target: &Target) -> Result<Installer, ImageError> {
    let candidates = fetch_catalog()?;
    let installers = fetch_installers(&candidates);
    select_installer(&installers, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CATALOG: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Products</key><dict>
  <key>001</key><dict>
    <key>Packages</key><array>
      <dict>
        <key>URL</key><string>https://example.invalid/001/InstallAssistant.pkg</string>
        <key>Size</key><integer>123</integer>
        <key>Digest</key><string>aaaa</string>
      </dict>
    </array>
    <key>Distributions</key><dict>
      <key>English</key><string>https://example.invalid/001/dist</string>
    </dict>
  </dict>
  <key>002</key><dict>
    <key>Packages</key><array>
      <dict><key>URL</key><string>https://example.invalid/002/InstallInfo.plist</string></dict>
    </array>
    <key>Distributions</key><dict>
      <key>English</key><string>https://example.invalid/002/dist</string>
    </dict>
  </dict>
</dict></dict></plist>"#;

    const DIST: &str = r#"<installer-gui-script minSpecVersion="2">
  <title>macOS Example</title>
  <auxinfo><dict>
    <key>BUILD</key><string>25G1</string>
    <key>VERSION</key><string>26.0</string>
  </dict></auxinfo>
  var supportedDeviceIDs = ['J316cAP', 'VMM-x86_64'];
</installer-gui-script>"#;

    fn candidate(id: &str) -> ProductCandidate {
        ProductCandidate {
            product_id: id.to_string(),
            dist_url: format!("https://example.invalid/{id}/dist"),
            package_url: format!("https://example.invalid/{id}/InstallAssistant.pkg"),
            size_bytes: 123,
            sha1: Some("aaaa".to_string()),
        }
    }

    fn installer(version: &str, supports_x86_64_vm: bool) -> Installer {
        Installer {
            product_id: format!("p-{version}"),
            title: "macOS".to_string(),
            version: version.to_string(),
            build: "build".to_string(),
            package_url: "https://example.invalid/InstallAssistant.pkg".to_string(),
            size_bytes: 123,
            sha1: None,
            supports_x86_64_vm,
        }
    }

    fn target(id: &str) -> Target {
        *crate::targets::TARGETS.iter().find(|t| t.id == id).unwrap()
    }

    #[test]
    fn catalog_yields_only_install_assistant_products() {
        let candidates = parse_catalog(CATALOG.as_bytes()).unwrap();
        assert_eq!(candidates.len(), 1);
        let candidate = &candidates[0];
        assert_eq!(candidate.product_id, "001");
        assert_eq!(candidate.size_bytes, 123);
        assert_eq!(candidate.sha1.as_deref(), Some("aaaa"));
        assert!(candidate.package_url.ends_with("InstallAssistant.pkg"));
        assert_eq!(candidate.dist_url, "https://example.invalid/001/dist");
    }

    #[test]
    fn dist_yields_title_version_build_and_vm_support() {
        let installer = parse_dist(&candidate("001"), DIST);
        assert_eq!(installer.title, "macOS Example");
        assert_eq!(installer.version, "26.0");
        assert_eq!(installer.build, "25G1");
        assert!(installer.supports_x86_64_vm);
        assert_eq!(
            installer.package_url,
            "https://example.invalid/001/InstallAssistant.pkg"
        );
    }

    #[test]
    fn dist_without_vm_device_does_not_support_x86_64_vm() {
        let dist = DIST.replace("'VMM-x86_64'", "");
        assert!(!parse_dist(&candidate("001"), &dist).supports_x86_64_vm);
    }

    #[test]
    fn selects_newest_matching_release_and_architecture() {
        let installers = vec![
            installer("26.0", true),
            installer("26.7.4", true),
            installer("26.8", false), // no x86_64 VM support
            installer("27.2", true),  // wrong release
        ];
        let chosen = select_installer(&installers, &target("macos-26-x86_64")).unwrap();
        assert_eq!(chosen.version, "26.7.4");
    }

    #[test]
    fn arm_target_uses_restore_images_not_the_installer_catalog() {
        let installers = vec![installer("26.7.4", true)];
        match select_installer(&installers, &target("macos-26-arm64")) {
            Err(ImageError::Unsupported(message)) => assert!(message.contains("IPSW")),
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn no_match_is_reported() {
        let installers = vec![installer("26.0", false)];
        assert!(matches!(
            select_installer(&installers, &target("macos-26-x86_64")),
            Err(ImageError::NoMatch(_))
        ));
    }

    #[test]
    fn version_comparison_is_numeric_and_pads_zeros() {
        assert_eq!(compare_versions("26.7.4", "26.7.10"), Ordering::Less);
        assert_eq!(compare_versions("26.7", "26.7.0"), Ordering::Equal);
        assert_eq!(compare_versions("27.0", "26.9.9"), Ordering::Greater);
    }

    use sha1::{Digest, Sha1};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    fn sha1_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha1::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }

    struct Server {
        url: String,
        ranges: Arc<Mutex<Vec<Option<u64>>>>,
        join: thread::JoinHandle<()>,
    }

    fn serve(blob: Vec<u8>, requests: usize, honor_range: bool) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let seen = ranges.clone();
        let join = thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut range = None;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = header.strip_prefix("Range: bytes=") {
                        let start = value.trim().split('-').next().unwrap();
                        range = Some(start.parse::<u64>().unwrap());
                    }
                }
                seen.lock().unwrap().push(range);
                let offset = if honor_range {
                    range.unwrap_or(0) as usize
                } else {
                    0
                };
                if honor_range && range.is_some() && offset >= blob.len() {
                    write!(
                        stream,
                        "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                let body = &blob[offset.min(blob.len())..];
                if offset > 0 {
                    write!(
                        stream,
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                        body.len(),
                        offset,
                        blob.len() - 1,
                        blob.len()
                    )
                    .unwrap();
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                }
                stream.write_all(body).unwrap();
                stream.flush().unwrap();
            }
        });
        Server {
            url: format!("http://{address}/blob"),
            ranges,
            join,
        }
    }

    fn temp_dir(name: &str) -> crate::test_support::TestDir {
        let dir = crate::test_support::TestDir::new(&format!("test-{name}"));
        let _ = fs::remove_dir_all(&*dir);
        fs::create_dir_all(&*dir).unwrap();
        dir
    }

    #[test]
    fn download_writes_file_and_reports_progress() {
        let blob = b"macOS installer fixture".to_vec();
        let server = serve(blob.clone(), 1, true);
        let dir = temp_dir("download");
        let dest = dir.join("InstallAssistant.pkg");
        let mut progress = Vec::new();
        download(&server.url, &dest, Some(&sha1_hex(&blob)), |done, total| {
            progress.push((done, total))
        })
        .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), blob);
        assert!(!dest.with_file_name("InstallAssistant.pkg.part").exists());
        assert_eq!(
            progress.last(),
            Some(&(blob.len() as u64, Some(blob.len() as u64)))
        );
        server.join.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_resumes_from_partial_file() {
        let blob = b"0123456789abcdef".to_vec();
        let server = serve(blob.clone(), 1, true);
        let dir = temp_dir("resume");
        let dest = dir.join("disk.img");
        let part = dir.join("disk.img.part");
        fs::write(&part, &blob[..5]).unwrap();
        download(&server.url, &dest, Some(&sha1_hex(&blob)), |_, _| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), blob);
        server.join.join().unwrap();
        assert_eq!(server.ranges.lock().unwrap().as_slice(), &[Some(5)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_restarts_when_server_ignores_range() {
        let blob = b"abcdefghij".to_vec();
        let server = serve(blob.clone(), 1, false);
        let dir = temp_dir("restart");
        let dest = dir.join("disk.img");
        fs::write(dir.join("disk.img.part"), b"abc").unwrap();
        download(&server.url, &dest, Some(&sha1_hex(&blob)), |_, _| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), blob);
        server.join.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_rejects_bad_checksum() {
        let blob = b"payload".to_vec();
        let server = serve(blob.clone(), 1, true);
        let dir = temp_dir("checksum");
        let dest = dir.join("disk.img");
        let result = download(
            &server.url,
            &dest,
            Some("0000000000000000000000000000000000000000"),
            |_, _| {},
        );
        server.join.join().unwrap();
        assert!(matches!(result, Err(ImageError::Format(_))));
        assert!(!dest.exists());
        assert!(dest.with_file_name("disk.img.part").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tls_agent_can_be_constructed() {
        assert!(agent().is_ok());
    }

    #[test]
    fn transient_text_failure_is_retried() {
        let calls = std::cell::Cell::new(0);
        let result = retry_transient(|| {
            let next = calls.get() + 1;
            calls.set(next);
            if next < 3 {
                Err(ImageError::Http("transient".into()))
            } else {
                Ok(next)
            }
        });
        assert_eq!(result.unwrap(), 3);
        assert_eq!(calls.get(), 3);
    }

    #[test]
    #[ignore = "talks to Apple's real software update catalog"]
    fn live_catalog_selects_tahoe_x86_64() {
        let candidates = fetch_catalog().unwrap();
        assert!(!candidates.is_empty(), "no installer products in catalog");
        let installers = fetch_installers(&candidates);
        assert!(!installers.is_empty(), "no .dist could be parsed");
        let chosen = select_installer(&installers, &target("macos-26-x86_64")).unwrap();
        println!(
            "chosen: {} {} ({}) {} bytes, sha1 {:?}",
            chosen.title, chosen.version, chosen.build, chosen.size_bytes, chosen.sha1
        );
        assert!(chosen.version.starts_with("26."));
        assert!(chosen.supports_x86_64_vm);
    }
}

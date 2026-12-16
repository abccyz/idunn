// SPDX-License-Identifier: GPL-3.0-or-later

//! Apple recovery images: the network recovery payload used to boot an
//! installer in QEMU (the same protocol OpenCore's macrecovery speaks).
//!
//! Flow: GET osrecovery.apple.com for a session cookie, POST a recovery image
//! request (board id, MLB placeholder, os type), receive signed asset links,
//! then download the chunklist and the disk image and verify the image's
//! chunks against the chunklist.

use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::image::{ImageError, download_with};
use crate::paths;
use crate::targets::Target;

/// Apple EFI ROM RSA-2048 public key (e = 65537), as published in OpenCorePkg's
/// `Utilities/macrecovery/macrecovery.py` (BSD-3-Clause). Used only to verify
/// the chunklist signature.
const APPLE_EFI_ROM_PUBLIC_KEY: &str = "C3E748CAD9CD384329E10E25A91E43E1A762FF529ADE578C935BDDF9B13F2179D4855E6FC89E9E29CA12517D17DFA1EDCE0BEBF0EA7B461FFE61D94E2BDF72C196F89ACD3536B644064014DAE25A15DB6BB0852ECBD120916318D1CCDEA3C84C92ED743FC176D0BACA920D3FCF3158AFF731F88CE0623182A8ED67E650515F75745909F07D415F55FC15A35654D118C55A462D37A3ACDA08612F3F3F6571761EFCCBCC299AEE99B3A4FD6212CCFFF5EF37A2C334E871191F7E1C31960E010A54E86FA3F62E6D6905E1CD57732410A3EB0C6B4DEFDABE9F59BF1618758C751CD56CEF851D1C0EAA1C558E37AC108DA9089863D20E2E7E4BF475EC66FE6B3EFDCF";

const ORIGIN: &str = "http://osrecovery.apple.com";

const USER_AGENT: &str = "InternetRecovery/1.0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryInfo {
    /// Product description, e.g. "macOS 26.7.4".
    pub product: String,
    pub image_url: String,
    pub image_hash: Option<String>,
    /// Asset token cookie for the image download.
    pub image_session: String,
    pub chunklist_url: String,
    pub chunklist_hash: Option<String>,
    /// Asset token cookie for the chunklist download.
    pub chunklist_session: String,
}

#[derive(Debug, Clone)]
pub struct RecoveryImage {
    pub info: RecoveryInfo,
    pub image: PathBuf,
    pub chunklist: PathBuf,
}

pub struct RecoveryClient {
    agent: ureq::Agent,
}

impl Default for RecoveryClient {
    fn default() -> Self {
        Self::new()
    }
}

impl RecoveryClient {
    pub fn new() -> Self {
        RecoveryClient {
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(20))
                .timeout_read(Duration::from_secs(60))
                .build(),
        }
    }

    fn session(&self) -> Result<String, ImageError> {
        let response = self
            .agent
            .get(ORIGIN)
            .set("User-Agent", USER_AGENT)
            .set("Connection", "close")
            .call()
            .map_err(|error| ImageError::Http(error.to_string()))?;
        for cookie in response.all("set-cookie") {
            for part in cookie.split(';') {
                if part.trim().starts_with("session=") {
                    // Keep the "session=" name: Apple expects it in the Cookie header.
                    return Ok(part.trim().to_string());
                }
            }
        }
        Err(ImageError::Http(
            "osrecovery 未返回 session cookie".to_string(),
        ))
    }

    fn image_info(
        &self,
        session: &str,
        board_id: &str,
        mlb: &str,
        os_type: &str,
    ) -> Result<RecoveryInfo, ImageError> {
        let body = format!(
            "cid={}\nsn={}\nbid={}\nk={}\nfg={}\nos={}",
            random_hex(16),
            mlb,
            board_id,
            random_hex(64),
            random_hex(64),
            os_type
        );
        let response = self
            .agent
            .post(&format!("{ORIGIN}/InstallationPayload/RecoveryImage"))
            .set("User-Agent", USER_AGENT)
            .set("Connection", "close")
            .set("Content-Type", "text/plain")
            .set("Cookie", session)
            .send_string(&body)
            .map_err(|error| ImageError::Http(error.to_string()))?;
        let text = response
            .into_string()
            .map_err(|error| ImageError::Http(error.to_string()))?;
        parse_info(&text)
    }

    /// Runs the whole recovery download into `out_dir`:
    /// `BaseSystem.chunklist` and `BaseSystem.dmg`, verified.
    pub fn fetch(
        &self,
        board_id: &str,
        mlb: &str,
        os_type: &str,
        out_dir: &Path,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<RecoveryImage, ImageError> {
        let session = self.session()?;
        let info = self.image_info(&session, board_id, mlb, os_type)?;
        fs::create_dir_all(out_dir)?;
        let chunklist = out_dir.join("BaseSystem.chunklist");
        let image = out_dir.join("BaseSystem.dmg");

        let chunklist_cookie = format!("AssetToken={}", info.chunklist_session);
        download_with(
            &info.chunklist_url,
            &chunklist,
            None,
            &[("User-Agent", USER_AGENT), ("Cookie", &chunklist_cookie)],
            |_, _| {},
        )?;
        let parsed = parse_chunklist(&fs::read(&chunklist)?)?;
        verify_chunklist_signature(&parsed)?;

        // A partial file from an earlier run must be intact up to its
        // complete chunks, or resuming would keep corruption forever.
        let part = crate::image::partial_path(&image);
        if part.is_file() && verify_prefix(&part, &parsed).is_err() {
            let _ = fs::remove_file(&part);
        }

        let image_cookie = format!("AssetToken={}", info.image_session);
        download_with(
            &info.image_url,
            &image,
            None,
            &[("User-Agent", USER_AGENT), ("Cookie", &image_cookie)],
            &mut on_progress,
        )?;
        verify_image(&image, &parsed)?;
        fs::write(
            out_dir.join("recovery.json"),
            serde_json::to_string_pretty(&info).unwrap_or_default(),
        )?;
        Ok(RecoveryImage {
            info,
            image,
            chunklist,
        })
    }
}

/// Downloads the recovery image for `target` into `out_dir`.
pub fn fetch_recovery(
    target: &Target,
    out_dir: &Path,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<RecoveryImage, ImageError> {
    let board = target.recovery_board.ok_or_else(|| {
        ImageError::Unsupported(format!(
            "{}：该目标通过 macOS 恢复镜像（IPSW）供应，不使用 osrecovery 的 x86_64 恢复镜像",
            target.id
        ))
    })?;
    RecoveryClient::new().fetch(board, "00000000000000000", "latest", out_dir, on_progress)
}

/// Returns a verified recovery image for `target`, reusing the per-user cache
/// (`images/<target>/`) when it is complete and intact, otherwise downloads it.
pub fn ensure_recovery(
    target: &Target,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<RecoveryImage, ImageError> {
    let dir = paths::image_dir(target.id);
    let image = dir.join("BaseSystem.dmg");
    let chunklist = dir.join("BaseSystem.chunklist");
    if image.is_file()
        && chunklist.is_file()
        && let (Ok(info_json), Ok(chunk_names)) = (
            fs::read_to_string(dir.join("recovery.json")),
            fs::read(&chunklist),
        )
        && let Ok(info) = serde_json::from_str::<RecoveryInfo>(&info_json)
        && let Ok(parsed) = parse_chunklist(&chunk_names)
        && verify_chunklist_signature(&parsed).is_ok()
        && verify_image(&image, &parsed).is_ok()
    {
        return Ok(RecoveryImage {
            info,
            image,
            chunklist,
        });
    }
    fetch_recovery(target, &dir, on_progress)
}

fn parse_info(text: &str) -> Result<RecoveryInfo, ImageError> {
    let mut product = None;
    let mut image_url = None;
    let mut image_hash = None;
    let mut image_session = None;
    let mut chunklist_url = None;
    let mut chunklist_hash = None;
    let mut chunklist_session = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        let value = value.trim().to_string();
        match key.trim() {
            "AP" => product = Some(value),
            "AU" => image_url = Some(value),
            "AH" => image_hash = Some(value),
            "AT" => image_session = Some(value),
            "CU" => chunklist_url = Some(value),
            "CH" => chunklist_hash = Some(value),
            "CT" => chunklist_session = Some(value),
            _ => {}
        }
    }
    Ok(RecoveryInfo {
        product: product.ok_or_else(|| ImageError::Format("osrecovery 响应缺少 AP".into()))?,
        image_url: image_url.ok_or_else(|| ImageError::Format("osrecovery 响应缺少 AU".into()))?,
        image_hash,
        image_session: image_session
            .ok_or_else(|| ImageError::Format("osrecovery 响应缺少 AT".into()))?,
        chunklist_url: chunklist_url
            .ok_or_else(|| ImageError::Format("osrecovery 响应缺少 CU".into()))?,
        chunklist_hash,
        chunklist_session: chunklist_session
            .ok_or_else(|| ImageError::Format("osrecovery 响应缺少 CT".into()))?,
    })
}

/// Random uppercase hex. Apple only requires arbitrary per-request IDs; this
/// avoids a dependency on a particular RNG.
fn random_hex(len: usize) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos ^ ((std::process::id() as u64) << 32) | 1;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push(
            char::from_digit((state & 0xf) as u32, 16)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub size: u32,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone)]
pub struct Chunklist {
    /// 1 = RSA signature present, 2 = bare digest stored.
    pub signature_method: u8,
    pub chunks: Vec<Chunk>,
    /// SHA-256 of the header and chunk table.
    pub digest: [u8; 32],
    pub signature: Vec<u8>,
}

const CHUNKLIST_HEADER: usize = 0x24;
const CHUNK_ENTRY: usize = 0x24;

/// Parses Apple's `CNKL` chunklist format and checks its internal layout.
pub fn parse_chunklist(bytes: &[u8]) -> Result<Chunklist, ImageError> {
    let invalid = |message: &str| ImageError::Format(message.to_string());
    if bytes.len() < CHUNKLIST_HEADER || &bytes[0..4] != b"CNKL" {
        return Err(invalid("chunklist 缺少 CNKL 头"));
    }
    let header_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let file_version = bytes[8];
    let chunk_method = bytes[9];
    let signature_method = bytes[10];
    let chunk_count = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
    let chunk_offset = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
    let signature_offset = u64::from_le_bytes(bytes[28..36].try_into().unwrap());

    if header_size as usize != CHUNKLIST_HEADER
        || file_version != 1
        || chunk_method != 1
        || chunk_offset as usize != CHUNKLIST_HEADER
    {
        return Err(invalid("chunklist 头字段不受支持"));
    }
    let expected_signature_offset = CHUNKLIST_HEADER as u64 + chunk_count * CHUNK_ENTRY as u64;
    if signature_offset != expected_signature_offset || bytes.len() < signature_offset as usize {
        return Err(invalid("chunklist 表长度与文件大小不符"));
    }
    let signature_len = match signature_method {
        1 => 256,
        2 => 32,
        _ => return Err(invalid("chunklist 签名方式不受支持")),
    };
    if bytes.len() != signature_offset as usize + signature_len {
        return Err(invalid("chunklist 签名长度不符"));
    }
    if chunk_count > 1_000_000 {
        return Err(invalid("chunklist 分块数异常"));
    }

    let mut chunks = Vec::with_capacity(chunk_count as usize);
    for index in 0..chunk_count as usize {
        let start = CHUNKLIST_HEADER + index * CHUNK_ENTRY;
        let size = u32::from_le_bytes(bytes[start..start + 4].try_into().unwrap());
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&bytes[start + 4..start + CHUNK_ENTRY]);
        chunks.push(Chunk { size, sha256 });
    }
    let digest: [u8; 32] = Sha256::digest(&bytes[..signature_offset as usize]).into();
    let signature = bytes[signature_offset as usize..].to_vec();
    Ok(Chunklist {
        signature_method,
        chunks,
        digest,
        signature,
    })
}

/// Builds the PKCS#1 v1.5 (SHA-256) encoded message the signature must
/// decrypt to.
fn digest_plaintext(digest: &[u8; 32]) -> Vec<u8> {
    const DIGEST_INFO: &[u8] = &[
        0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01,
        0x05, 0x00, 0x04, 0x20,
    ];
    let mut out = Vec::with_capacity(256);
    out.push(0x00);
    out.push(0x01);
    out.extend(std::iter::repeat_n(
        0xff,
        256 - DIGEST_INFO.len() - digest.len() - 3,
    ));
    out.push(0x00);
    out.extend_from_slice(DIGEST_INFO);
    out.extend_from_slice(digest);
    out
}

/// Verifies the chunklist RSA signature (signature method 1) against Apple's
/// public key. Method 2 only stores the digest and carries no signature.
pub fn verify_chunklist_signature(chunklist: &Chunklist) -> Result<(), ImageError> {
    if chunklist.signature_method != 1 {
        return Err(ImageError::Format(
            "chunklist 未携带 RSA 签名（仅存摘要）".to_string(),
        ));
    }
    if chunklist.signature.len() != 256 {
        return Err(ImageError::Format(
            "chunklist 签名长度不是 256 字节".to_string(),
        ));
    }
    let modulus = BigUint::parse_bytes(APPLE_EFI_ROM_PUBLIC_KEY.as_bytes(), 16)
        .ok_or_else(|| ImageError::Format("公钥常量解析失败".to_string()))?;
    let signature = BigUint::from_bytes_le(&chunklist.signature);
    let decrypted = signature.modpow(&BigUint::from(65537u32), &modulus);
    let expected = BigUint::from_bytes_be(&digest_plaintext(&chunklist.digest));
    if decrypted != expected {
        return Err(ImageError::Format("chunklist 签名校验失败".to_string()));
    }
    Ok(())
}

/// Verifies the complete chunks available at the start of `image` (for a
/// partially downloaded file) and returns how many bytes that prefix covers.
/// Stops silently at the first incomplete chunk.
pub fn verify_prefix(image: &Path, chunklist: &Chunklist) -> Result<u64, ImageError> {
    let length = fs::metadata(image)?.len();
    let mut file = fs::File::open(image)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut offset = 0u64;
    for (index, chunk) in chunklist.chunks.iter().enumerate() {
        if offset + chunk.size as u64 > length {
            break;
        }
        let mut hasher = Sha256::new();
        let mut remaining = chunk.size as usize;
        while remaining > 0 {
            let want = remaining.min(buffer.len());
            let read = file.read(&mut buffer[..want]).map_err(ImageError::Io)?;
            if read == 0 {
                return Err(ImageError::Format(format!(
                    "镜像在第 {} 个分块处提前结束",
                    index + 1
                )));
            }
            hasher.update(&buffer[..read]);
            remaining -= read;
        }
        if hasher.finalize().as_slice() != chunk.sha256.as_slice() {
            return Err(ImageError::Format(format!(
                "已下载部分的第 {} 个分块 SHA-256 不匹配",
                index + 1
            )));
        }
        offset += chunk.size as u64;
    }
    Ok(offset)
}

/// Checks every chunk of `image` against the chunklist and rejects trailing
/// data. Does not verify the chunklist's own signature.
pub fn verify_image(image: &Path, chunklist: &Chunklist) -> Result<(), ImageError> {
    let mut file = fs::File::open(image).map_err(ImageError::Io)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    for (index, chunk) in chunklist.chunks.iter().enumerate() {
        let mut hasher = Sha256::new();
        let mut remaining = chunk.size as usize;
        while remaining > 0 {
            let want = remaining.min(buffer.len());
            let read = file.read(&mut buffer[..want]).map_err(ImageError::Io)?;
            if read == 0 {
                return Err(ImageError::Format(format!(
                    "镜像在第 {} 个分块处提前结束",
                    index + 1
                )));
            }
            hasher.update(&buffer[..read]);
            remaining -= read;
        }
        let digest = hasher.finalize();
        if digest.as_slice() != chunk.sha256.as_slice() {
            return Err(ImageError::Format(format!(
                "镜像分块 {} 的 SHA-256 不匹配",
                index + 1
            )));
        }
    }
    if file.read(&mut buffer[..1]).map_err(ImageError::Io)? != 0 {
        return Err(ImageError::Format(
            "镜像比 chunklist 声明的更长".to_string(),
        ));
    }
    Ok(())
}

impl fmt::Display for RecoveryInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.product)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_chunklist(blob: &[u8], chunk_size: usize) -> Vec<u8> {
        let chunks: Vec<&[u8]> = blob.chunks(chunk_size).collect();
        let signature_offset = CHUNKLIST_HEADER + chunks.len() * CHUNK_ENTRY;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"CNKL");
        bytes.extend_from_slice(&(CHUNKLIST_HEADER as u32).to_le_bytes());
        bytes.extend_from_slice(&[1, 1, 2, 0]);
        bytes.extend_from_slice(&(chunks.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&(CHUNKLIST_HEADER as u64).to_le_bytes());
        bytes.extend_from_slice(&(signature_offset as u64).to_le_bytes());
        for chunk in &chunks {
            bytes.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            bytes.extend_from_slice(Sha256::digest(chunk).as_slice());
        }
        bytes.extend_from_slice(Sha256::digest(&bytes).as_slice());
        bytes
    }

    #[test]
    fn parses_chunklist_and_verifies_image() {
        let blob: Vec<u8> = (0u16..1000).map(|value| (value % 251) as u8).collect();
        let bytes = build_chunklist(&blob, 300);
        let chunklist = parse_chunklist(&bytes).unwrap();
        assert_eq!(chunklist.signature_method, 2);
        assert_eq!(chunklist.chunks.len(), 4);
        let expected: [u8; 32] = Sha256::digest(&bytes[..bytes.len() - 32]).into();
        assert_eq!(chunklist.digest, expected);

        let dir = crate::test_support::TestDir::new("chunklist");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("BaseSystem.dmg");
        fs::write(&image, &blob).unwrap();
        verify_image(&image, &chunklist).unwrap();
    }

    #[test]
    fn verifies_only_complete_prefix_chunks() {
        let blob = vec![5u8; 96];
        let chunklist = parse_chunklist(&build_chunklist(&blob, 32)).unwrap();
        let dir = crate::test_support::TestDir::new("prefix");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("BaseSystem.dmg");

        fs::write(&image, &blob[..40]).unwrap(); // one complete chunk, partial second
        assert_eq!(verify_prefix(&image, &chunklist).unwrap(), 32);

        fs::write(&image, &blob[..96]).unwrap();
        assert_eq!(verify_prefix(&image, &chunklist).unwrap(), 96);

        let mut tampered = blob.clone();
        tampered[40] = 9;
        fs::write(&image, &tampered[..64]).unwrap();
        assert!(verify_prefix(&image, &chunklist).is_err());
    }

    #[test]
    fn detects_tampered_chunk() {
        let blob = vec![7u8; 64];
        let chunklist = parse_chunklist(&build_chunklist(&blob, 32)).unwrap();
        let dir = crate::test_support::TestDir::new("chunklist-bad");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("BaseSystem.dmg");
        let mut tampered = blob.clone();
        tampered[10] = 8;
        fs::write(&image, &tampered).unwrap();
        assert!(matches!(
            verify_image(&image, &chunklist),
            Err(ImageError::Format(_))
        ));
    }

    #[test]
    fn rejects_truncated_and_trailing_data() {
        let blob = vec![3u8; 64];
        let chunklist = parse_chunklist(&build_chunklist(&blob, 32)).unwrap();
        let dir = crate::test_support::TestDir::new("chunklist-len");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("BaseSystem.dmg");

        fs::write(&image, &blob[..40]).unwrap();
        assert!(verify_image(&image, &chunklist).is_err());

        let mut longer = blob.clone();
        longer.push(0);
        fs::write(&image, &longer).unwrap();
        assert!(verify_image(&image, &chunklist).is_err());
    }

    #[test]
    fn parses_recovery_response() {
        let text = "AP: macOS 26.7.4\nAU: https://example.invalid/BaseSystem.dmg\nAH: abc\nAT: tokenA\nCU: https://example.invalid/BaseSystem.chunklist\nCH: def\nCT: tokenC\n";
        let info = parse_info(text).unwrap();
        assert_eq!(info.product, "macOS 26.7.4");
        assert_eq!(info.image_session, "tokenA");
        assert_eq!(info.chunklist_session, "tokenC");
        assert_eq!(info.chunklist_hash.as_deref(), Some("def"));
    }

    #[test]
    fn missing_fields_are_reported() {
        assert!(parse_info("AP: only product\n").is_err());
    }

    #[test]
    fn random_hex_has_requested_length() {
        assert_eq!(random_hex(16).len(), 16);
        assert_eq!(random_hex(64).len(), 64);
        assert_ne!(random_hex(64), random_hex(64));
    }

    #[test]
    #[ignore = "talks to Apple's real recovery service"]
    fn live_recovery_chunklist_parses() {
        let client = RecoveryClient::new();
        let session = client.session().unwrap();
        let info = client
            .image_info(
                &session,
                "Mac-CFF7D910A743CAAF",
                "00000000000000000",
                "latest",
            )
            .unwrap();
        let dir = crate::test_support::TestDir::new("live-chunklist");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("BaseSystem.chunklist");
        let cookie = format!("AssetToken={}", info.chunklist_session);
        download_with(
            &info.chunklist_url,
            &path,
            None,
            &[("User-Agent", USER_AGENT), ("Cookie", &cookie)],
            |_, _| {},
        )
        .unwrap();
        let bytes = fs::read(&path).unwrap();
        let parsed = parse_chunklist(&bytes).unwrap();
        let total: u64 = parsed.chunks.iter().map(|chunk| chunk.size as u64).sum();
        println!(
            "{} chunks, total {} bytes, signature method {}, chunklist sha256 {}",
            parsed.chunks.len(),
            total,
            parsed.signature_method,
            hex(&Sha256::digest(&bytes))
        );
        if let Some(expected) = &info.chunklist_hash {
            println!("CH header: {expected}");
            println!("digest over header+chunks: {}", hex(&parsed.digest));
            println!(
                "digest matches CH: {}",
                expected.eq_ignore_ascii_case(&hex(&parsed.digest))
            );
        }
        if parsed.signature_method == 1 {
            verify_chunklist_signature(&parsed).unwrap();
            println!("RSA signature verified");
        }
        assert!(!parsed.chunks.is_empty());
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn unsigned_chunklist_is_rejected_by_signature_check() {
        let blob = vec![1u8; 32];
        let chunklist = parse_chunklist(&build_chunklist(&blob, 16)).unwrap();
        assert!(matches!(
            verify_chunklist_signature(&chunklist),
            Err(ImageError::Format(_))
        ));
    }

    #[test]
    #[ignore = "downloads about 1 GB from Apple"]
    fn live_recovery_full_download() {
        let target = *crate::targets::TARGETS
            .iter()
            .find(|target| target.id == "macos-26-x86_64")
            .unwrap();
        let dir = crate::test_support::TestDir::new("live-recovery");
        let mut last = u64::MAX;
        let image = fetch_recovery(&target, &dir, |done, total| {
            let step = done / (64 * 1024 * 1024);
            if step != last {
                last = step;
                println!("{done} / {total:?}");
            }
        })
        .unwrap();
        println!(
            "product={} image={} bytes={} chunklist={}",
            image.info.product,
            image.image.display(),
            fs::metadata(&image.image).unwrap().len(),
            image.chunklist.display()
        );
        assert!(image.image.is_file());
        assert!(dir.join("recovery.json").is_file());
        let parsed = parse_chunklist(&fs::read(&image.chunklist).unwrap()).unwrap();
        verify_chunklist_signature(&parsed).unwrap();
        verify_image(&image.image, &parsed).unwrap();
    }

    #[test]
    #[ignore = "talks to Apple's real recovery service"]
    fn live_recovery_info_for_tahoe() {
        let client = RecoveryClient::new();
        let session = client.session().unwrap();
        let info = client
            .image_info(
                &session,
                "Mac-CFF7D910A743CAAF",
                "00000000000000000",
                "latest",
            )
            .unwrap();
        println!("{info:?}");
        assert!(!info.image_url.is_empty());
        assert!(!info.chunklist_url.is_empty());
    }
}

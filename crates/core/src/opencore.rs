// SPDX-License-Identifier: GPL-3.0-or-later

//! OpenCore configuration: fetch the upstream sample for the pinned release
//! and generate a VM config (SMBIOS, serials, boot arguments, drivers).

use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};

use plist::Value;

use crate::image::ImageError;

/// Pinned OpenCore release the config is generated for.
pub const OPENCORE_VERSION: &str = "1.0.8";
pub const SAMPLE_PLIST_URL: &str =
    "https://raw.githubusercontent.com/acidanthera/OpenCorePkg/1.0.8/Docs/Sample.plist";

/// SHA-256 (lowercase hex) of the pinned upstream artifacts. Every candidate
/// URL (direct first, mirrors after) must serve exactly these bytes; a
/// response that does not match is rejected so a broken or tampered mirror
/// degrades to a fallback instead of poisoning the bundle.
pub const SAMPLE_PLIST_SHA256: &str =
    "a58ca93ee0e2ac199469b696606ba96bfaafb0a7902e57de6d557548a0c96a58";
pub const RELEASE_ZIP_SHA256: &str =
    "2011e8b7216ecb2645d97ea710df965947edd406846e92050b9bc4190be6d27b";

/// The `NVRAM` GUID whose `boot-args` macOS reads.
const NVRAM_GUID: &str = "7C436110-AB2A-4BBB-A880-FE41995C9F82";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Smbios {
    pub product: String,
    pub serial: String,
    pub mlb: String,
    pub system_uuid: String,
}

#[derive(Debug, Clone)]
pub struct ConfigOptions {
    pub smbios: Smbios,
    pub boot_args: String,
    /// Bundle paths of kexts present in `EFI/OC/Kexts` that should be enabled.
    pub kexts: Vec<String>,
}

impl Default for ConfigOptions {
    fn default() -> Self {
        ConfigOptions {
            smbios: Smbios::generate("iMac20,1"),
            boot_args: "-v keepsyms=1".to_string(),
            kexts: Vec::new(),
        }
    }
}

impl Smbios {
    /// Random, correctly shaped values. They let the installer boot; services
    /// like iCloud still need serials derived for the model (macserial).
    pub fn generate(product: &str) -> Smbios {
        let mut rng = Rng::new();
        Smbios {
            product: product.to_string(),
            serial: rng.alnum(12),
            mlb: rng.alnum(17),
            system_uuid: rng.uuid(),
        }
    }
}

/// Reads the SMBIOS values from an existing generated `config.plist`, so a
/// regenerated config keeps the same identity.
pub fn read_smbios(config_plist: &[u8]) -> Option<Smbios> {
    let value = Value::from_reader(Cursor::new(config_plist)).ok()?;
    let generic = value
        .as_dictionary()?
        .get("PlatformInfo")?
        .as_dictionary()?
        .get("Generic")?
        .as_dictionary()?;
    Some(Smbios {
        product: generic.get("SystemProductName")?.as_string()?.to_string(),
        serial: generic.get("SystemSerialNumber")?.as_string()?.to_string(),
        mlb: generic.get("MLB")?.as_string()?.to_string(),
        system_uuid: generic.get("SystemUUID")?.as_string()?.to_string(),
    })
}

/// Candidate URLs for a GitHub-hosted artifact: the direct URL first, then
/// mirrors. `raw.githubusercontent.com` and `github.com` release downloads
/// are slow or unreachable from some networks; mirrors are tried in order and
/// every response is checked against the pinned SHA-256.
pub fn github_candidates(url: &str) -> Vec<String> {
    let mut urls = vec![url.to_string()];
    if let Some(rest) = url.strip_prefix("https://raw.githubusercontent.com/") {
        // owner/repo/tag/path -> cdn.jsdelivr.net/gh/owner/repo@tag/path
        let mut parts = rest.splitn(4, '/');
        if let (Some(owner), Some(repo), Some(tag), Some(path)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            urls.push(format!(
                "https://cdn.jsdelivr.net/gh/{owner}/{repo}@{tag}/{path}"
            ));
        }
    } else if let Some(rest) = url.strip_prefix("https://github.com/") {
        urls.push(format!("https://gh-proxy.com/https://github.com/{rest}"));
    }
    urls
}

/// Downloads the upstream `Sample.plist` for `OPENCORE_VERSION`: direct URL
/// first, mirrors on failure, with a bounded read and transient retries per
/// candidate; the bytes are verified against [`SAMPLE_PLIST_SHA256`].
pub fn fetch_sample_plist() -> Result<Vec<u8>, ImageError> {
    let mut last_error = None;
    for url in github_candidates(SAMPLE_PLIST_URL) {
        match crate::image::fetch_bytes(&url, 1024 * 1024) {
            Ok(bytes) if crate::image::sha256_hex(&bytes) == SAMPLE_PLIST_SHA256 => {
                return Ok(bytes);
            }
            Ok(_) => {
                last_error = Some(ImageError::Format(format!(
                    "{url} 的内容与固定校验值不符"
                )));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| ImageError::Http("Sample.plist 获取失败".into())))
}

/// Turns the upstream sample into a bootable VM configuration.
pub fn generate_config(
    sample_plist: &[u8],
    options: &ConfigOptions,
) -> Result<Vec<u8>, ImageError> {
    let mut value = Value::from_reader(Cursor::new(sample_plist))
        .map_err(|error| ImageError::Format(error.to_string()))?;

    let root = value
        .as_dictionary_mut()
        .ok_or_else(|| ImageError::Format("Sample.plist 根节点不是 dict".into()))?;
    let warnings: Vec<String> = root
        .keys()
        .filter(|key| key.starts_with('#'))
        .cloned()
        .collect();
    for key in warnings {
        root.remove(&key);
    }

    set(
        &mut value,
        &["PlatformInfo", "Automatic"],
        Value::Boolean(true),
    )?;
    set(
        &mut value,
        &["PlatformInfo", "UpdateSMBIOSMode"],
        Value::String("Custom".into()),
    )?;
    for (key, field) in [
        ("SystemProductName", &options.smbios.product),
        ("SystemSerialNumber", &options.smbios.serial),
        ("MLB", &options.smbios.mlb),
        ("SystemUUID", &options.smbios.system_uuid),
    ] {
        set(
            &mut value,
            &["PlatformInfo", "Generic", key],
            Value::String(field.clone()),
        )?;
    }
    set(
        &mut value,
        &["Misc", "Security", "SecureBootModel"],
        Value::String("Disabled".into()),
    )?;
    // No vault/signing is set up for this VM, so the configuration must not
    // ask OpenCore to validate one.
    set(
        &mut value,
        &["Misc", "Security", "Vault"],
        Value::String("Optional".into()),
    )?;
    // Scan every device and filesystem; the sample's restrictive policy keeps
    // the recovery volume out of the picker.
    set(
        &mut value,
        &["Misc", "Security", "ScanPolicy"],
        Value::Integer(0.into()),
    )?;
    set(
        &mut value,
        &["Misc", "Boot", "HideAuxiliary"],
        Value::Boolean(false),
    )?;
    set(
        &mut value,
        &["NVRAM", "Add", NVRAM_GUID, "boot-args"],
        Value::String(options.boot_args.clone()),
    )?;
    // The upstream sample defaults to Russian; use English for the recovery UI.
    set(
        &mut value,
        &["NVRAM", "Add", NVRAM_GUID, "prev-lang:kbd"],
        Value::Data(b"en:252".to_vec()),
    )?;

    // Enable only kexts that were actually placed in the EFI tree.
    if let Some(entries) = at_mut(&mut value, &["Kernel", "Add"]).and_then(Value::as_array_mut) {
        for entry in entries {
            let Some(dict) = entry.as_dictionary_mut() else {
                continue;
            };
            let bundle = dict
                .get("BundlePath")
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_string();
            let enabled = options.kexts.iter().any(|kext| kext == &bundle);
            dict.insert("Enabled".into(), Value::Boolean(enabled));
        }
    }

    // Ship only the drivers this VM uses.
    if let Some(drivers) = at_mut(&mut value, &["UEFI", "Drivers"]).and_then(Value::as_array_mut) {
        for driver in drivers {
            let Some(dict) = driver.as_dictionary_mut() else {
                continue;
            };
            let path = dict
                .get("Path")
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_string();
            // The upstream sample still names Apple's HfsPlus.efi while the
            // release ships OpenHfsPlus.efi; point the entry at what exists.
            let path = if path == "HfsPlus.efi" {
                "OpenHfsPlus.efi".to_string()
            } else {
                path
            };
            let enabled = matches!(path.as_str(), "OpenRuntime.efi" | "OpenHfsPlus.efi");
            dict.insert("Path".into(), Value::String(path.clone()));
            dict.insert("Enabled".into(), Value::Boolean(enabled));
        }
    }

    let mut output = Vec::new();
    value
        .to_writer_xml(&mut output)
        .map_err(|error| ImageError::Format(error.to_string()))?;
    Ok(output)
}

/// URL of the OpenCore release archive for the pinned version.
pub fn release_zip_url() -> String {
    format!(
        "https://github.com/acidanthera/OpenCorePkg/releases/download/{OPENCORE_VERSION}/OpenCore-{OPENCORE_VERSION}-RELEASE.zip"
    )
}

/// Downloads the OpenCore release archive into `cache_dir`: direct URL
/// first, mirrors on failure, SHA-256 verified against
/// [`RELEASE_ZIP_SHA256`]. An existing archive is only accepted when it
/// also matches the pin; a mismatched one is replaced.
pub fn ensure_release_zip(
    cache_dir: &std::path::Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<std::path::PathBuf, ImageError> {
    std::fs::create_dir_all(cache_dir)?;
    let zip = cache_dir.join(format!("OpenCore-{OPENCORE_VERSION}-RELEASE.zip"));
    if zip.is_file() && crate::image::verify_sha256(&zip, RELEASE_ZIP_SHA256).is_ok() {
        return Ok(zip);
    }
    let mut last_error = None;
    for url in github_candidates(&release_zip_url()) {
        match crate::image::download_with(&url, &zip, None, &[], &mut on_progress) {
            Ok(()) => match crate::image::verify_sha256(&zip, RELEASE_ZIP_SHA256) {
                Ok(()) => return Ok(zip),
                Err(error) => {
                    let _ = std::fs::remove_file(&zip);
                    last_error = Some(error);
                }
            },
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| ImageError::Http("OpenCore 发布包获取失败".into())))
}

/// Extracts the x86_64 EFI tree (`X64/EFI/**`) from the OpenCore release
/// archive into `dest_efi`, which ends up containing `BOOT/` and `OC/`.
pub fn extract_release(
    zip_path: &std::path::Path,
    dest_efi: &std::path::Path,
) -> Result<(), ImageError> {
    use std::io::BufReader;

    let file = std::fs::File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|error| ImageError::Format(format!("打开 OpenCore 压缩包失败：{error}")))?;
    let prefix = "X64/EFI/";
    let mut found = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| ImageError::Format(error.to_string()))?;
        // `enclosed_name` rejects absolute paths and `..` components.
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let name = enclosed.to_string_lossy().replace('\\', "/");
        let Some(relative) = name.strip_prefix(prefix) else {
            continue;
        };
        if relative.is_empty() {
            continue;
        }
        let target = dest_efi.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut output = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut output)?;
        found += 1;
    }
    if found == 0 {
        return Err(ImageError::Format(
            "OpenCore 压缩包里没有 X64/EFI 内容".to_string(),
        ));
    }
    Ok(())
}

/// Generates `config.plist` and writes it to `OC/config.plist` in the
/// extracted EFI tree. Returns the written path.
pub fn write_config(
    efi_dir: &std::path::Path,
    sample_plist: &[u8],
    options: &ConfigOptions,
) -> Result<std::path::PathBuf, ImageError> {
    let config = generate_config(sample_plist, options)?;
    let path = efi_dir.join("OC").join("config.plist");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, config)?;
    Ok(path)
}

fn at_mut<'a>(value: &'a mut Value, path: &[&str]) -> Option<&'a mut Value> {
    match path.split_first() {
        None => Some(value),
        Some((head, rest)) => at_mut(value.as_dictionary_mut()?.get_mut(head)?, rest),
    }
}

fn set(value: &mut Value, path: &[&str], new: Value) -> Result<(), ImageError> {
    let slot = at_mut(value, path)
        .ok_or_else(|| ImageError::Format(format!("Sample.plist 缺少 {}", path.join("/"))))?;
    *slot = new;
    Ok(())
}

/// Small time-seeded generator so SMBIOS identifiers differ per machine
/// without pulling in an RNG dependency.
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos() as u64)
            .unwrap_or(0);
        Rng((nanos ^ ((std::process::id() as u64) << 32)) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn alnum(&mut self, len: usize) -> String {
        const CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ0123456789";
        (0..len)
            .map(|_| CHARS[(self.next() % CHARS.len() as u64) as usize] as char)
            .collect()
    }

    fn uuid(&mut self) -> String {
        let mut bytes = [0u8; 16];
        for pair in bytes.chunks_mut(8) {
            let value = self.next().to_le_bytes();
            pair.copy_from_slice(&value[..pair.len()]);
        }
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        format!(
            "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
            bytes[8],
            bytes[9],
            bytes[10],
            bytes[11],
            bytes[12],
            bytes[13],
            bytes[14],
            bytes[15]
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_candidates_keep_direct_first_and_append_mirror() {
        let plist = github_candidates(SAMPLE_PLIST_URL);
        assert_eq!(plist.len(), 2);
        assert_eq!(plist[0], SAMPLE_PLIST_URL);
        assert_eq!(
            plist[1],
            "https://cdn.jsdelivr.net/gh/acidanthera/OpenCorePkg@1.0.8/Docs/Sample.plist"
        );
        let zip = github_candidates(&release_zip_url());
        assert_eq!(zip.len(), 2);
        assert_eq!(zip[0], release_zip_url());
        assert_eq!(zip[1], format!("https://gh-proxy.com/{}", release_zip_url()));
        // Non-GitHub URLs pass through untouched.
        let apple = "https://swscan.apple.com/x";
        assert_eq!(github_candidates(apple), vec![apple.to_string()]);
    }

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>#WARNING - 1</key><string>remove me</string>
  <key>PlatformInfo</key><dict>
    <key>Automatic</key><false/>
    <key>UpdateSMBIOSMode</key><string>Create</string>
    <key>Generic</key><dict>
      <key>SystemProductName</key><string>iMac19,1</string>
      <key>SystemSerialNumber</key><string>X</string>
      <key>MLB</key><string>Y</string>
      <key>SystemUUID</key><string>Z</string>
    </dict>
  </dict>
  <key>Misc</key><dict><key>Security</key><dict>
    <key>SecureBootModel</key><string>Default</string>
    <key>Vault</key><string>Secure</string>
    <key>ScanPolicy</key><integer>17760515</integer>
  </dict>
  <key>Boot</key><dict><key>HideAuxiliary</key><true/></dict></dict>
  <key>NVRAM</key><dict><key>Add</key><dict>
    <key>7C436110-AB2A-4BBB-A880-FE41995C9F82</key><dict>
      <key>boot-args</key><string></string>
      <key>prev-lang:kbd</key><data>cnUtUlU6MjUy</data>
    </dict>
  </dict></dict>
  <key>Kernel</key><dict><key>Add</key><array>
    <dict><key>BundlePath</key><string>Lilu.kext</string><key>Enabled</key><true/></dict>
  </array></dict>
  <key>UEFI</key><dict><key>Drivers</key><array>
    <dict><key>Path</key><string>OpenRuntime.efi</string><key>Enabled</key><false/></dict>
    <dict><key>Path</key><string>OpenCanopy.efi</string><key>Enabled</key><true/></dict>
    <dict><key>Path</key><string>HfsPlus.efi</string><key>Enabled</key><false/></dict>
  </array></dict>
</dict></plist>"#;

    fn generated() -> Value {
        let options = ConfigOptions {
            smbios: Smbios {
                product: "iMac20,1".into(),
                serial: "C02TEST00001".into(),
                mlb: "F5K00000000K3F71M".into(),
                system_uuid: "12345678-1234-4234-8234-123456789ABC".into(),
            },
            boot_args: "-v keepsyms=1".into(),
            kexts: Vec::new(),
        };
        let bytes = generate_config(SAMPLE.as_bytes(), &options).unwrap();
        Value::from_reader(Cursor::new(bytes)).unwrap()
    }

    fn get<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
        path.iter().fold(value, |value, key| {
            value.as_dictionary().unwrap().get(key).unwrap()
        })
    }

    #[test]
    fn applies_smbios_boot_args_and_security() {
        let value = generated();
        assert!(value.as_dictionary().unwrap().get("#WARNING - 1").is_none());
        assert_eq!(
            get(&value, &["PlatformInfo", "Automatic"]).as_boolean(),
            Some(true)
        );
        assert_eq!(
            get(&value, &["PlatformInfo", "UpdateSMBIOSMode"]).as_string(),
            Some("Custom")
        );
        assert_eq!(
            get(&value, &["PlatformInfo", "Generic", "SystemProductName"]).as_string(),
            Some("iMac20,1")
        );
        assert_eq!(
            get(&value, &["PlatformInfo", "Generic", "SystemSerialNumber"]).as_string(),
            Some("C02TEST00001")
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "SecureBootModel"]).as_string(),
            Some("Disabled")
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "Vault"]).as_string(),
            Some("Optional")
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "ScanPolicy"]).as_signed_integer(),
            Some(0)
        );
        assert_eq!(
            get(&value, &["Misc", "Boot", "HideAuxiliary"]).as_boolean(),
            Some(false)
        );
        assert_eq!(
            get(&value, &["NVRAM", "Add", NVRAM_GUID, "boot-args"]).as_string(),
            Some("-v keepsyms=1")
        );
        assert_eq!(
            get(&value, &["NVRAM", "Add", NVRAM_GUID, "prev-lang:kbd"]).as_data(),
            Some(&b"en:252"[..])
        );
    }

    #[test]
    fn disables_all_kexts_and_keeps_only_used_drivers() {
        let value = generated();
        let kexts = get(&value, &["Kernel", "Add"]).as_array().unwrap();
        for kext in kexts {
            assert_eq!(
                kext.as_dictionary()
                    .unwrap()
                    .get("Enabled")
                    .and_then(Value::as_boolean),
                Some(false)
            );
        }
        let drivers = get(&value, &["UEFI", "Drivers"]).as_array().unwrap();
        let enabled: Vec<&str> = drivers
            .iter()
            .filter_map(|driver| {
                let dict = driver.as_dictionary()?;
                if dict.get("Enabled").and_then(Value::as_boolean) == Some(true) {
                    dict.get("Path").and_then(Value::as_string)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(enabled, vec!["OpenRuntime.efi", "OpenHfsPlus.efi"]);
    }

    #[test]
    fn extracts_only_x64_efi_tree_and_rejects_traversal() {
        use std::io::Write;

        let dir = crate::test_support::TestDir::new("oc-extract");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("OpenCore.zip");
        {
            let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("X64/EFI/BOOT/BOOTx64.efi", &b"boot"[..]),
                ("X64/EFI/OC/OpenCore.efi", &b"oc"[..]),
                ("X64/EFI/OC/Drivers/OpenRuntime.efi", &b"rt"[..]),
                ("X64/EFI/OC/Drivers/OpenHfsPlus.efi", &b"hfs"[..]),
                ("Docs/Sample.plist", &b"sample"[..]),
                ("IA32/EFI/BOOT/BOOTIA32.efi", &b"ia32"[..]),
                ("../escape.txt", &b"evil"[..]),
            ] {
                writer.start_file(name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }

        let efi = dir.join("efi");
        extract_release(&zip_path, &efi).unwrap();
        assert_eq!(
            std::fs::read(efi.join("BOOT/BOOTx64.efi")).unwrap(),
            b"boot"
        );
        assert_eq!(std::fs::read(efi.join("OC/OpenCore.efi")).unwrap(), b"oc");
        assert_eq!(
            std::fs::read(efi.join("OC/Drivers/OpenRuntime.efi")).unwrap(),
            b"rt"
        );
        assert_eq!(
            std::fs::read(efi.join("OC/Drivers/OpenHfsPlus.efi")).unwrap(),
            b"hfs"
        );
        assert!(!efi.join("Docs").exists());
        assert!(!dir.join("escape.txt").exists());
        assert!(!efi.join("BOOT/BOOTIA32.efi").exists());
    }

    #[test]
    fn smbios_can_be_read_back_from_a_generated_config() {
        let options = ConfigOptions {
            smbios: Smbios {
                product: "iMac20,1".into(),
                serial: "C02TEST00001".into(),
                mlb: "F5K00000000K3F71M".into(),
                system_uuid: "12345678-1234-4234-8234-123456789ABC".into(),
            },
            boot_args: "-v".into(),
            kexts: Vec::new(),
        };
        let bytes = generate_config(SAMPLE.as_bytes(), &options).unwrap();
        assert_eq!(read_smbios(&bytes), Some(options.smbios));
    }

    #[test]
    fn only_listed_kexts_are_enabled() {
        let options = ConfigOptions {
            kexts: vec!["Lilu.kext".to_string()],
            ..ConfigOptions::default()
        };
        let bytes = generate_config(SAMPLE.as_bytes(), &options).unwrap();
        let value = Value::from_reader(Cursor::new(bytes)).unwrap();
        let kexts = get(&value, &["Kernel", "Add"]).as_array().unwrap();
        assert_eq!(
            kexts[0]
                .as_dictionary()
                .unwrap()
                .get("Enabled")
                .and_then(Value::as_boolean),
            Some(true)
        );
    }

    #[test]
    fn smbios_generation_has_expected_shapes() {
        let smbios = Smbios::generate("iMac20,1");
        assert_eq!(smbios.serial.len(), 12);
        assert_eq!(smbios.mlb.len(), 17);
        assert_eq!(smbios.system_uuid.len(), 36);
        assert_ne!(Smbios::generate("iMac20,1").serial, smbios.serial);
    }

    #[test]
    fn missing_key_is_reported() {
        let broken = SAMPLE.replace("<key>Vault</key><string>Secure</string>", "");
        assert!(generate_config(broken.as_bytes(), &ConfigOptions::default()).is_err());
    }

    #[test]
    #[ignore = "fetches OpenCore's Sample.plist from GitHub"]
    fn live_sample_plist_generates_config() {
        let sample = fetch_sample_plist().unwrap();
        let options = ConfigOptions::default();
        let generated = generate_config(&sample, &options).unwrap();
        let value = Value::from_reader(Cursor::new(&generated)).unwrap();
        assert_eq!(
            get(&value, &["PlatformInfo", "Generic", "SystemProductName"]).as_string(),
            Some(options.smbios.product.as_str())
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "SecureBootModel"]).as_string(),
            Some("Disabled")
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "Vault"]).as_string(),
            Some("Optional")
        );
        assert_eq!(
            get(&value, &["Misc", "Security", "ScanPolicy"]).as_signed_integer(),
            Some(0)
        );
        assert_eq!(
            get(&value, &["Misc", "Boot", "HideAuxiliary"]).as_boolean(),
            Some(false)
        );
        println!(
            "generated {} bytes of config for {} ({})",
            generated.len(),
            options.smbios.product,
            OPENCORE_VERSION
        );
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! Downloads and installs the kexts macOS needs in a VM (Lilu, VirtualSMC,
//! WhateverGreen) into the OpenCore EFI tree.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;

use crate::image::ImageError;

pub struct KextSpec {
    pub name: &'static str,
    pub version: &'static str,
    pub asset: &'static str,
    pub url: &'static str,
}

/// Pinned kext releases that boot macOS 26 (Tahoe) on KVM.
pub const KEXTS: &[KextSpec] = &[
    KextSpec {
        name: "Lilu",
        version: "1.7.2",
        asset: "Lilu-1.7.2-RELEASE.zip",
        url: "https://github.com/acidanthera/Lilu/releases/download/1.7.2/Lilu-1.7.2-RELEASE.zip",
    },
    KextSpec {
        name: "VirtualSMC",
        version: "1.3.8",
        asset: "VirtualSMC-1.3.8-RELEASE.zip",
        url: "https://github.com/acidanthera/VirtualSMC/releases/download/1.3.8/VirtualSMC-1.3.8-RELEASE.zip",
    },
    KextSpec {
        name: "WhateverGreen",
        version: "1.7.1",
        asset: "WhateverGreen-1.7.1-RELEASE.zip",
        url: "https://github.com/acidanthera/WhateverGreen/releases/download/1.7.1/WhateverGreen-1.7.1-RELEASE.zip",
    },
];

/// Fetches the pinned kext archives into `cache_dir`, extracts each
/// `<Name>.kext` and copies it into `efi_dir/OC/Kexts`. Returns the bundle
/// paths to enable in the config.
pub fn ensure_and_install(
    cache_dir: &Path,
    efi_dir: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<String>, ImageError> {
    fs::create_dir_all(cache_dir)?;
    let mut names = Vec::new();
    for spec in KEXTS {
        let zip = cache_dir.join(spec.asset);
        if !zip.is_file() {
            crate::image::download_with(spec.url, &zip, None, &[], &mut on_progress)?;
        }
        let extracted = cache_dir.join(format!("{}.kext", spec.name));
        if !extracted.is_dir() {
            extract_kext(&zip, spec.name, cache_dir)?;
        }
        let target_root = efi_dir.join("OC").join("Kexts");
        fs::create_dir_all(&target_root)?;
        let target = target_root.join(format!("{}.kext", spec.name));
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        copy_dir(&extracted, &target)?;
        names.push(format!("{}.kext", spec.name));
    }
    Ok(names)
}

fn copy_dir(source: &Path, target: &Path) -> Result<(), ImageError> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &destination)?;
        } else {
            fs::copy(entry.path(), destination)?;
        }
    }
    Ok(())
}

/// Extracts the highest directory named `<name>.kext` from a release archive
/// (Lilu keeps it at the root, VirtualSMC under `Kexts/`).
fn extract_kext(zip_path: &Path, name: &str, dest_root: &Path) -> Result<(), ImageError> {
    let file = File::open(zip_path)?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|error| ImageError::Format(format!("打开 kext 压缩包失败：{error}")))?;
    let marker = format!("{name}.kext/");
    let destination_root = dest_root.join(format!("{name}.kext"));
    let mut found = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| ImageError::Format(error.to_string()))?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let path = enclosed.to_string_lossy().replace('\\', "/");
        let Some(position) = path.find(&marker) else {
            continue;
        };
        if position > 0 && !path[..position].ends_with('/') {
            continue;
        }
        let relative = &path[position + marker.len()..];
        if relative.is_empty() {
            continue;
        }
        let target = destination_root.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut output = File::create(&target)?;
        std::io::copy(&mut entry, &mut output)?;
        found += 1;
    }
    if found == 0 {
        return Err(ImageError::Format(format!("压缩包中没有找到 {name}.kext")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn extracts_the_named_kext_and_ignores_siblings() {
        let dir = crate::test_support::TestDir::new("kexts");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("kext.zip");
        {
            let mut writer = zip::ZipWriter::new(File::create(&zip).unwrap());
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in [
                ("Kexts/VirtualSMC.kext/Contents/Info.plist", &b"info"[..]),
                (
                    "Kexts/VirtualSMC.kext/Contents/MacOS/VirtualSMC",
                    &b"bin"[..],
                ),
                ("Kexts/SMCProcessor.kext/Contents/Info.plist", &b"other"[..]),
                (
                    "dSYM/VirtualSMC.kext.dSYM/Contents/Info.plist",
                    &b"dsym"[..],
                ),
            ] {
                writer.start_file(name, options).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        extract_kext(&zip, "VirtualSMC", &dir).unwrap();
        let kext = dir.join("VirtualSMC.kext");
        assert_eq!(fs::read(kext.join("Contents/Info.plist")).unwrap(), b"info");
        assert_eq!(
            fs::read(kext.join("Contents/MacOS/VirtualSMC")).unwrap(),
            b"bin"
        );
        assert!(!dir.join("SMCProcessor.kext").exists());
    }
}

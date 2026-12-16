// SPDX-License-Identifier: GPL-3.0-or-later

//! Builds a GPT disk image with an EFI System Partition (FAT32) holding the
//! OpenCore EFI tree. OVMF does not boot QEMU's vvfat directory drives, so a
//! real ESP is required.

use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions};

use crate::image::ImageError;

const SECTOR: u64 = 512;
/// ESP starts at 1 MiB (LBA 2048).
const ESP_START_SECTOR: u64 = 2048;
/// 64 MiB FAT32 partition.
const FAT_SIZE: u64 = 64 * 1024 * 1024;

/// EFI System Partition type GUID (mixed endian, as stored on disk).
const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

/// Builds `image_path` from the contents of `efi_dir` (`BOOT/` and `OC/`).
pub fn build_esp(efi_dir: &Path, image_path: &Path) -> Result<(), ImageError> {
    // config.plist carries the final kext list and SMBIOS. Building the ESP
    // before prepare generates it creates an image OpenCore rejects at boot
    // with "Failed to load configuration!", so fail early instead.
    if !efi_dir.join("OC").join("config.plist").is_file() {
        return Err(ImageError::Format(
            "OpenCore config.plist 尚未生成，拒绝构建不完整的 ESP".to_string(),
        ));
    }
    if let Some(parent) = image_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = image_path.with_extension("esp.part");
    build_fat_image(efi_dir, &part)?;
    let result = assemble_gpt(&part, image_path);
    let _ = fs::remove_file(&part);
    result
}

fn build_fat_image(efi_dir: &Path, part: &Path) -> Result<(), ImageError> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(part)?;
    file.set_len(FAT_SIZE)?;
    fatfs::format_volume(
        &mut file,
        FormatVolumeOptions::new().fat_type(FatType::Fat32),
    )
    .map_err(|error| ImageError::Format(format!("format: {error}")))?;
    file.seek(SeekFrom::Start(0))?;
    let fs = FileSystem::new(&mut file, FsOptions::new())
        .map_err(|error| ImageError::Format(format!("mount: {error}")))?;
    // UEFI looks for \EFI\BOOT\BOOTx64.EFI on the ESP.
    {
        let efi_root = fs.root_dir().create_dir("EFI")?;
        copy_tree(&efi_root, efi_dir)?;
    }
    fs.unmount()
        .map_err(|error| ImageError::Format(format!("unmount: {error}")))?;
    Ok(())
}

fn copy_tree<T: fatfs::ReadWriteSeek>(
    dir: &fatfs::Dir<'_, T>,
    source: &Path,
) -> Result<(), ImageError> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            let sub = dir.create_dir(&name)?;
            copy_tree(&sub, &entry.path())?;
        } else {
            let mut output = dir.create_file(&name)?;
            let mut input = File::open(entry.path())?;
            std::io::copy(&mut input, &mut output)?;
            output.flush()?;
        }
    }
    Ok(())
}

fn assemble_gpt(part: &Path, image: &Path) -> Result<(), ImageError> {
    let esp_sectors = FAT_SIZE / SECTOR;
    let esp_last = ESP_START_SECTOR + esp_sectors - 1;
    let total_sectors = esp_last + 1 + 34;
    let total_bytes = total_sectors * SECTOR;

    let mut output = File::create(image)?;
    output.set_len(total_bytes)?;

    // Protective MBR.
    let mut mbr = [0u8; 512];
    mbr[446 + 1..446 + 4].copy_from_slice(&[0x00, 0x02, 0x00]);
    mbr[446 + 4] = 0xEE;
    mbr[446 + 5..446 + 8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    mbr[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
    let size = (total_sectors - 1).min(0xFFFF_FFFF) as u32;
    mbr[446 + 12..446 + 16].copy_from_slice(&size.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    output.seek(SeekFrom::Start(0))?;
    output.write_all(&mbr)?;

    let disk_guid = make_guid(0x1D0D_0000_0000_0001);
    let part_guid = make_guid(0x1D0D_0000_0000_0002);

    // Partition entry array: 128 entries of 128 bytes.
    let mut entries = vec![0u8; 128 * 128];
    entries[0..16].copy_from_slice(&ESP_TYPE_GUID);
    entries[16..32].copy_from_slice(&part_guid);
    entries[32..40].copy_from_slice(&ESP_START_SECTOR.to_le_bytes());
    entries[40..48].copy_from_slice(&esp_last.to_le_bytes());
    entries[48..56].copy_from_slice(&0u64.to_le_bytes());
    let name = "EFI System";
    for (index, unit) in name.encode_utf16().enumerate() {
        let offset = 56 + index * 2;
        entries[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
    }
    let entries_crc = crc32(&entries);

    let first_usable = 34;
    let last_usable = total_sectors - 34;
    let primary = gpt_header(
        1,
        total_sectors - 1,
        first_usable,
        last_usable,
        &disk_guid,
        2,
        entries_crc,
    );
    let backup = gpt_header(
        total_sectors - 1,
        1,
        first_usable,
        last_usable,
        &disk_guid,
        total_sectors - 33,
        entries_crc,
    );

    output.seek(SeekFrom::Start(SECTOR))?;
    output.write_all(&primary)?;
    output.seek(SeekFrom::Start(2 * SECTOR))?;
    output.write_all(&entries)?;

    // Partition payload.
    output.seek(SeekFrom::Start(ESP_START_SECTOR * SECTOR))?;
    let mut input = File::open(part)?;
    std::io::copy(&mut input, &mut output)?;

    // Backup partition entry array and header.
    output.seek(SeekFrom::Start((total_sectors - 33) * SECTOR))?;
    output.write_all(&entries)?;
    output.seek(SeekFrom::Start((total_sectors - 1) * SECTOR))?;
    output.write_all(&backup)?;
    output.flush()?;
    Ok(())
}

fn gpt_header(
    current_lba: u64,
    backup_lba: u64,
    first_usable: u64,
    last_usable: u64,
    disk_guid: &[u8; 16],
    entries_lba: u64,
    entries_crc: u32,
) -> [u8; 92] {
    let mut header = [0u8; 92];
    header[0..8].copy_from_slice(b"EFI PART");
    header[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    header[12..16].copy_from_slice(&92u32.to_le_bytes());
    header[24..32].copy_from_slice(&current_lba.to_le_bytes());
    header[32..40].copy_from_slice(&backup_lba.to_le_bytes());
    header[40..48].copy_from_slice(&first_usable.to_le_bytes());
    header[48..56].copy_from_slice(&last_usable.to_le_bytes());
    header[56..72].copy_from_slice(disk_guid);
    header[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    header[80..84].copy_from_slice(&128u32.to_le_bytes());
    header[84..88].copy_from_slice(&128u32.to_le_bytes());
    header[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let checksum = crc32(&header);
    header[16..20].copy_from_slice(&checksum.to_le_bytes());
    header
}

fn make_guid(seed: u64) -> [u8; 16] {
    let mut state = seed | 1;
    let mut guid = [0u8; 16];
    for chunk in guid.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
    }
    guid
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn temp_dir(name: &str) -> crate::test_support::TestDir {
        let dir = crate::test_support::TestDir::new(&format!("esp-{name}"));
        let _ = fs::remove_dir_all(&*dir);
        fs::create_dir_all(&*dir).unwrap();
        dir
    }

    #[test]
    fn esp_build_requires_config_plist() {
        let dir = temp_dir("no-config");
        let efi = dir.join("efi");
        fs::create_dir_all(efi.join("OC")).unwrap();
        fs::write(efi.join("OC").join("OpenCore.efi"), b"oc").unwrap();
        let image = dir.join("opencore.img");
        let error = build_esp(&efi, &image).unwrap_err();
        assert!(error.to_string().contains("config.plist"), "{error}");
        assert!(!image.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_bootable_gpt_with_efi_files() {
        let dir = temp_dir("build");
        let efi = dir.join("efi");
        fs::create_dir_all(efi.join("BOOT")).unwrap();
        fs::create_dir_all(efi.join("OC")).unwrap();
        fs::write(efi.join("BOOT/BOOTx64.efi"), b"bootx").unwrap();
        fs::write(efi.join("OC/config.plist"), b"<plist/>").unwrap();

        let image = dir.join("opencore.img");
        build_esp(&efi, &image).unwrap();

        let mut bytes = File::open(&image).unwrap();
        let mut mbr = [0u8; 512];
        bytes.read_exact(&mut mbr).unwrap();
        assert_eq!(mbr[446 + 4], 0xEE);
        assert_eq!(&mbr[510..512], &[0x55, 0xAA]);
        let mut gpt = [0u8; 8];
        bytes.seek(SeekFrom::Start(512)).unwrap();
        bytes.read_exact(&mut gpt).unwrap();
        assert_eq!(&gpt, b"EFI PART");

        // The ESP partition carries the files.
        let mut partition = vec![0u8; FAT_SIZE as usize];
        bytes
            .seek(SeekFrom::Start(ESP_START_SECTOR * SECTOR))
            .unwrap();
        bytes.read_exact(&mut partition).unwrap();
        let fs = FileSystem::new(std::io::Cursor::new(partition), FsOptions::new()).unwrap();
        let root = fs.root_dir();
        let mut boot = Vec::new();
        root.open_file("EFI/BOOT/BOOTx64.efi")
            .unwrap()
            .read_to_end(&mut boot)
            .unwrap();
        assert_eq!(boot, b"bootx");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}

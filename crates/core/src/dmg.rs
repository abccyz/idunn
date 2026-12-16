// SPDX-License-Identifier: GPL-3.0-or-later

//! Converts Apple UDIF disk images (`.dmg`, such as the recovery
//! `BaseSystem.dmg`) into the raw disk image QEMU can attach.

use std::fs::{self};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

use udif::DmgReader;

use crate::image::{ImageError, partial_path};

/// Converts the whole DMG disk (partition table included) into a raw disk
/// image at `dest`, like `dmg2img` does. Extracting only the main partition
/// drops the GPT and leaves macOS unable to find its root device.
pub fn dmg_to_raw(dmg: &Path, dest: &Path) -> Result<u64, ImageError> {
    let mut reader = DmgReader::open(dmg)
        .map_err(|error| ImageError::Format(format!("打开 DMG 失败：{error}")))?;
    let total_bytes = reader.koly().sector_count * 512;
    let partitions: Vec<udif::PartitionEntry> = reader.partitions().to_vec();

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let part = partial_path(dest);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&part)?;
    file.set_len(total_bytes)?;
    let mut file = BufWriter::new(file);

    for partition in partitions {
        if partition.name == "Apple_Free" {
            continue;
        }
        let offset = partition.block_map.first_sector * 512;
        let expected = partition.block_map.sector_count * 512;
        file.seek(SeekFrom::Start(offset))?;
        let before = file.stream_position()?;
        let written = reader
            .decompress_partition_to(partition.id, &mut file)
            .map_err(|error| ImageError::Format(format!("解压 DMG 分区失败：{error}")))?;
        if written > expected {
            return Err(ImageError::Format(format!(
                "DMG 分区 {} 写出的字节超过声明大小",
                partition.name
            )));
        }
        file.seek(SeekFrom::Start(before + written))?;
    }
    file.flush()?;
    drop(file);
    fs::rename(&part, dest)?;
    Ok(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> crate::test_support::TestDir {
        let dir = crate::test_support::TestDir::new(&format!("dmg-{name}"));
        let _ = fs::remove_dir_all(&*dir);
        fs::create_dir_all(&*dir).unwrap();
        dir
    }

    #[test]
    fn converts_udif_to_raw_image() {
        let data: Vec<u8> = (0..200_000u32)
            .map(|index| (index.wrapping_mul(31) & 0xff) as u8)
            .collect();
        let dir = temp_dir("roundtrip");
        let dmg = dir.join("BaseSystem.dmg");
        udif::create_from_data(&dmg, "Apple_HFS", &data).unwrap();

        let raw = dir.join("BaseSystem.img");
        let written = dmg_to_raw(&dmg, &raw).unwrap();
        let output = fs::read(&raw).unwrap();
        assert_eq!(written, output.len() as u64);
        assert_eq!(&output[..data.len()], data.as_slice());
        assert!(!partial_path(&raw).exists());
    }

    #[test]
    fn rejects_non_dmg_input() {
        let dir = temp_dir("invalid");
        let bad = dir.join("not.dmg");
        fs::write(&bad, b"not a disk image").unwrap();
        let raw = dir.join("out.img");
        assert!(dmg_to_raw(&bad, &raw).is_err());
        assert!(!raw.exists());
    }
}

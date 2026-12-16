// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-VM persistent state: whether a template snapshot exists.
//!
//! The snapshot itself lives inside the qcow2 disk; a small marker file in
//! the VM directory records that the user saved it, so later launches can
//! restore it without querying QEMU first.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Name of the snapshot that captures a finished installation.
pub const TEMPLATE_SNAPSHOT: &str = "installed";

fn marker(vm_dir: &Path) -> PathBuf {
    vm_dir.join("installed")
}

/// Whether a template snapshot has been saved for this VM.
pub fn has_template(vm_dir: &Path) -> bool {
    marker(vm_dir).is_file()
}

/// Records that the template snapshot was saved successfully.
pub fn mark_template(vm_dir: &Path) -> io::Result<()> {
    fs::create_dir_all(vm_dir)?;
    fs::write(marker(vm_dir), "template snapshot saved\n")
}

/// Forgets the template marker (the snapshot itself stays in the disk).
pub fn clear_template(vm_dir: &Path) -> io::Result<()> {
    match fs::remove_file(marker(vm_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Reverts `disk.qcow2` to the disk-only template snapshot. QEMU must be
/// stopped: `qemu-img` refuses an image that is already open.
pub fn restore_disk_template(vm_dir: &Path) -> Result<(), String> {
    let disk = vm_dir.join("disk.qcow2");
    let output = Command::new(crate::qemu::qemu_img_binary())
        .args(["snapshot", "-a", TEMPLATE_SNAPSHOT])
        .arg(&disk)
        .output()
        .map_err(|error| format!("无法运行 qemu-img：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "恢复模板快照失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

/// Whether the disk lists an internal snapshot named `name`. The VM must be
/// stopped (qemu-img locks the image); a missing disk or readable listing
/// failure simply reports `false`.
pub fn disk_has_snapshot(vm_dir: &Path, name: &str) -> bool {
    let disk = vm_dir.join("disk.qcow2");
    let output = Command::new(crate::qemu::qemu_img_binary())
        .args(["snapshot", "-l"])
        .arg(&disk)
        .output();
    match output {
        Ok(output) if output.status.success() => {
            snapshot_listed(&String::from_utf8_lossy(&output.stdout), name)
        }
        _ => false,
    }
}

/// Deletes the template snapshot from the qcow2 disk (if present) and clears
/// the marker, so the next launch goes through installation again.
///
/// Requires the VM to be stopped: `qemu-img` works on the disk file offline.
pub fn reset_template(vm_dir: &Path) -> Result<(), String> {
    let disk = vm_dir.join("disk.qcow2");
    if disk.is_file() {
        let output = Command::new(crate::qemu::qemu_img_binary())
            .args(["snapshot", "-l"])
            .arg(&disk)
            .output()
            .map_err(|error| format!("无法运行 qemu-img：{error}"))?;
        if !output.status.success() {
            return Err(format!(
                "qemu-img snapshot -l 失败：{}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let listing = String::from_utf8_lossy(&output.stdout);
        if snapshot_listed(&listing, TEMPLATE_SNAPSHOT) {
            let output = Command::new(crate::qemu::qemu_img_binary())
                .args(["snapshot", "-d", TEMPLATE_SNAPSHOT])
                .arg(&disk)
                .output()
                .map_err(|error| format!("无法运行 qemu-img：{error}"))?;
            if !output.status.success() {
                return Err(format!(
                    "删除模板快照失败：{}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
        }
    }
    clear_template(vm_dir).map_err(|error| format!("清除模板标记失败：{error}"))
}

/// `qemu-img snapshot -l` lists one snapshot per line: ID, TAG, VM SIZE, ...
fn snapshot_listed(listing: &str, name: &str) -> bool {
    listing.lines().any(|line| {
        let mut columns = line.split_whitespace();
        columns.next();
        columns.next() == Some(name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_marker_roundtrip() {
        let dir = crate::test_support::TestDir::new("vmstate");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        assert!(!has_template(&dir));
        mark_template(&dir).unwrap();
        assert!(has_template(&dir));
        clear_template(&dir).unwrap();
        assert!(!has_template(&dir));
        // Clearing twice is fine.
        clear_template(&dir).unwrap();
    }

    #[test]
    fn reset_deletes_the_template_snapshot_and_marker() {
        let dir = crate::test_support::TestDir::new("vmstate-reset");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let disk = dir.join("disk.qcow2");
        let created = Command::new(crate::qemu::qemu_img_binary())
            .args(["create", "-f", "qcow2"])
            .arg(&disk)
            .arg("64M")
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !created {
            return;
        }
        let marked = Command::new(crate::qemu::qemu_img_binary())
            .args(["snapshot", "-c", TEMPLATE_SNAPSHOT])
            .arg(&disk)
            .status()
            .unwrap();
        assert!(marked.success());
        mark_template(&dir).unwrap();

        reset_template(&dir).unwrap();
        assert!(!has_template(&dir));
        let listing = Command::new(crate::qemu::qemu_img_binary())
            .args(["snapshot", "-l"])
            .arg(&disk)
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&listing.stdout);
        assert!(!snapshot_listed(&listing, TEMPLATE_SNAPSHOT), "{listing}");
    }

    #[test]
    fn disk_snapshot_presence_is_detected() {
        let dir = crate::test_support::TestDir::new("snapcheck");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let disk = dir.join("disk.qcow2");
        let created = Command::new(crate::qemu::qemu_img_binary())
            .args(["create", "-f", "qcow2"])
            .arg(&disk)
            .arg("64M")
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !created {
            return;
        }
        assert!(!disk_has_snapshot(&dir, "installed"));
        let marked = Command::new(crate::qemu::qemu_img_binary())
            .args(["snapshot", "-c", "installed"])
            .arg(&disk)
            .status()
            .unwrap();
        assert!(marked.success());
        assert!(disk_has_snapshot(&dir, "installed"));
        let deleted = Command::new(crate::qemu::qemu_img_binary())
            .args(["snapshot", "-d", "installed"])
            .arg(&disk)
            .status()
            .unwrap();
        assert!(deleted.success());
        assert!(!disk_has_snapshot(&dir, "installed"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_listing_matches_tag_column() {
        let listing = "ID        TAG           VM SIZE                DATE       VM CLOCK\n 1        installed       512M 2026-01-01 00:00:00   00:00:05.123\n";
        assert!(snapshot_listed(listing, TEMPLATE_SNAPSHOT));
        assert!(!snapshot_listed(listing, "other"));
    }
}

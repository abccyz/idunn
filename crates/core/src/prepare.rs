// SPDX-License-Identifier: GPL-3.0-or-later

//! Orchestrates what a target needs before it can boot: a verified recovery
//! image, its raw disk image, an OpenCore EFI tree with a generated config,
//! and a qcow2 system disk.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::dmg;
use crate::esp;
use crate::image::ImageError;
use crate::kexts;
use crate::opencore::{self, ConfigOptions};
use crate::paths;
use crate::qemu::{self, Firmware};
use crate::recovery;
use crate::targets::Target;

pub const SYSTEM_DISK_SIZE: &str = "80G";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Recovery,
    ConvertRecovery,
    OpenCoreDownload,
    Kexts,
    Firmware,
    Config,
    Disk,
    Done,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Recovery => "下载并校验 macOS 恢复镜像",
            Stage::ConvertRecovery => "把 BaseSystem.dmg 转换为 raw 镜像",
            Stage::OpenCoreDownload => "获取并解压 OpenCore",
            Stage::Kexts => "获取并安装 Lilu/VirtualSMC/WhateverGreen",
            Stage::Firmware => "准备 OVMF 固件",
            Stage::Config => "生成 config.plist",
            Stage::Disk => "创建 qcow2 系统盘",
            Stage::Done => "准备完成",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreparedVm {
    pub target_id: &'static str,
    pub vm_dir: PathBuf,
    /// Raw disk image converted from Apple's recovery `BaseSystem.dmg`.
    pub recovery_raw: PathBuf,
    /// Whether the BaseSystem install media is required for this boot.
    pub include_recovery: bool,
    /// Extracted `X64/EFI` tree (contains `BOOT/` and `OC/`).
    pub efi_dir: PathBuf,
    pub config: PathBuf,
    pub disk: PathBuf,
    /// OVMF firmware with a per-VM writable variable store.
    pub firmware: Firmware,
}

impl PreparedVm {
    /// QEMU configuration pointing at the prepared artifacts.
    pub fn qemu_config(
        &self,
        memory_mb: u32,
        cores: u32,
        apple_smc_key: Option<String>,
        vnc_display: u16,
    ) -> qemu::VmConfig {
        qemu::VmConfig {
            dir: self.vm_dir.clone(),
            memory_mb,
            cores,
            cpu: qemu::default_cpu().to_string(),
            apple_smc_key,
            firmware: self.firmware.clone(),
            vnc_display,
            qmp: qemu::default_qmp(&self.vm_dir),
            include_recovery: self.include_recovery,
            apple_hid: false,
            install_assistant_iso: None,
            audio_enabled: true,
            network_enabled: true,
            qemu_apple_smc: false,
        }
    }
}

/// Runs every preparation step for `target`, reporting stages and download
/// progress. Existing, valid artifacts are reused.
pub fn prepare(
    target: &Target,
    on_stage: impl FnMut(Stage),
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PreparedVm, ImageError> {
    prepare_with_recovery(target, true, on_stage, on_progress)
}

/// Prepares an already installed VM (saved template or completed Setup
/// Assistant) without downloading, verifying or converting Apple's recovery
/// image. OpenCore, kexts and the system disk are still ensured so the
/// installed system can boot offline.
pub fn prepare_installed(
    target: &Target,
    mut on_stage: impl FnMut(Stage),
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PreparedVm, ImageError> {
    let vm_dir = paths::vm_dir(target.id);
    if let Some(prepared) = existing_installed(target, &vm_dir) {
        eprintln!("复用已安装 VM 产物（跳过 OpenCore/kexts/固件准备）");
        on_stage(Stage::Done);
        return Ok(prepared);
    }
    prepare_with_recovery(target, false, on_stage, on_progress)
}

fn recovery_download_needed(include_recovery: bool, raw_ready: bool) -> bool {
    include_recovery && !raw_ready
}

fn commit_recovery_image(temporary: &Path, target: &Path) -> Result<(), ImageError> {
    // Unix rename replaces an existing target atomically. Windows cannot
    // rename over an existing file, so remove the old image only after the
    // new one is fully written.
    #[cfg(target_os = "windows")]
    if target.exists() {
        fs::remove_file(target)?;
    }
    fs::rename(temporary, target)?;
    Ok(())
}

const MIN_RECOVERY_RAW_BYTES: u64 = 64 * 1024 * 1024;

fn recovery_raw_ready(path: &Path) -> bool {
    fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.len() >= MIN_RECOVERY_RAW_BYTES)
        .unwrap_or(false)
}

fn installed_artifacts_ready(vm_dir: &Path) -> bool {
    [
        "disk.qcow2",
        "opencore.img",
        "OVMF_VARS.fd",
        "efi/OC/OpenCore.efi",
        "efi/OC/config.plist",
    ]
    .iter()
    .all(|relative| vm_dir.join(relative).is_file())
}

fn existing_installed(target: &Target, vm_dir: &Path) -> Option<PreparedVm> {
    if !installed_artifacts_ready(vm_dir) {
        return None;
    }
    let firmware = qemu::find_ovmf()?;
    Some(PreparedVm {
        target_id: target.id,
        vm_dir: vm_dir.to_path_buf(),
        recovery_raw: vm_dir.join("BaseSystem.img"),
        include_recovery: false,
        efi_dir: vm_dir.join("efi"),
        config: vm_dir.join("efi").join("OC").join("config.plist"),
        disk: vm_dir.join("disk.qcow2"),
        firmware: Firmware {
            code: firmware.code,
            vars: vm_dir.join("OVMF_VARS.fd"),
        },
    })
}

fn prepare_with_recovery(
    target: &Target,
    include_recovery: bool,
    mut on_stage: impl FnMut(Stage),
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PreparedVm, ImageError> {
    let vm_dir = paths::vm_dir(target.id);
    fs::create_dir_all(&vm_dir)?;

    let recovery_raw = vm_dir.join("BaseSystem.img");
    let recovery_ready = recovery_raw_ready(&recovery_raw);
    if include_recovery && recovery_raw.is_file() && !recovery_ready {
        eprintln!("BaseSystem.img 过小，视为不完整并重新生成");
    }
    if recovery_download_needed(include_recovery, recovery_ready) {
        let local_dmg = std::env::var_os("IDUNN_BASESYSTEM_DMG")
            .map(PathBuf::from)
            .filter(|path| path.is_file());
        let image = if let Some(local) = local_dmg {
            eprintln!("使用本地 BaseSystem.dmg：{}", local.display());
            local
        } else {
            on_stage(Stage::Recovery);
            recovery::ensure_recovery(target, &mut on_progress)?.image
        };

        on_stage(Stage::ConvertRecovery);
        let temporary_raw = recovery_raw.with_extension("img.part");
        let _ = fs::remove_file(&temporary_raw);
        if let Err(error) = dmg::dmg_to_raw(&image, &temporary_raw) {
            let _ = fs::remove_file(&temporary_raw);
            return Err(error);
        }
        if let Err(error) = commit_recovery_image(&temporary_raw, &recovery_raw) {
            let _ = fs::remove_file(&temporary_raw);
            return Err(error);
        }
    } else if include_recovery {
        eprintln!("复用已有 BaseSystem.img，跳过恢复镜像下载与校验");
    }

    on_stage(Stage::OpenCoreDownload);
    let oc_cache = paths::data_dir()
        .join("opencore")
        .join(opencore::OPENCORE_VERSION);
    let zip = opencore::ensure_release_zip(&oc_cache, &mut on_progress)?;
    let efi_dir = vm_dir.join("efi");
    if !efi_dir.join("OC").join("OpenCore.efi").is_file() {
        opencore::extract_release(&zip, &efi_dir)?;
    }

    on_stage(Stage::Kexts);
    let kext_cache = paths::data_dir().join("kexts");
    let kext_names = kexts::ensure_and_install(&kext_cache, &efi_dir, &mut on_progress)?;

    // The ESP image is built after config.plist is written below; building it
    // here would produce an ESP whose config is the stale template and fail
    // with OpenCore's "Failed to load configuration!".
    let opencore_image = vm_dir.join("opencore.img");

    on_stage(Stage::Firmware);
    let system_firmware = qemu::find_ovmf().ok_or_else(|| {
        ImageError::Unsupported(
            "未找到 OVMF 固件；Linux 请安装 ovmf 包，Windows/macOS 请确认 QEMU 的 share 目录包含 edk2-x86_64-code.fd / edk2-x86_64-vars.fd（也可用 IDUNN_OVMF_CODE / IDUNN_OVMF_VARS 指定）"
                .to_string(),
        )
    })?;
    let vars = vm_dir.join("OVMF_VARS.fd");
    if !vars.is_file() {
        fs::copy(&system_firmware.vars, &vars)?;
    }
    let firmware = Firmware {
        code: system_firmware.code,
        vars,
    };

    on_stage(Stage::Config);
    let config_path = efi_dir.join("OC").join("config.plist");
    let sample_path = oc_cache.join("Sample.plist");
    let sample = if sample_path.is_file() {
        fs::read(&sample_path)?
    } else {
        let bytes = opencore::fetch_sample_plist()?;
        fs::create_dir_all(&oc_cache)?;
        fs::write(&sample_path, &bytes)?;
        bytes
    };
    // Keep the VM's generated serials across regenerations.
    let smbios = fs::read(&config_path)
        .ok()
        .and_then(|bytes| opencore::read_smbios(&bytes))
        .unwrap_or_else(|| opencore::Smbios::generate("iMac20,1"));
    let config = opencore::write_config(
        &efi_dir,
        &sample,
        &ConfigOptions {
            smbios,
            boot_args: "-v keepsyms=1".to_string(),
            kexts: kext_names,
        },
    )?;

    // Real GPT+ESP disk for OpenCore: OVMF does not boot a vvfat directory.
    // Build it only after config.plist contains the final kext list and SMBIOS.
    esp::build_esp(&efi_dir, &opencore_image)?;

    on_stage(Stage::Disk);
    let disk = vm_dir.join("disk.qcow2");
    if !disk.is_file() {
        create_disk(&disk)?;
    }

    on_stage(Stage::Done);
    Ok(PreparedVm {
        target_id: target.id,
        vm_dir,
        recovery_raw,
        include_recovery,
        efi_dir,
        config,
        disk,
        firmware,
    })
}

/// Creates a sparse qcow2 system disk with `qemu-img`.
pub fn create_disk(disk: &Path) -> Result<(), ImageError> {
    if let Some(parent) = disk.parent() {
        fs::create_dir_all(parent)?;
    }
    let status = Command::new(crate::qemu::qemu_img_binary())
        .args(["create", "-f", "qcow2"])
        .arg(disk)
        .arg(SYSTEM_DISK_SIZE)
        .status()
        .map_err(ImageError::Io)?;
    if !status.success() {
        return Err(ImageError::Format(format!(
            "qemu-img 创建磁盘失败（{status}）"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_qcow2_system_disk() {
        if Command::new(crate::qemu::qemu_img_binary())
            .arg("--version")
            .output()
            .map(|output| !output.status.success())
            .unwrap_or(true)
        {
            return;
        }
        let dir = crate::test_support::TestDir::new("prepare");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let disk = dir.join("disk.qcow2");
        create_disk(&disk).unwrap();
        assert!(disk.is_file());

        let output = Command::new(crate::qemu::qemu_img_binary())
            .args(["info", "--output=json"])
            .arg(&disk)
            .output()
            .unwrap();
        let info = String::from_utf8_lossy(&output.stdout);
        assert!(info.contains("\"format\": \"qcow2\""), "{info}");
        assert!(info.contains("85899345920"), "{info}"); // 80 GiB
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recovery_download_is_skipped_when_raw_image_exists() {
        assert!(recovery_download_needed(true, false));
        assert!(!recovery_download_needed(true, true));
        assert!(!recovery_download_needed(false, false));
        assert!(!recovery_download_needed(false, true));
    }

    #[test]
    fn recovery_conversion_is_committed_from_temp_file() {
        let dir = crate::test_support::TestDir::new("recovery-commit");
        fs::create_dir_all(&*dir).unwrap();
        let target = dir.join("BaseSystem.img");
        let temporary = dir.join("BaseSystem.img.part");
        fs::write(&target, b"old partial image").unwrap();
        fs::write(&temporary, b"complete image").unwrap();
        commit_recovery_image(&temporary, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"complete image");
        assert!(!temporary.exists());
    }

    #[test]
    fn tiny_recovery_image_is_not_reused() {
        let dir = crate::test_support::TestDir::new("recovery-size");
        fs::create_dir_all(&*dir).unwrap();
        let raw = dir.join("BaseSystem.img");
        fs::write(&raw, b"partial").unwrap();
        assert!(!recovery_raw_ready(&raw));
        assert!(!recovery_raw_ready(&dir.join("missing.img")));
        fs::remove_file(&raw).unwrap();
        let file = fs::File::create(&raw).unwrap();
        file.set_len(MIN_RECOVERY_RAW_BYTES).unwrap();
        assert!(recovery_raw_ready(&raw));
    }

    #[test]
    fn installed_artifacts_require_core_files() {
        let dir = crate::test_support::TestDir::new("installed-ready");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("efi").join("OC")).unwrap();
        for relative in [
            "disk.qcow2",
            "opencore.img",
            "OVMF_VARS.fd",
            "efi/OC/OpenCore.efi",
            "efi/OC/config.plist",
        ] {
            fs::write(dir.join(relative), b"x").unwrap();
        }
        assert!(installed_artifacts_ready(&dir));
        fs::remove_file(dir.join("opencore.img")).unwrap();
        assert!(!installed_artifacts_ready(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_labels_are_non_empty() {
        for stage in [
            Stage::Recovery,
            Stage::ConvertRecovery,
            Stage::OpenCoreDownload,
            Stage::Kexts,
            Stage::Firmware,
            Stage::Config,
            Stage::Disk,
            Stage::Done,
        ] {
            assert!(!stage.label().is_empty());
        }
    }

    #[test]
    fn prepared_installed_vm_keeps_recovery_off() {
        let prepared = PreparedVm {
            target_id: "test",
            vm_dir: PathBuf::from("/tmp/idunn-prepared-test"),
            recovery_raw: PathBuf::from("/tmp/idunn-prepared-test/BaseSystem.img"),
            include_recovery: false,
            efi_dir: PathBuf::from("/tmp/idunn-prepared-test/efi"),
            config: PathBuf::from("/tmp/idunn-prepared-test/config.plist"),
            disk: PathBuf::from("/tmp/idunn-prepared-test/disk.qcow2"),
            firmware: Firmware {
                code: PathBuf::from("/tmp/OVMF_CODE.fd"),
                vars: PathBuf::from("/tmp/OVMF_VARS.fd"),
            },
        };
        let config = prepared.qemu_config(8192, 4, None, 0);
        assert!(!config.include_recovery);
    }
}

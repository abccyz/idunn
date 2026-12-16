// SPDX-License-Identifier: GPL-3.0-or-later

//! Diagnostic report and support bundle export.
//!
//! The report never contains the Apple SMC key: settings are serialized with
//! the key replaced by a placeholder. QEMU logs from every VM instance are
//! included (tail-limited) so support requests have the actual launch output.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zip::write::SimpleFileOptions;

use crate::config::{self, Settings};
use crate::paths;
use crate::platform::{Backend, Platform};
use crate::probe::Hardware;
use crate::targets;

const LOG_TAIL_BYTES: usize = 256 * 1024;

/// Human-readable summary of the host, targets, hardware, issues and settings.
pub fn report() -> String {
    let platform = Platform::detect();
    let hardware = Hardware::probe();
    let settings = config::load();
    let mut text = String::new();
    let generated = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    text.push_str(&format!("generated_at_unix: {generated}\n"));
    text.push_str(&format!("platform: {}\n", platform.label()));
    text.push_str(&format!(
        "os: {:?}\narch: {:?}\n",
        platform.os, platform.arch
    ));
    text.push_str(&format!("backend: {:?}\n", platform.backend()));
    let target = targets::for_platform(&platform).into_iter().next();
    let installed = target.is_some_and(|target| {
        let vm_dir = paths::vm_dir(target.id);
        if platform.backend() == Some(Backend::AppleVirtualization) {
            #[cfg(target_os = "macos")]
            {
                crate::vz::installation_complete(&vm_dir)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = vm_dir;
                false
            }
        } else {
            crate::vmstate::has_template(&vm_dir) || crate::setup_script::is_complete(&vm_dir)
        }
    });
    text.push_str(&format!("installed: {installed}\n"));
    for target in targets::for_platform(&platform) {
        text.push_str(&format!(
            "target: {} ({}) [{}]\n",
            target.name,
            target.arch.label(),
            target.id
        ));
    }
    text.push_str(&format!(
        "hardware_virtualization: {}\ncpu_virtualization: {}\n",
        hardware.hardware_virtualization, hardware.cpu_virtualization
    ));
    text.push_str(&format!(
        "iommu_groups: {}\nvfio_pci: {}\nmemory_gb: {:.1}\ndisk_free_gb: {:.1}\n",
        hardware.iommu_groups, hardware.vfio_pci, hardware.mem_gb, hardware.disk_free_gb
    ));
    text.push_str(&format!(
        "cpu: vendor={} hypervisor={} features={}\n",
        if hardware.cpu.vendor.is_empty() {
            "(unknown)"
        } else {
            &hardware.cpu.vendor
        },
        hardware.cpu.hypervisor,
        hardware.cpu.features.len()
    ));
    text.push_str(&format!(
        "qemu_cpu_model: {}\n",
        crate::qemu::cpu_model(&hardware)
    ));
    text.push_str(&format!(
        "qemu: {}\n",
        hardware
            .qemu_version
            .clone()
            .unwrap_or_else(|| "not found".to_string())
    ));
    text.push_str(&format!(
        "qemu_apple_hid: {}\n",
        crate::qemu::apple_hid_available()
    ));
    for gpu in &hardware.gpus {
        text.push_str(&format!("gpu: {}\n", gpu.label()));
    }
    text.push_str(&format!(
        "guest_gpu: {}\n",
        hardware.acceleration_note(&platform)
    ));
    if let Some(note) = hardware.reims_vgpu_note(&platform) {
        text.push_str(&format!("reims_vgpu: {note}\n"));
    }
    let issues = hardware.issues_for_install(&platform, installed);
    text.push_str(&format!("issues: {}\n", issues.len()));
    for issue in issues {
        text.push_str(&format!("- {issue}\n"));
    }
    text.push_str(&format!(
        "settings: memory_mb={} cores={} layout={:?} osk={}\n",
        settings.memory_mb,
        settings.cores,
        settings.layout,
        if settings.osk().is_some() {
            "set"
        } else {
            "unset"
        }
    ));
    text.push_str(&format!("data_dir: {}\n", paths::data_dir().display()));
    for target in targets::TARGETS {
        let dir = paths::vm_dir(target.id);
        if !dir.is_dir() {
            continue;
        }
        text.push_str(&format!("vm_dir: {}\n", dir.display()));
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut files: Vec<(String, u64)> = entries
                .flatten()
                .filter_map(|entry| {
                    let meta = entry.metadata().ok()?;
                    if !meta.is_file() {
                        return None;
                    }
                    Some((entry.file_name().to_string_lossy().into_owned(), meta.len()))
                })
                .collect();
            files.sort();
            for (name, size) in files {
                text.push_str(&format!("  {name} ({size} bytes)\n"));
            }
        }
    }
    text
}

/// Settings JSON with the Apple SMC key replaced by a placeholder.
pub fn settings_json_redacted(settings: &Settings) -> String {
    let mut value = serde_json::to_value(settings).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        let placeholder = if settings.osk().is_some() {
            "<redacted>"
        } else {
            ""
        };
        object.insert("osk".to_string(), Value::String(placeholder.to_string()));
    }
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

fn tail(bytes: &[u8], max: usize) -> &[u8] {
    if bytes.len() <= max {
        bytes
    } else {
        &bytes[bytes.len() - max..]
    }
}

/// Writes a zip bundle containing `report.txt`, the redacted settings and the
/// tail of every VM's `qemu.log`. Returns the written path.
pub fn export_bundle(path: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| format!("创建诊断目录失败：{error}"))?;
    }
    let file = fs::File::create(path).map_err(|error| format!("创建诊断包失败：{error}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("report.txt", options)
        .map_err(|error| format!("写入诊断报告失败：{error}"))?;
    zip.write_all(report().as_bytes())
        .map_err(|error| format!("写入诊断报告失败：{error}"))?;
    zip.start_file("settings.json", options)
        .map_err(|error| format!("写入设置失败：{error}"))?;
    zip.write_all(settings_json_redacted(&config::load()).as_bytes())
        .map_err(|error| format!("写入设置失败：{error}"))?;

    for target in targets::TARGETS {
        let log_path = paths::vm_dir(target.id).join("qemu.log");
        let Ok(mut log) = fs::File::open(&log_path) else {
            continue;
        };
        let mut bytes = Vec::new();
        if log.read_to_end(&mut bytes).is_err() {
            continue;
        }
        zip.start_file(format!("{}/qemu.log", target.id), options)
            .map_err(|error| format!("写入 QEMU 日志失败：{error}"))?;
        zip.write_all(tail(&bytes, LOG_TAIL_BYTES))
            .map_err(|error| format!("写入 QEMU 日志失败：{error}"))?;
    }
    zip.finish()
        .map_err(|error| format!("完成诊断包失败：{error}"))?;
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_hides_the_smc_key() {
        let settings = Settings {
            memory_mb: 8192,
            cores: 4,
            osk: "SECRET-OSK-VALUE".to_string(),
            layout: crate::config::LayoutStyle::Wizard,
            ..Settings::default()
        };
        let json = settings_json_redacted(&settings);
        assert!(!json.contains("SECRET-OSK-VALUE"));
        assert!(json.contains("<redacted>"));
    }

    #[test]
    fn report_has_platform_and_qemu_sections() {
        let text = report();
        assert!(text.contains("platform:"));
        assert!(text.contains("installed:"));
        assert!(text.contains("qemu:"));
        assert!(text.contains("settings:"));
    }

    #[test]
    fn bundle_contains_report_and_settings() {
        let unique = format!(
            "idunn-diagnostics-test-{}-{}.zip",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let path = std::env::temp_dir().join(unique);
        let written = export_bundle(&path).expect("bundle");
        let file = fs::File::open(&written).expect("open bundle");
        let mut archive = zip::ZipArchive::new(file).expect("zip");
        let mut names: Vec<String> = (0..archive.len())
            .filter_map(|index| {
                archive
                    .by_index(index)
                    .ok()
                    .map(|entry| entry.name().to_string())
            })
            .collect();
        names.sort();
        assert!(names.contains(&"report.txt".to_string()), "{names:?}");
        assert!(names.contains(&"settings.json".to_string()), "{names:?}");
        let _ = fs::remove_file(&written);
    }
}

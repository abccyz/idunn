// SPDX-License-Identifier: GPL-3.0-or-later

//! VFIO passthrough planning for a display GPU.
//!
//! Binding a device to `vfio-pci` needs root; the app only plans it and a
//! narrow privileged helper applies it later.

use std::fs;
use std::path::Path;

use crate::probe::Gpu;

#[derive(Debug, Clone)]
pub struct VfioPlan {
    pub gpu: Gpu,
    /// Whether passthrough can give macOS a usable Metal GPU.
    pub usable_by_macos: bool,
    pub reason: Option<&'static str>,
    /// Shell steps for the privileged helper. Empty when not usable.
    pub steps: Vec<String>,
}

pub fn plan(gpu: &Gpu) -> VfioPlan {
    let ids = format!("{:04x}:{:04x}", gpu.vendor, gpu.device);
    let (usable_by_macos, reason) = match gpu.vendor {
        0x1002 => (true, None),
        0x10de => (
            false,
            Some("macOS 没有适用于现代 NVIDIA 显卡的驱动，直通无法提供 Metal 加速"),
        ),
        0x8086 => (
            false,
            Some("Intel 核显在 macOS 下没有通用直通驱动，使用软件渲染"),
        ),
        _ => (false, Some("未知厂商，按软件渲染处理")),
    };
    let steps = if usable_by_macos {
        vec![
            "确认内核启动参数包含 intel_iommu=on（Intel）或 amd_iommu=on（AMD），并可加 iommu=pt"
                .into(),
            format!(
                "echo {} | tee /sys/bus/pci/devices/{}/driver_override",
                ids, gpu.pci
            ),
            format!(
                "echo {} | tee /sys/bus/pci/devices/{}/driver/unbind",
                gpu.pci, gpu.pci
            ),
            format!("echo {} | tee /sys/bus/pci/drivers/vfio-pci/bind", gpu.pci),
        ]
    } else {
        Vec::new()
    };
    VfioPlan {
        gpu: gpu.clone(),
        usable_by_macos,
        reason,
        steps,
    }
}

/// Accepts `dddd:bb:dd.f` style PCI addresses (e.g. `0000:01:00.0`).
pub fn validate_pci(address: &str) -> bool {
    let bytes = address.as_bytes();
    bytes.len() == 12
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b':',
            10 => *byte == b'.',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// Kernel driver names we are willing to write into sysfs paths.
pub fn validate_driver(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Lists the PCI devices sharing `pci`'s IOMMU group under a sysfs root.
pub fn iommu_group_devices_at(root: &Path, pci: &str) -> Result<Vec<String>, String> {
    if !validate_pci(pci) {
        return Err(format!("非法 PCI 地址：{pci}"));
    }
    let path = root
        .join("devices")
        .join(pci)
        .join("iommu_group")
        .join("devices");
    let entries =
        fs::read_dir(&path).map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
    Ok(entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect())
}

/// Lists the PCI devices sharing `pci`'s IOMMU group (Linux sysfs).
pub fn iommu_group_devices(pci: &str) -> Result<Vec<String>, String> {
    iommu_group_devices_at(Path::new("/sys/bus/pci"), pci)
}

/// Whether a PCI class can safely share a GPU's IOMMU group and be bound to
/// `vfio-pci`: display controllers, GPU audio functions and USB/USB4
/// controllers. PCI bridges, storage, network and other devices are refused
/// because binding the whole group would detach unrelated host services.
pub fn class_allowed_for_passthrough(class: u32) -> bool {
    let base = class >> 16;
    let subclass = (class >> 8) & 0xff;
    base == 0x03
        || (base == 0x04 && subclass == 0x03)
        || (base == 0x0c && matches!(subclass, 0x03 | 0x80))
}

/// True when every device class in an IOMMU group is safe to bind.
pub fn classes_allowed_for_passthrough(classes: &[u32]) -> bool {
    !classes.is_empty()
        && classes
            .iter()
            .all(|class| class_allowed_for_passthrough(*class))
}

/// PCI devices sharing `pci`'s IOMMU group, excluding `pci` itself. All of
/// them must be passed through (or be safe to unbind) before passthrough works.
pub fn group_peers(pci: &str) -> Result<Vec<String>, String> {
    let mut devices = iommu_group_devices(pci)?;
    devices.retain(|device| device != pci);
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iommu_group_devices_at_reads_parameterized_root() {
        let root = crate::test_support::TestDir::new("vfio-group");
        let _ = fs::remove_dir_all(&root);
        let dir = root
            .join("devices")
            .join("0000:01:00.0")
            .join("iommu_group")
            .join("devices");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("0000:01:00.0"), "").unwrap();
        fs::write(dir.join("0000:01:00.1"), "").unwrap();
        let mut devices = iommu_group_devices_at(&root, "0000:01:00.0").unwrap();
        devices.sort();
        assert_eq!(
            devices,
            vec!["0000:01:00.0".to_string(), "0000:01:00.1".to_string()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pci_addresses_are_validated() {
        assert!(validate_pci("0000:01:00.0"));
        assert!(validate_pci("0000:af:1f.7"));
        assert!(!validate_pci("0000:01:00"));
        assert!(!validate_pci("../etc"));
        assert!(!validate_pci("0000:0g:00.0"));
    }

    #[test]
    fn driver_names_are_validated() {
        assert!(validate_driver("amdgpu"));
        assert!(validate_driver("vfio-pci"));
        assert!(validate_driver("nvidia_drm"));
        assert!(!validate_driver(""));
        assert!(!validate_driver("a/b"));
        assert!(!validate_driver("a b"));
    }

    #[test]
    fn only_display_audio_and_usb_classes_are_allowed() {
        assert!(class_allowed_for_passthrough(0x030000)); // VGA
        assert!(class_allowed_for_passthrough(0x038000)); // other display
        assert!(class_allowed_for_passthrough(0x040300)); // HD audio
        assert!(class_allowed_for_passthrough(0x0c0330)); // USB xHCI
        assert!(class_allowed_for_passthrough(0x0c8000)); // USB4
        assert!(!class_allowed_for_passthrough(0x060400)); // PCI bridge
        assert!(!class_allowed_for_passthrough(0x010802)); // NVMe
        assert!(!class_allowed_for_passthrough(0x020000)); // Ethernet
        assert!(classes_allowed_for_passthrough(&[0x030000, 0x040300]));
        assert!(!classes_allowed_for_passthrough(&[0x030000, 0x060400]));
        assert!(!classes_allowed_for_passthrough(&[]));
    }

    #[test]
    fn lists_group_peers_when_present() {
        let pci = "0000:01:00.0";
        if !std::path::Path::new(&format!("/sys/bus/pci/devices/{pci}/iommu_group")).exists() {
            return;
        }
        let peers = group_peers(pci).unwrap();
        assert!(!peers.iter().any(|device| device == pci));
    }

    #[test]
    fn reads_iommu_group_members_when_present() {
        let pci = "0000:01:00.0";
        if !std::path::Path::new(&format!("/sys/bus/pci/devices/{pci}/iommu_group")).exists() {
            return;
        }
        let devices = iommu_group_devices(pci).unwrap();
        assert!(!devices.is_empty());
        assert!(devices.iter().any(|device| device == pci));
    }
}

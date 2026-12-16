// SPDX-License-Identifier: GPL-3.0-or-later

//! Narrow privileged helper for VFIO binding, meant to be run through
//! pkexec/polkit from the Idunn app. It accepts only validated commands.

use std::fs;
use std::path::{Path, PathBuf};

use idunn_core::vfio::{classes_allowed_for_passthrough, validate_driver, validate_pci};

const SYSFS: &str = "/sys/bus/pci";
/// Original host drivers recorded before binding, keyed by PCI address. `/run`
/// is cleared on reboot, when devices return to their host drivers anyway.
const STATE_DIR: &str = "/run/idunn-vfio";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = Path::new(SYSFS);
    let state_dir = Path::new(STATE_DIR);
    let result = match args.as_slice() {
        [command, pci] if command == "vfio-bind" => vfio_bind_recorded_at(root, state_dir, pci),
        [command, pci] if command == "vfio-bind-group" => vfio_bind_group_at(root, state_dir, pci),
        [command, pci, driver] if command == "vfio-unbind" => vfio_unbind_at(root, pci, driver),
        [command, pci] if command == "vfio-unbind-group" => {
            vfio_unbind_group_at(root, state_dir, pci)
        }
        _ => Err(
            "用法：idunn-helper vfio-bind <pci> | vfio-bind-group <pci> | vfio-unbind <pci> <driver> | vfio-unbind-group <pci>"
                .to_string(),
        ),
    };
    if let Err(error) = result {
        eprintln!("idunn-helper: {error}");
        std::process::exit(1);
    }
}

fn write_sysfs(path: &Path, value: &str) -> Result<(), String> {
    fs::write(path, value).map_err(|error| format!("写入 {} 失败：{error}", path.display()))
}

fn current_driver_at(root: &Path, pci: &str) -> Option<String> {
    fs::read_link(root.join("devices").join(pci).join("driver"))
        .ok()
        .and_then(|target| {
            target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
}

fn state_file(state_dir: &Path, pci: &str) -> PathBuf {
    state_dir.join(pci)
}

fn save_original_driver(state_dir: &Path, pci: &str, driver: Option<&str>) -> Result<(), String> {
    fs::create_dir_all(state_dir)
        .map_err(|error| format!("创建状态目录 {} 失败：{error}", state_dir.display()))?;
    let path = state_file(state_dir, pci);
    fs::write(&path, driver.unwrap_or(""))
        .map_err(|error| format!("写入原始驱动记录 {} 失败：{error}", path.display()))
}

/// Binds the device at `root` to `vfio-pci`, optionally recording its original
/// driver. Already-bound devices are a no-op so retrying a partially applied
/// group bind is safe.
fn bind_device(root: &Path, state_dir: Option<&Path>, pci: &str) -> Result<(), String> {
    if !validate_pci(pci) {
        return Err(format!("非法 PCI 地址：{pci}"));
    }
    let current = current_driver_at(root, pci);
    if current.as_deref() == Some("vfio-pci") {
        return Ok(());
    }
    if let Some(state_dir) = state_dir {
        save_original_driver(state_dir, pci, current.as_deref())?;
    }
    let device = root.join("devices").join(pci);
    write_sysfs(&device.join("driver_override"), "vfio-pci")?;
    if let Some(driver) = current {
        if !validate_driver(&driver) {
            return Err(format!("当前驱动名不合法：{driver}"));
        }
        write_sysfs(&root.join("drivers").join(&driver).join("unbind"), pci)?;
    }
    write_sysfs(&root.join("drivers").join("vfio-pci").join("bind"), pci)
}

#[cfg(all(test, unix))]
fn vfio_bind_at(root: &Path, pci: &str) -> Result<(), String> {
    bind_device(root, None, pci)
}

fn vfio_bind_recorded_at(root: &Path, state_dir: &Path, pci: &str) -> Result<(), String> {
    bind_device(root, Some(state_dir), pci)
}

/// Binds every device in the GPU's IOMMU group to vfio-pci. Passing through
/// only one device of a group is not enough for a working passthrough.
fn vfio_bind_group_at(root: &Path, state_dir: &Path, pci: &str) -> Result<(), String> {
    if !validate_pci(pci) {
        return Err(format!("非法 PCI 地址：{pci}"));
    }
    let mut devices = idunn_core::vfio::iommu_group_devices_at(root, pci)?;
    devices.sort();
    devices.dedup();
    let mut classes = Vec::with_capacity(devices.len());
    for device in &devices {
        classes.push(device_class_at(root, device)?);
    }
    if !classes_allowed_for_passthrough(&classes) {
        return Err(format!(
            "IOMMU 组含非显示/音频/USB 设备，拒绝整组绑定以免影响宿主：{devices:?}"
        ));
    }
    for device in devices {
        bind_device(root, Some(state_dir), &device)?;
    }
    Ok(())
}

fn device_class_at(root: &Path, pci: &str) -> Result<u32, String> {
    let path = root.join("devices").join(pci).join("class");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("读取 {} 失败：{error}", path.display()))?;
    u32::from_str_radix(text.trim().trim_start_matches("0x"), 16)
        .map_err(|_| format!("device class 无效：{text}"))
}

fn restore_device_at(root: &Path, pci: &str, driver: Option<&str>) -> Result<(), String> {
    if current_driver_at(root, pci).as_deref() == Some("vfio-pci") {
        write_sysfs(&root.join("drivers").join("vfio-pci").join("unbind"), pci)?;
    }
    write_sysfs(
        &root.join("devices").join(pci).join("driver_override"),
        "\n",
    )?;
    if let Some(driver) = driver {
        if !validate_driver(driver) {
            return Err(format!("记录的驱动名不合法：{driver}"));
        }
        write_sysfs(&root.join("drivers").join(driver).join("bind"), pci)?;
    }
    Ok(())
}

/// Restores every device in the IOMMU group that is still bound to vfio-pci to
/// the host driver recorded when the group was bound. Each function (GPU,
/// audio, USB, ...) may use a different driver, so one hardcoded driver is not
/// enough. Missing records are reported after restoring what can be restored.
fn vfio_unbind_group_at(root: &Path, state_dir: &Path, pci: &str) -> Result<(), String> {
    if !validate_pci(pci) {
        return Err(format!("非法 PCI 地址：{pci}"));
    }
    let mut devices = idunn_core::vfio::iommu_group_devices_at(root, pci)?;
    devices.sort();
    devices.dedup();
    let mut missing = Vec::new();
    for device in devices {
        let path = state_file(state_dir, &device);
        if current_driver_at(root, &device).as_deref() == Some("vfio-pci") {
            match fs::read_to_string(&path) {
                Ok(text) => {
                    let saved = text.trim().to_string();
                    let driver = if saved.is_empty() {
                        None
                    } else {
                        Some(saved.as_str())
                    };
                    restore_device_at(root, &device, driver)?;
                    let _ = fs::remove_file(&path);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing.push(device);
                }
                Err(error) => {
                    return Err(format!("读取 {} 失败：{error}", path.display()));
                }
            }
        } else {
            let _ = fs::remove_file(&path);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "以下设备缺少原始驱动记录，未恢复：{}",
            missing.join(", ")
        ))
    }
}

/// Returns the device to a host driver: unbind its current driver, clear the
/// override, then bind the named driver. Already on the named driver is a
/// no-op.
fn vfio_unbind_at(root: &Path, pci: &str, driver: &str) -> Result<(), String> {
    if !validate_pci(pci) {
        return Err(format!("非法 PCI 地址：{pci}"));
    }
    if !validate_driver(driver) {
        return Err(format!("非法驱动名：{driver}"));
    }
    let current = current_driver_at(root, pci);
    if current.as_deref() == Some(driver) {
        return Ok(());
    }
    if let Some(current) = current {
        if !validate_driver(&current) {
            return Err(format!("当前驱动名不合法：{current}"));
        }
        write_sysfs(&root.join("drivers").join(&current).join("unbind"), pci)?;
    }
    write_sysfs(
        &root.join("devices").join(pci).join("driver_override"),
        "\n",
    )?;
    write_sysfs(&root.join("drivers").join(driver).join("bind"), pci)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    const PCI: &str = "0000:01:00.0";
    const PEER: &str = "0000:01:00.1";

    fn fake_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("idunn-helper-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["drivers/vfio-pci", "drivers/amdgpu", "devices"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "drivers/vfio-pci/bind",
            "drivers/vfio-pci/unbind",
            "drivers/amdgpu/bind",
            "drivers/amdgpu/unbind",
        ] {
            fs::write(root.join(file), "").unwrap();
        }
        let device = root.join("devices").join(PCI);
        fs::create_dir_all(&device).unwrap();
        fs::write(device.join("driver_override"), "").unwrap();
        point_driver(&root, "amdgpu");
        root
    }

    fn point_device_driver(root: &Path, pci: &str, driver: &str) {
        let link = root.join("devices").join(pci).join("driver");
        let _ = fs::remove_file(&link);
        symlink(root.join("drivers").join(driver), &link).unwrap();
    }

    fn point_driver(root: &Path, driver: &str) {
        point_device_driver(root, PCI, driver);
    }

    fn fake_group(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("idunn-helper-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for driver in ["vfio-pci", "amdgpu", "snd_hda_intel"] {
            fs::create_dir_all(root.join("drivers").join(driver)).unwrap();
            for file in ["bind", "unbind"] {
                fs::write(root.join("drivers").join(driver).join(file), "").unwrap();
            }
        }
        for (pci, driver, class) in [
            (PCI, "amdgpu", "0x030000"),
            (PEER, "snd_hda_intel", "0x040300"),
        ] {
            let device = root.join("devices").join(pci);
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("driver_override"), "").unwrap();
            fs::write(device.join("class"), format!("{class}\n")).unwrap();
            point_device_driver(&root, pci, driver);
        }
        let group = root
            .join("devices")
            .join(PCI)
            .join("iommu_group")
            .join("devices");
        fs::create_dir_all(&group).unwrap();
        fs::write(group.join(PCI), "").unwrap();
        fs::write(group.join(PEER), "").unwrap();
        let state = root.join("state");
        (root, state)
    }

    fn read(root: &Path, relative: &str) -> String {
        fs::read_to_string(root.join(relative)).unwrap()
    }

    #[test]
    fn bind_unbinds_current_driver_and_writes_override() {
        let root = fake_root("bind");
        vfio_bind_at(&root, PCI).unwrap();
        assert_eq!(
            read(&root, "devices/0000:01:00.0/driver_override"),
            "vfio-pci"
        );
        assert_eq!(read(&root, "drivers/amdgpu/unbind"), PCI);
        assert_eq!(read(&root, "drivers/vfio-pci/bind"), PCI);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bind_is_idempotent_when_already_on_vfio_pci() {
        let root = fake_root("bind-idempotent");
        point_driver(&root, "vfio-pci");
        fs::write(root.join("drivers/vfio-pci/bind"), "sentinel").unwrap();
        vfio_bind_at(&root, PCI).unwrap();
        assert_eq!(read(&root, "drivers/vfio-pci/bind"), "sentinel");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unbind_returns_device_to_host_driver_and_is_idempotent() {
        let root = fake_root("unbind");
        point_driver(&root, "vfio-pci");
        vfio_unbind_at(&root, PCI, "amdgpu").unwrap();
        assert_eq!(read(&root, "drivers/vfio-pci/unbind"), PCI);
        assert_eq!(read(&root, "devices/0000:01:00.0/driver_override"), "\n");
        assert_eq!(read(&root, "drivers/amdgpu/bind"), PCI);

        point_driver(&root, "amdgpu");
        fs::write(root.join("drivers/amdgpu/bind"), "sentinel").unwrap();
        vfio_unbind_at(&root, PCI, "amdgpu").unwrap();
        assert_eq!(read(&root, "drivers/amdgpu/bind"), "sentinel");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_arguments_are_rejected_before_touching_sysfs() {
        let root = fake_root("invalid");
        assert!(vfio_bind_at(&root, "../etc/passwd").is_err());
        assert!(vfio_unbind_at(&root, PCI, "bad/driver").is_err());
        assert_eq!(read(&root, "devices/0000:01:00.0/driver_override"), "");
        assert_eq!(read(&root, "drivers/amdgpu/unbind"), "");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn group_bind_and_unbind_restore_each_original_driver() {
        let (root, state) = fake_group("group");
        vfio_bind_group_at(&root, &state, PCI).unwrap();
        for pci in [PCI, PEER] {
            assert_eq!(
                read(&root, &format!("devices/{pci}/driver_override")),
                "vfio-pci"
            );
        }
        assert_eq!(read(&root, "state/0000:01:00.0"), "amdgpu");
        assert_eq!(read(&root, "state/0000:01:00.1"), "snd_hda_intel");

        // The kernel switches the driver symlinks after the sysfs writes.
        point_device_driver(&root, PCI, "vfio-pci");
        point_device_driver(&root, PEER, "vfio-pci");
        vfio_unbind_group_at(&root, &state, PCI).unwrap();
        assert_eq!(read(&root, "drivers/amdgpu/bind"), PCI);
        assert_eq!(read(&root, "drivers/snd_hda_intel/bind"), PEER);
        for pci in [PCI, PEER] {
            assert_eq!(read(&root, &format!("devices/{pci}/driver_override")), "\n");
            assert!(!root.join(format!("state/{pci}")).exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn group_bind_refuses_unsafe_peer_class() {
        let (root, state) = fake_group("group-bridge");
        fs::write(root.join("devices").join(PEER).join("class"), "0x060400\n").unwrap();
        let error = vfio_bind_group_at(&root, &state, PCI).unwrap_err();
        assert!(error.contains("非显示/音频/USB"), "{error}");
        assert_eq!(read(&root, "drivers/vfio-pci/bind"), "");
        assert_eq!(read(&root, "devices/0000:01:00.0/driver_override"), "");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn group_unbind_reports_missing_original_driver() {
        let (root, state) = fake_group("group-missing");
        point_device_driver(&root, PCI, "vfio-pci");
        let error = vfio_unbind_group_at(&root, &state, PCI).unwrap_err();
        assert!(error.contains("原始驱动记录"), "{error}");
        let _ = fs::remove_dir_all(&root);
    }
}

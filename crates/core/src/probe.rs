// SPDX-License-Identifier: GPL-3.0-or-later

//! Host capability detection: hardware virtualization, IOMMU, GPUs, memory,
//! disk space and the QEMU toolchain, on Linux, Windows and macOS.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sysinfo::{Disks, System};

use crate::paths;
use crate::platform::{Arch, Backend, Hypervisor, Os, Platform};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gpu {
    /// PCI address, e.g. `0000:01:00.0`.
    pub pci: String,
    pub vendor: u16,
    pub device: u16,
    pub driver: Option<String>,
    /// Whether this GPU is the host's boot/primary display adapter.
    pub boot_vga: bool,
    /// Human-readable adapter name when the platform exposes one.
    pub name: Option<String>,
    /// Whether the GPU's IOMMU group contains only display/audio/USB
    /// controllers (safe for whole-group VFIO binding).
    pub group_safe: bool,
}

impl Gpu {
    pub fn vendor_name(&self) -> &'static str {
        match self.vendor {
            0x10de => "NVIDIA",
            0x1002 => "AMD",
            0x8086 => "Intel",
            _ => "未知厂商",
        }
    }

    pub fn label(&self) -> String {
        match self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(name) => format!("{name} [{:04x}:{:04x}]", self.vendor, self.device),
            None => format!(
                "{} [{:04x}:{:04x}] {}",
                self.vendor_name(),
                self.vendor,
                self.device,
                self.pci
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acceleration {
    Software,
    GpuPassthrough(Gpu),
}

/// Host CPU facts used to choose a macOS-compatible QEMU CPU model.
#[derive(Debug, Clone, Default)]
pub struct CpuInfo {
    /// CPUID vendor string, e.g. `GenuineIntel` or `AuthenticAMD`.
    pub vendor: String,
    /// Lower-case CPU feature names (`/proc/cpuinfo` on Linux, CPUID on
    /// Windows/macOS x86_64).
    pub features: Vec<String>,
    /// The CPU reports running under a hypervisor (nested virtualization).
    pub hypervisor: bool,
}

impl CpuInfo {
    pub fn probe() -> CpuInfo {
        #[cfg(target_os = "linux")]
        {
            let Ok(info) = fs::read_to_string("/proc/cpuinfo") else {
                return CpuInfo::default();
            };
            let mut vendor = String::new();
            let mut features = Vec::new();
            for line in info.lines() {
                if let Some((key, value)) = line.split_once(':') {
                    match key.trim() {
                        "vendor_id" if vendor.is_empty() => vendor = value.trim().to_string(),
                        "flags" if features.is_empty() => {
                            features = value.split_whitespace().map(str::to_string).collect();
                        }
                        _ => {}
                    }
                }
            }
            let hypervisor = features.iter().any(|flag| flag == "hypervisor");
            CpuInfo {
                vendor,
                features,
                hypervisor,
            }
        }
        #[cfg(target_os = "windows")]
        {
            let identifier = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default();
            let vendor = if identifier.contains("GenuineIntel") {
                "GenuineIntel"
            } else if identifier.contains("AuthenticAMD") {
                "AuthenticAMD"
            } else {
                ""
            };
            let features = cpuid_feature_names();
            let hypervisor = features.iter().any(|flag| flag == "hypervisor");
            CpuInfo {
                vendor: vendor.to_string(),
                features,
                hypervisor,
            }
        }
        #[cfg(target_os = "macos")]
        {
            let vendor = Command::new("sysctl")
                .args(["-n", "machdep.cpu.vendor"])
                .output()
                .ok()
                .filter(|output| output.status.success())
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                .unwrap_or_default();
            let features = cpuid_feature_names();
            let hypervisor = Command::new("sysctl")
                .args(["-n", "kern.hv_vmm_present"])
                .output()
                .ok()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "1")
                .unwrap_or(false)
                || features.iter().any(|flag| flag == "hypervisor");
            CpuInfo {
                vendor,
                features,
                hypervisor,
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        {
            CpuInfo::default()
        }
    }

    pub fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|flag| flag == feature)
    }

    pub fn is_intel(&self) -> bool {
        self.vendor == "GenuineIntel"
    }
}

#[derive(Debug, Clone)]
pub struct Hardware {
    /// A hardware virtualization backend QEMU can use is available
    /// (KVM on Linux, WHPX on Windows, HVF on macOS).
    pub hardware_virtualization: bool,
    pub cpu_virtualization: bool,
    pub iommu_groups: usize,
    pub vfio_pci: bool,
    pub mem_gb: f64,
    pub disk_free_gb: f64,
    pub qemu_version: Option<String>,
    pub cpu: CpuInfo,
    pub gpus: Vec<Gpu>,
}

/// Minimums the app insists on before starting a macOS VM.
pub const MIN_MEMORY_GB: f64 = 8.0;
pub const RECOMMENDED_MEMORY_GB: f64 = 16.0;
pub const MIN_DISK_GB: f64 = 80.0;

#[cfg(target_arch = "x86_64")]
#[cfg_attr(target_os = "linux", allow(dead_code))]
#[allow(unused_unsafe)]
fn cpuid_feature_names() -> Vec<String> {
    use std::arch::x86_64::{__cpuid, __cpuid_count};
    let max_leaf = unsafe { __cpuid(0) }.eax;
    let leaf1 = unsafe { __cpuid(1) };
    let mut features = Vec::new();
    if leaf1.ecx & (1 << 12) != 0 {
        features.push("fma".to_string());
    }
    if leaf1.ecx & (1 << 28) != 0 {
        features.push("avx".to_string());
    }
    if leaf1.ecx & (1 << 31) != 0 {
        features.push("hypervisor".to_string());
    }
    if max_leaf >= 7 {
        let leaf7 = unsafe { __cpuid_count(7, 0) };
        if leaf7.ebx & (1 << 5) != 0 {
            features.push("avx2".to_string());
        }
    }
    features
}

#[cfg(not(target_arch = "x86_64"))]
fn cpuid_feature_names() -> Vec<String> {
    Vec::new()
}

impl Hardware {
    pub fn probe() -> Hardware {
        let platform = Platform::detect();
        let cpu_virtualization = match platform.os {
            Os::Linux => cpu_has_virtualization(),
            // Windows and macOS expose the capability through the backend.
            _ => platform.hypervisor != Hypervisor::None,
        };
        Hardware {
            hardware_virtualization: platform.hypervisor != Hypervisor::None,
            cpu_virtualization,
            iommu_groups: if platform.os == Os::Linux {
                count_dir("/sys/kernel/iommu_groups")
            } else {
                0
            },
            vfio_pci: platform.os == Os::Linux
                && Path::new("/sys/bus/pci/drivers/vfio-pci").exists(),
            mem_gb: total_memory_gb(),
            disk_free_gb: free_disk_gb(&paths::data_dir()),
            qemu_version: qemu_version(),
            cpu: CpuInfo::probe(),
            gpus: display_gpus(),
        }
    }

    /// Actionable problems that stop the VM from starting on `platform`.
    /// Empty means ready.
    pub fn issues_for(&self, platform: &Platform) -> Vec<String> {
        self.issues_for_install(platform, false)
    }

    /// Like [`Self::issues_for`], but an already-installed VM no longer needs
    /// room for a fresh 80 GB system image.
    pub fn issues_for_install(&self, platform: &Platform, installed: bool) -> Vec<String> {
        let tcg = platform.backend() == Some(Backend::QemuTcg);
        let mut issues = Vec::new();
        if !self.cpu_virtualization && !tcg && platform.os != Os::MacOs {
            issues.push("CPU 未开启硬件虚拟化，请在 BIOS/UEFI 中开启 VT-x/AMD-V".to_string());
        }
        if !self.hardware_virtualization && !tcg {
            issues.push(
                if platform.os == Os::MacOs {
                    "没有可用的硬件虚拟化后端：macOS 需要 Hypervisor.framework (HVF)"
                } else {
                    "没有可用的硬件虚拟化后端：Linux 检查 /dev/kvm，Windows 检查 WHPX，macOS 检查 Hypervisor.framework"
                }
                .to_string(),
            );
        }
        if platform.arch == Arch::X86_64
            && platform.backend() != Some(Backend::QemuTcg)
            && !self.cpu.features.is_empty()
            && (!self.cpu.has("avx2") || !self.cpu.has("fma"))
        {
            issues.push("CPU 缺少 AVX2/FMA，macOS 26 无法运行".to_string());
        }
        // The Apple Virtualization backend runs natively and never starts QEMU.
        if platform.backend() != Some(Backend::AppleVirtualization) && self.qemu_version.is_none() {
            issues.push(
                "未找到 qemu-system-x86_64（Linux: sudo apt install qemu-system-x86；Windows/macOS: 安装 QEMU）"
                    .to_string(),
            );
        }
        if platform.backend() != Some(Backend::AppleVirtualization) && self.qemu_version.is_some() {
            issues.extend(
                qemu_asset_issues(
                    crate::qemu::find_qemu_img().is_some(),
                    crate::qemu::find_ovmf().is_some(),
                )
                .into_iter()
                .map(str::to_string),
            );
        }
        if self.mem_gb < MIN_MEMORY_GB {
            issues.push(format!(
                "内存不足：至少 {MIN_MEMORY_GB:.0} GB，建议 {RECOMMENDED_MEMORY_GB:.0} GB 以上"
            ));
        }
        if !installed && self.disk_free_gb < MIN_DISK_GB {
            issues.push(format!("磁盘可用空间不足 {MIN_DISK_GB:.0} GB"));
        }
        issues
    }

    /// Actionable problems on this host's platform.
    pub fn issues(&self) -> Vec<String> {
        self.issues_for(&Platform::detect())
    }

    pub fn is_ready(&self) -> bool {
        self.issues().is_empty()
    }

    /// Whether the host can run a VM on the given platform (TCG needs no
    /// hardware virtualization).
    pub fn is_ready_for(&self, platform: &Platform) -> bool {
        self.issues_for(platform).is_empty()
    }

    /// Whether an already-installed VM can start on `platform`.
    pub fn is_ready_for_install(&self, platform: &Platform, installed: bool) -> bool {
        self.issues_for_install(platform, installed).is_empty()
    }

    /// How the guest display should be rendered on this host.
    ///
    /// Passthrough is only selected when the machine actually supports it:
    /// IOMMU groups and vfio-pci must be available, and the GPU must be one
    /// macOS can drive (see [`crate::vfio::plan`]). Among candidates, prefer a
    /// non-primary GPU so the host keeps its boot display, then an already
    /// bound device. Every other machine falls back to software rendering.
    pub fn acceleration(&self) -> Acceleration {
        if !self.vfio_pci || self.iommu_groups == 0 {
            return Acceleration::Software;
        }
        let mut candidates: Vec<&Gpu> = self
            .gpus
            .iter()
            .filter(|gpu| gpu.group_safe && crate::vfio::plan(gpu).usable_by_macos)
            .collect();
        candidates.sort_by_key(|gpu| (gpu.boot_vga, gpu.driver.as_deref() != Some("vfio-pci")));
        match candidates.first() {
            Some(gpu) => Acceleration::GpuPassthrough((*gpu).clone()),
            None => Acceleration::Software,
        }
    }

    /// Human-readable explanation of the acceleration choice for this machine.
    pub fn acceleration_note(&self, platform: &Platform) -> &'static str {
        if platform.backend() == Some(Backend::AppleVirtualization) {
            return "Apple Virtualization 半虚拟化 GPU";
        }
        if !self
            .gpus
            .iter()
            .any(|gpu| crate::vfio::plan(gpu).usable_by_macos)
        {
            return "软件渲染：未发现 macOS 可用的 AMD GPU（NVIDIA/Intel 无对应 Metal 驱动）";
        }
        if platform.os != Os::Linux {
            return "软件渲染：当前平台不提供 VFIO 直通（可评估 reims-vgpu 路径）";
        }
        if self.iommu_groups == 0 {
            return "软件渲染：IOMMU 未开启";
        }
        if !self.vfio_pci {
            return "软件渲染：vfio-pci 未加载";
        }
        if !self
            .gpus
            .iter()
            .any(|gpu| gpu.group_safe && crate::vfio::plan(gpu).usable_by_macos)
        {
            return "软件渲染：IOMMU 组含不安全的非显示/音频/USB 设备";
        }
        "VFIO 直通：IOMMU + vfio-pci + macOS 可用 AMD GPU"
    }

    /// Status of the Vulkan → guest-Metal path (reims-vgpu), when this host
    /// could evaluate it. Idunn does not launch reims-vgpu yet; the note makes
    /// the missing prerequisites visible instead of silently using software.
    pub fn reims_vgpu_note(&self, platform: &Platform) -> Option<String> {
        if platform.os != Os::Linux {
            return None;
        }
        reims_vgpu_note_from(
            platform,
            hardware_vulkan_available(&self.gpus),
            kernel_release().as_deref(),
            reims_ctl_installed(),
        )
    }
}

fn hardware_vulkan_available(gpus: &[Gpu]) -> bool {
    const DIRS: [&str; 3] = [
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
        "/usr/local/share/vulkan/icd.d",
    ];
    gpus.iter().any(|gpu| {
        let icds: &[&str] = match gpu.vendor {
            0x10de => &["nvidia_icd.json", "nouveau_icd.json"],
            0x1002 => &["radeon_icd.json"],
            0x8086 => &["intel_icd.json"],
            0x106b => &["asahi_icd.json"],
            _ => &[],
        };
        DIRS.iter()
            .any(|dir| icds.iter().any(|icd| Path::new(dir).join(icd).is_file()))
    })
}

fn kernel_release() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn kernel_version(release: &str) -> Option<(u32, u32)> {
    let mut parts = release
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// Directories `reims-ctl` can live in: `PATH` first, then the places the
/// reims-vgpu installer puts it. A GUI launched from the desktop often has a
/// `PATH` without those user directories (the installer puts `reims-ctl`
/// beside cargo in `~/.cargo/bin`), so looking only at `PATH` reports a
/// false "not found".
fn reims_ctl_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if let Some(home) = home {
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".local").join("bin"));
    }
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }
    dirs
}

fn reims_ctl_name() -> &'static str {
    if cfg!(windows) {
        "reims-ctl.exe"
    } else {
        "reims-ctl"
    }
}

fn reims_ctl_in_dirs(dirs: &[PathBuf]) -> bool {
    let name = reims_ctl_name();
    dirs.iter().any(|dir| dir.join(name).is_file())
}

fn reims_ctl_installed() -> bool {
    reims_ctl_in_dirs(&reims_ctl_dirs())
}

fn reims_vgpu_note_from(
    platform: &Platform,
    vulkan: bool,
    kernel: Option<&str>,
    reims_ctl: bool,
) -> Option<String> {
    if platform.os != Os::Linux {
        return None;
    }
    if !vulkan {
        return Some("未检测到与硬件 GPU 匹配的 Vulkan ICD（reims-vgpu 尚未接入）".to_string());
    }
    let kernel = kernel.unwrap_or("未知");
    let Some(version) = kernel_version(kernel) else {
        return Some(format!(
            "Vulkan 可用，但无法识别 Linux 内核版本 {kernel}（reims-vgpu 尚未接入）"
        ));
    };
    // reims-vgpu refuses macOS VMs on older kernels (7.2 is its current floor).
    if version < (7, 2) {
        return Some(format!(
            "Vulkan 可用，但 Linux 内核 {kernel} < 7.2（驱动要求；reims-vgpu 尚未接入）"
        ));
    }
    if !reims_ctl {
        return Some(
            "Vulkan 与内核满足要求，但未检测到 reims-ctl（安装 reims-vgpu 后可用；Idunn 尚未接入该后端）"
                .to_string(),
        );
    }
    Some(
        "reims-vgpu：环境前置条件已具备（Vulkan + 内核 ≥7.2 + reims-ctl）；Idunn 尚未接入该后端"
            .to_string(),
    )
}

fn qemu_asset_issues(qemu_img: bool, ovmf: bool) -> Vec<&'static str> {
    let mut issues = Vec::new();
    if !qemu_img {
        issues.push(
            "未找到 qemu-img（Linux: sudo apt install qemu-utils；Windows/macOS: 安装 QEMU）",
        );
    }
    if !ovmf {
        issues.push(
            "未找到 OVMF 固件（Linux: sudo apt install ovmf；Windows/macOS 确认 QEMU share 目录含 edk2-x86_64-code.fd/vars.fd，或设置 IDUNN_OVMF_CODE/IDUNN_OVMF_VARS）",
        );
    }
    issues
}

fn cpu_has_virtualization() -> bool {
    let Ok(info) = fs::read_to_string("/proc/cpuinfo") else {
        return false;
    };
    info.lines()
        .filter_map(|line| line.strip_prefix("flags"))
        .flat_map(|flags| flags.split_whitespace())
        .any(|flag| matches!(flag, "vmx" | "svm"))
}

fn count_dir(path: &str) -> usize {
    fs::read_dir(path).map(|dir| dir.count()).unwrap_or(0)
}

fn total_memory_gb() -> f64 {
    let Ok(mut system) = System::new() else {
        return 0.0;
    };
    system.refresh_memory();
    system.total_memory() as f64 / (1024.0 * 1024.0 * 1024.0)
}

/// Free space on the filesystem that holds `path` (busiest matching mount),
/// falling back to the disk with the most free space.
fn free_disk_gb(path: &Path) -> f64 {
    let Ok(disks) = Disks::new_with_refreshed_list() else {
        return 0.0;
    };
    let best = disks
        .iter()
        .filter(|disk| path.starts_with(disk.mount_point()))
        .max_by_key(|disk| disk.mount_point().components().count())
        .or_else(|| disks.iter().max_by_key(|disk| disk.available_space()));
    best.map(|disk| disk.available_space() as f64 / (1024.0 * 1024.0 * 1024.0))
        .unwrap_or(0.0)
}

fn qemu_version() -> Option<String> {
    let output = Command::new(crate::qemu::qemu_binary())
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?;
    Some(
        line.trim_start_matches("QEMU emulator version ")
            .split_whitespace()
            .next()
            .unwrap_or(line)
            .to_string(),
    )
}

#[cfg(target_os = "linux")]
fn iommu_group_is_safe(device: &Path) -> bool {
    iommu_group_is_safe_at(Path::new("/sys/bus/pci/devices"), device)
}

#[cfg(target_os = "linux")]
fn iommu_group_is_safe_at(pci_root: &Path, device: &Path) -> bool {
    let Ok(entries) = fs::read_dir(device.join("iommu_group").join("devices")) else {
        return false;
    };
    let mut classes = Vec::new();
    for entry in entries.flatten() {
        let Some(class) = read_hex(&pci_root.join(entry.file_name()).join("class")) else {
            return false;
        };
        classes.push(class);
    }
    crate::vfio::classes_allowed_for_passthrough(&classes)
}

#[cfg(target_os = "linux")]
fn display_gpus() -> Vec<Gpu> {
    let Ok(devices) = fs::read_dir("/sys/bus/pci/devices") else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for device in devices.flatten() {
        let name = device.file_name().to_string_lossy().into_owned();
        let Some(class) = read_hex(&device.path().join("class")) else {
            continue;
        };
        // PCI base class 0x03 is "display controller" (VGA, 3D, other).
        if class >> 16 != 0x03 {
            continue;
        }
        let (Some(vendor), Some(device_id)) = (
            read_hex(&device.path().join("vendor")),
            read_hex(&device.path().join("device")),
        ) else {
            continue;
        };
        let driver = fs::read_link(device.path().join("driver"))
            .ok()
            .and_then(|target| {
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            });
        gpus.push(Gpu {
            pci: name,
            vendor: vendor as u16,
            device: device_id as u16,
            driver,
            boot_vga: read_hex(&device.path().join("boot_vga")).unwrap_or(0) != 0,
            name: None,
            group_safe: iommu_group_is_safe(&device.path()),
        });
    }
    gpus
}

#[cfg(windows)]
fn display_gpus() -> Vec<Gpu> {
    let script = "Get-CimInstance Win32_VideoController | ForEach-Object { '{0}|{1}' -f $_.PNPDeviceID,$_.Name }";
    let Ok(output) = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_windows_gpus(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(windows, test))]
fn parse_windows_gpus(text: &str) -> Vec<Gpu> {
    fn token_hex(id: &str, prefix: &str) -> Option<u16> {
        let start = id.find(prefix)? + prefix.len();
        let digits = id.get(start..start + 4)?;
        u16::from_str_radix(digits, 16).ok()
    }

    let mut gpus = Vec::new();
    for line in text.lines() {
        let mut fields = line.splitn(2, '|');
        let id = fields.next().unwrap_or_default().trim();
        let name = fields
            .next()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string);
        let (Some(vendor), Some(device)) = (token_hex(id, "VEN_"), token_hex(id, "DEV_")) else {
            continue;
        };
        gpus.push(Gpu {
            pci: id.to_string(),
            vendor,
            device,
            driver: None,
            boot_vga: false,
            name,
            group_safe: true,
        });
    }
    gpus
}

#[cfg(target_os = "macos")]
fn display_gpus() -> Vec<Gpu> {
    let Ok(output) = Command::new("system_profiler")
        .args(["SPDisplaysDataType", "-json"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_macos_gpus(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn parse_macos_gpus(json: &str) -> Vec<Gpu> {
    fn hex_token(text: &str) -> Option<u16> {
        let start = text.find("0x")? + 2;
        let digits: String = text[start..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .take(4)
            .collect();
        u16::from_str_radix(&digits, 16).ok()
    }

    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(entries) = value.get("SPDisplaysDataType").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let get = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| entry.get(*key).and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let name = get(&["_name", "sppci_model", "spdisplays_chipset_model"]).map(str::to_string);
        let vendor = get(&["sppci_vendor", "spdisplays_vendor"])
            .and_then(hex_token)
            .or_else(|| {
                name.as_deref()
                    .filter(|name| name.starts_with("Apple"))
                    .map(|_| 0x106b)
            })
            .unwrap_or(0);
        let device = get(&["sppci_device_id", "spdisplays_device-id"])
            .and_then(hex_token)
            .unwrap_or(0);
        if name.is_none() && vendor == 0 && device == 0 {
            continue;
        }
        gpus.push(Gpu {
            pci: String::new(),
            vendor,
            device,
            driver: None,
            boot_vga: index == 0,
            name,
            group_safe: true,
        });
    }
    gpus
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn display_gpus() -> Vec<Gpu> {
    Vec::new()
}

#[cfg(target_os = "linux")]
fn read_hex(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim().trim_start_matches("0x");
    u32::from_str_radix(text, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::Arch;

    fn hardware(qemu_version: Option<String>) -> Hardware {
        Hardware {
            hardware_virtualization: true,
            cpu_virtualization: true,
            iommu_groups: 0,
            vfio_pci: false,
            mem_gb: 16.0,
            disk_free_gb: 200.0,
            qemu_version,
            cpu: CpuInfo::default(),
            gpus: Vec::new(),
        }
    }

    #[test]
    fn avx2_and_fma_are_checked_on_other_x86_hosts() {
        let platforms = [
            Platform {
                os: Os::Windows,
                arch: Arch::X86_64,
                hypervisor: crate::platform::Hypervisor::Whpx,
            },
            Platform {
                os: Os::MacOs,
                arch: Arch::X86_64,
                hypervisor: crate::platform::Hypervisor::Hvf,
            },
        ];
        for platform in platforms {
            let mut hw = hardware(Some("10.2.1".into()));
            hw.cpu.features = vec!["sse4_2".into()];
            assert!(
                hw.issues_for(&platform)
                    .iter()
                    .any(|issue| issue.contains("AVX2/FMA"))
            );
            hw.cpu.features = vec!["avx2".into(), "fma".into()];
            assert!(
                !hw.issues_for(&platform)
                    .iter()
                    .any(|issue| issue.contains("AVX2/FMA"))
            );
        }
    }

    #[test]
    fn gpu_passthrough_requires_machine_support() {
        let amd = Gpu {
            pci: "0000:03:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: false,
            name: None,
            group_safe: true,
        };
        let mut hw = hardware(None);
        hw.gpus = vec![amd.clone()];
        assert!(matches!(hw.acceleration(), Acceleration::Software));

        hw.iommu_groups = 24;
        hw.vfio_pci = false;
        assert!(matches!(hw.acceleration(), Acceleration::Software));

        hw.vfio_pci = true;
        assert!(
            matches!(hw.acceleration(), Acceleration::GpuPassthrough(gpu) if gpu.pci == amd.pci)
        );

        let nvidia = Gpu {
            pci: "0000:01:00.0".into(),
            vendor: 0x10de,
            device: 0x2c05,
            driver: Some("nvidia".into()),
            boot_vga: true,
            name: None,
            group_safe: true,
        };
        hw.gpus = vec![nvidia];
        assert!(matches!(hw.acceleration(), Acceleration::Software));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn iommu_group_safety_reads_device_classes() {
        let root = crate::test_support::TestDir::new("iommu-class");
        let _ = fs::remove_dir_all(&root);
        let pci_root = root.join("devices");
        let gpu = pci_root.join("0000:03:00.0");
        fs::create_dir_all(gpu.join("iommu_group").join("devices")).unwrap();
        fs::write(
            gpu.join("iommu_group").join("devices").join("0000:03:00.0"),
            "",
        )
        .unwrap();
        fs::write(
            gpu.join("iommu_group").join("devices").join("0000:03:00.1"),
            "",
        )
        .unwrap();
        fs::create_dir_all(pci_root.join("0000:03:00.0")).unwrap();
        fs::create_dir_all(pci_root.join("0000:03:00.1")).unwrap();
        fs::write(pci_root.join("0000:03:00.0").join("class"), "0x030000\n").unwrap();
        fs::write(pci_root.join("0000:03:00.1").join("class"), "0x040300\n").unwrap();
        assert!(iommu_group_is_safe_at(&pci_root, &gpu));

        fs::write(pci_root.join("0000:03:00.1").join("class"), "0x060400\n").unwrap();
        assert!(!iommu_group_is_safe_at(&pci_root, &gpu));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gpu_passthrough_skips_unsafe_iommu_group() {
        let mut hw = hardware(None);
        hw.iommu_groups = 24;
        hw.vfio_pci = true;
        hw.gpus = vec![Gpu {
            pci: "0000:03:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: false,
            name: None,
            group_safe: false,
        }];
        assert!(matches!(hw.acceleration(), Acceleration::Software));
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        assert!(hw.acceleration_note(&platform).contains("IOMMU 组"));
    }

    #[test]
    fn gpu_passthrough_prefers_non_boot_gpu() {
        let primary = Gpu {
            pci: "0000:04:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: true,
            name: None,
            group_safe: true,
        };
        let secondary = Gpu {
            pci: "0000:09:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: false,
            name: None,
            group_safe: true,
        };
        let mut hw = hardware(None);
        hw.iommu_groups = 24;
        hw.vfio_pci = true;
        hw.gpus = vec![primary, secondary];
        assert!(
            matches!(hw.acceleration(), Acceleration::GpuPassthrough(gpu) if gpu.pci == "0000:09:00.0")
        );
    }

    #[test]
    fn windows_gpu_output_is_parsed() {
        let gpus = parse_windows_gpus(
            "PCI\\VEN_10DE&DEV_2C05&SUBSYS_00000000|NVIDIA GeForce RTX 5070 Ti\n",
        );
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].vendor, 0x10de);
        assert_eq!(gpus[0].device, 0x2c05);
        assert_eq!(gpus[0].name.as_deref(), Some("NVIDIA GeForce RTX 5070 Ti"));
        assert!(parse_windows_gpus("not a pci device|Software Adapter").is_empty());
    }

    #[test]
    fn macos_gpu_json_is_parsed() {
        let gpus = parse_macos_gpus(
            r#"{"SPDisplaysDataType":[{"_name":"Apple M3 Max","sppci_vendor":"Apple (0x106b)"}]}"#,
        );
        assert_eq!(gpus.len(), 1);
        assert_eq!(gpus[0].vendor, 0x106b);
        assert_eq!(gpus[0].name.as_deref(), Some("Apple M3 Max"));
        assert!(gpus[0].boot_vga);
        assert_eq!(gpus[0].label(), "Apple M3 Max [106b:0000]");
    }

    #[test]
    fn acceleration_note_explains_machine_choice() {
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        let mut hw = hardware(None);
        assert!(
            hw.acceleration_note(&platform)
                .contains("未发现 macOS 可用的 AMD GPU")
        );
        hw.vfio_pci = true;
        hw.iommu_groups = 24;
        hw.gpus = vec![Gpu {
            pci: "0000:03:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: false,
            name: None,
            group_safe: true,
        }];
        assert!(hw.acceleration_note(&platform).starts_with("VFIO 直通"));
    }

    #[test]
    fn kernel_versions_are_parsed() {
        assert_eq!(kernel_version("7.0.0-48-generic"), Some((7, 0)));
        assert_eq!(kernel_version("7.2"), Some((7, 2)));
        assert_eq!(kernel_version("6.8.0"), Some((6, 8)));
        assert_eq!(kernel_version(""), None);
    }

    #[test]
    fn reims_vgpu_note_explains_prerequisites() {
        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        let mac = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
            hypervisor: Hypervisor::Hvf,
        };
        assert_eq!(reims_vgpu_note_from(&mac, true, Some("7.2"), true), None);
        assert!(
            reims_vgpu_note_from(&linux, false, Some("7.2"), true)
                .unwrap()
                .contains("Vulkan ICD")
        );
        assert!(
            reims_vgpu_note_from(&linux, true, Some("7.0.0-48-generic"), true)
                .unwrap()
                .contains("7.2")
        );
        assert!(
            reims_vgpu_note_from(&linux, true, Some("7.2"), false)
                .unwrap()
                .contains("reims-ctl")
        );
        assert!(
            reims_vgpu_note_from(&linux, true, Some("7.2"), false)
                .unwrap()
                .contains("尚未接入")
        );
        assert!(
            reims_vgpu_note_from(&linux, true, Some("7.2"), true)
                .unwrap()
                .contains("尚未接入")
        );
    }

    #[test]
    fn reims_ctl_is_found_in_an_extra_directory() {
        let dir = std::env::temp_dir().join(format!(
            "idunn-reims-ctl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!reims_ctl_in_dirs(std::slice::from_ref(&dir)));
        std::fs::write(dir.join(reims_ctl_name()), b"#!/bin/sh\n").unwrap();
        assert!(reims_ctl_in_dirs(&[dir.clone()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn qemu_asset_issues_cover_missing_img_and_ovmf() {
        assert!(qemu_asset_issues(true, true).is_empty());
        let issues = qemu_asset_issues(false, false);
        assert_eq!(issues.len(), 2);
        assert!(issues.iter().any(|issue| issue.contains("qemu-img")));
        assert!(issues.iter().any(|issue| issue.contains("OVMF")));
        let only_img = qemu_asset_issues(false, true);
        assert!(only_img[0].contains("qemu-img"));
        let only_ovmf = qemu_asset_issues(true, false);
        assert!(only_ovmf[0].contains("OVMF"));
    }

    #[test]
    fn apple_virtualization_does_not_require_qemu() {
        let platform = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
            hypervisor: Hypervisor::Hvf,
        };
        let issues = hardware(None).issues_for(&platform);
        assert!(issues.is_empty(), "{issues:?}");

        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        let issues = hardware(None).issues_for(&linux);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("qemu-system-x86_64"))
        );
    }
    #[test]
    fn macos_without_hvf_uses_hypervisor_hint() {
        let mut hw = hardware(Some("10.2.1".into()));
        hw.cpu_virtualization = false;
        hw.hardware_virtualization = false;
        let platform = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
            hypervisor: Hypervisor::None,
        };
        let issues = hw.issues_for(&platform);
        assert!(
            issues
                .iter()
                .any(|issue| issue.contains("Hypervisor.framework"))
        );
        assert!(!issues.iter().any(|issue| issue.contains("BIOS")));
    }

    #[test]
    fn installed_vm_does_not_require_fresh_install_disk_space() {
        let mut hw = hardware(Some("10.2.1".into()));
        hw.disk_free_gb = 10.0;
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        let fresh = hw.issues_for(&platform);
        let installed = hw.issues_for_install(&platform, true);
        assert!(fresh.iter().any(|issue| issue.contains("磁盘可用空间")));
        assert!(!installed.iter().any(|issue| issue.contains("磁盘可用空间")));
        assert_eq!(fresh.len(), installed.len() + 1);
    }
}

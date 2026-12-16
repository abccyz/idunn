// SPDX-License-Identifier: GPL-3.0-or-later

//! Builds the QEMU command line for a macOS VM: OVMF firmware, OpenCore EFI
//! directory, recovery image, system disk, networking, audio and the QMP
//! socket the app talks to.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::probe::{Acceleration, Hardware};

/// CPU model used by recent macOS (Sequoia/Tahoe) on KVM.
pub const DEFAULT_CPU: &str = "Skylake-Client,-hle,-rtm,kvm=on,vendor=GenuineIntel,+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+aes,+xsave,+xsaveopt,check";

/// Accelerator QEMU uses on this host.
pub fn default_accelerator() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "kvm"
    }
    #[cfg(all(target_os = "linux", not(target_arch = "x86_64")))]
    {
        "tcg"
    }
    #[cfg(target_os = "windows")]
    {
        "whpx"
    }
    #[cfg(target_os = "macos")]
    {
        "hvf"
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        "tcg"
    }
}

/// CPU model for this host: the KVM-tuned model on Linux, a plain Skylake
/// model elsewhere (the `kvm=on` properties do not exist on WHPX/HVF).
pub fn default_cpu() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        DEFAULT_CPU
    }
    // Windows (WHPX), macOS (HVF) and Linux on other architectures (TCG).
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        NON_KVM_CPU
    }
}

/// CPU features every macOS guest needs from QEMU: Intel CPUID vendor,
/// AVX2/FMA for recent macOS, and the invariant TSC (`+invtsc`) without which
/// macOS hangs early in boot. `-hle/-rtm` keep Intel TSX out of the guest.
const CPU_FEATURES: &str = "vendor=GenuineIntel,-hle,-rtm{kvm},+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+avx2,+fma,+aes,+xsave,+xsaveopt,check";

/// Alternate CPU string for QEMU builds/accelerators that do not accept the
/// KVM-only `kvm=on` property (WHPX, HVF, TCG). The macOS-required invariant
/// TSC and CPUID frequency leaf stay enabled.
#[cfg_attr(all(target_os = "linux", target_arch = "x86_64"), allow(dead_code))]
const NON_KVM_CPU: &str = "Skylake-Client,vendor=GenuineIntel,-hle,-rtm,+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+avx2,+fma,+aes,+xsave,+xsaveopt,check";

/// Builds the QEMU CPU string for a concrete accelerator (`kvm`, `whpx`,
/// `hvf`, `tcg`).
///
/// Intel hosts (and hosts whose vendor is unknown) use Skylake-Client; AMD,
/// Hygon and nested-virtualization hosts use the TSX-free Haswell-v2 model,
/// which still provides the AVX2/FMA that recent macOS releases require.
/// Passing the host through (`host`) is avoided because host-only CPUID bits
/// can stall macOS/OpenCore early in boot.
pub fn cpu_model_for(accelerator: &str, hardware: &Hardware) -> String {
    let intel_bare_metal =
        (hardware.cpu.is_intel() || hardware.cpu.vendor.is_empty()) && !hardware.cpu.hypervisor;
    let base = if intel_bare_metal {
        "Skylake-Client"
    } else {
        "Haswell-v2"
    };
    let kvm = if accelerator == "kvm" { ",kvm=on" } else { "" };
    format!("{base},{}", CPU_FEATURES.replace("{kvm}", kvm))
}

/// Picks the CPU model for this build's QEMU accelerator.
pub fn cpu_model(hardware: &Hardware) -> String {
    cpu_model_for(default_accelerator(), hardware)
}

/// Host audio backend for QEMU's `-audiodev`.
pub fn default_audiodev() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        "pipewire,id=audio0"
    }
    #[cfg(target_os = "windows")]
    {
        "dsound,id=audio0"
    }
    #[cfg(target_os = "macos")]
    {
        "coreaudio,id=audio0"
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        "none,id=audio0"
    }
}

/// Picks a host audio driver QEMU actually advertises, falling back from the
/// platform default to alternatives and finally `none`.
pub fn audiodev() -> String {
    let preferred = default_audiodev();
    let Some(qemu) = find_qemu_binary() else {
        return preferred.to_string();
    };
    let Ok(output) = Command::new(qemu).args(["-audiodev", "help"]).output() else {
        return preferred.to_string();
    };
    if !output.status.success() {
        return preferred.to_string();
    }
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let preferred_id = preferred.split(',').next().unwrap_or("none");
    if audio_driver_listed(&help, preferred_id) {
        return preferred.to_string();
    }
    for candidate in audio_driver_candidates() {
        if audio_driver_listed(&help, candidate) {
            return format!("{candidate},id=audio0");
        }
    }
    preferred.to_string()
}

fn audio_driver_listed(help: &str, id: &str) -> bool {
    help.lines().any(|line| line.trim() == id)
}

fn audio_driver_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &["pipewire", "pa", "alsa", "none"]
    }
    #[cfg(target_os = "windows")]
    {
        &["dsound", "wav", "none"]
    }
    #[cfg(target_os = "macos")]
    {
        &["coreaudio", "wav", "none"]
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        &["none"]
    }
}

/// How the app reaches QMP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QmpEndpoint {
    #[cfg(unix)]
    UnixSocket(PathBuf),
    Tcp(String),
}

impl QmpEndpoint {
    /// QEMU `-qmp` argument for this endpoint.
    pub fn spec(&self) -> String {
        match self {
            #[cfg(unix)]
            QmpEndpoint::UnixSocket(path) => {
                format!("unix:{},server=on,wait=off", path.display())
            }
            QmpEndpoint::Tcp(address) => format!("tcp:{address},server=on,wait=off"),
        }
    }
}

/// Default QMP endpoint for a VM directory: a Unix socket on Unix, a free
/// loopback TCP port elsewhere (QEMU on Windows has no Unix sockets).
pub fn default_qmp(dir: &Path) -> QmpEndpoint {
    #[cfg(unix)]
    {
        QmpEndpoint::UnixSocket(dir.join("qmp.sock"))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .ok()
            .and_then(|listener| listener.local_addr().ok())
            .map(|address| address.port())
            .unwrap_or(4444);
        QmpEndpoint::Tcp(format!("127.0.0.1:{port}"))
    }
}

/// OVMF firmware pair: read-only code plus a writable variable store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Firmware {
    pub code: PathBuf,
    pub vars: PathBuf,
}

/// Finds an OVMF firmware pair.
///
/// Search roots cover the usual Linux distribution locations, QEMU's own
/// `share/qemu` directory (derived from `PATH`, which also covers Homebrew and
/// the Windows QEMU installer) and `%ProgramFiles%\qemu\share`. Code and vars
/// are always taken as a pair from the same root, so 4M and 2M images are not
/// mixed. `IDUNN_OVMF_CODE` / `IDUNN_OVMF_VARS` override the search when both
/// point at existing files.
pub fn find_ovmf() -> Option<Firmware> {
    if let (Some(code), Some(vars)) = (
        std::env::var_os("IDUNN_OVMF_CODE"),
        std::env::var_os("IDUNN_OVMF_VARS"),
    ) {
        let code = PathBuf::from(code);
        let vars = PathBuf::from(vars);
        if code.is_file() && vars.is_file() {
            return Some(Firmware { code, vars });
        }
    }

    let mut roots: Vec<PathBuf> = [
        "/usr/share/OVMF",
        "/usr/share/edk2/x64",
        "/usr/share/qemu",
        "/opt/homebrew/share/qemu",
        "/usr/local/share/qemu",
    ]
    .into_iter()
    .map(PathBuf::from)
    .collect();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            // Windows/Linux: <qemu-install>/share; Homebrew: bin/../share/qemu.
            roots.push(dir.join("share"));
            if let Some(parent) = dir.parent() {
                roots.push(parent.join("share"));
                roots.push(parent.join("share").join("qemu"));
            }
        }
    }
    for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(variable) {
            roots.push(PathBuf::from(base).join("qemu").join("share"));
        }
    }
    find_ovmf_in(&roots)
}

/// First existing code/vars pair among `roots`, trying the larger 4M pair first.
fn find_ovmf_in(roots: &[PathBuf]) -> Option<Firmware> {
    const PAIRS: &[(&str, &str)] = &[
        ("OVMF_CODE_4M.fd", "OVMF_VARS_4M.fd"),
        ("OVMF_CODE.4m.fd", "OVMF_VARS.4m.fd"),
        ("OVMF_CODE.fd", "OVMF_VARS.fd"),
        ("edk2-x86_64-code.fd", "edk2-x86_64-vars.fd"),
    ];
    for root in roots {
        for (code, vars) in PAIRS {
            let code = root.join(code);
            let vars = root.join(vars);
            if code.is_file() && vars.is_file() {
                return Some(Firmware { code, vars });
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct VmConfig {
    /// Instance directory holding `disk.qcow2`, `efi/`, `BaseSystem.img`,
    /// `OVMF_VARS.fd` and the QMP socket.
    pub dir: PathBuf,
    pub memory_mb: u32,
    pub cores: u32,
    pub cpu: String,
    /// Apple SMC key for `isa-applesmc`. Supplied by the user; never bundled.
    pub apple_smc_key: Option<String>,
    pub firmware: Firmware,
    /// VNC display number; QEMU listens on 5900 + this.
    pub vnc_display: u16,
    /// Endpoint the app talks QMP over.
    pub qmp: QmpEndpoint,
    /// Attach the BaseSystem recovery image. Only needed before macOS is
    /// installed; with a template present the installed disk also carries its
    /// own Recovery volume, and attaching BaseSystem makes macOS show a
    /// "can't repair the disk macOS Base System" warning after login.
    pub include_recovery: bool,
    /// Whether QEMU provides Apple-VID HID emulation
    /// (`apple-magic-keyboard` / `apple-mighty-mouse`). Using it avoids
    /// macOS's Keyboard Setup Assistant on first boot; older QEMU falls back
    /// to generic `usb-kbd` / `usb-tablet`.
    pub apple_hid: bool,
    /// Optional ISO containing an offline `InstallAssistant.pkg` helper.
    pub install_assistant_iso: Option<PathBuf>,
    /// Attach QEMU's USB audio device (also overridden by IDUNN_AUDIO_OFF).
    pub audio_enabled: bool,
    /// Attach the VM's network adapter (also overridden by IDUNN_NET_OFF).
    pub network_enabled: bool,
    /// Opt into QEMU isa-applesmc instead of OpenCore VirtualSMC.
    pub qemu_apple_smc: bool,
}

/// Port QEMU's VNC server uses for a display number (`-vnc 127.0.0.1:N`).
pub fn vnc_port(display: u16) -> u16 {
    5900 + display
}

/// Finds a free VNC display in the 5900–5999 range.
pub fn find_vnc_display() -> Option<u16> {
    (0..100u16)
        .find(|display| std::net::TcpListener::bind(("127.0.0.1", vnc_port(*display))).is_ok())
}

impl VmConfig {
    pub fn disk(&self) -> PathBuf {
        self.dir.join("disk.qcow2")
    }

    /// GPT disk image with an EFI System Partition holding the OpenCore tree.
    pub fn opencore_image(&self) -> PathBuf {
        self.dir.join("opencore.img")
    }

    pub fn recovery_image(&self) -> PathBuf {
        self.dir.join("BaseSystem.img")
    }
}

/// Locates `qemu-system-x86_64`. Checks `IDUNN_QEMU`, then `PATH`, then the
/// common Windows (`%ProgramFiles%\qemu`) and Homebrew install directories.
pub fn find_qemu_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "qemu-system-x86_64.exe"
    } else {
        "qemu-system-x86_64"
    };
    if let Some(path) = std::env::var_os("IDUNN_QEMU") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mut extra: Vec<PathBuf> = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(variable) {
            extra.push(PathBuf::from(base).join("qemu").join(name));
        }
    }
    extra.push(PathBuf::from("/opt/homebrew/bin").join(name));
    extra.push(PathBuf::from("/usr/local/bin").join(name));
    extra.into_iter().find(|path| path.is_file())
}

/// Locates `qemu-img`, preferring the directory of the resolved QEMU binary.
pub fn find_qemu_img() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "qemu-img.exe"
    } else {
        "qemu-img"
    };
    if let Some(path) = std::env::var_os("IDUNN_QEMU_IMG") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(qemu) = find_qemu_binary()
        && let Some(dir) = qemu.parent()
    {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mut extra: Vec<PathBuf> = Vec::new();
    for variable in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = std::env::var_os(variable) {
            extra.push(PathBuf::from(base).join("qemu").join(name));
        }
    }
    extra.push(PathBuf::from("/opt/homebrew/bin").join(name));
    extra.push(PathBuf::from("/usr/local/bin").join(name));
    extra.into_iter().find(|path| path.is_file())
}

/// Whether this QEMU build emulates Apple-VID USB keyboard and mouse.
/// The device list is queried once per process; older QEMU (or a missing
/// binary) reports `false` and the generic USB devices stay in use.
pub fn apple_hid_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(output) = Command::new(qemu_binary())
            .args(["-device", "help"])
            .output()
        else {
            return false;
        };
        output.status.success()
            && apple_hid_in_device_list(&String::from_utf8_lossy(&output.stdout))
    })
}

fn apple_hid_in_device_list(text: &str) -> bool {
    let has = |target: &str| {
        text.lines().any(|line| {
            line.trim_start()
                .strip_prefix("name \"")
                .and_then(|rest| rest.split('"').next())
                == Some(target)
        })
    };
    has("apple-magic-keyboard") && has("apple-mighty-mouse")
}

/// Program string used to spawn QEMU; falls back to the bare name so the OS
/// error still explains a missing installation.
pub fn qemu_binary() -> String {
    find_qemu_binary()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "qemu-system-x86_64".to_string())
}

/// Program string used to spawn `qemu-img`.
pub fn qemu_img_binary() -> String {
    find_qemu_img()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "qemu-img".to_string())
}

#[derive(Debug, Clone)]
pub struct QemuCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl QemuCommand {
    pub fn new(args: Vec<String>) -> Self {
        QemuCommand {
            program: qemu_binary(),
            args,
        }
    }
}

fn apple_smc_key_for(opt_in: bool, key: Option<&str>) -> Option<&str> {
    if opt_in { key } else { None }
}

pub fn command(config: &VmConfig, hardware: &Hardware) -> QemuCommand {
    let audio_enabled = config.audio_enabled && std::env::var_os("IDUNN_AUDIO_OFF").is_none();
    let network_enabled = config.network_enabled && std::env::var_os("IDUNN_NET_OFF").is_none();
    let mut args: Vec<String> = vec![
        "-machine".into(),
        format!("q35,accel={}", default_accelerator()),
        "-cpu".into(),
        config.cpu.clone(),
        "-smp".into(),
        config.cores.to_string(),
        "-m".into(),
        config.memory_mb.to_string(),
        "-display".into(),
        "none".into(),
        "-vnc".into(),
        format!("127.0.0.1:{}", config.vnc_display),
        "-monitor".into(),
        "none".into(),
        "-rtc".into(),
        "base=localtime,clock=host".into(),
    ];

    // OpenCore's VirtualSMC.kext provides the SMC by default. The QEMU
    // isa-applesmc device is an opt-in compatibility path because its limited
    // command support breaks macOS shutdown/reboot.
    let apple_smc_key = apple_smc_key_for(
        config.qemu_apple_smc || std::env::var_os("IDUNN_QEMU_APPLESMC").is_some(),
        config.apple_smc_key.as_deref(),
    );
    if let Some(key) = apple_smc_key {
        args.push("-device".into());
        args.push(format!("isa-applesmc,osk={key}"));
    }

    // OVMF firmware: code read-only, variable store writable.
    args.push("-drive".into());
    args.push(format!(
        "if=pflash,format=raw,readonly=on,file={}",
        config.firmware.code.display()
    ));
    args.push("-drive".into());
    args.push(format!(
        "if=pflash,format=raw,file={}",
        config.firmware.vars.display()
    ));

    // SATA controller for OpenCore, recovery and the system disk.
    args.push("-device".into());
    args.push("ich9-ahci,id=sata".into());

    // OpenCore EFI system partition (GPT + FAT32) built by `esp::build_esp`.
    args.push("-drive".into());
    args.push(format!(
        "id=OpenCoreBoot,if=none,format=raw,file={}",
        config.opencore_image().display()
    ));
    args.push("-device".into());
    args.push("ide-hd,bus=sata.2,drive=OpenCoreBoot".into());

    // Recovery image converted from Apple's BaseSystem.dmg.
    if config.include_recovery {
        args.push("-drive".into());
        args.push(format!(
            "id=InstallMedia,if=none,format=raw,file={}",
            config.recovery_image().display()
        ));
        args.push("-device".into());
        args.push("ide-hd,bus=sata.3,drive=InstallMedia".into());
    }

    // The macOS system disk.
    args.push("-drive".into());
    args.push(format!(
        "id=MacHDD,if=none,format=qcow2,file={}",
        config.disk().display()
    ));
    args.push("-device".into());
    args.push("ide-hd,bus=sata.4,drive=MacHDD".into());

    // Optional offline InstallAssistant ISO. SATA port 5 is intentionally
    // reserved for it; the other ports carry OpenCore, recovery and the disk.
    if let Some(iso) = &config.install_assistant_iso {
        args.push("-drive".into());
        args.push(format!(
            "id=InstallAssistantISO,if=none,format=raw,file={}",
            iso.display()
        ));
        args.push("-device".into());
        args.push("ide-hd,bus=sata.5,drive=InstallAssistantISO".into());
    }

    // macOS has a built-in virtio-net driver; vmxnet3 is the older fallback.
    // `IDUNN_NET_OFF` is a test hook for booting without a NIC: some Setup
    // Assistant steps wait on Apple endpoints that may be unreachable.
    if network_enabled {
        args.push("-netdev".into());
        args.push("user,id=net0".into());
        args.push("-device".into());
        args.push("virtio-net-pci,netdev=net0,mac=52:54:00:C9:18:27".into());
    }

    if audio_enabled {
        args.push("-audiodev".into());
        args.push(audiodev());
    }

    // USB audio (UAC 1.0) is bound by macOS' built-in AppleUSBAudio driver.
    // QEMU's HDA codec uses a Red Hat vendor ID (0x1af4) that AppleHDA and
    // AppleALC do not bind, leaving the guest without an audio device.
    // The USB controller also carries the VNC keyboard and tablet.
    args.push("-device".into());
    args.push("qemu-xhci,id=xhci".into());
    args.push("-device".into());
    args.push(if config.apple_hid {
        "apple-magic-keyboard,bus=xhci.0".into()
    } else {
        "usb-kbd,bus=xhci.0".into()
    });
    args.push("-device".into());
    args.push(if config.apple_hid {
        "apple-mighty-mouse,bus=xhci.0".into()
    } else {
        "usb-tablet,bus=xhci.0".into()
    });
    if audio_enabled {
        args.push("-device".into());
        args.push("usb-audio,bus=xhci.0,audiodev=audio0".into());
    }

    match hardware.acceleration() {
        Acceleration::Software => {
            args.push("-device".into());
            args.push("vmware-svga".into());
        }
        Acceleration::GpuPassthrough(gpu) => {
            args.push("-vga".into());
            args.push("none".into());
            args.push("-device".into());
            args.push(format!("vfio-pci,host={},x-vga=on", gpu.pci));
        }
    }

    args.push("-qmp".into());
    args.push(config.qmp.spec());

    QemuCommand::new(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::{Gpu, Hardware};
    use std::path::Path;

    fn hardware(gpus: Vec<Gpu>) -> Hardware {
        Hardware {
            hardware_virtualization: true,
            cpu: crate::probe::CpuInfo {
                vendor: "GenuineIntel".into(),
                features: vec!["avx2".into(), "fma".into()],
                hypervisor: false,
            },
            cpu_virtualization: true,
            iommu_groups: 1,
            vfio_pci: true,
            mem_gb: 32.0,
            disk_free_gb: 200.0,
            qemu_version: Some("10.2.1".into()),
            gpus,
        }
    }

    fn config(dir: &str, key: Option<&str>) -> VmConfig {
        VmConfig {
            dir: PathBuf::from(dir),
            memory_mb: 8192,
            cores: 4,
            cpu: DEFAULT_CPU.to_string(),
            apple_smc_key: key.map(str::to_string),
            firmware: Firmware {
                code: PathBuf::from("/usr/share/OVMF/OVMF_CODE_4M.fd"),
                vars: PathBuf::from("/tmp/vm/OVMF_VARS.fd"),
            },
            vnc_display: 3,
            qmp: default_qmp(Path::new("/tmp/idunn-test")),
            include_recovery: true,
            apple_hid: false,
            install_assistant_iso: None,
            audio_enabled: true,
            network_enabled: true,
            qemu_apple_smc: false,
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn qemu_binaries_resolve_to_existing_files_when_present() {
        if let Some(path) = find_qemu_binary() {
            assert!(path.is_file(), "{path:?}");
        }
        if let Some(path) = find_qemu_img() {
            assert!(path.is_file(), "{path:?}");
        }
    }

    #[test]
    fn ovmf_pairs_are_found_per_root_and_never_mixed() {
        let base = crate::test_support::TestDir::new("ovmf-test");
        let _ = std::fs::remove_dir_all(&base);
        let first = base.join("first");
        let second = base.join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        // A lone code image in the first root must not be paired with vars
        // from a different root.
        std::fs::write(first.join("OVMF_CODE_4M.fd"), b"code").unwrap();
        std::fs::write(second.join("edk2-x86_64-code.fd"), b"code").unwrap();
        std::fs::write(second.join("edk2-x86_64-vars.fd"), b"vars").unwrap();
        let found = find_ovmf_in(&[first, second]).expect("firmware pair");
        assert!(found.code.ends_with("edk2-x86_64-code.fd"), "{found:?}");
        assert!(found.vars.ends_with("edk2-x86_64-vars.fd"), "{found:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recovery_media_is_optional() {
        let cfg = config("/tmp/idunn-test", Some("KEY"));
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(cmd.args.iter().any(|arg| arg.contains("id=InstallMedia")));

        let mut installed = cfg;
        installed.include_recovery = false;
        let cmd = command(&installed, &hardware(Vec::new()));
        assert!(!cmd.args.iter().any(|arg| arg.contains("id=InstallMedia")));
    }

    #[test]
    fn optional_offline_iso_is_attached_on_free_sata_port() {
        let mut cfg = config("/tmp/idunn-test", Some("KEY"));
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(
            !cmd.args
                .iter()
                .any(|arg| arg.contains("InstallAssistantISO"))
        );

        cfg.install_assistant_iso = Some(PathBuf::from("/tmp/InstallAssistant.iso"));
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(cmd.args.iter().any(|arg| {
            arg == "id=InstallAssistantISO,if=none,format=raw,file=/tmp/InstallAssistant.iso"
        }));
        assert!(
            cmd.args
                .iter()
                .any(|arg| arg == "ide-hd,bus=sata.5,drive=InstallAssistantISO")
        );
    }

    #[test]
    fn audio_driver_help_is_parsed() {
        let help = "Available audio drivers:\nnone\nalsa\npa\npipewire\n";
        assert!(audio_driver_listed(help, "pipewire"));
        assert!(audio_driver_listed(help, "none"));
        assert!(!audio_driver_listed(help, "dsound"));
        assert!(!audio_driver_listed(help, "pipewire-extra"));
    }

    #[test]
    fn cpu_model_matches_host_vendor_nesting_and_accelerator() {
        let mut hw = hardware(Vec::new());
        hw.cpu = crate::probe::CpuInfo {
            vendor: "GenuineIntel".into(),
            features: vec!["avx2".into(), "fma".into()],
            hypervisor: false,
        };
        let kvm = cpu_model_for("kvm", &hw);
        assert!(kvm.starts_with("Skylake-Client,"), "{kvm}");
        assert!(kvm.contains("+invtsc"), "{kvm}");
        assert!(kvm.contains("kvm=on"), "{kvm}");

        let whpx = cpu_model_for("whpx", &hw);
        assert!(whpx.starts_with("Skylake-Client,"), "{whpx}");
        assert!(!whpx.contains("kvm=on"), "{whpx}");
        assert!(whpx.contains("+invtsc"), "{whpx}");
        assert!(whpx.contains("vmware-cpuid-freq=on"), "{whpx}");

        hw.cpu = crate::probe::CpuInfo {
            vendor: "AuthenticAMD".into(),
            features: vec!["avx2".into(), "fma".into()],
            hypervisor: false,
        };
        assert!(cpu_model_for("kvm", &hw).starts_with("Haswell-v2,"));

        hw.cpu = crate::probe::CpuInfo {
            vendor: "GenuineIntel".into(),
            features: vec!["avx2".into(), "fma".into(), "hypervisor".into()],
            hypervisor: true,
        };
        assert!(cpu_model_for("tcg", &hw).starts_with("Haswell-v2,"));
    }

    #[test]
    fn software_rendering_command_contains_core_devices() {
        let dir = Path::new("/tmp/idunn-test");
        let cfg = config("/tmp/idunn-test", Some("KEY"));
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(
            std::path::Path::new(&cmd.program)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("qemu-system-x86_64")),
            "unexpected qemu program: {}",
            cmd.program
        );
        for expected in [
            "q35,accel=kvm",
            "Skylake-Client",
            "8192",
            "-vnc",
            "if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd",
            "if=pflash,format=raw,file=/tmp/vm/OVMF_VARS.fd",
            "ich9-ahci,id=sata",
            &format!(
                "id=OpenCoreBoot,if=none,format=raw,file={}",
                dir.join("opencore.img").display()
            ),
            &format!(
                "id=InstallMedia,if=none,format=raw,file={}",
                dir.join("BaseSystem.img").display()
            ),
            &format!(
                "id=MacHDD,if=none,format=qcow2,file={}",
                dir.join("disk.qcow2").display()
            ),
            "virtio-net-pci",
            "pipewire,id=audio0",
            "usb-audio,bus=xhci.0,audiodev=audio0",
            "vmware-svga",
            "-qmp",
            &default_qmp(dir).spec(),
        ] {
            assert!(
                cmd.args.iter().any(|arg| arg.contains(expected)),
                "missing {expected:?} in {cmd:?}"
            );
        }
    }

    #[test]
    fn apple_hid_device_list_is_parsed() {
        let both = "name \"apple-magic-keyboard\", bus usb-bus\nname \"apple-mighty-mouse\", bus usb-bus\n";
        assert!(apple_hid_in_device_list(both));
        assert!(!apple_hid_in_device_list(
            "name \"apple-magic-keyboard\", bus usb-bus\n"
        ));
        assert!(!apple_hid_in_device_list(
            "name \"usb-kbd\", bus usb-bus\nname \"usb-tablet\", bus usb-bus\n"
        ));
    }

    #[test]
    fn apple_hid_devices_are_used_when_available() {
        let mut cfg = config("/tmp/idunn-test", None);
        cfg.apple_hid = true;
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(
            cmd.args
                .iter()
                .any(|arg| arg == "apple-magic-keyboard,bus=xhci.0")
        );
        assert!(
            cmd.args
                .iter()
                .any(|arg| arg == "apple-mighty-mouse,bus=xhci.0")
        );
        assert!(!cmd.args.iter().any(|arg| arg == "usb-kbd,bus=xhci.0"));
        assert!(!cmd.args.iter().any(|arg| arg == "usb-tablet,bus=xhci.0"));
    }

    #[test]
    fn no_smc_device_without_a_key() {
        let cmd = command(&config("/tmp/idunn-test", None), &hardware(Vec::new()));
        assert!(!cmd.args.iter().any(|arg| arg.contains("isa-applesmc")));
    }

    #[test]
    fn smc_device_is_opt_in_even_with_a_key() {
        let cmd = command(
            &config("/tmp/idunn-test", Some("KEY")),
            &hardware(Vec::new()),
        );
        assert!(!cmd.args.iter().any(|arg| arg.contains("isa-applesmc")));
        assert_eq!(apple_smc_key_for(false, Some("KEY")), None);
        assert_eq!(apple_smc_key_for(true, Some("KEY")), Some("KEY"));
        assert_eq!(apple_smc_key_for(true, None), None);
    }

    #[test]
    fn smc_device_opt_in_via_config() {
        let mut cfg = config("/tmp/idunn-test", Some("KEY"));
        cfg.qemu_apple_smc = true;
        let cmd = command(&cfg, &hardware(Vec::new()));
        assert!(cmd.args.iter().any(|arg| arg == "isa-applesmc,osk=KEY"));
    }

    #[test]
    fn amd_gpu_uses_passthrough_and_hides_emulated_vga() {
        let gpu = Gpu {
            pci: "0000:03:00.0".into(),
            vendor: 0x1002,
            device: 0x744c,
            driver: Some("amdgpu".into()),
            boot_vga: false,
            name: None,
            group_safe: true,
        };
        let cmd = command(&config("/tmp/idunn-test", None), &hardware(vec![gpu]));
        assert!(
            cmd.args
                .iter()
                .any(|arg| arg == "vfio-pci,host=0000:03:00.0,x-vga=on")
        );
        assert!(!cmd.args.iter().any(|arg| arg == "vmware-svga"));
    }

    #[test]
    fn nvidia_gpu_falls_back_to_software_rendering() {
        let gpu = Gpu {
            pci: "0000:01:00.0".into(),
            vendor: 0x10de,
            device: 0x2c05,
            driver: Some("nvidia".into()),
            boot_vga: true,
            name: None,
            group_safe: true,
        };
        let cmd = command(&config("/tmp/idunn-test", None), &hardware(vec![gpu]));
        assert!(cmd.args.iter().any(|arg| arg == "vmware-svga"));
        assert!(!cmd.args.iter().any(|arg| arg.contains("vfio-pci")));
    }

    #[test]
    fn vnc_port_maps_display_number() {
        assert_eq!(vnc_port(0), 5900);
        assert_eq!(vnc_port(3), 5903);
    }

    #[test]
    fn finds_a_free_vnc_display() {
        let display = find_vnc_display().expect("no free VNC display in 5900-5999");
        assert!(display < 100);
    }

    #[test]
    fn finds_ovmf_when_installed() {
        // The test host has the `ovmf` package; skip elsewhere.
        if let Some(firmware) = find_ovmf() {
            assert!(firmware.code.is_file());
            assert!(firmware.vars.is_file());
        }
    }
}

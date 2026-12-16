// SPDX-License-Identifier: GPL-3.0-or-later

//! Host platform detection, VM backend selection and guest compatibility.

use std::path::Path;
use std::process::Command;

use crate::targets::Target;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
    Other,
}

impl Os {
    pub fn label(self) -> &'static str {
        match self {
            Os::Linux => "Linux",
            Os::MacOs => "macOS",
            Os::Windows => "Windows",
            Os::Other => "未知系统",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    X86_64,
    Aarch64,
    Other,
}

impl Arch {
    pub fn label(self) -> &'static str {
        match self {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "arm64",
            Arch::Other => "未知架构",
        }
    }
}

/// Hardware virtualization available on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hypervisor {
    Kvm,
    Hvf,
    Whpx,
    None,
}

impl Hypervisor {
    pub fn label(self) -> &'static str {
        match self {
            Hypervisor::Kvm => "KVM",
            Hypervisor::Hvf => "Hypervisor.framework",
            Hypervisor::Whpx => "WHPX",
            Hypervisor::None => "无硬件加速",
        }
    }
}

/// The engine used to run the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Qemu,
    /// QEMU on a host of another architecture: emulates x86_64 with TCG.
    QemuTcg,
    AppleVirtualization,
}

#[derive(Debug, Clone)]
pub struct Platform {
    pub os: Os,
    pub arch: Arch,
    pub hypervisor: Hypervisor,
}

impl Platform {
    pub fn detect() -> Platform {
        let os = match std::env::consts::OS {
            "linux" => Os::Linux,
            "macos" => Os::MacOs,
            "windows" => Os::Windows,
            _ => Os::Other,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => Arch::X86_64,
            "aarch64" => Arch::Aarch64,
            _ => Arch::Other,
        };
        let hypervisor = detect_hypervisor(os);
        Platform {
            os,
            arch,
            hypervisor,
        }
    }

    pub fn label(&self) -> String {
        let mut label = format!("{} {}", self.os.label(), self.arch.label());
        if self.hypervisor != Hypervisor::None {
            label.push_str(" · ");
            label.push_str(self.hypervisor.label());
        }
        label
    }

    /// The VM engine for this host, or `None` when no backend is wired up yet.
    pub fn backend(&self) -> Option<Backend> {
        match (self.os, self.arch, self.hypervisor) {
            (Os::Linux | Os::Windows, Arch::X86_64, Hypervisor::Kvm | Hypervisor::Whpx) => {
                Some(Backend::Qemu)
            }
            // Intel Macs use QEMU's Hypervisor.framework (HVF) accelerator.
            (Os::MacOs, Arch::X86_64, Hypervisor::Hvf) => Some(Backend::Qemu),
            // Linux on arm64 can still emulate x86_64 guests with TCG.
            (Os::Linux, Arch::Aarch64, _) => Some(Backend::QemuTcg),
            (Os::MacOs, Arch::Aarch64, Hypervisor::Hvf) => Some(Backend::AppleVirtualization),
            _ => None,
        }
    }

    /// Whether this host can run the target image at all.
    pub fn can_run(&self, target: &Target) -> bool {
        match self.backend() {
            Some(Backend::Qemu) => target.arch == self.arch,
            Some(Backend::QemuTcg) => target.arch == Arch::X86_64,
            Some(Backend::AppleVirtualization) => target.arch == Arch::Aarch64,
            None => false,
        }
    }
}

fn detect_hypervisor(os: Os) -> Hypervisor {
    match os {
        Os::Linux => {
            if Path::new("/dev/kvm").exists() {
                Hypervisor::Kvm
            } else {
                Hypervisor::None
            }
        }
        Os::MacOs => {
            let output = Command::new("sysctl")
                .args(["-n", "kern.hv_support"])
                .output();
            match output {
                Ok(output) if String::from_utf8_lossy(&output.stdout).trim() == "1" => {
                    Hypervisor::Hvf
                }
                _ => Hypervisor::None,
            }
        }
        Os::Windows => {
            if Path::new(r"C:\Windows\System32\WinHvPlatform.dll").exists() {
                Hypervisor::Whpx
            } else {
                Hypervisor::None
            }
        }
        Os::Other => Hypervisor::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::TARGETS;

    fn target(arch: Arch) -> Target {
        *TARGETS.iter().find(|t| t.arch == arch).unwrap()
    }

    #[test]
    fn x86_64_linux_with_kvm_runs_x86_64_guest() {
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        assert_eq!(platform.backend(), Some(Backend::Qemu));
        assert!(platform.can_run(&target(Arch::X86_64)));
        assert!(!platform.can_run(&target(Arch::Aarch64)));
    }

    #[test]
    fn intel_mac_with_hvf_runs_x86_64_guest() {
        let platform = Platform {
            os: Os::MacOs,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Hvf,
        };
        assert_eq!(platform.backend(), Some(Backend::Qemu));
        assert!(platform.can_run(&target(Arch::X86_64)));
        assert!(!platform.can_run(&target(Arch::Aarch64)));
    }

    #[test]
    fn intel_mac_without_hvf_runs_nothing() {
        let platform = Platform {
            os: Os::MacOs,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::None,
        };
        assert_eq!(platform.backend(), None);
        assert!(!platform.can_run(&target(Arch::X86_64)));
    }

    #[test]
    fn windows_x86_64_with_whpx_runs_x86_64_guest() {
        let platform = Platform {
            os: Os::Windows,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Whpx,
        };
        assert_eq!(platform.backend(), Some(Backend::Qemu));
        assert!(platform.can_run(&target(Arch::X86_64)));
        assert!(!platform.can_run(&target(Arch::Aarch64)));
    }

    #[test]
    fn windows_without_whpx_runs_nothing() {
        let platform = Platform {
            os: Os::Windows,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::None,
        };
        assert_eq!(platform.backend(), None);
        assert!(!platform.can_run(&target(Arch::X86_64)));
    }

    #[test]
    fn arm64_apple_silicon_runs_arm64_guest() {
        let platform = Platform {
            os: Os::MacOs,
            arch: Arch::Aarch64,
            hypervisor: Hypervisor::Hvf,
        };
        assert_eq!(platform.backend(), Some(Backend::AppleVirtualization));
        assert!(platform.can_run(&target(Arch::Aarch64)));
        assert!(!platform.can_run(&target(Arch::X86_64)));
    }

    #[test]
    fn linux_arm64_emulates_x86_64_with_tcg() {
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::Aarch64,
            hypervisor: Hypervisor::Kvm,
        };
        assert_eq!(platform.backend(), Some(Backend::QemuTcg));
        assert!(platform.can_run(&target(Arch::X86_64)));
        assert!(!platform.can_run(&target(Arch::Aarch64)));
    }

    #[test]
    fn no_hypervisor_runs_nothing() {
        let platform = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::None,
        };
        assert_eq!(platform.backend(), None);
        assert!(!platform.can_run(&target(Arch::X86_64)));
    }
}

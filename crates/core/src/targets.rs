// SPDX-License-Identifier: GPL-3.0-or-later

//! The guest systems the app can start. Each target names the guest CPU
//! architecture; the app picks the target matching the host at startup.

use crate::platform::{Arch, Platform};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub id: &'static str,
    pub name: &'static str,
    pub arch: Arch,
    /// Major macOS release, e.g. 26 for Tahoe.
    pub release: u32,
    pub note: &'static str,
    /// Board id used to request the recovery image from Apple (x86_64 only).
    pub recovery_board: Option<&'static str>,
}

pub const TARGETS: &[Target] = &[
    Target {
        id: "macos-26-x86_64",
        name: "macOS 26 Tahoe",
        arch: Arch::X86_64,
        release: 26,
        note: "最后一个支持 Intel 的 macOS 版本",
        recovery_board: Some("Mac-CFF7D910A743CAAF"),
    },
    Target {
        id: "macos-26-arm64",
        name: "macOS 26 Tahoe",
        arch: Arch::Aarch64,
        release: 26,
        note: "Apple Silicon 宿主，经 Virtualization.framework 运行",
        recovery_board: None,
    },
];

/// Targets this host can run, in the order the app tries them.
pub fn for_platform(platform: &Platform) -> Vec<Target> {
    TARGETS
        .iter()
        .copied()
        .filter(|target| platform.can_run(target))
        .collect()
}

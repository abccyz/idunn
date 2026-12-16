// SPDX-License-Identifier: GPL-3.0-or-later

//! Per-user data locations, following each platform's convention.

use std::path::PathBuf;

/// Root of Idunn's per-user data (images, VM disks, logs).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("IDUNN_DATA_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }

    #[cfg(target_os = "windows")]
    if let Ok(dir) = std::env::var("LOCALAPPDATA")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("idunn");
    }

    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("idunn");
    }

    if let Ok(dir) = std::env::var("XDG_DATA_HOME")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("idunn");
    }
    match std::env::var("HOME") {
        Ok(home) => PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("idunn"),
        Err(_) => PathBuf::from("idunn-data"),
    }
}

/// Where a target's downloaded images live.
pub fn image_dir(target_id: &str) -> PathBuf {
    data_dir().join("images").join(target_id)
}

/// Where a target's VM disks and OpenCore image live.
pub fn vm_dir(target_id: &str) -> PathBuf {
    data_dir().join("vms").join(target_id)
}

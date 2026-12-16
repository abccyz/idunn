// SPDX-License-Identifier: GPL-3.0-or-later

//! Persisted per-user settings (guest memory, CPU count, Apple SMC key).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;

/// Which Idunn window layout to use. `Wizard` (draft B) is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutStyle {
    /// Draft A: sidebar + fixed console.
    Console,
    /// Draft B: install wizard with a four-step stepper.
    #[default]
    Wizard,
    /// Draft C: dashboard with stat cards and an inspector.
    Dashboard,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub memory_mb: u32,
    pub cores: u32,
    /// Apple SMC key (OSK), supplied by the user. Empty means unset.
    pub osk: String,
    /// UI layout style; old settings files default to `Wizard`.
    pub layout: LayoutStyle,
    /// Last non-minimized window size in logical pixels.
    pub window_width: u32,
    pub window_height: u32,
    /// Whether the first-run guide has been dismissed. Settings files written
    /// before this field existed are treated as already dismissed; only a
    /// brand-new data directory (no settings.json) shows the guide.
    #[serde(default = "default_true")]
    pub onboarding_dismissed: bool,
    /// Stretch fullscreen video to fill the monitor instead of letterboxing.
    pub fullscreen_fill: bool,
    /// Restore the saved template snapshot before starting QEMU. Off keeps
    /// the current state of the installed disk between runs.
    pub restore_template: bool,
    /// Force iced to use its tiny-skia software renderer instead of wgpu.
    pub cpu_renderer: bool,
    /// Attach QEMU's USB audio device to the VM.
    pub audio_enabled: bool,
    /// Attach the VM's virtio network adapter.
    pub network_enabled: bool,
    /// Opt into QEMU's isa-applesmc compatibility device instead of VirtualSMC.
    pub qemu_apple_smc: bool,
    /// Check the latest GitHub Release in the background on every start.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            memory_mb: 8192,
            cores: 4,
            osk: String::new(),
            layout: LayoutStyle::default(),
            window_width: 1280,
            window_height: 820,
            onboarding_dismissed: false,
            fullscreen_fill: true,
            restore_template: true,
            cpu_renderer: false,
            audio_enabled: true,
            network_enabled: true,
            qemu_apple_smc: false,
            auto_check_updates: true,
        }
    }
}

impl Settings {
    /// The SMC key if set, trimmed.
    pub fn osk(&self) -> Option<&str> {
        let key = self.osk.trim();
        (!key.is_empty()).then_some(key)
    }
}

/// Default settings file in the user's data directory.
pub fn path() -> PathBuf {
    paths::data_dir().join("settings.json")
}

/// Loads settings, falling back to defaults when missing or unreadable.
pub fn load() -> Settings {
    load_from(&path()).unwrap_or_default()
}

pub fn load_from(path: &Path) -> Option<Settings> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Writes settings with owner-only permissions on Unix.
pub fn save(settings: &Settings) -> io::Result<()> {
    save_to(&path(), settings)
}

pub fn save_to(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, json)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> crate::test_support::TestDir {
        let dir = crate::test_support::TestDir::new(&format!("config-{name}"));
        let _ = fs::remove_dir_all(&*dir);
        fs::create_dir_all(&*dir).unwrap();
        dir
    }

    #[test]
    fn settings_roundtrip() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("settings.json");
        let settings = Settings {
            memory_mb: 12288,
            cores: 6,
            osk: "  secret  ".to_string(),
            layout: LayoutStyle::Dashboard,
            window_width: 1600,
            window_height: 1000,
            onboarding_dismissed: true,
            fullscreen_fill: false,
            restore_template: false,
            cpu_renderer: true,
            audio_enabled: false,
            network_enabled: false,
            qemu_apple_smc: true,
            auto_check_updates: false,
        };
        save_to(&path, &settings).unwrap();
        assert_eq!(load_from(&path).unwrap(), settings);
        assert_eq!(settings.osk(), Some("secret"));
    }

    #[test]
    fn legacy_settings_do_not_show_onboarding() {
        let dir = temp_dir("legacy");
        let path = dir.join("settings.json");
        fs::write(&path, r#"{"layout":"wizard"}"#).unwrap();
        let saved = load_from(&path).unwrap();
        assert!(saved.onboarding_dismissed);
        assert!(!Settings::default().onboarding_dismissed);
        assert!(saved.restore_template);
        assert!(!saved.cpu_renderer);
        assert!(saved.audio_enabled);
        assert!(saved.network_enabled);
        assert!(!saved.qemu_apple_smc);
    }

    #[test]
    fn missing_or_invalid_file_falls_back() {
        let dir = temp_dir("invalid");
        let path = dir.join("settings.json");
        assert!(load_from(&path).is_none());
        fs::write(&path, "not json").unwrap();
        assert!(load_from(&path).is_none());
        assert_eq!(load_from(&path).unwrap_or_default(), Settings::default());
    }

    #[test]
    fn default_layout_is_wizard_and_old_files_load_as_wizard() {
        assert_eq!(Settings::default().layout, LayoutStyle::Wizard);
        let old: Settings =
            serde_json::from_str(r#"{"memory_mb":4096,"cores":2,"osk":""}"#).unwrap();
        assert_eq!(old.layout, LayoutStyle::Wizard);
        let dashboard: Settings = serde_json::from_str(r#"{"layout":"dashboard"}"#).unwrap();
        assert_eq!(dashboard.layout, LayoutStyle::Dashboard);
    }

    #[test]
    fn older_settings_default_fullscreen_to_fill() {
        let settings: Settings = serde_json::from_str(r#"{"memory_mb":4096}"#).unwrap();
        assert!(settings.fullscreen_fill);
        assert!(settings.auto_check_updates);
        assert_eq!(settings.layout, LayoutStyle::Wizard);
    }

    #[test]
    fn empty_osk_is_unset() {
        let settings = Settings {
            osk: "   ".to_string(),
            ..Settings::default()
        };
        assert_eq!(settings.osk(), None);
    }
}

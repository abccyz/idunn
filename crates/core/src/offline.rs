// SPDX-License-Identifier: GPL-3.0-or-later
//! Experimental offline-install helper.
//!
//! Packages a local `InstallAssistant.pkg` and a recovery-terminal script
//! into an ISO. The script follows the OSX-KVM offline workflow: copy the
//! recovery's `Install macOS*.app` to the target volume, place the package as
//! `SharedSupport.dmg`, and launch `InstallAssistant_springboard`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// ISO file name picked up automatically from the VM directory.
pub const OFFLINE_ISO_NAME: &str = "InstallAssistant.iso";
/// Script name inside the ISO and on the mounted volume.
pub const OFFLINE_SCRIPT_NAME: &str = "run_offline.sh";
const ISO_PACKAGE_NAME: &str = "InstallAssistant.pkg";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IsoTool {
    Genisoimage,
    Mkisofs,
    Xorriso,
}

impl IsoTool {
    fn binary(self) -> &'static str {
        match self {
            Self::Genisoimage => "genisoimage",
            Self::Mkisofs => "mkisofs",
            Self::Xorriso => "xorriso",
        }
    }
}

fn find_iso_tool() -> Option<IsoTool> {
    [IsoTool::Genisoimage, IsoTool::Mkisofs, IsoTool::Xorriso]
        .into_iter()
        .find(|tool| {
            let probe = if *tool == IsoTool::Xorriso {
                "-version"
            } else {
                "--version"
            };
            Command::new(tool.binary())
                .arg(probe)
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
        })
}

/// Builds `out` containing `InstallAssistant.pkg` and `run_offline.sh`.
///
/// The package is validated as a XAR containing `SharedSupport.dmg`; the ISO
/// itself uses ISO-9660 level 3 so the package can exceed 4 GiB. Requires
/// `genisoimage`, `mkisofs`, or `xorriso` on the host.
pub fn build_installer_iso(pkg: &Path, out: &Path) -> Result<(), String> {
    if !pkg.is_file() {
        return Err(format!("安装包不存在：{}", pkg.display()));
    }
    let entries = crate::pkg::list_xar(pkg)
        .map_err(|error| format!("{} 不是有效的 XAR 安装包：{error}", pkg.display()))?;
    if !entries
        .iter()
        .any(|entry| entry.ends_with("SharedSupport.dmg"))
    {
        return Err(format!(
            "{} 中没有 SharedSupport.dmg，可能不是 macOS InstallAssistant.pkg",
            pkg.display()
        ));
    }
    let same_path = out == pkg
        || (out.exists()
            && fs::canonicalize(out)
                .ok()
                .zip(fs::canonicalize(pkg).ok())
                .is_some_and(|(out, pkg)| out == pkg));
    if same_path {
        return Err("输出 ISO 路径不能与安装包路径相同".to_string());
    }
    let tool = find_iso_tool()
        .ok_or_else(|| "需要 genisoimage、mkisofs 或 xorriso 才能生成离线安装 ISO".to_string())?;
    if out.is_dir() {
        return Err(format!("输出路径是一个目录：{}", out.display()));
    }
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建输出目录 {}：{error}", parent.display()))?;
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let file_name = out
        .file_name()
        .ok_or_else(|| format!("输出路径缺少文件名：{}", out.display()))?
        .to_string_lossy()
        .into_owned();
    let temporary_out =
        out.with_file_name(format!(".{file_name}.{}-{stamp}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary_out);
    let staging =
        std::env::temp_dir().join(format!("idunn-offline-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&staging)
        .map_err(|error| format!("无法创建临时目录 {}：{error}", staging.display()))?;
    let script = staging.join(OFFLINE_SCRIPT_NAME);
    fs::write(&script, run_offline_script())
        .map_err(|error| format!("无法写入 {}：{error}", script.display()))?;

    let result = run_iso_tool(tool, pkg, &script, &temporary_out);
    let _ = fs::remove_dir_all(&staging);
    result?;
    if !temporary_out.is_file() {
        let _ = fs::remove_file(&temporary_out);
        return Err(format!("ISO 工具未生成 {}", out.display()));
    }
    // Replace the existing ISO only after a complete successful build. On
    // Unix rename(2) is an atomic replacement; Windows cannot rename over an
    // existing file, so remove the old one only after the new file is ready.
    #[cfg(target_os = "windows")]
    if out.exists() {
        fs::remove_file(out)
            .map_err(|error| format!("无法覆盖已有 ISO {}：{error}", out.display()))?;
    }
    if let Err(error) = fs::rename(&temporary_out, out) {
        let _ = fs::remove_file(&temporary_out);
        return Err(format!("无法替换输出 ISO {}：{error}", out.display()));
    }
    Ok(())
}

fn run_iso_tool(tool: IsoTool, pkg: &Path, script: &Path, out: &Path) -> Result<(), String> {
    let mut command = Command::new(tool.binary());
    if tool == IsoTool::Xorriso {
        command.arg("-as").arg("mkisofs");
    } else {
        // genisoimage/mkisofs require this for files larger than 4 GiB.
        command.arg("-allow-limited-size");
    }
    command
        .args([
            "-l",
            "-J",
            "-r",
            "-iso-level",
            "3",
            "-V",
            "InstallAssistant",
            "-o",
        ])
        .arg(out)
        .arg("-graft-points")
        .arg(format!("/{ISO_PACKAGE_NAME}={}", pkg.display()))
        .arg(format!("/{OFFLINE_SCRIPT_NAME}={}", script.display()));
    let output = command
        .output()
        .map_err(|error| format!("无法运行 {}：{error}", tool.binary()))?;
    if !output.status.success() {
        return Err(format!(
            "{} 生成 ISO 失败：{}",
            tool.binary(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(())
}

fn run_offline_script() -> String {
    r#"#!/bin/sh
# Offline macOS installer helper, derived from the OSX-KVM workflow.
# Run from the Recovery Terminal:
#   sh /Volumes/InstallAssistant/run_offline.sh /Volumes/YourVolume
set -eu
TARGET=""
if [ "$#" -gt 0 ]; then
    TARGET="$1"
else
    TARGET=/Volumes/macOS
    if [ ! -d "$TARGET" ]; then
        COUNT=0
        for candidate in /Volumes/*; do
            [ -d "$candidate" ] || continue
            NAME=$(basename "$candidate")
            case "$NAME" in
                InstallAssistant|.*) continue;;
            esac
            [ -w "$candidate" ] || continue
            TARGET="$candidate"
            COUNT=$((COUNT + 1))
        done
        if [ "$COUNT" -ne 1 ]; then
            TARGET=""
        fi
    fi
fi
if [ -z "$TARGET" ] || [ ! -d "$TARGET" ]; then
    echo "Target volume not found."
    echo "Available volumes:"
    ls -1 /Volumes 2>/dev/null || true
    echo "Format the target disk, then pass its mount point:"
    echo "  sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<volume>"
    exit 1
fi
echo "Using target volume: $TARGET"
APP=""
for candidate in "/Install macOS"*.app; do
    if [ -d "$candidate" ]; then
        APP="$candidate"
        break
    fi
done
if [ -z "$APP" ]; then
    echo "Recovery environment does not contain /Install macOS*.app."
    exit 1
fi
PKG=""
for candidate in /Volumes/InstallAssistant/*.pkg; do
    if [ -f "$candidate" ]; then
        PKG="$candidate"
        break
    fi
done
if [ -z "$PKG" ]; then
    echo "InstallAssistant.pkg not found on the InstallAssistant volume."
    exit 1
fi
echo "Recovery app: $APP"
echo "Package: $PKG"
if [ "${IDUNN_OFFLINE_CHECK:-0}" = "1" ]; then
    echo "Offline installer check OK (dry run)."
    exit 0
fi
# Best effort: tell macOS that the QEMU usb-kbd (product 1, vendor 0x0627)
# is an ANSI keyboard, so Keyboard Setup Assistant can skip its prompt.
# The Installer may replace or ignore this file; never block installation.
if mkdir -p "$TARGET/Library/Preferences" 2>/dev/null; then
    cat > "$TARGET/Library/Preferences/com.apple.keyboardtype.plist" <<'IDUNN_KEYBOARD' || true
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>keyboardtype</key>
    <dict>
        <key>1-1575-0</key>
        <integer>40</integer>
    </dict>
</dict>
</plist>
IDUNN_KEYBOARD
fi
BASE=$(basename "$APP")
DEST="$TARGET/private/tmp/$BASE"
mkdir -p "$TARGET/private/tmp"
rm -rf "$DEST"
cp -R "$APP" "$TARGET/private/tmp/"
mkdir -p "$DEST/Contents/SharedSupport"
cp "$PKG" "$DEST/Contents/SharedSupport/SharedSupport.dmg"
cd "$DEST"
exec ./Contents/MacOS/InstallAssistant_springboard
"#
    .to_string()
}

/// Path where `build_installer_iso` should normally write for a VM directory.
pub fn default_iso_path(vm_dir: &Path) -> PathBuf {
    vm_dir.join(OFFLINE_ISO_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    fn fake_pkg(path: &Path) {
        let toc = br#"<xar><toc><file><name>Content</name><type>directory</type>
        <file><name>SharedSupport.dmg</name><type>file</type></file></file></toc></xar>"#;
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(toc).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"xar!");
        bytes.extend_from_slice(&28u16.to_be_bytes());
        bytes.extend_from_slice(&1u16.to_be_bytes());
        bytes.extend_from_slice(&(compressed.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(&compressed);
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn script_has_expected_install_steps() {
        let script = run_offline_script();
        assert!(script.contains("/Volumes/InstallAssistant/*.pkg"));
        assert!(script.contains("SharedSupport/SharedSupport.dmg"));
        assert!(script.contains("InstallAssistant_springboard"));
        assert!(script.contains("TARGET="));
        assert!(script.contains("Available volumes:"));
        assert!(script.contains("COUNT"));
    }

    #[test]
    fn rejects_files_without_shared_support() {
        let dir = std::env::temp_dir().join(format!("idunn-offline-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("bad.pkg");
        fs::write(&pkg, b"not a xar").unwrap();
        let error = build_installer_iso(&pkg, &dir.join("bad.iso")).unwrap_err();
        assert!(error.contains("XAR"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn generated_script_selects_target_and_launches_springboard() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("idunn-offline-script-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let app = root.join("Install macOS Tahoe.app");
        let springboard = app.join("Contents/MacOS/InstallAssistant_springboard");
        fs::create_dir_all(springboard.parent().unwrap()).unwrap();
        let marker = root.join("ran.txt");
        fs::write(
            &springboard,
            format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&springboard, fs::Permissions::from_mode(0o755)).unwrap();

        let volumes = root.join("Volumes");
        fs::create_dir_all(volumes.join("InstallAssistant")).unwrap();
        fs::write(
            volumes
                .join("InstallAssistant")
                .join("InstallAssistant.pkg"),
            b"fake pkg",
        )
        .unwrap();
        fs::create_dir_all(volumes.join("Test Target")).unwrap();
        fs::create_dir_all(volumes.join(".fseventsd")).unwrap();

        // Rewrite only the absolute mount prefixes so the generated script can
        // drive a harmless fake recovery root on the build host.
        let script = run_offline_script()
            .replace("/Volumes", &format!("{}/Volumes", root.display()))
            .replace(
                "/Install macOS",
                &format!("{}/Install macOS", root.display()),
            );
        let script_path = root.join("run_offline.sh");
        fs::write(&script_path, script).unwrap();

        let check = Command::new("/bin/sh")
            .arg(&script_path)
            .env("IDUNN_OFFLINE_CHECK", "1")
            .output()
            .unwrap();
        assert!(check.status.success());
        assert!(String::from_utf8_lossy(&check.stdout).contains("check OK"));
        assert!(!marker.exists());
        let keyboard_plist = volumes
            .join("Test Target")
            .join("Library/Preferences/com.apple.keyboardtype.plist");
        assert!(!keyboard_plist.exists());
        let copied = volumes
            .join("Test Target")
            .join("private/tmp/Install macOS Tahoe.app/Contents/SharedSupport/SharedSupport.dmg");
        assert!(!copied.exists());

        let output = Command::new("/bin/sh").arg(&script_path).output().unwrap();
        assert!(
            output.status.success(),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), "ran");
        assert_eq!(fs::read(copied).unwrap(), b"fake pkg");
        let keyboard = fs::read_to_string(&keyboard_plist).unwrap();
        assert!(keyboard.contains("<key>1-1575-0</key>"), "{keyboard}");
        assert!(keyboard.contains("<integer>40</integer>"), "{keyboard}");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn generated_script_refuses_ambiguous_target_volumes() {
        let root =
            std::env::temp_dir().join(format!("idunn-offline-ambiguous-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let volumes = root.join("Volumes");
        fs::create_dir_all(volumes.join("InstallAssistant")).unwrap();
        fs::create_dir_all(volumes.join("Alpha")).unwrap();
        fs::create_dir_all(volumes.join("Beta")).unwrap();
        let script = run_offline_script()
            .replace("/Volumes", &format!("{}/Volumes", root.display()))
            .replace(
                "/Install macOS",
                &format!("{}/Install macOS", root.display()),
            );
        let script_path = root.join("run_offline.sh");
        fs::write(&script_path, script).unwrap();

        let output = Command::new("/bin/sh").arg(&script_path).output().unwrap();
        assert!(!output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Target volume not found."), "{stdout}");
        assert!(stdout.contains("Available volumes:"), "{stdout}");
        assert!(stdout.contains("Alpha"), "{stdout}");
        assert!(stdout.contains("Beta"), "{stdout}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_to_overwrite_the_installer_package() {
        let dir =
            std::env::temp_dir().join(format!("idunn-offline-same-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("InstallAssistant.pkg");
        fake_pkg(&pkg);
        let before = fs::read(&pkg).unwrap();
        let error = build_installer_iso(&pkg, &pkg).unwrap_err();
        assert!(error.contains("不能与安装包路径相同"), "{error}");
        assert_eq!(fs::read(&pkg).unwrap(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builds_iso_when_an_iso_tool_exists() {
        if find_iso_tool().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("idunn-offline-ok-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("InstallAssistant.pkg");
        fake_pkg(&pkg);
        let iso = dir.join("InstallAssistant.iso");
        build_installer_iso(&pkg, &iso).unwrap();
        assert!(fs::metadata(&iso).unwrap().len() > 0);
        assert!(fs::read_dir(&dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
        let _ = fs::remove_dir_all(&dir);
    }
}

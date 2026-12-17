<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Idunn

[中文](README.md) | **English**

A desktop app that runs macOS on Linux, macOS, and Windows with one click, inspired by iDroid's one-click experience: open the app, choose a target system, and press **Run**.

The name comes from Iðunn, the Norse goddess of apples of youth — apples reborn on Linux.

## Screenshots

These screenshots show a real macOS Tahoe virtual machine (x86_64) launched by Idunn, covering Recovery, Disk Utility, disk selection, and macOS installation:

| macOS Recovery | Disk Utility |
| --- | --- |
| ![macOS Recovery](docs/recovery-screen.png) | ![Disk Utility](docs/disk-utility.png) |
| **Installer disk selection** | **macOS installation progress** |
| ![Installer disk selection](docs/installer-select-disk.png) | ![macOS installation progress](docs/installer.png) |

## Current status

- `idunn-core`: hardware probing (KVM, VT-x/AMD-V, IOMMU, GPU, memory, disks), QEMU command generation, QMP client, VFIO passthrough planning, target system list, and the image pipeline (Apple software update catalog parsing, architecture-based installer selection, resumable downloads with SHA-1 verification; osrecovery image protocol, chunklist parsing, RSA signature verification, and per-chunk SHA-256 verification). Run `cargo test -p idunn-core`; live service checks use `cargo test -p idunn-core -- --ignored live_`.
- `idunn`: an iced 0.14 interface with three switchable layouts — console-first, first-install wizard (default), and dashboard — with a top-bar switcher, `Ctrl+1/2/3` shortcuts, and persistent selection. All layouts share run/stop/restart, embedded VNC output, keyboard and mouse forwarding (pressed keys and buttons are released when the window loses focus), host clipboard paste (ASCII key simulation), template save (overwrites) and reset, automatic installation (experimental, requires a second confirmation), an optional QEMU AppleSMC compatibility key, memory/CPU selection, environment checks, and VFIO controls. VNC ports are selected dynamically and settings are persisted. The first launch shows an onboarding card (reopen it from **Onboarding** in the top bar), and the GUI enforces one instance per data directory. Audio uses QEMU's USB Audio Class device with the native macOS driver; Idunn probes QEMU audio drivers and falls back through platform candidates or `none`. Once a template is ready, the recovery installation media is no longer attached. The window is borderless, with minimize, maximize, and close buttons in the top-right corner; dragging the title area moves the window and double-clicking maximizes it. The interface uses an industrial-tech yellow theme (dark surfaces with signal-yellow accents). On Linux, macOS, and Windows the host window uses iced wgpu and picks a backend at startup based on GPU capabilities (Vulkan, Metal, DX12, or GL), falling back to tiny-skia. Large VNC frames use a custom `SyncImage` that uploads synchronously before drawing and holds the texture, avoiding flicker from asynchronous uploads. The gear icon opens a unified settings panel with **Settings** (memory/CPU, fullscreen scaling mode, optional OSK, data directory, diagnostics, and onboarding), **Updates** (check, download, and install by platform), and **About** (version, platform/backend, licenses, and thanks). Downloads show a progress bar, real-time speed (smoothed over roughly 150 ms samples), and an estimated time remaining. Layouts adapt to window resizing and the VNC image scales proportionally. The **Fullscreen macOS** button or F11 enters true fullscreen: by default it fills the screen without black bars (settings can preserve the aspect ratio), hides the app bars, and shows an exit bar when the pointer reaches the top edge; F11, Ctrl+Esc, or macOS's ⌃⌘F exits fullscreen (Esc is still sent to macOS while fullscreen). The window size is remembered and restored on the next launch.
- `idunn-cli`: headless diagnostics (`probe`, `settings`, `prepare`, `diagnose`, and `screenshot [OUT] [--port N]`, which captures a running VM's VNC display), package and payload tools (`extract-pkg <InstallAssistant.pkg> <dir> [--only SUBSTRING]`, `list-pkg <pkg>`, `offline-iso <pkg> <OUT.iso>`, and `extract-payload <Payload> <dir>`), and update/installer commands (`check-update`, `download-update`, and `download-installer`, where `--info` only queries the latest package and `--allow-sha1-mismatch` verifies size and the XAR TOC when the Apple catalog hash differs from the actual package). XAR/cpio extraction covers newc/odc payloads with pbzx/gzip/bzip2/xz, validates XAR TOC digests and file checksums for MD5/SHA-1/SHA-256/SHA-512, supports raw/zlib/xz/lzma/bzip2 entries, streams compressed entries, and restores rwx permissions for files and directories without propagating setuid/setgid.
- Updates: Idunn reads the latest GitHub Release directly from `https://api.github.com/repos/abccyz/idunn/releases/latest`. The release tag, notes, and platform assets determine the version, changelog, and installer; no separate manifest file is used. The **Updates** page checks for updates, downloads, verifies, and installs by platform (Linux AppImage replaced in place, `.deb` through pkexec; macOS zip replaces the `.app` after exit; Windows zip replaces the executable after exit). See [docs/updates.md](docs/updates.md).
- Diagnostic bundle: **Export diagnostics** in the app (or `idunn-cli diagnose [OUT]`) creates a zip containing platform and hardware reports, redacted settings, and the tail of each VM's QEMU log.
- `idunn-helper`: a narrow-privilege VFIO binding helper (polkit). Before binding, it checks device classes in the IOMMU group and only allows display, audio, and USB controllers; groups containing bridges, storage, network devices, and similar devices are rejected as a whole.
- Automatic QEMU input selection: when QEMU provides `apple-magic-keyboard` and `apple-mighty-mouse`, Idunn uses Apple HID to avoid the first-boot Keyboard Setup Assistant; otherwise it falls back to `usb-kbd` and `usb-tablet`.
- Cross-platform: on startup Idunn detects the host OS, architecture, and virtualization backend, and automatically selects a target for that architecture (x86_64 or arm64). Platforms without an available backend are reported clearly in the UI. See [ROADMAP.md](ROADMAP.md) for progress.

The project uses a full QEMU + OpenCore macOS virtual machine (Linux KVM, Windows WHPX, or Intel Mac HVF) and does not port iDroid's arm64 userspace shim. Apple Silicon Macs use Apple Virtualization; the application-side flow is wired up and awaits validation on real Apple Silicon hardware.
macOS 26 is the last Intel-supported release, so x86_64 hosts can run up to macOS 26.

## Running

```sh
cd idunn
cargo run -p idunn
```

On first run Idunn downloads the recovery image from Apple, builds OpenCore (automatically downloading kexts such as Lilu, VirtualSMC, and WhateverGreen), and creates a disk before entering the macOS Recovery environment. See [docs/install.md](docs/install.md) for first-install steps.

If Setup Assistant was completed manually without saving a template, click **Mark setup complete** at the bottom of the running QEMU window and confirm within 5 seconds; the next launch boots the installed system directly without recovery media. For unattended local account creation, set `IDUNN_SETUP_PASSWORD` before launch (optionally with `IDUNN_SETUP_FULL_NAME`, default `Idunn User`); Phase A fills in the full name and password/confirmation, clears the Apple account reset option, and continues. The password is passed only through environment variables and is not written to settings; ASCII typeable characters are supported.

When setup is complete, click **Save as template**. The next launch restores the system disk from the template snapshot and boots macOS from it. The **Startup state** setting can disable restoring the template on every launch and keep the last system disk state instead. When all installed artifacts are present they are reused directly, without depending on OpenCore/kext caches or the recovery image.

By default SMC is provided by OpenCore's VirtualSMC and the OSK can be empty. The SMC backend can be switched to QEMU AppleSMC (compatibility mode, requires an OSK) in settings, or by setting `IDUNN_QEMU_APPLESMC=1`.

If the host wgpu driver has problems, switch the renderer to tiny-skia in settings (takes effect after restart) or set `IDUNN_RENDERER=cpu` to force tiny-skia software rendering. If the host QEMU audio driver has problems, disable audio in settings (restart required) or set `IDUNN_AUDIO_OFF=1` to omit audio devices. Networking can also be disabled in settings (restart required) or with `IDUNN_NET_OFF=1`.

For development checks, `IDUNN_FULLSCREEN=1 cargo run -p idunn` enters fullscreen after the display is ready. `IDUNN_OPEN_SETTINGS=1`, `IDUNN_OPEN_UPDATES=1`, and `IDUNN_OPEN_ABOUT=1` open the corresponding panel directly. An update check runs in the background at startup (toggle it on the **Updates** page or temporarily disable it with `IDUNN_NO_UPDATE_CHECK=1`); `IDUNN_UPDATE_URL` overrides the GitHub Releases API URL.

The data directory defaults to `~/.local/share/idunn` and can be changed with `IDUNN_DATA_DIR`. The system disk grows to tens of gigabytes during installation, so keep the data directory on a real filesystem with enough space, not in `/tmp` (a 16 GB tmpfs). A fresh installation requires at least 80 GB of free disk space. Instances with a saved template, completed Setup Assistant, or completed VZ installation skip that 80 GB check at startup while still checking virtualization, QEMU/OVMF, memory, and related prerequisites.

## Building and packaging

```sh
# Release binaries
cargo build --release -p idunn -p idunn-helper -p idunn-cli
# Debian package (needs dpkg-deb)
sh scripts/package-linux.sh dist
# AppImage (needs appimagetool; set APPIMAGETOOL to override its path)
APPIMAGETOOL=/path/to/appimagetool sh scripts/package-appimage.sh dist
```

Linux packages install `/usr/bin/idunn`, `/usr/bin/idunn-cli`, `/usr/libexec/idunn-helper`, the polkit action, desktop file, SVG icon, and copyright notice; the AppImage also includes the CLI. The macOS `.app` uses `idunn.icns` and is ad-hoc signed by default; set `IDUNN_CODESIGN_IDENTITY` to sign with a Developer ID. On Windows, `scripts/package-windows-installer.ps1` can generate an Inno Setup installer (requires ISCC.exe). On macOS, `package-macos.sh` also builds a `.pkg` when `pkgbuild` is available; `IDUNN_INSTALLER_SIGN_IDENTITY` signs the installer package with hardened runtime and a timestamp, and setting `IDUNN_NOTARY_PROFILE` notarizes with `notarytool`, staples, and rebuilds the zip. Runtime dependencies are `qemu-system-x86`, `ovmf`, and `qemu-utils`. Without root, extract packages with `dpkg-deb -x` or `--appimage-extract` and run `usr/bin/idunn` directly.

## Offline installation (experimental)

When an `InstallAssistant.pkg` is already available, Idunn can build an ISO that carries the offline installation script:

```sh
# Write InstallAssistant.iso into the current platform's instance directory
# (mounted automatically when the app starts)
idunn-cli offline-iso /path/to/InstallAssistant.pkg
# Or specify an explicit output path
idunn-cli offline-iso /path/to/InstallAssistant.pkg /path/to/InstallAssistant.iso
```

- Without an output path, `offline-iso` writes into the current platform's instance directory; the ISO is attached to SATA 5 at startup. `IDUNN_INSTALL_ASSISTANT_ISO=/path/to/iso` explicitly selects an ISO. Instances with a saved template or completed setup do not auto-mount a local ISO.
- ISO packaging uses ISO-9660 level 3. Files larger than 4 GiB have been verified with a 4.5 GiB file through both the genisoimage and xorriso paths.
- Boot still requires a recovery image (`BaseSystem.img`; the first run may download and cache it). If the instance directory already contains a valid (≥64 MB) `BaseSystem.img`, preparation reuses it and skips downloading and verifying the recovery image; smaller files are regenerated. `IDUNN_BASESYSTEM_DMG=/path/BaseSystem.dmg` supplies a local recovery dmg that is converted to `BaseSystem.img`, skipping the download and verification (local or cached OpenCore/kext resources are still needed).
- In Recovery, open Utilities → Terminal and run `sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<target-volume>`.
- If `InstallAssistant.pkg` is already local, set `IDUNN_INSTALL_ASSISTANT_PKG=/path/InstallAssistant.pkg`: for a fresh installation without an explicit ISO, Idunn builds or reuses a default offline ISO and mounts it (requires genisoimage, mkisofs, or xorriso). Run a dry check first with `IDUNN_OFFLINE_CHECK=1 sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<target-volume>`: it only validates the target volume, recovery app, and package, without copying files or launching the installer.
- The target disk must first be formatted as APFS in Disk Utility. The script defaults to `/Volumes/macOS`; if that volume is absent and there is exactly one writable volume (excluding InstallAssistant and hidden entries such as the default Untitled), it selects that volume automatically. Otherwise it lists `/Volumes` and requires the volume mount point as the first argument.
- The script follows the OSX-KVM offline workflow: it copies the recovery environment's `/Install macOS*.app` to the target volume, places `InstallAssistant.pkg` inside that app's `Contents/SharedSupport/SharedSupport.dmg`, and launches `InstallAssistant_springboard`. The recovery environment must contain `/Install macOS*.app`.
- Static inspection of the current macOS 26 `BaseSystem.img` (GPT/HFS+) confirms it contains `/Install macOS Tahoe.app` and its `Contents/MacOS/InstallAssistant_springboard`; the image has no `SharedSupport.dmg`, which the ISO injects.
- An end-to-end real installation was completed on 2026-12-16: an offline ISO was built from an 18.4 GB `InstallAssistant.pkg` (macOS Tahoe 26.7.4 / 25G429), an 80 GB scratch disk was erased in Disk Utility, `run_offline.sh` ran in Recovery Terminal, and after installation the system rebooted into Setup Assistant, where an account was created and the desktop reached. The VirtualSMC path works without `isa-applesmc`. The current Apple catalog digest differs from the actual package; use `idunn-cli download-installer --allow-sha1-mismatch` (size and XAR TOC verification) or an existing local package.

## Known limitations

- Automatic graphics acceleration selection: Idunn's host window uses wgpu on each desktop platform (automatically choosing Vulkan, Metal, DX12, or GL; SyncImage avoids flicker), falling back to tiny-skia when unavailable. Guest acceleration depends on the machine: on Linux it enables VFIO passthrough when IOMMU, vfio-pci, and a macOS-compatible AMD GPU are available and that GPU's IOMMU group contains only display, audio, and USB controllers (preferring a non-primary GPU). Apple Silicon uses the VZ paravirtualized GPU; other machines use QEMU `vmware-svga` software rendering (the wallpaper may appear white and interaction may be slow). GPU use on non-passthrough machines requires reims-vgpu (Linux 7.2+ / macOS 26.4+).
- First installation: the recovery UI → installer start flow can be handled by **Automatic installation (experimental)** (Continue inside the installer still needs manual confirmation). Setup Assistant automation is experimental: after the installation script completes it writes a `setup-phase` marker and shows **Automatically complete setup (up to account page)** on the light Setup Assistant screen; after manually creating an account it shows **Continue automatic setup (account created)** to finish the remaining pages, with a 5-second confirmation on the button. Coordinates were validated page by page in a real macOS 26 installation, and online/offline script variants were added in 0.2.73; a full automatic rerun still needs revalidation.
- On the first desktop login, macOS may show Keyboard Setup Assistant if QEMU lacks Apple HID support; click **Quit** to close it (validated in a real installation). The offline installation script tries to pre-seed `com.apple.keyboardtype.plist` (QEMU `usb-kbd`, ANSI), though the installer may overwrite it. On macOS 14+, removing `/var/db/.AppleSetupDone` when a local user already exists no longer triggers Setup Assistant; validation requires a fresh installation or an erased device.
- The runtime paths for Windows and Linux arm64 are wired up but have not been tested on those platforms.
- The Apple Virtualization.framework backend for macOS arm64 implements configuration construction, recovery image acquisition and loading, installation launch, and result polling, and is wired into the app for installation → launch → a separate `VZVirtualMachineView` window, installation marker, and reinstall. It has not been validated on real Apple Silicon hardware (recovery image download, installation, keyboard, and pointer require real-device confirmation).
- This repository does not bundle Apple firmware or keys; images and kexts are fetched from Apple/GitHub at runtime.

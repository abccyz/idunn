// SPDX-License-Identifier: GPL-3.0-or-later

//! Apple Virtualization.framework backend (macOS hosts, Apple Silicon guests).
//!
//! Builds a `VZVirtualMachineConfiguration` for a macOS guest from the files
//! Idunn prepares: a raw disk image, auxiliary storage, the hardware model
//! from the restore image's requirements and a saved machine identifier.
//! [`VzVm`] starts/stops a configured machine and creates a
//! `VZVirtualMachineView` for the app to embed (the view is an NSView and must
//! be created on the main thread).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSArray, NSData, NSError, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_virtualization::{
    VZAudioDeviceConfiguration, VZAudioOutputStreamSink, VZDiskImageStorageDeviceAttachment,
    VZEntropyDeviceConfiguration, VZGraphicsDeviceConfiguration, VZHostAudioOutputStreamSink,
    VZMacAuxiliaryStorage, VZMacAuxiliaryStorageInitializationOptions,
    VZMacGraphicsDeviceConfiguration, VZMacGraphicsDisplayConfiguration, VZMacHardwareModel,
    VZMacMachineIdentifier, VZMacOSBootLoader, VZMacOSInstaller, VZMacOSRestoreImage,
    VZMacPlatformConfiguration, VZNATNetworkDeviceAttachment, VZNetworkDeviceAttachment,
    VZNetworkDeviceConfiguration, VZStorageDeviceConfiguration, VZVirtioBlockDeviceConfiguration,
    VZVirtioEntropyDeviceConfiguration, VZVirtioNetworkDeviceConfiguration,
    VZVirtioSoundDeviceConfiguration, VZVirtioSoundDeviceOutputStreamConfiguration,
    VZVirtioSoundDeviceStreamConfiguration, VZVirtualMachine, VZVirtualMachineConfiguration,
    VZVirtualMachineView,
};

#[derive(Debug, Clone)]
pub struct VzSpec {
    /// Raw macOS system disk image (`disk.qcow2` is not readable by VZ; a raw
    /// image must be prepared for this backend).
    pub disk_image: PathBuf,
    /// `VZMacAuxiliaryStorage` file (NVRAM-like store), created on first use.
    pub auxiliary_storage: PathBuf,
    /// `VZMacHardwareModel.dataRepresentation()` from the restore image.
    pub hardware_model: Vec<u8>,
    /// Previously saved `VZMacMachineIdentifier.dataRepresentation()`;
    /// `None` generates a new identity (returned by [`build`]).
    pub machine_identifier: Option<Vec<u8>>,
    pub cpu_count: usize,
    pub memory_bytes: u64,
    pub display_width: i64,
    pub display_height: i64,
    pub pixels_per_inch: i64,
    pub network_enabled: bool,
    pub audio_enabled: bool,
}

/// A validated configuration plus the machine identifier to persist for
/// subsequent launches.
pub struct BuiltVm {
    pub configuration: Retained<VZVirtualMachineConfiguration>,
    pub machine_identifier: Vec<u8>,
}

fn file_url(path: &Path) -> Retained<NSURL> {
    let text = NSString::from_str(&path.to_string_lossy());
    NSURL::fileURLWithPath(&text)
}

fn error_text(error: Retained<objc2_foundation::NSError>) -> String {
    error.localizedDescription().to_string()
}

/// Builds and validates a macOS guest configuration.
pub fn build(spec: &VzSpec) -> Result<BuiltVm, String> {
    unsafe {
        let hardware_data = NSData::with_bytes(&spec.hardware_model);
        let hardware_model = VZMacHardwareModel::initWithDataRepresentation(
            VZMacHardwareModel::alloc(),
            &hardware_data,
        )
        .ok_or_else(|| "无效的 hardware model 数据".to_string())?;

        let identifier = match &spec.machine_identifier {
            Some(data) => VZMacMachineIdentifier::initWithDataRepresentation(
                VZMacMachineIdentifier::alloc(),
                &NSData::with_bytes(data),
            )
            .ok_or_else(|| "无效的 machine identifier 数据".to_string())?,
            None => VZMacMachineIdentifier::new(),
        };
        let machine_identifier = identifier.dataRepresentation().to_vec();

        let auxiliary_url = file_url(&spec.auxiliary_storage);
        let auxiliary = if spec.auxiliary_storage.is_file() {
            VZMacAuxiliaryStorage::initWithURL(VZMacAuxiliaryStorage::alloc(), &auxiliary_url)
        } else {
            VZMacAuxiliaryStorage::initCreatingStorageAtURL_hardwareModel_options_error(
                VZMacAuxiliaryStorage::alloc(),
                &auxiliary_url,
                &hardware_model,
                VZMacAuxiliaryStorageInitializationOptions::empty(),
            )
            .map_err(error_text)?
        };

        let platform = VZMacPlatformConfiguration::new();
        platform.setHardwareModel(&hardware_model);
        platform.setMachineIdentifier(&identifier);
        platform.setAuxiliaryStorage(Some(&auxiliary));

        let boot_loader: Retained<objc2_virtualization::VZBootLoader> =
            Retained::cast_unchecked(VZMacOSBootLoader::new());

        let display =
            VZMacGraphicsDisplayConfiguration::initWithWidthInPixels_heightInPixels_pixelsPerInch(
                VZMacGraphicsDisplayConfiguration::alloc(),
                spec.display_width as isize,
                spec.display_height as isize,
                spec.pixels_per_inch as isize,
            );
        let graphics = VZMacGraphicsDeviceConfiguration::new();
        graphics.setDisplays(&NSArray::from_retained_slice(&[display]));
        let graphics_device: Retained<VZGraphicsDeviceConfiguration> =
            Retained::cast_unchecked(graphics);

        let disk_url = file_url(&spec.disk_image);
        let attachment = VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_error(
            VZDiskImageStorageDeviceAttachment::alloc(),
            &disk_url,
            false,
        )
        .map_err(error_text)?;
        let block = VZVirtioBlockDeviceConfiguration::initWithAttachment(
            VZVirtioBlockDeviceConfiguration::alloc(),
            &attachment,
        );
        let storage: Retained<VZStorageDeviceConfiguration> = Retained::cast_unchecked(block);

        let network_devices: Vec<Retained<VZNetworkDeviceConfiguration>> = if spec.network_enabled {
            let network = VZVirtioNetworkDeviceConfiguration::new();
            let network_attachment: Retained<VZNetworkDeviceAttachment> =
                Retained::cast_unchecked(VZNATNetworkDeviceAttachment::new());
            network.setAttachment(Some(&network_attachment));
            vec![Retained::cast_unchecked(network)]
        } else {
            Vec::new()
        };

        let audio_devices: Vec<Retained<VZAudioDeviceConfiguration>> = if spec.audio_enabled {
            let sound = VZVirtioSoundDeviceConfiguration::new();
            let output = VZVirtioSoundDeviceOutputStreamConfiguration::new();
            let sink: Retained<VZAudioOutputStreamSink> =
                Retained::cast_unchecked(VZHostAudioOutputStreamSink::new());
            output.setSink(Some(&sink));
            let stream: Retained<VZVirtioSoundDeviceStreamConfiguration> =
                Retained::cast_unchecked(output);
            sound.setStreams(&NSArray::from_retained_slice(&[stream]));
            vec![Retained::cast_unchecked(sound)]
        } else {
            Vec::new()
        };

        let entropy: Retained<VZEntropyDeviceConfiguration> =
            Retained::cast_unchecked(VZVirtioEntropyDeviceConfiguration::new());

        let configuration = VZVirtualMachineConfiguration::new();
        configuration.setCPUCount(spec.cpu_count);
        configuration.setMemorySize(spec.memory_bytes);
        configuration.setPlatform(&platform);
        configuration.setBootLoader(Some(&boot_loader));
        configuration.setStorageDevices(&NSArray::from_retained_slice(&[storage]));
        configuration.setNetworkDevices(&NSArray::from_retained_slice(&network_devices));
        configuration.setAudioDevices(&NSArray::from_retained_slice(&audio_devices));
        configuration.setGraphicsDevices(&NSArray::from_retained_slice(&[graphics_device]));
        configuration.setEntropyDevices(&NSArray::from_retained_slice(&[entropy]));
        configuration.validateWithError().map_err(error_text)?;

        Ok(BuiltVm {
            configuration,
            machine_identifier,
        })
    }
}

/// A configured Apple Virtualization machine, ready to install onto or run.
pub struct VzVm {
    vm: Retained<VZVirtualMachine>,
}

impl VzVm {
    /// Creates the VM object from a validated configuration.
    pub fn new(configuration: &Retained<VZVirtualMachineConfiguration>) -> Self {
        let vm = unsafe {
            VZVirtualMachine::initWithConfiguration(VZVirtualMachine::alloc(), configuration)
        };
        VzVm { vm }
    }

    /// Wraps an existing `VZVirtualMachine` (for example one returned by
    /// [`InstallHandle::into_vm`] after installation).
    pub fn from_retained(vm: Retained<VZVirtualMachine>) -> Self {
        VzVm { vm }
    }

    /// Starts the VM. Call from the main thread and poll the receiver from the
    /// UI event loop instead of blocking it.
    pub fn start(&self) -> mpsc::Receiver<Result<(), String>> {
        let (sender, receiver) = mpsc::channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let result = match error_message(error) {
                Some(message) => Err(message),
                None => Ok(()),
            };
            let _ = sender.send(result);
        });
        unsafe { self.vm.startWithCompletionHandler(&handler) };
        receiver
    }

    /// Requests a graceful stop. Call from the main thread and poll the
    /// receiver from the UI event loop.
    pub fn stop(&self) -> mpsc::Receiver<Result<(), String>> {
        let (sender, receiver) = mpsc::channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let result = match error_message(error) {
                Some(message) => Err(message),
                None => Ok(()),
            };
            let _ = sender.send(result);
        });
        unsafe { self.vm.stopWithCompletionHandler(&handler) };
        receiver
    }

    /// Creates the NSView that shows this VM's display and forwards keyboard
    /// and pointer events to the guest. Must be called on the main thread.
    pub fn display_view(&self) -> Result<Retained<VZVirtualMachineView>, String> {
        let marker = MainThreadMarker::new()
            .ok_or_else(|| "VZVirtualMachineView 必须在主线程创建".to_string())?;
        let view = unsafe { VZVirtualMachineView::new(marker) };
        unsafe {
            view.setVirtualMachine(Some(&self.vm));
            view.setCapturesSystemKeys(true);
            view.setAutomaticallyReconfiguresDisplay(true);
        }
        Ok(view)
    }
}

/// A separate AppKit window hosting a VM display view. Create it on the main
/// thread; dropping it closes the window.
pub struct VzDisplayWindow {
    window: Retained<NSWindow>,
    _view: Retained<VZVirtualMachineView>,
}

impl VzDisplayWindow {
    /// Wraps `view` (from [`VzVm::display_view`]) in a titled, resizable window.
    pub fn new(
        view: Retained<VZVirtualMachineView>,
        title: &str,
        width: f64,
        height: f64,
    ) -> Result<Self, String> {
        let marker = MainThreadMarker::new()
            .ok_or_else(|| "VzDisplayWindow 必须在主线程创建".to_string())?;
        let frame = NSRect {
            origin: NSPoint { x: 0.0, y: 0.0 },
            size: NSSize { width, height },
        };
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                marker.alloc::<NSWindow>(),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        window.setTitle(&NSString::from_str(title));
        // Retained keeps ownership; closing the window must not release it twice.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(&view));
        window.center();
        window.makeKeyAndOrderFront(None);
        Ok(VzDisplayWindow {
            window,
            _view: view,
        })
    }

    /// Closes the window (safe to call repeatedly).
    pub fn close(&self) {
        self.window.close();
    }
}

impl Drop for VzDisplayWindow {
    fn drop(&mut self) {
        self.window.close();
    }
}

/// What the app needs to know about a macOS restore image (IPSW).
#[derive(Debug, Clone)]
pub struct RestoreImageInfo {
    /// Network (latest supported) or local file URL.
    pub url: String,
    pub build: String,
    pub version: String,
    /// `VZMacHardwareModel.dataRepresentation()` for [`VzSpec::hardware_model`].
    pub hardware_model: Vec<u8>,
    pub minimum_cpu_count: usize,
    pub minimum_memory_bytes: u64,
}

fn error_message(error: *mut NSError) -> Option<String> {
    if error.is_null() {
        None
    } else {
        Some(unsafe { (&*error).localizedDescription().to_string() })
    }
}

fn restore_image_info(image: &VZMacOSRestoreImage) -> Result<RestoreImageInfo, String> {
    unsafe {
        let requirements = image
            .mostFeaturefulSupportedConfiguration()
            .ok_or_else(|| "该恢复镜像不支持当前宿主机".to_string())?;
        let version = image.operatingSystemVersion();
        Ok(RestoreImageInfo {
            url: image
                .URL()
                .absoluteString()
                .map(|value| value.to_string())
                .unwrap_or_default(),
            build: image.buildVersion().to_string(),
            version: format!(
                "{}.{}.{}",
                version.majorVersion, version.minorVersion, version.patchVersion
            ),
            hardware_model: requirements.hardwareModel().dataRepresentation().to_vec(),
            minimum_cpu_count: requirements.minimumSupportedCPUCount(),
            minimum_memory_bytes: requirements.minimumSupportedMemorySize(),
        })
    }
}

/// Asks the Virtualization framework for the latest restore image this host
/// supports. The completion handler runs on an arbitrary thread, so blocking
/// this background thread on the channel is safe.
pub fn fetch_latest_restore_image() -> Result<RestoreImageInfo, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(
        move |image: *mut VZMacOSRestoreImage, error: *mut NSError| {
            let result = if let Some(message) = error_message(error) {
                Err(message)
            } else if image.is_null() {
                Err("未返回恢复镜像".to_string())
            } else {
                restore_image_info(unsafe { &*image })
            };
            let _ = sender.send(result);
        },
    );
    unsafe { VZMacOSRestoreImage::fetchLatestSupportedWithCompletionHandler(&handler) };
    receiver
        .recv_timeout(Duration::from_secs(120))
        .map_err(|_| "获取 macOS 恢复镜像信息超时".to_string())?
}

/// Loads metadata from a local restore image (IPSW) file.
pub fn load_restore_image(path: &Path) -> Result<RestoreImageInfo, String> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(
        move |image: *mut VZMacOSRestoreImage, error: *mut NSError| {
            let result = if let Some(message) = error_message(error) {
                Err(message)
            } else if image.is_null() {
                Err("未返回恢复镜像".to_string())
            } else {
                restore_image_info(unsafe { &*image })
            };
            let _ = sender.send(result);
        },
    );
    let url = file_url(path);
    unsafe { VZMacOSRestoreImage::loadFileURL_completionHandler(&url, &handler) };
    receiver
        .recv_timeout(Duration::from_secs(120))
        .map_err(|_| "读取本地 IPSW 超时".to_string())?
}

/// Downloads the restore image referenced by `info` to `dest` (resumable).
pub fn download_restore_image(
    info: &RestoreImageInfo,
    dest: &Path,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<(), String> {
    if info.url.is_empty() {
        return Err("恢复镜像没有下载地址".to_string());
    }
    crate::image::download(&info.url, dest, None, on_progress).map_err(|error| error.to_string())
}

/// Whether `VZMacOSInstaller` has finished installing onto this VM's disk.
pub fn installation_complete(vm_dir: &Path) -> bool {
    vm_dir.join("vz-installed").is_file()
}

/// Records that the installation finished; later launches start the installed
/// disk directly instead of running `VZMacOSInstaller` again.
pub fn mark_installation_complete(vm_dir: &Path) -> Result<(), String> {
    std::fs::write(vm_dir.join("vz-installed"), "installed\n")
        .map_err(|error| format!("写入安装标记失败：{error}"))
}

/// Removes the installed VZ disk, auxiliary storage, machine identity and
/// install marker so the next run downloads/installs macOS again. The restore
/// image (IPSW) and hardware model are kept to avoid another full download.
pub fn reset_installation(vm_dir: &Path) -> Result<(), String> {
    for name in [
        "vz-installed",
        "disk.img",
        "auxiliary-storage.bin",
        "machine-id.bin",
    ] {
        match std::fs::remove_file(vm_dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("删除 {name} 失败：{error}")),
        }
    }
    Ok(())
}

/// A ready-to-install Apple Silicon guest: the validated configuration and the
/// local restore image (IPSW) to install from.
pub struct PreparedVz {
    pub built: BuiltVm,
    pub restore_image: PathBuf,
}

/// Size of the sparse raw system disk created for a VZ installation.
pub const VZ_DISK_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Ensures an arm64 install can start: downloads the latest supported IPSW if
/// needed, creates the sparse raw disk image, persists the hardware model and
/// machine identifier, and builds/validates the VM configuration.
///
/// Blocking (network I/O and framework callbacks): call from a worker thread.
/// Afterwards call [`begin_install`] on the main thread, then
/// [`InstallHandle::into_vm`] and start the returned [`VzVm`].
/// Plain (Send) inputs needed to build a VZ configuration on the main thread.
#[derive(Debug, Clone)]
pub struct VzImageFiles {
    pub vm_dir: PathBuf,
    pub restore_image: PathBuf,
    pub info: RestoreImageInfo,
    pub cpu_count: usize,
    pub memory_bytes: u64,
}

/// Worker-thread part: ensures the restore image is downloaded, creates the
/// sparse raw disk and records the minimum CPU/memory requirements. Does not
/// create any Virtualization.framework objects, so the result can cross threads.
pub fn prepare_install_files(
    vm_dir: &Path,
    cpu_count: usize,
    memory_bytes: u64,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<VzImageFiles, String> {
    std::fs::create_dir_all(vm_dir).map_err(|error| format!("创建 VM 目录失败：{error}"))?;
    let restore_image = vm_dir.join("RestoreImage.ipsw");
    let info = if restore_image.is_file() {
        load_restore_image(&restore_image)?
    } else {
        let info = fetch_latest_restore_image()?;
        download_restore_image(&info, &restore_image, &mut on_progress)?;
        info
    };

    let disk_image = vm_dir.join("disk.img");
    if !disk_image.is_file() {
        let file = std::fs::File::create(&disk_image)
            .map_err(|error| format!("创建 VZ 磁盘失败：{error}"))?;
        file.set_len(VZ_DISK_BYTES)
            .map_err(|error| format!("设置 VZ 磁盘大小失败：{error}"))?;
    }
    Ok(VzImageFiles {
        vm_dir: vm_dir.to_path_buf(),
        restore_image,
        cpu_count: cpu_count.max(info.minimum_cpu_count),
        memory_bytes: memory_bytes.max(info.minimum_memory_bytes),
        info,
    })
}

/// Main-thread part: persists/loads the hardware model and machine identifier,
/// builds and validates the VM configuration. Call on the main thread, then
/// pass the result to [`begin_install`] on the same thread.
pub fn build_install(files: &VzImageFiles) -> Result<PreparedVz, String> {
    build_install_with_options(files, true, true)
}

/// Like [`build_install`], but allows disabling the VZ NAT network and audio devices.
pub fn build_install_with_options(
    files: &VzImageFiles,
    network_enabled: bool,
    audio_enabled: bool,
) -> Result<PreparedVz, String> {
    let hardware_model_path = files.vm_dir.join("hardware-model.bin");
    let hardware_model = if hardware_model_path.is_file() {
        std::fs::read(&hardware_model_path)
            .map_err(|error| format!("读取 hardware model 失败：{error}"))?
    } else {
        std::fs::write(&hardware_model_path, &files.info.hardware_model)
            .map_err(|error| format!("保存 hardware model 失败：{error}"))?;
        files.info.hardware_model.clone()
    };

    let machine_id_path = files.vm_dir.join("machine-id.bin");
    let machine_identifier = match std::fs::read(&machine_id_path) {
        Ok(bytes) if !bytes.is_empty() => Some(bytes),
        _ => None,
    };
    let spec = VzSpec {
        disk_image: files.vm_dir.join("disk.img"),
        auxiliary_storage: files.vm_dir.join("auxiliary-storage.bin"),
        hardware_model,
        machine_identifier,
        cpu_count: files.cpu_count,
        memory_bytes: files.memory_bytes,
        display_width: 2560,
        display_height: 1600,
        pixels_per_inch: 80,
        network_enabled,
        audio_enabled,
    };
    let built = build(&spec)?;
    std::fs::write(&machine_id_path, &built.machine_identifier)
        .map_err(|error| format!("保存 machine identifier 失败：{error}"))?;
    Ok(PreparedVz {
        built,
        restore_image: files.restore_image.clone(),
    })
}

/// Convenience wrapper for CLI/headless use: [`prepare_install_files`] followed
/// by [`build_install`] on the calling thread.
pub fn prepare_install(
    vm_dir: &Path,
    cpu_count: usize,
    memory_bytes: u64,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<PreparedVz, String> {
    let files = prepare_install_files(vm_dir, cpu_count, memory_bytes, on_progress)?;
    build_install(&files)
}

/// A started macOS installation. Hold on to this while the installer runs.
pub struct InstallHandle {
    receiver: mpsc::Receiver<Result<(), String>>,
    _virtual_machine: Retained<VZVirtualMachine>,
    _installer: Retained<VZMacOSInstaller>,
}

impl InstallHandle {
    /// Consumes the handle and returns the installed VM so it can be started.
    pub fn into_vm(self) -> VzVm {
        VzVm::from_retained(self._virtual_machine)
    }

    /// Non-blocking poll for the install result.
    pub fn try_result(&self) -> Option<Result<(), String>> {
        self.receiver.try_recv().ok()
    }

    /// Blocks until the installer reports completion (or `timeout` expires).
    /// Call this from a thread other than the virtual machine's queue.
    pub fn wait(&self, timeout: Duration) -> Result<(), String> {
        self.receiver
            .recv_timeout(timeout)
            .map_err(|_| "等待 macOS 安装完成超时".to_string())?
    }
}

/// Starts installing macOS from `restore_image` into the machine described by
/// `configuration`.
///
/// `VZVirtualMachine` is created with the main queue: call this on the main
/// thread of a macOS app. The completion handler is delivered on that queue,
/// so the app should poll [`InstallHandle::try_result`] from its event loop
/// instead of blocking the main thread.
pub fn begin_install(
    configuration: &Retained<VZVirtualMachineConfiguration>,
    restore_image: &Path,
) -> Result<InstallHandle, String> {
    let url = file_url(restore_image);
    let virtual_machine = unsafe {
        VZVirtualMachine::initWithConfiguration(VZVirtualMachine::alloc(), configuration)
    };
    let installer = unsafe {
        VZMacOSInstaller::initWithVirtualMachine_restoreImageURL(
            VZMacOSInstaller::alloc(),
            &virtual_machine,
            &url,
        )
    };
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |error: *mut NSError| {
        let result = if let Some(message) = error_message(error) {
            Err(message)
        } else {
            Ok(())
        };
        let _ = sender.send(result);
    });
    unsafe { installer.installWithCompletionHandler(&handler) };
    Ok(InstallHandle {
        receiver,
        _virtual_machine: virtual_machine,
        _installer: installer,
    })
}

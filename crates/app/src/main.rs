// SPDX-License-Identifier: GPL-3.0-or-later

//! Idunn: run macOS from a single click. The GUI is iced; host logic
//! (platform, probe, image pipeline, QEMU, QMP, VNC) lives in `idunn-core`.

// Release builds on Windows are GUI applications; without this they open a
// console window behind the iced window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(unix)]
use std::sync::atomic::AtomicI32;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc;
use iced::futures::stream::BoxStream;
use iced::widget::{
    Space, button, column, container, image, mouse_area, pick_list, progress_bar, responsive, row,
    scrollable, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Subscription, Task};
use idunn_core::config::{LayoutStyle, Settings};
use idunn_core::diagnostics;
use idunn_core::install_script;
use idunn_core::paths;
use idunn_core::platform::{Backend, Os, Platform};
use idunn_core::prepare;
use idunn_core::probe::{Acceleration, Hardware, MIN_MEMORY_GB, RECOMMENDED_MEMORY_GB};
use idunn_core::qemu;
use idunn_core::screen;
use idunn_core::session::VmSession;
use idunn_core::setup_script;
use idunn_core::targets::{self, Target};
use idunn_core::update::{self, CheckOutcome, UpdateInfo, UpdateMode};
use idunn_core::vmstate;
use idunn_core::vnc::{VncClient, VncInput};
#[cfg(target_os = "macos")]
use idunn_core::vz::{self, InstallHandle, VzDisplayWindow, VzVm};

const MEMORY_CHOICES_GB: [u32; 4] = [8, 16, 24, 32];
const CORE_CHOICES: [u32; 4] = [2, 4, 6, 8];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MemoryOption(u32);

impl std::fmt::Display for MemoryOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} GB", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CoresOption(u32);

impl std::fmt::Display for CoresOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} 核", self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum InspectorTab {
    #[default]
    Env,
    Params,
    Help,
}

#[derive(Debug, Clone)]
enum UpdateUiState {
    Idle,
    Checking,
    UpToDate {
        latest: Option<String>,
    },
    Available {
        info: UpdateInfo,
    },
    Downloading {
        version: String,
        downloaded: u64,
        total: Option<u64>,
    },
    Applying {
        version: String,
    },
    Done {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelSection {
    Settings,
    Updates,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepStatus {
    Done,
    Running,
    Pending,
}

/// QEMU process started by the current pipeline, used to clean up when the
/// app receives SIGTERM/SIGINT (destructors do not run on those signals).
#[cfg(unix)]
static QEMU_PID: AtomicI32 = AtomicI32::new(0);

/// Automation hook: `kill -USR1 <idunn-pid>` asks the running app to save the
/// template snapshot, so scripts/tests can drive it without synthetic input.
#[cfg(unix)]
static SAVE_TEMPLATE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Automation hook: `kill -USR2 <idunn-pid>` exports a redacted diagnostics
/// bundle to `<data dir>/idunn-diagnostics.zip`.
#[cfg(unix)]
static EXPORT_DIAGNOSTICS_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
enum Message {
    Probed(Hardware),
    Probe,
    Run,
    Tick,
    Stop,
    /// Reboot the guest through QMP without stopping QEMU.
    ResetVm,
    Keyboard(iced::keyboard::Event),
    /// Host window lifecycle event, used to release input on focus loss.
    WindowEvent(iced::window::Event),
    PointerMove(f32, f32),
    /// Button bit (1 left, 2 middle, 4 right) and whether it went down.
    PointerButton(u8, bool),
    Scroll(iced::mouse::ScrollDelta),
    /// Snapshot the running, installed system as a template.
    SaveTemplate,
    /// Delete the template snapshot and marker (VM must be stopped).
    ResetTemplate,
    /// Ask the privileged helper to bind a GPU to vfio-pci.
    BindGpu(String),
    /// Ask the privileged helper to return a GPU to its host driver.
    UnbindGpu(String),
    /// Edited Apple SMC key input.
    OskChanged(String),
    /// Full name typed for automatic macOS account creation.
    SetupFullNameChanged(String),
    /// Password typed for automatic macOS account creation.
    SetupPasswordChanged(String),
    /// Persist the settings to the user's data directory.
    SaveSettings,
    /// Run the experimental scripted first-install clicks.
    AutoInstall,
    /// Switch the window layout (draft A / B / C).
    SetLayout(LayoutStyle),
    /// Switch the dashboard inspector tab.
    SetTab(InspectorTab),
    /// Open the unified settings panel at one section.
    OpenPanel(PanelSection),
    /// Toggle the unified settings panel (opened by the gear icon).
    ToggleSettings,
    /// Close the unified settings panel.
    ClosePanel,
    /// Choose fullscreen scaling (true = stretch to fill, false = keep ratio).
    SetFullscreenFill(bool),
    /// Whether to restore the template snapshot before each start.
    SetRestoreTemplate(bool),
    /// Force the tiny-skia software renderer on the next start.
    SetCpuRenderer(bool),
    /// Whether to attach the VM's USB audio device.
    SetAudioEnabled(bool),
    /// Whether to attach the VM's network adapter.
    SetNetworkEnabled(bool),
    /// Opt into the QEMU AppleSMC compatibility backend.
    SetQemuAppleSmc(bool),
    /// Start checking the latest GitHub Release.
    CheckUpdate,
    /// Download and apply the offered update.
    DownloadUpdate,
    /// Enable or disable the startup update check (persisted setting).
    SetAutoCheckUpdates(bool),
    /// Choose the guest memory size (GB).
    MemorySelected(MemoryOption),
    /// Choose the guest CPU core count.
    CoresSelected(CoresOption),
    /// The iced window id arrives after startup.
    WindowFetched(Option<iced::window::Id>),
    /// Drag the window by its custom title bar.
    DragWindow,
    /// Toggle maximize/restore.
    ToggleMaximize,
    /// Minimize the window.
    MinimizeWindow,
    /// Close the window (exits the application).
    CloseWindow,
    /// Toggle true fullscreen with a console-only view.
    ToggleVncFullscreen,
    /// Show/hide the auto-hidden fullscreen top bar.
    SetFullscreenBar(bool),
    /// The window was resized (logical size).
    WindowResized(iced::Size),
    /// The VNC reader thread produced a new frame.
    FrameReady,
    /// Poll automation hooks (SIGUSR1 → save template, SIGUSR2 → diagnostics).
    PollHooks,
    /// Worker finished preparing the VZ restore image and disk (macOS arm64).
    #[cfg(target_os = "macos")]
    VzFilesReady(Result<idunn_core::vz::VzImageFiles, String>),
    /// Write a redacted diagnostics bundle to the data directory.
    ExportDiagnostics,
    /// Dismiss the first-run guide and persist the choice.
    DismissOnboarding,
    /// Reopen the first-run guide from the top bar.
    ShowOnboarding,
    /// Run the current Setup Assistant automation phase.
    SetupAssistant,
    /// Mark manually completed Setup Assistant as installed (5s confirmation).
    MarkSetupComplete,
    /// Read the host clipboard and type its ASCII text into the guest.
    PasteClipboard,
    /// Result of reading the host clipboard.
    ClipboardText(Option<String>),
}

/// Latest framebuffer received over VNC, shared with the reader thread.
#[derive(Default)]
struct Frame {
    width: u16,
    height: u16,
    /// Ready-to-render RGBA image built on the VNC reader thread.
    image: Option<image::Handle>,
    /// Fraction of sampled pixels that are dark (computed off the UI thread).
    dark_ratio: f32,
    /// Downscaled luminance grid for the screen-aware automation.
    luma: Option<screen::LumaGrid>,
    version: u64,
    error: Option<String>,
}

struct DisplaySource {
    frame: Arc<Mutex<Frame>>,
    input: Arc<Mutex<Option<VncInput>>>,
}

/// UI wake-up channel for new VNC frames. The reader thread sends `()`; a
/// `Subscription::run` stream turns that into `Message::FrameReady`, so the UI
/// redraws only when a frame actually changed instead of polling on a timer.
struct FrameNotify {
    sender: Mutex<Option<mpsc::UnboundedSender<()>>>,
    receiver: Mutex<Option<mpsc::UnboundedReceiver<()>>>,
}

static FRAME_NOTIFY: OnceLock<FrameNotify> = OnceLock::new();

fn frame_notify() -> &'static FrameNotify {
    FRAME_NOTIFY.get_or_init(|| {
        let (sender, receiver) = mpsc::unbounded();
        FrameNotify {
            sender: Mutex::new(Some(sender)),
            receiver: Mutex::new(Some(receiver)),
        }
    })
}

fn notify_frame() {
    if let Some(sender) = frame_notify().sender.lock().unwrap().as_ref() {
        let _ = sender.unbounded_send(());
    }
}

fn frame_ready_stream() -> BoxStream<'static, ()> {
    match frame_notify().receiver.lock().unwrap().take() {
        Some(receiver) => Box::pin(receiver),
        None => Box::pin(iced::futures::stream::pending()),
    }
}

/// UI-side view of the VNC connection.
struct Display {
    frame: Arc<Mutex<Frame>>,
    input: Arc<Mutex<Option<VncInput>>>,
    seen_version: u64,
    handle: Option<image::Handle>,
    width: u16,
    height: u16,
    /// Fraction of sampled pixels that are dark; recovery/installer screens are
    /// nearly black while login/desktop/setup screens are light.
    dark_ratio: f32,
    /// When the latest frame version was applied (for stability checks before
    /// auto-starting the next Setup Assistant phase).
    last_frame_change: Instant,
    pointer: (u16, u16),
    buttons: u8,
    /// Keysyms whose press was sent and whose release has not been seen.
    pressed_keys: Vec<u32>,
}

impl Display {
    fn new(source: DisplaySource) -> Self {
        Display {
            frame: source.frame,
            input: source.input,
            seen_version: 0,
            handle: None,
            width: 0,
            height: 0,
            dark_ratio: 0.0,
            last_frame_change: Instant::now(),
            pointer: (0, 0),
            buttons: 0,
            pressed_keys: Vec::new(),
        }
    }

    fn send_pointer(&self) {
        if let Some(input) = self.input.lock().unwrap().as_mut() {
            let _ = input.pointer(self.pointer.0, self.pointer.1, self.buttons);
        }
    }
}

fn track_pressed_key(keys: &mut Vec<u32>, keysym: u32, pressed: bool) {
    if pressed {
        if !keys.contains(&keysym) {
            keys.push(keysym);
        }
    } else {
        keys.retain(|key| *key != keysym);
    }
}

#[derive(Clone)]
struct LaunchOptions {
    memory_mb: u32,
    cores: u32,
    osk: String,
    restore_template: bool,
    audio_enabled: bool,
    network_enabled: bool,
    qemu_apple_smc: bool,
}

/// Progress of the background "prepare and launch" pipeline, shared between
/// its worker thread and the UI.
struct PipelineState {
    stage: String,
    downloaded: u64,
    total: Option<u64>,
    /// Smoothed download speed in bytes per second.
    speed_bps: f64,
    /// Estimated time remaining for the current download.
    eta: Option<Duration>,
    /// Timestamp and byte count of the last speed sample.
    last_sample: Option<Instant>,
    last_bytes: u64,
    error: Option<String>,
    finished: bool,
    launched: Option<(VmSession, DisplaySource)>,
}

impl PipelineState {
    fn new() -> Self {
        PipelineState {
            stage: "准备中…".to_string(),
            downloaded: 0,
            total: None,
            speed_bps: 0.0,
            eta: None,
            last_sample: None,
            last_bytes: 0,
            error: None,
            finished: false,
            launched: None,
        }
    }

    fn set_stage(&mut self, stage: &str) {
        if self.stage != stage {
            self.stage = stage.to_string();
            self.downloaded = 0;
            self.total = None;
            self.speed_bps = 0.0;
            self.eta = None;
            self.last_sample = None;
            self.last_bytes = 0;
        }
    }

    /// Updates the current download and derives a smoothed speed and ETA.
    fn update_progress(&mut self, downloaded: u64, total: Option<u64>) {
        let now = Instant::now();
        if downloaded < self.last_bytes {
            // A new file started downloading; restart the speed baseline.
            self.last_sample = Some(now);
            self.last_bytes = downloaded;
            self.speed_bps = 0.0;
            self.eta = None;
        }
        match self.last_sample {
            Some(last) => {
                let elapsed = now.duration_since(last).as_secs_f64();
                if elapsed >= 0.15 {
                    let delta = downloaded.saturating_sub(self.last_bytes) as f64;
                    let instant = delta / elapsed;
                    self.speed_bps = if self.speed_bps <= 0.0 {
                        instant
                    } else {
                        0.6 * self.speed_bps + 0.4 * instant
                    };
                    self.last_sample = Some(now);
                    self.last_bytes = downloaded;
                }
            }
            None => {
                self.last_sample = Some(now);
                self.last_bytes = downloaded;
            }
        }
        self.downloaded = downloaded;
        self.total = total;
        self.eta = match total {
            Some(total) if self.speed_bps > 0.0 && total > downloaded => Some(
                Duration::from_secs_f64((total - downloaded) as f64 / self.speed_bps),
            ),
            Some(total) if total <= downloaded => Some(Duration::ZERO),
            _ => None,
        };
    }
}

#[cfg(target_os = "macos")]
enum VzPhase {
    Idle,
    Preparing,
    Installing {
        handle: InstallHandle,
        vm_dir: std::path::PathBuf,
    },
    Starting {
        vm: VzVm,
        window: VzDisplayWindow,
        result: std::sync::mpsc::Receiver<Result<(), String>>,
    },
    Running {
        vm: VzVm,
        _window: VzDisplayWindow,
    },
    Stopping {
        _vm: VzVm,
        _window: VzDisplayWindow,
        result: std::sync::mpsc::Receiver<Result<(), String>>,
    },
}

#[cfg(target_os = "macos")]
impl VzPhase {
    fn running(&self) -> bool {
        matches!(self, VzPhase::Starting { .. } | VzPhase::Running { .. })
    }

    fn busy(&self) -> bool {
        !matches!(self, VzPhase::Idle)
    }
}

struct App {
    platform: Platform,
    /// The target chosen from the host platform at startup.
    target: Option<Target>,
    hardware: Option<Hardware>,
    probing: bool,
    /// Some while a background pipeline is running.
    pipeline: Option<Arc<Mutex<PipelineState>>>,
    /// The running VM, when there is one.
    session: Option<VmSession>,
    display: Option<Display>,
    status: String,
    settings: Settings,
    /// Unsaved Apple SMC key text in the input box.
    osk_input: String,
    /// Test hook: start the pipeline as soon as the probe succeeds.
    autorun: bool,
    /// Unified settings panel section, when open.
    panel: Option<PanelSection>,
    /// Version-update check/download state shared with worker threads.
    update: Arc<Mutex<UpdateUiState>>,
    /// Dashboard layout: active inspector tab.
    inspector_tab: InspectorTab,
    /// The application window id, used by the custom title bar controls.
    window: Option<iced::window::Id>,
    /// Time of the last title-bar press, for double-click maximize.
    last_title_click: Option<Instant>,
    /// True OS fullscreen: the guest's macOS desktop fills the whole screen,
    /// with no application chrome except a hover-revealed top bar.
    vnc_fullscreen: bool,
    /// The auto-hidden fullscreen top bar is currently visible.
    fullscreen_bar: bool,
    /// Show the exit-fullscreen hint until this instant.
    fullscreen_hint_until: Option<Instant>,
    /// Ignore resize events briefly while leaving fullscreen.
    ignore_resize_until: Option<Instant>,
    /// Developer hook: enter fullscreen as soon as the display is ready.
    auto_fullscreen: bool,
    /// True while the experimental recovery click script is running.
    auto_install_busy: Arc<AtomicBool>,
    /// Set when the script has been used once in this VM session.
    auto_install_done: bool,
    /// Deadline for the second confirmation click of the auto-install button.
    auto_install_armed: Option<Instant>,
    /// Previous busy observation, for detecting script completion.
    auto_install_was_busy: bool,
    /// Why the screen-aware install automation stopped (None on success).
    auto_install_error: Arc<Mutex<Option<String>>>,
    /// True while the automatic install → Setup Assistant chain should keep
    /// going on its own.
    auto_flow: bool,
    /// Full name for automatic macOS account creation (memory only).
    setup_full_name: String,
    /// Password for automatic macOS account creation (memory only).
    setup_password: String,
    /// Setup Assistant automation phase (1 = before account, 2 = after it).
    setup_phase: Option<u8>,
    /// True while a Setup Assistant script thread is running.
    setup_running: Arc<AtomicBool>,
    /// Whether the last Setup Assistant run had working VNC input.
    setup_ok: Arc<AtomicBool>,
    /// Previous setup busy observation, for detecting completion.
    setup_was_running: bool,
    /// Deadline for the second confirmation click of the setup button.
    setup_armed: Option<Instant>,
    /// Deadline for the second confirmation click of the manual setup marker.
    manual_setup_armed: Option<Instant>,
    /// Current window size, persisted after resizes so the next launch restores it.
    window_size: iced::Size,
    window_size_dirty: bool,
    /// Show the first-run guide until dismissed.
    show_onboarding: bool,
    /// Allocation of the VNC frame currently displayed. Held so the wgpu
    /// renderer keeps its texture alive between frames instead of trimming
    /// and synchronously re-uploading it on every redraw.
    vnc_image: Arc<Mutex<Option<iced::advanced::image::Allocation>>>,
    /// Apple Virtualization backend state (arm64 macOS hosts).
    #[cfg(target_os = "macos")]
    vz: VzPhase,
}

impl App {
    fn boot() -> (Self, Task<Message>) {
        let platform = Platform::detect();
        let target = targets::for_platform(&platform).into_iter().next();
        let host_wired = host_platform_wired(&platform) && target.is_some();
        let status = if target.is_none() {
            no_target_status(&platform)
        } else if host_wired {
            "正在检查环境…".to_string()
        } else {
            format!(
                "当前平台（{}）的后端尚未接入；目标选择已就绪。",
                platform.label()
            )
        };
        let settings = idunn_core::config::load();
        let osk_input = if !settings.osk.trim().is_empty() {
            settings.osk.clone()
        } else {
            std::env::var("IDUNN_OSK").unwrap_or_default()
        };
        let window_size = window_size_from_settings(&settings);
        let show_onboarding = !settings.onboarding_dismissed;
        let panel = if std::env::var("IDUNN_OPEN_SETTINGS").is_ok() {
            Some(PanelSection::Settings)
        } else if std::env::var("IDUNN_OPEN_UPDATES").is_ok() {
            Some(PanelSection::Updates)
        } else if std::env::var("IDUNN_OPEN_ABOUT").is_ok() {
            Some(PanelSection::About)
        } else {
            None
        };
        let setup_phase =
            target.and_then(|target| setup_script::read_phase(&paths::vm_dir(target.id)));
        let auto_check_updates =
            settings.auto_check_updates && std::env::var("IDUNN_NO_UPDATE_CHECK").is_err();
        let app = App {
            platform,
            target,
            hardware: None,
            probing: host_wired,
            pipeline: None,
            session: None,
            display: None,
            status,
            settings,
            osk_input,
            autorun: std::env::var("IDUNN_AUTORUN").is_ok(),
            panel,
            update: Arc::new(Mutex::new(if auto_check_updates {
                UpdateUiState::Checking
            } else {
                UpdateUiState::Idle
            })),
            inspector_tab: InspectorTab::default(),
            window: None,
            last_title_click: None,
            vnc_fullscreen: false,
            fullscreen_bar: false,
            fullscreen_hint_until: None,
            ignore_resize_until: None,
            auto_fullscreen: std::env::var("IDUNN_FULLSCREEN").is_ok(),
            auto_install_busy: Arc::new(AtomicBool::new(false)),
            auto_install_done: false,
            auto_install_armed: None,
            auto_install_was_busy: false,
            auto_install_error: Arc::new(Mutex::new(None)),
            auto_flow: false,
            setup_full_name: std::env::var("IDUNN_SETUP_FULL_NAME").unwrap_or_default(),
            setup_password: std::env::var("IDUNN_SETUP_PASSWORD").unwrap_or_default(),
            setup_phase,
            setup_running: Arc::new(AtomicBool::new(false)),
            setup_ok: Arc::new(AtomicBool::new(false)),
            setup_was_running: false,
            setup_armed: None,
            manual_setup_armed: None,
            window_size,
            window_size_dirty: false,
            show_onboarding,
            vnc_image: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            vz: VzPhase::Idle,
        };
        if auto_check_updates {
            let shared = app.update.clone();
            std::thread::spawn(move || {
                let result = update::check();
                store_update_result(&shared, result);
            });
        }
        let probe = if host_wired {
            Task::perform(async { Hardware::probe() }, Message::Probed)
        } else {
            Task::none()
        };
        let window_id = iced::window::latest().map(Message::WindowFetched);
        (app, Task::batch(vec![probe, window_id]))
    }

    /// Hosts with a wired VM backend: QEMU on Linux/Windows/macOS x86_64 and
    /// Apple Virtualization on arm64 macOS.
    fn host_wired(&self) -> bool {
        self.target.is_some() && host_platform_wired(&self.platform)
    }

    fn toggle_fullscreen(&mut self) -> Task<Message> {
        if self.vnc_fullscreen {
            return self.exit_fullscreen();
        }
        if self.display.is_none() {
            self.status = "先运行 macOS，再进入全屏".to_string();
            return Task::none();
        }
        let Some(window) = self.window else {
            return Task::none();
        };
        self.vnc_fullscreen = true;
        self.fullscreen_bar = false;
        self.fullscreen_hint_until = Some(Instant::now() + Duration::from_secs(4));
        iced::window::set_mode(window, iced::window::Mode::Fullscreen)
    }

    fn exit_fullscreen(&mut self) -> Task<Message> {
        if !self.vnc_fullscreen {
            return Task::none();
        }
        self.vnc_fullscreen = false;
        self.fullscreen_bar = false;
        self.fullscreen_hint_until = None;
        self.ignore_resize_until = Some(Instant::now() + Duration::from_millis(600));
        self.window
            .map(|window| iced::window::set_mode(window, iced::window::Mode::Windowed))
            .unwrap_or(Task::none())
    }

    fn is_vz(&self) -> bool {
        self.platform.backend() == Some(Backend::AppleVirtualization)
    }

    /// Network state actually available to the guest for Setup Assistant.
    /// `IDUNN_NET_OFF` is a QEMU-only test hook; VZ uses Settings only.
    fn setup_network_enabled(&self) -> bool {
        effective_network_enabled(
            self.settings.network_enabled,
            std::env::var_os("IDUNN_NET_OFF").is_some(),
            self.is_vz(),
        )
    }

    /// Credentials for the automatic Setup Assistant run: the values typed in
    /// the settings page take precedence over the environment variables.
    fn setup_account(&self) -> Option<(String, String)> {
        setup_script::account_credentials(&self.setup_full_name, &self.setup_password)
            .or_else(setup_script::configured_account)
    }

    /// The screen is a settled, light Setup Assistant screen of the supported
    /// size, so the next automation phase may start on its own.
    fn setup_screen_ready_for_auto(&self) -> bool {
        self.display.as_ref().is_some_and(|display| {
            display.width == setup_script::SCRIPT_WIDTH
                && display.height == setup_script::SCRIPT_HEIGHT
                && display.dark_ratio <= 0.4
                && display.last_frame_change.elapsed() >= Duration::from_secs(2)
        })
    }

    /// Starts the Setup Assistant automation thread for `phase` (1 = before
    /// the account page, 2 = after it).
    fn start_setup_phase(&mut self, phase: u8) {
        let Some(display) = &self.display else {
            return;
        };
        let input = display.input.clone();
        self.release_guest_input();
        let account = (phase == 1).then(|| self.setup_account()).flatten();
        let account_auto = account.is_some();
        let offline = !self.setup_network_enabled();
        let steps = match phase {
            1 => match (account, offline) {
                (Some((full_name, password)), true) => {
                    setup_script::before_account_offline_with_account(&full_name, &password)
                }
                (Some((full_name, password)), false) => {
                    setup_script::before_account_with_account(&full_name, &password)
                }
                (None, true) => setup_script::before_account_offline(),
                (None, false) => setup_script::before_account(),
            },
            2 => {
                if offline {
                    setup_script::after_account_offline()
                } else {
                    setup_script::after_account()
                }
            }
            _ => return,
        };
        self.setup_running.store(true, Ordering::Relaxed);
        self.setup_ok.store(true, Ordering::Relaxed);
        self.setup_was_running = true;
        let busy = self.setup_running.clone();
        let host_ok = self.setup_ok.clone();
        std::thread::spawn(move || {
            let mut host = SetupVncHost { input, ok: host_ok };
            setup_script::run(&steps, &mut host);
            busy.store(false, Ordering::Relaxed);
        });
        self.status = if phase == 1 {
            if account_auto {
                if self.setup_network_enabled() {
                    "自动设置：正在创建账户并继续到 Apple Account 页…".to_string()
                } else {
                    "自动设置：正在创建账户并继续到条款页…".to_string()
                }
            } else {
                "自动设置：正在操作到「Create a Mac Account」页…".to_string()
            }
        } else {
            "自动设置：正在完成剩余 Setup Assistant 页面…".to_string()
        };
    }

    fn smc_ready(&self) -> bool {
        // OpenCore's VirtualSMC.kext provides the SMC by default. OSK is only
        // needed for the opt-in QEMU AppleSMC compatibility path.
        true
    }

    fn vz_running(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.vz.running()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn vz_busy(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.vz.busy()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn vz_installed(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.target.is_some_and(|target| {
                idunn_core::vz::installation_complete(&paths::vm_dir(target.id))
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Probe => {
                if !self.host_wired() || self.pipeline.is_some() {
                    return Task::none();
                }
                self.probing = true;
                self.status = "正在重新检查环境…".to_string();
                return Task::perform(async { Hardware::probe() }, Message::Probed);
            }
            Message::Probed(hardware) => {
                self.probing = false;
                let ready = hardware
                    .is_ready_for_install(&self.platform, self.installed_for_disk_check())
                    && self.host_wired()
                    && self.smc_ready();
                self.hardware = Some(hardware);
                if self.session.is_none() && self.pipeline.is_none() && !self.vz_busy() {
                    let issues = self.hw_issues();
                    self.status = if !issues.is_empty() {
                        format!("需要处理：{}", issues.join("；"))
                    } else {
                        "环境检查完成".to_string()
                    };
                }
                if self.autorun
                    && ready
                    && self.session.is_none()
                    && self.pipeline.is_none()
                    && !self.vz_busy()
                {
                    self.autorun = false;
                    return self.start_pipeline();
                }
            }
            Message::Run => {
                if !self.host_wired()
                    || self.pipeline.is_some()
                    || self.session.is_some()
                    || self.vz_busy()
                    || !self.hw_ready()
                {
                    return Task::none();
                }
                return self.start_pipeline();
            }
            Message::Tick => {
                if let Some(state) = self.pipeline.clone() {
                    let mut progress = state.lock().unwrap();
                    if let Some((session, source)) = progress.launched.take() {
                        self.session = Some(session);
                        self.display = Some(Display::new(source));
                        self.auto_install_done = false;
                        self.auto_flow = false;
                        self.auto_install_was_busy = false;
                        self.auto_install_armed = None;
                    }
                    if let Some(error) = &progress.error {
                        self.status = format!("失败：{error}");
                    } else if self.session.is_some() {
                        self.status = "macOS 正在运行".to_string();
                    } else if !progress.finished {
                        self.status = progress_text(&progress);
                    }
                    if progress.finished {
                        self.pipeline = None;
                    }
                }
                self.apply_latest_frame();
                return self.check_session_state();
            }
            Message::ResetVm => {
                if let Some(session) = &mut self.session {
                    match session.reset() {
                        Ok(()) => self.status = "已请求重启 macOS".to_string(),
                        Err(error) => self.status = format!("重启失败：{error}"),
                    }
                }
            }
            Message::Stop => {
                if let Some(session) = &mut self.session {
                    let _ = session.stop();
                    self.session = None;
                    self.display = None;
                    self.auto_flow = false;
                    self.auto_install_armed = None;
                    #[cfg(unix)]
                    QEMU_PID.store(0, Ordering::Relaxed);
                    self.status = "已停止".to_string();
                } else {
                    #[cfg(target_os = "macos")]
                    self.stop_vz();
                    #[cfg(not(target_os = "macos"))]
                    {
                        self.status = "已停止".to_string();
                    }
                }
            }
            Message::WindowEvent(event) => {
                if matches!(event, iced::window::Event::Unfocused) {
                    self.release_guest_input();
                }
            }
            Message::Keyboard(event) => {
                // Ctrl+1/2/3 switch the layout without touching the guest.
                if let iced::keyboard::Event::KeyPressed { key, modifiers, .. } = &event {
                    use iced::keyboard::key::Named;
                    match key {
                        iced::keyboard::Key::Named(Named::F11) => {
                            return self.toggle_fullscreen();
                        }
                        iced::keyboard::Key::Named(Named::Escape)
                            if self.vnc_fullscreen && modifiers.control() =>
                        {
                            return self.exit_fullscreen();
                        }
                        iced::keyboard::Key::Character(character)
                            if self.vnc_fullscreen
                                && modifiers.control()
                                && modifiers.macos_command()
                                && character.eq_ignore_ascii_case("f") =>
                        {
                            return self.exit_fullscreen();
                        }
                        _ => {}
                    }
                }
                if let iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Character(character),
                    modifiers,
                    ..
                } = &event
                    && modifiers.control()
                {
                    let style = match character.as_str() {
                        "1" => Some(LayoutStyle::Console),
                        "2" => Some(LayoutStyle::Wizard),
                        "3" => Some(LayoutStyle::Dashboard),
                        _ => None,
                    };
                    if let Some(style) = style {
                        self.settings.layout = style;
                        if let Err(error) = idunn_core::config::save(&self.settings) {
                            self.status = format!("保存界面风格失败：{error}");
                        }
                        return Task::none();
                    }
                }
                if let iced::keyboard::Event::KeyPressed {
                    key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
                    ..
                } = &event
                    && self.panel.is_some()
                {
                    self.panel = None;
                    return Task::none();
                }
                if self.panel.is_some() {
                    return Task::none();
                }
                // While the scripted automation owns the guest input, host
                // mouse/keyboard forwarding is paused so manual operations
                // cannot disturb a running step.
                if self.automation_running() {
                    return Task::none();
                }
                if let Some(display) = &mut self.display
                    && let Some((key, pressed)) = key_event(&event)
                    && let Some(keysym) = key_to_keysym(&key)
                {
                    if let Some(input) = display.input.lock().unwrap().as_mut() {
                        let _ = input.key(keysym, pressed);
                    }
                    track_pressed_key(&mut display.pressed_keys, keysym, pressed);
                }
            }
            Message::PointerMove(x, y) => {
                if self.automation_running() {
                    return Task::none();
                }
                if let Some(display) = &mut self.display
                    && display.width > 0
                    && display.height > 0
                {
                    let fx = x.clamp(0.0, display.width as f32 - 1.0);
                    let fy = y.clamp(0.0, display.height as f32 - 1.0);
                    display.pointer = (fx as u16, fy as u16);
                    display.send_pointer();
                }
            }
            Message::PointerButton(bit, pressed) => {
                if self.automation_running() {
                    return Task::none();
                }
                if let Some(display) = &mut self.display {
                    if pressed {
                        display.buttons |= bit;
                    } else {
                        display.buttons &= !bit;
                    }
                    display.send_pointer();
                }
            }
            Message::SaveTemplate => self.save_template(),
            Message::PollHooks => {
                if self.window_size_dirty {
                    let width = self.window_size.width.round().max(1080.0) as u32;
                    let height = self.window_size.height.round().max(720.0) as u32;
                    if width != self.settings.window_width || height != self.settings.window_height
                    {
                        self.settings.window_width = width;
                        self.settings.window_height = height;
                        if let Err(error) = idunn_core::config::save(&self.settings) {
                            self.status = format!("保存窗口尺寸失败：{error}");
                        }
                    }
                    self.window_size_dirty = false;
                }
                let auto_busy = self.auto_install_busy.load(Ordering::Relaxed);
                if self.auto_install_was_busy && !auto_busy {
                    self.auto_install_done = true;
                    let error = self
                        .auto_install_error
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take());
                    self.status = match error {
                        Some(error) => {
                            format!("自动安装已中止：{error}；请在窗口中手动继续")
                        }
                        None if self.auto_flow => {
                            "安装已开始：安装完成后将自动进入 Setup Assistant 并继续设置"
                                .to_string()
                        }
                        None => "自动安装脚本已执行完毕，请在窗口中确认安装界面".to_string(),
                    };
                    if !self.has_template()
                        && let Some(target) = self.target
                    {
                        let _ = setup_script::write_phase(&paths::vm_dir(target.id), 1);
                        self.setup_phase = Some(1);
                    }
                }
                self.auto_install_was_busy = auto_busy;
                if self
                    .auto_install_armed
                    .is_some_and(|until| Instant::now() > until)
                {
                    self.auto_install_armed = None;
                }
                let setup_busy = self.setup_running.load(Ordering::Relaxed);
                if self.setup_was_running && !setup_busy {
                    if self.setup_ok.load(Ordering::Relaxed) {
                        match self.setup_phase {
                            Some(1) => {
                                self.setup_phase = Some(2);
                                if let Some(target) = self.target {
                                    let _ = setup_script::write_phase(&paths::vm_dir(target.id), 2);
                                }
                                self.status = if self.auto_flow {
                                    "自动设置：账户已创建，等待下一页后继续…".to_string()
                                } else if self.setup_account().is_some() {
                                    if self.setup_network_enabled() {
                                        "已自动创建账户并到 Apple Account 页；点「继续自动设置」"
                                            .to_string()
                                    } else {
                                        "已自动创建账户并到条款页；点「继续自动设置」".to_string()
                                    }
                                } else {
                                    "已到创建账户页：请先在 macOS 里创建账户并继续；看到 Apple Account 页后点「继续自动设置」".to_string()
                                };
                            }
                            Some(2) => {
                                self.setup_phase = None;
                                if let Some(target) = self.target {
                                    let vm_dir = paths::vm_dir(target.id);
                                    setup_script::clear_phase(&vm_dir);
                                    let _ = setup_script::mark_complete(&vm_dir);
                                }
                                self.auto_flow = false;
                                self.status =
                                    "自动设置已执行到最后一步；请等待 Setup Assistant 完成"
                                        .to_string();
                            }
                            _ => {}
                        }
                    } else {
                        self.auto_flow = false;
                        self.status = "自动设置中止：虚拟机输入不可用，请确认虚拟机仍在运行后重试"
                            .to_string();
                    }
                }
                self.setup_was_running = setup_busy;
                // Full-auto chain: once the installer automation has finished
                // and the guest reaches a settled, light Setup Assistant
                // screen, start the pending phase without another manual click.
                if let Some(phase) = auto_setup_phase_due(AutoSetupState {
                    auto_flow: self.auto_flow,
                    auto_install_done: self.auto_install_done,
                    phase: self.setup_phase,
                    session: self.session.is_some(),
                    template_exists: self.has_template(),
                    busy: self.auto_install_busy.load(Ordering::Relaxed),
                    setup_running: self.setup_running.load(Ordering::Relaxed),
                    credentials: self.setup_account().is_some(),
                    screen_ready: self.setup_screen_ready_for_auto(),
                }) {
                    self.start_setup_phase(phase);
                }
                if self.setup_armed.is_some_and(|until| Instant::now() > until) {
                    self.setup_armed = None;
                }
                if self
                    .manual_setup_armed
                    .is_some_and(|until| Instant::now() > until)
                {
                    self.manual_setup_armed = None;
                }
                #[cfg(unix)]
                if EXPORT_DIAGNOSTICS_REQUESTED.swap(false, Ordering::Relaxed) {
                    self.export_diagnostics();
                }
                #[cfg(unix)]
                if SAVE_TEMPLATE_REQUESTED.swap(false, Ordering::Relaxed) {
                    self.save_template();
                }
                #[cfg(target_os = "macos")]
                self.poll_vz();
                return self.check_session_state();
            }
            Message::ExportDiagnostics => self.export_diagnostics(),
            Message::DismissOnboarding => {
                self.show_onboarding = false;
                if !self.settings.onboarding_dismissed {
                    self.settings.onboarding_dismissed = true;
                    if let Err(error) = idunn_core::config::save(&self.settings) {
                        self.status = format!("保存引导状态失败：{error}");
                    }
                }
            }
            Message::ShowOnboarding => {
                self.show_onboarding = true;
                self.panel = None;
            }
            Message::PasteClipboard => {
                if self.session.is_none() || self.display.is_none() {
                    self.status = "虚拟机未运行".to_string();
                    return Task::none();
                }
                self.status = "正在读取宿主剪贴板…".to_string();
                return iced::clipboard::read().map(Message::ClipboardText);
            }
            Message::ClipboardText(text) => {
                let Some(text) = text.filter(|text| !text.is_empty()) else {
                    self.status = "宿主剪贴板为空或读取失败".to_string();
                    return Task::none();
                };
                let Some(display) = &self.display else {
                    self.status = "虚拟机未运行".to_string();
                    return Task::none();
                };
                let (strokes, skipped) = text_key_strokes(&text);
                if strokes.is_empty() {
                    self.status = format!("剪贴板没有可键入的 ASCII 文本（跳过 {skipped} 个字符）");
                    return Task::none();
                }
                let input = display.input.clone();
                let typed = strokes.len();
                std::thread::spawn(move || {
                    type_text_strokes(&input, &strokes);
                });
                self.status = if skipped > 0 {
                    format!("已粘贴 {typed} 个字符（跳过 {skipped} 个不支持或超长的字符）")
                } else {
                    format!("已粘贴 {typed} 个字符")
                };
            }
            #[cfg(target_os = "macos")]
            Message::VzFilesReady(result) => self.vz_files_ready(result),
            Message::WindowResized(size) => {
                let ignore = self.vnc_fullscreen
                    || self
                        .ignore_resize_until
                        .is_some_and(|until| Instant::now() < until);
                if !ignore && size.width >= 640.0 && size.height >= 480.0 {
                    self.window_size = size;
                    self.window_size_dirty = true;
                }
            }
            Message::ResetTemplate => {
                if self.session.is_some() || self.pipeline.is_some() || self.vz_busy() {
                    self.status = "请先停止虚拟机再重置模板".to_string();
                    return Task::none();
                }
                if let Some(target) = self.target {
                    if self.is_vz() {
                        #[cfg(target_os = "macos")]
                        {
                            match idunn_core::vz::reset_installation(&paths::vm_dir(target.id)) {
                                Ok(()) => {
                                    self.status =
                                        "VZ 安装已重置，下次运行将重新安装 macOS".to_string();
                                }
                                Err(error) => {
                                    self.status = format!("重置 VZ 安装失败：{error}");
                                }
                            }
                            return Task::none();
                        }
                    }
                    match vmstate::reset_template(&paths::vm_dir(target.id)) {
                        Ok(()) => {
                            self.status = "已重置模板：下次启动将进入安装流程".to_string();
                            setup_script::clear_phase(&paths::vm_dir(target.id));
                            setup_script::clear_complete(&paths::vm_dir(target.id));
                            self.auto_flow = false;
                            self.setup_phase = None;
                        }
                        Err(error) => self.status = format!("重置模板失败：{error}"),
                    }
                }
            }
            Message::BindGpu(pci) => {
                if self.session.is_some() || self.pipeline.is_some() {
                    self.status = "请先停止虚拟机再切换 GPU 驱动".to_string();
                } else {
                    self.status = launch_helper(&["vfio-bind-group", &pci]);
                }
            }
            Message::UnbindGpu(pci) => {
                if self.session.is_some() || self.pipeline.is_some() {
                    self.status = "请先停止虚拟机再切换 GPU 驱动".to_string();
                } else {
                    self.status = launch_helper(&["vfio-unbind-group", &pci]);
                }
            }
            Message::OskChanged(value) => {
                self.osk_input = value;
            }
            Message::SetupFullNameChanged(value) => {
                self.setup_full_name = value;
            }
            Message::SetupPasswordChanged(value) => {
                self.setup_password = value;
            }
            Message::AutoInstall => {
                if self.has_template()
                    || self.auto_install_done
                    || self.auto_install_busy.load(Ordering::Relaxed)
                {
                    return Task::none();
                }
                let Some(display) = &self.display else {
                    return Task::none();
                };
                if self.setup_account().is_none() {
                    self.panel = Some(PanelSection::Settings);
                    self.status =
                        "自动安装需要用户名和密码：请先在设置中填写「首次安装账户」".to_string();
                    return Task::none();
                }
                if display.width != install_script::SCRIPT_WIDTH
                    || display.height != install_script::SCRIPT_HEIGHT
                {
                    self.status = format!(
                        "自动安装仅支持 {}x{} 的英文恢复界面（当前 {}x{}）",
                        install_script::SCRIPT_WIDTH,
                        install_script::SCRIPT_HEIGHT,
                        display.width,
                        display.height
                    );
                    return Task::none();
                }
                let now = Instant::now();
                let confirmed = self
                    .auto_install_armed
                    .take()
                    .is_some_and(|until| now <= until);
                if !confirmed {
                    self.auto_install_armed = Some(now + Duration::from_secs(5));
                    self.status = "再点一次「确认自动安装？」以开始（5 秒内有效）".to_string();
                    return Task::none();
                }
                let input = display.input.clone();
                let frame = display.frame.clone();
                self.release_guest_input();
                if let Some(target) = self.target {
                    setup_script::clear_phase(&paths::vm_dir(target.id));
                    setup_script::clear_complete(&paths::vm_dir(target.id));
                }
                self.setup_phase = None;
                self.setup_armed = None;
                self.auto_flow = true;
                if let Ok(mut error) = self.auto_install_error.lock() {
                    *error = None;
                }
                self.auto_install_busy.store(true, Ordering::Relaxed);
                self.auto_install_was_busy = true;
                let busy = self.auto_install_busy.clone();
                let error_slot = self.auto_install_error.clone();
                std::thread::spawn(move || {
                    let result = run_install_automation(&frame, &input);
                    if let Ok(mut error) = error_slot.lock() {
                        *error = result.err();
                    }
                    busy.store(false, Ordering::Relaxed);
                });
                self.status = "自动安装：正在按画面操作恢复界面…".to_string();
            }
            Message::SetupAssistant => {
                if self.setup_running.load(Ordering::Relaxed)
                    || self.auto_install_busy.load(Ordering::Relaxed)
                {
                    return Task::none();
                }
                let Some(phase) = self.setup_phase else {
                    return Task::none();
                };
                if self.session.is_none() || self.has_template() {
                    return Task::none();
                }
                let Some(display) = &self.display else {
                    return Task::none();
                };
                if display.dark_ratio > 0.4
                    || display.width != setup_script::SCRIPT_WIDTH
                    || display.height != setup_script::SCRIPT_HEIGHT
                {
                    return Task::none();
                }
                let now = Instant::now();
                let confirmed = self.setup_armed.take().is_some_and(|until| now <= until);
                if !confirmed {
                    self.setup_armed = Some(now + Duration::from_secs(5));
                    self.status = "再点一次「确认自动设置？」以开始（5 秒内有效）".to_string();
                    return Task::none();
                }
                self.start_setup_phase(phase);
            }
            Message::MarkSetupComplete => {
                if self.session.is_none()
                    || self.is_vz()
                    || self.has_template()
                    || self.setup_running.load(Ordering::Relaxed)
                    || self.auto_install_busy.load(Ordering::Relaxed)
                    || self
                        .display
                        .as_ref()
                        .is_none_or(|display| display.dark_ratio >= 0.4)
                {
                    return Task::none();
                }
                let now = Instant::now();
                let confirmed = self
                    .manual_setup_armed
                    .take()
                    .is_some_and(|until| now <= until);
                if !confirmed {
                    self.manual_setup_armed = Some(now + Duration::from_secs(5));
                    self.status = "再点一次「确认设置已完成？」（5 秒内有效）".to_string();
                    return Task::none();
                }
                let Some(target) = self.target else {
                    return Task::none();
                };
                let vm_dir = paths::vm_dir(target.id);
                if let Err(error) = setup_script::mark_complete(&vm_dir) {
                    self.status = format!("标记设置完成失败：{error}");
                } else {
                    setup_script::clear_phase(&vm_dir);
                    self.setup_phase = None;
                    self.status =
                        "已标记 Setup Assistant 完成；下次启动将直接使用已安装系统".to_string();
                }
            }
            Message::WindowFetched(window) => {
                self.window = window;
            }
            Message::FrameReady => {
                self.apply_latest_frame();
                return self.check_session_state();
            }
            Message::DragWindow => {
                let now = Instant::now();
                let double = self
                    .last_title_click
                    .is_some_and(|last| now.duration_since(last) < Duration::from_millis(400));
                self.last_title_click = if double { None } else { Some(now) };
                if let Some(window) = self.window {
                    return if double {
                        iced::window::toggle_maximize(window)
                    } else {
                        iced::window::drag(window)
                    };
                }
            }
            Message::ToggleMaximize => {
                if let Some(window) = self.window {
                    return iced::window::toggle_maximize(window);
                }
            }
            Message::MinimizeWindow => {
                if let Some(window) = self.window {
                    return iced::window::minimize(window, true);
                }
            }
            Message::CloseWindow => {
                #[cfg(target_os = "macos")]
                self.stop_vz();
                if let Some(window) = self.window {
                    return iced::window::close(window);
                }
            }
            Message::ToggleVncFullscreen => {
                return self.toggle_fullscreen();
            }
            Message::SetFullscreenBar(visible) => {
                self.fullscreen_bar = visible && self.vnc_fullscreen;
            }
            Message::SetLayout(style) => {
                self.settings.layout = style;
                self.panel = None;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存界面风格失败：{error}");
                }
            }
            Message::SetTab(tab) => {
                self.inspector_tab = tab;
            }
            Message::OpenPanel(section) => {
                self.panel = Some(section);
            }
            Message::ToggleSettings => {
                self.panel = if self.panel.is_some() {
                    None
                } else {
                    Some(PanelSection::Settings)
                };
            }
            Message::ClosePanel => {
                self.panel = None;
            }
            Message::CheckUpdate => {
                {
                    let mut state = self.update.lock().unwrap();
                    if matches!(
                        &*state,
                        UpdateUiState::Checking
                            | UpdateUiState::Downloading { .. }
                            | UpdateUiState::Applying { .. }
                    ) {
                        return Task::none();
                    }
                    *state = UpdateUiState::Checking;
                }
                let shared = self.update.clone();
                std::thread::spawn(move || {
                    let result = update::check();
                    store_update_result(&shared, result);
                });
            }
            Message::DownloadUpdate => {
                if self.session.is_some() || self.pipeline.is_some() || self.vz_busy() {
                    self.status = "请先停止虚拟机再安装更新".to_string();
                    return Task::none();
                }
                let info = {
                    let state = self.update.lock().unwrap();
                    match &*state {
                        UpdateUiState::Available { info } => info.clone(),
                        _ => return Task::none(),
                    }
                };
                {
                    let mut state = self.update.lock().unwrap();
                    *state = UpdateUiState::Downloading {
                        version: info.version.clone(),
                        downloaded: 0,
                        total: info.size,
                    };
                }
                let shared = self.update.clone();
                std::thread::spawn(move || {
                    let progress_shared = shared.clone();
                    let downloaded = update::download_update(&info, move |bytes, total| {
                        if let Ok(mut state) = progress_shared.lock()
                            && let UpdateUiState::Downloading {
                                downloaded,
                                total: known,
                                ..
                            } = &mut *state
                        {
                            *downloaded = bytes;
                            if total.is_some() {
                                *known = total;
                            }
                        }
                    });
                    match downloaded {
                        Ok(path) => {
                            *shared.lock().unwrap() = UpdateUiState::Applying {
                                version: info.version.clone(),
                            };
                            let outcome = update::apply_update(&path, &info);
                            let mut state = shared.lock().unwrap();
                            *state = match outcome {
                                Ok(outcome) => UpdateUiState::Done {
                                    message: outcome.message,
                                },
                                Err(message) => UpdateUiState::Error {
                                    message: format!("安装更新失败：{message}"),
                                },
                            };
                        }
                        Err(message) => {
                            *shared.lock().unwrap() = UpdateUiState::Error { message };
                        }
                    }
                });
            }
            Message::SetAutoCheckUpdates(enabled) => {
                self.settings.auto_check_updates = enabled;
                match idunn_core::config::save(&self.settings) {
                    Ok(()) => {
                        self.status = if enabled {
                            "启动时自动检查更新已开启".to_string()
                        } else {
                            "启动时自动检查更新已关闭".to_string()
                        };
                    }
                    Err(error) => {
                        self.status = format!("保存更新设置失败：{error}");
                    }
                }
            }
            Message::SetFullscreenFill(fill) => {
                self.settings.fullscreen_fill = fill;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存全屏显示设置失败：{error}");
                } else {
                    self.status = if fill {
                        "全屏显示：铺满屏幕（拉伸）".to_string()
                    } else {
                        "全屏显示：保持比例（两侧留黑边）".to_string()
                    };
                }
            }
            Message::SetRestoreTemplate(restore) => {
                self.settings.restore_template = restore;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存启动状态设置失败：{error}");
                } else {
                    self.status = if restore {
                        "启动时将恢复模板快照".to_string()
                    } else {
                        "启动时将保留上次系统状态".to_string()
                    };
                }
            }
            Message::SetCpuRenderer(cpu) => {
                self.settings.cpu_renderer = cpu;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存渲染器设置失败：{error}");
                } else {
                    self.status = if cpu {
                        "渲染器：tiny-skia（CPU），重启后生效".to_string()
                    } else {
                        "渲染器：wgpu 自动，重启后生效".to_string()
                    };
                }
            }
            Message::SetAudioEnabled(enabled) => {
                self.settings.audio_enabled = enabled;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存音频设置失败：{error}");
                } else {
                    self.status = if enabled {
                        "音频：在下一次启动时启用".to_string()
                    } else {
                        "音频：在下一次启动时禁用".to_string()
                    };
                }
            }
            Message::SetNetworkEnabled(enabled) => {
                self.settings.network_enabled = enabled;
                if let Err(error) = idunn_core::config::save(&self.settings) {
                    self.status = format!("保存网络设置失败：{error}");
                } else {
                    self.status = if enabled {
                        "网络：在下一次启动时启用".to_string()
                    } else {
                        "网络：在下一次启动时禁用".to_string()
                    };
                }
            }
            Message::SetQemuAppleSmc(enabled) => {
                if enabled && self.osk().is_none() {
                    self.status =
                        "QEMU AppleSMC 兼容模式需要先在设置中填写 OSK（或设置 IDUNN_OSK）"
                            .to_string();
                } else {
                    self.settings.qemu_apple_smc = enabled;
                    match idunn_core::config::save(&self.settings) {
                        Ok(()) => {
                            self.status = if enabled {
                                "SMC：QEMU AppleSMC（兼容），重启后生效".to_string()
                            } else {
                                "SMC：VirtualSMC（默认），重启后生效".to_string()
                            };
                        }
                        Err(error) => self.status = format!("保存 SMC 设置失败：{error}"),
                    }
                }
            }
            Message::MemorySelected(option) => {
                self.settings.memory_mb = option.0 * 1024;
                match idunn_core::config::save(&self.settings) {
                    Ok(()) => self.status = format!("内存已设为 {} GB（下次启动生效）", option.0),
                    Err(error) => self.status = format!("保存设置失败：{error}"),
                }
            }
            Message::CoresSelected(option) => {
                self.settings.cores = option.0;
                match idunn_core::config::save(&self.settings) {
                    Ok(()) => self.status = format!("CPU 核心已设为 {}（下次启动生效）", option.0),
                    Err(error) => self.status = format!("保存设置失败：{error}"),
                }
            }
            Message::SaveSettings => {
                self.settings.osk = self.osk_input.trim().to_string();
                match idunn_core::config::save(&self.settings) {
                    Ok(()) => self.status = "设置已保存".to_string(),
                    Err(error) => self.status = format!("保存设置失败：{error}"),
                }
            }
            Message::Scroll(delta) => {
                if let Some(display) = &mut self.display {
                    let (x, y) = match delta {
                        iced::mouse::ScrollDelta::Lines { x, y } => (x, y),
                        iced::mouse::ScrollDelta::Pixels { x, y } => (x, y),
                    };
                    let bits = wheel_bits(x, y);
                    if bits != 0 {
                        display.buttons |= bits;
                        display.send_pointer();
                        display.buttons &= !bits;
                        display.send_pointer();
                    }
                }
            }
        }
        Task::none()
    }

    /// Detects a QEMU exit (polls `try_wait`), reports the log tail, and exits
    /// fullscreen if the VM died there. Also triggers the developer
    /// `IDUNN_FULLSCREEN` hook once the first frame is available.
    fn check_session_state(&mut self) -> Task<Message> {
        if let Some(session) = &mut self.session
            && !session.is_running()
        {
            let was_fullscreen = self.vnc_fullscreen;
            let tail = std::fs::read_to_string(session.log_path())
                .ok()
                .map(|text| {
                    let lines: Vec<&str> = text
                        .lines()
                        .filter(|line| !line.trim().is_empty())
                        .collect();
                    lines
                        .iter()
                        .rev()
                        .take(3)
                        .rev()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .unwrap_or_default();
            self.status = if tail.is_empty() {
                "虚拟机已退出".to_string()
            } else {
                format!("虚拟机已退出：{tail}")
            };
            self.session = None;
            self.display = None;
            self.auto_flow = false;
            #[cfg(unix)]
            QEMU_PID.store(0, Ordering::Relaxed);
            if was_fullscreen {
                return self.exit_fullscreen();
            }
        }
        if self.auto_fullscreen
            && !self.vnc_fullscreen
            && self.display.is_some()
            && self.window.is_some()
        {
            self.auto_fullscreen = false;
            return self.toggle_fullscreen();
        }
        Task::none()
    }

    fn apply_latest_frame(&mut self) {
        if let Some(display) = &mut self.display {
            let frame = display.frame.lock().unwrap();
            if frame.version != display.seen_version
                && frame.width > 0
                && frame.height > 0
                && let Some(image) = &frame.image
            {
                display.seen_version = frame.version;
                display.width = frame.width;
                display.height = frame.height;
                display.dark_ratio = frame.dark_ratio;
                display.last_frame_change = Instant::now();
                display.handle = Some(image.clone());
            }
            if let Some(error) = &frame.error {
                self.status = format!("画面连接中断：{error}");
            }
        }
    }

    fn osk(&self) -> Option<String> {
        let input = self.osk_input.trim();
        if !input.is_empty() {
            return Some(input.to_string());
        }
        std::env::var("IDUNN_OSK")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| value.trim().to_string())
    }

    fn release_guest_input(&mut self) {
        let Some(display) = &mut self.display else {
            return;
        };
        let keys = std::mem::take(&mut display.pressed_keys);
        let had_buttons = display.buttons != 0;
        display.buttons = 0;
        if let Some(input) = display.input.lock().unwrap().as_mut() {
            for keysym in keys {
                let _ = input.key(keysym, false);
            }
        }
        if had_buttons {
            display.send_pointer();
        }
    }

    /// True while a scripted automation (installer or Setup Assistant) owns
    /// the guest input; manual forwarding is paused meanwhile.
    fn automation_running(&self) -> bool {
        self.auto_install_busy.load(Ordering::Relaxed)
            || self.setup_running.load(Ordering::Relaxed)
    }

    /// Starts the background prepare-and-launch pipeline.
    fn start_pipeline(&mut self) -> Task<Message> {
        if self.is_vz() {
            return self.start_vz();
        }
        let Some(target) = self.target else {
            return Task::none();
        };
        let osk = self.osk().unwrap_or_default();
        let memory_mb = self.settings.memory_mb;
        let cores = self.settings.cores;
        let options = LaunchOptions {
            memory_mb,
            cores,
            osk,
            restore_template: self.settings.restore_template,
            audio_enabled: self.settings.audio_enabled,
            network_enabled: self.settings.network_enabled,
            qemu_apple_smc: self.settings.qemu_apple_smc,
        };
        let state = Arc::new(Mutex::new(PipelineState::new()));
        let thread_state = state.clone();
        std::thread::spawn(move || {
            let result = run_pipeline(&target, &thread_state, options);
            let mut progress = thread_state.lock().unwrap();
            match result {
                Ok(launched) => {
                    progress.launched = Some(launched);
                    progress.stage = "启动完成".to_string();
                }
                Err(error) => {
                    progress.error = Some(error);
                    progress.stage = "失败".to_string();
                }
            }
            progress.finished = true;
        });
        self.pipeline = Some(state);
        self.status = "准备中…".to_string();
        Task::none()
    }

    #[cfg(target_os = "macos")]
    fn start_vz(&mut self) -> Task<Message> {
        if self.vz_busy() {
            return Task::none();
        }
        let Some(target) = self.target else {
            return Task::none();
        };
        let vm_dir = paths::vm_dir(target.id);
        let cpu_count = self.settings.cores as usize;
        let memory_bytes = u64::from(self.settings.memory_mb) * 1024 * 1024;
        self.vz = VzPhase::Preparing;
        self.status = "正在准备 macOS 恢复镜像（VZ）…".to_string();
        Task::perform(
            async move { vz::prepare_install_files(&vm_dir, cpu_count, memory_bytes, |_, _| {}) },
            Message::VzFilesReady,
        )
    }

    #[cfg(not(target_os = "macos"))]
    fn start_vz(&mut self) -> Task<Message> {
        Task::none()
    }

    #[cfg(target_os = "macos")]
    fn vz_files_ready(&mut self, result: Result<idunn_core::vz::VzImageFiles, String>) {
        match result {
            Err(error) => {
                self.vz = VzPhase::Idle;
                self.status = format!("准备 macOS 镜像失败：{error}");
            }
            Ok(files) => {
                match vz::build_install_with_options(
                    &files,
                    self.settings.network_enabled,
                    self.settings.audio_enabled,
                ) {
                    Err(error) => {
                        self.vz = VzPhase::Idle;
                        self.status = format!("构建 VZ 配置失败：{error}");
                    }
                    Ok(prepared) => {
                        if vz::installation_complete(&files.vm_dir) {
                            // Already installed: start the existing disk directly.
                            let vm = VzVm::new(&prepared.built.configuration);
                            self.start_vz_display(vm);
                        } else {
                            match vz::begin_install(
                                &prepared.built.configuration,
                                &prepared.restore_image,
                            ) {
                                Ok(handle) => {
                                    self.vz = VzPhase::Installing {
                                        handle,
                                        vm_dir: files.vm_dir,
                                    };
                                    self.status = "正在安装 macOS（VZ）…".to_string();
                                }
                                Err(error) => {
                                    self.vz = VzPhase::Idle;
                                    self.status = format!("启动 macOS 安装失败：{error}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn start_vz_display(&mut self, vm: VzVm) {
        match vm.display_view() {
            Err(error) => {
                self.vz = VzPhase::Idle;
                self.status = format!("创建显示视图失败：{error}");
            }
            Ok(view) => match VzDisplayWindow::new(view, "Idunn - macOS", 1280.0, 800.0) {
                Err(error) => {
                    self.vz = VzPhase::Idle;
                    self.status = format!("创建显示窗口失败：{error}");
                }
                Ok(window) => {
                    let result = vm.start();
                    self.vz = VzPhase::Starting { vm, window, result };
                    self.status = "正在启动 macOS（VZ）…".to_string();
                }
            },
        }
    }

    #[cfg(target_os = "macos")]
    fn poll_vz(&mut self) {
        let phase = std::mem::replace(&mut self.vz, VzPhase::Idle);
        match phase {
            VzPhase::Installing { handle, vm_dir } => match handle.try_result() {
                None => {
                    self.vz = VzPhase::Installing { handle, vm_dir };
                }
                Some(Err(error)) => {
                    self.status = format!("安装 macOS 失败：{error}");
                }
                Some(Ok(())) => {
                    if let Err(error) = vz::mark_installation_complete(&vm_dir) {
                        self.status = error;
                    }
                    let vm = handle.into_vm();
                    self.start_vz_display(vm);
                }
            },
            VzPhase::Stopping {
                _vm,
                _window,
                result,
            } => match result.try_recv() {
                Ok(_) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.status = "已停止".to_string();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.vz = VzPhase::Stopping {
                        _vm,
                        _window,
                        result,
                    };
                }
            },
            VzPhase::Starting { vm, window, result } => match result.try_recv() {
                Ok(Ok(())) => {
                    self.vz = VzPhase::Running {
                        vm,
                        _window: window,
                    };
                    self.status = "macOS 正在运行（VZ）".to_string();
                }
                Ok(Err(error)) => {
                    self.status = format!("启动 macOS 失败：{error}");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.vz = VzPhase::Starting { vm, window, result };
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.status = "启动结果通道断开".to_string();
                }
            },
            other => self.vz = other,
        }
    }

    #[cfg(target_os = "macos")]
    fn stop_vz(&mut self) {
        let phase = std::mem::replace(&mut self.vz, VzPhase::Idle);
        match phase {
            VzPhase::Installing { handle, vm_dir } => {
                self.vz = VzPhase::Installing { handle, vm_dir };
                self.status = "正在安装 macOS，请稍候".to_string();
            }
            VzPhase::Starting { vm, window, .. } => {
                let result = vm.stop();
                self.vz = VzPhase::Stopping {
                    _vm: vm,
                    _window: window,
                    result,
                };
                self.status = "正在停止…".to_string();
            }
            VzPhase::Running { vm, _window } => {
                let result = vm.stop();
                self.vz = VzPhase::Stopping {
                    _vm: vm,
                    _window,
                    result,
                };
                self.status = "正在停止…".to_string();
            }
            other => self.vz = other,
        }
    }

    /// Writes a support bundle (report, redacted settings, QEMU logs) into the
    /// data directory and reports the path in the status bar.
    fn export_diagnostics(&mut self) {
        let path = paths::data_dir().join("idunn-diagnostics.zip");
        match diagnostics::export_bundle(&path) {
            Ok(path) => self.status = format!("诊断包已导出：{}", path.display()),
            Err(error) => self.status = format!("导出诊断包失败：{error}"),
        }
    }

    /// Saves the running installation as a disk-only template snapshot.
    fn save_template(&mut self) {
        let busy = self.auto_install_busy.load(Ordering::Relaxed);
        let dark = self
            .display
            .as_ref()
            .map_or(0.0, |display| display.dark_ratio);
        if !template_save_allowed(self.has_template(), dark, busy) {
            self.status = if busy {
                "自动安装脚本运行中：完成并进入桌面后再保存模板".to_string()
            } else {
                "当前画面较暗（恢复/安装界面）：请安装完成进入桌面后再保存模板".to_string()
            };
            return;
        }
        if let (Some(session), Some(target)) = (&mut self.session, self.target) {
            match session.save_disk_snapshot(vmstate::TEMPLATE_SNAPSHOT) {
                Ok(()) => {
                    if let Err(error) = vmstate::mark_template(&paths::vm_dir(target.id)) {
                        self.status = format!("模板快照已保存，但写入标记失败：{error}");
                    } else {
                        self.status = "已保存为模板快照，下次启动将从模板磁盘启动".to_string();
                        setup_script::clear_phase(&paths::vm_dir(target.id));
                        setup_script::clear_complete(&paths::vm_dir(target.id));
                        self.setup_phase = None;
                    }
                }
                Err(error) => self.status = format!("保存模板失败：{error}"),
            }
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::new();
        if self.pipeline.is_some() {
            subscriptions
                .push(iced::time::every(Duration::from_millis(250)).map(|_| Message::Tick));
        }
        subscriptions.push(Subscription::run(frame_ready_stream).map(|_| Message::FrameReady));
        subscriptions.push(iced::keyboard::listen().map(Message::Keyboard));
        // Housekeeping is cheap; slow it down while the console is fullscreen
        // (frames themselves are event-driven, so idle redrawing is minimal).
        let poll_ms = if self.vnc_fullscreen { 5000 } else { 1000 };
        subscriptions
            .push(iced::time::every(Duration::from_millis(poll_ms)).map(|_| Message::PollHooks));
        subscriptions
            .push(iced::window::resize_events().map(|(_id, size)| Message::WindowResized(size)));
        subscriptions.push(iced::window::events().map(|(_id, event)| Message::WindowEvent(event)));
        Subscription::batch(subscriptions)
    }

    fn has_template(&self) -> bool {
        self.target
            .is_some_and(|target| vmstate::has_template(&paths::vm_dir(target.id)))
    }

    fn installed_for_disk_check(&self) -> bool {
        let setup_complete = self
            .target
            .is_some_and(|target| setup_script::is_complete(&paths::vm_dir(target.id)));
        startup_is_installed(
            self.has_template(),
            setup_complete,
            self.is_vz() && self.vz_installed(),
        )
    }

    fn hw_issues(&self) -> Vec<String> {
        self.hardware
            .as_ref()
            .map(|hw| hw.issues_for_install(&self.platform, self.installed_for_disk_check()))
            .unwrap_or_default()
    }

    fn hw_ready(&self) -> bool {
        self.hardware.as_ref().is_some_and(|hw| {
            hw.is_ready_for_install(&self.platform, self.installed_for_disk_check())
        })
    }

    fn can_run(&self) -> bool {
        self.host_wired()
            && self.hw_ready()
            && self.smc_ready()
            && self.pipeline.is_none()
            && self.session.is_none()
            && !self.vz_busy()
            && !self.probing
    }

    fn can_probe(&self) -> bool {
        self.host_wired() && !self.probing && self.pipeline.is_none() && !self.vz_busy()
    }

    fn auto_install_available(&self) -> bool {
        // Only for the initial (uninstalled) VM, and never while a previous
        // script run is still active. Clicking it on an installed desktop
        // would send recovery-screen clicks into normal applications.
        self.session.is_some()
            && !self.has_template()
            && self
                .target
                .is_some_and(|target| !setup_script::is_complete(&paths::vm_dir(target.id)))
            && !self.auto_install_done
            && !self.auto_install_busy.load(Ordering::Relaxed)
            && self.display.as_ref().is_some_and(|display| {
                display.width == install_script::SCRIPT_WIDTH
                    && display.height == install_script::SCRIPT_HEIGHT
                    && display.dark_ratio > 0.6
            })
    }

    fn setup_available(&self) -> bool {
        let (resolution_matches, dark_ratio) =
            self.display.as_ref().map_or((false, 1.0), |display| {
                (
                    display.width == setup_script::SCRIPT_WIDTH
                        && display.height == setup_script::SCRIPT_HEIGHT,
                    display.dark_ratio,
                )
            });
        setup_available_state(
            self.setup_phase,
            self.session.is_some(),
            self.has_template(),
            self.auto_install_busy.load(Ordering::Relaxed),
            self.setup_running.load(Ordering::Relaxed),
            dark_ratio,
            resolution_matches,
        )
    }

    fn setup_label(&self) -> Option<&'static str> {
        if !self.setup_available() {
            return None;
        }
        if self.setup_armed.is_some() {
            return Some("确认自动设置？");
        }
        match self.setup_phase {
            Some(1) if self.setup_account().is_some() => {
                Some("自动完成设置（含创建账户）")
            }
            Some(1) => Some("自动完成设置（到账户页）"),
            Some(2) => Some("继续自动设置（账户已创建）"),
            _ => None,
        }
    }

    fn manual_setup_label(&self) -> Option<&'static str> {
        let available = self.session.is_some()
            && !self.is_vz()
            && !self.has_template()
            && !self.setup_running.load(Ordering::Relaxed)
            && !self.auto_install_busy.load(Ordering::Relaxed)
            && self
                .display
                .as_ref()
                .is_some_and(|display| display.dark_ratio < 0.4);
        if !available {
            return None;
        }
        Some(if self.manual_setup_armed.is_some() {
            "确认设置已完成？"
        } else {
            "标记设置完成"
        })
    }

    fn auto_install_label(&self) -> &'static str {
        if self.auto_install_armed.is_some() {
            "确认自动安装？"
        } else {
            "自动安装（实验性）"
        }
    }

    fn status_color(&self) -> Color {
        if self.status.contains("失败") {
            ui::RED
        } else if self.session.is_some() || self.vz_running() {
            ui::GREEN
        } else if self.pipeline.is_some() || self.vz_busy() {
            ui::YELLOW
        } else {
            ui::FAINT
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let content: Element<'_, Message> = if self.vnc_fullscreen {
            self.view_vnc_fullscreen()
        } else if let Some(section) = self.panel {
            self.view_panel(section)
        } else if self.show_onboarding {
            self.view_onboarding()
        } else {
            match self.settings.layout {
                LayoutStyle::Console => self.view_console(),
                LayoutStyle::Wizard => self.view_wizard(),
                LayoutStyle::Dashboard => self.view_dashboard(),
            }
        };
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(ui::app)
            .into()
    }

    /// Top bar shared by all three layouts: brand, platform, layout switcher
    /// (drafts A / B / C) and the environment re-probe action.
    fn settings_summary_text(&self) -> String {
        format!(
            "内存 {} GB · CPU {} 核 · 显示 2560 × 1600 · SMC {}",
            self.settings.memory_mb / 1024,
            self.settings.cores,
            if self.is_vz() {
                "Virtualization.framework".to_string()
            } else if self.settings.qemu_apple_smc && self.osk().is_some() {
                "QEMU AppleSMC（兼容）".to_string()
            } else {
                "VirtualSMC（默认）".to_string()
            }
        )
    }

    fn settings_shortcut(&self) -> Element<'_, Message> {
        container(
            row![
                column![
                    text("运行参数与界面设置").size(12).color(ui::TEXT),
                    text(self.settings_summary_text()).size(11).color(ui::FAINT),
                ]
                .spacing(2)
                .width(Length::Fill),
                btn(
                    "打开设置中心",
                    ui::Kind::Secondary,
                    Some(Message::OpenPanel(PanelSection::Settings)),
                ),
            ]
            .align_y(Alignment::Center)
            .spacing(8),
        )
        .padding(10)
        .style(ui::subtle)
        .width(Length::Fill)
        .into()
    }

    fn settings_page_content(&self) -> Element<'_, Message> {
        let mut sections = column![].spacing(14).width(Length::Fill).max_width(980.0);

        sections = sections.push(
            container(
                column![
                    text("虚拟机资源").size(16).color(ui::TEXT),
                    text("内存与 CPU 核心在下一次启动时生效。")
                        .size(11)
                        .color(ui::FAINT),
                    self.config_controls(),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        sections = sections.push(
            container(
                column![
                    text("首次安装账户（自动安装用）").size(16).color(ui::TEXT),
                    text("自动安装开始前必须填写：自动安装与自动设置会用这个账户创建 macOS 本地用户。仅支持 ASCII，密码只保存在内存中。")
                        .size(11)
                        .color(ui::FAINT),
                    self.setup_account_field(),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        sections = sections.push(
            container(
                column![
                    text("全屏显示").size(16).color(ui::TEXT),
                    text("铺满屏幕会拉伸画面消除黑边；保持比例会在两侧留黑边。")
                        .size(11)
                        .color(ui::FAINT),
                    row![
                        btn(
                            "铺满屏幕（拉伸）",
                            if self.settings.fullscreen_fill {
                                ui::Kind::Selected
                            } else {
                                ui::Kind::Secondary
                            },
                            (!self.settings.fullscreen_fill)
                                .then_some(Message::SetFullscreenFill(true)),
                        ),
                        btn(
                            "保持比例（黑边）",
                            if self.settings.fullscreen_fill {
                                ui::Kind::Secondary
                            } else {
                                ui::Kind::Selected
                            },
                            self.settings
                                .fullscreen_fill
                                .then_some(Message::SetFullscreenFill(false)),
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        if !self.is_vz() {
            sections = sections.push(
                container(
                    column![
                        text("启动状态").size(16).color(ui::TEXT),
                        text("「每次恢复模板」会把系统盘回滚到保存模板时的干净状态；关闭后启动继续使用上次的系统盘状态。")
                            .size(11)
                            .color(ui::FAINT),
                        row![
                            btn(
                                "每次恢复模板",
                                if self.settings.restore_template {
                                    ui::Kind::Selected
                                } else {
                                    ui::Kind::Secondary
                                },
                                (!self.settings.restore_template)
                                    .then_some(Message::SetRestoreTemplate(true)),
                            ),
                            btn(
                                "保留上次状态",
                                if self.settings.restore_template {
                                    ui::Kind::Secondary
                                } else {
                                    ui::Kind::Selected
                                },
                                self.settings
                                    .restore_template
                                    .then_some(Message::SetRestoreTemplate(false)),
                            ),
                        ]
                        .spacing(8),
                    ]
                    .spacing(8),
                )
                .padding(18)
                .style(ui::card)
                .width(Length::Fill),
            );
        }
        sections = sections.push(
            container(
                column![
                    text("网络").size(16).color(ui::TEXT),
                    text("启用后为虚拟机提供网络（QEMU user / VZ NAT）；禁用后虚拟机完全离线，重启后生效。")
                        .size(11)
                        .color(ui::FAINT),
                    row![
                        btn(
                            "启用网络",
                            if self.settings.network_enabled {
                                ui::Kind::Selected
                            } else {
                                ui::Kind::Secondary
                            },
                            (!self.settings.network_enabled)
                                .then_some(Message::SetNetworkEnabled(true)),
                        ),
                        btn(
                            "禁用网络",
                            if self.settings.network_enabled {
                                ui::Kind::Secondary
                            } else {
                                ui::Kind::Selected
                            },
                            self.settings
                                .network_enabled
                                .then_some(Message::SetNetworkEnabled(false)),
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        sections = sections.push(
            container(
                column![
                    text("音频").size(16).color(ui::TEXT),
                    text("启用后向虚拟机提供音频（QEMU USB 音频 / VZ Virtio Sound）；宿主音频异常时可禁用（重启后生效）。")
                        .size(11)
                        .color(ui::FAINT),
                    row![
                        btn(
                            "启用音频",
                            if self.settings.audio_enabled {
                                ui::Kind::Selected
                            } else {
                                ui::Kind::Secondary
                            },
                            (!self.settings.audio_enabled)
                                .then_some(Message::SetAudioEnabled(true)),
                        ),
                        btn(
                            "禁用音频",
                            if self.settings.audio_enabled {
                                ui::Kind::Secondary
                            } else {
                                ui::Kind::Selected
                            },
                            self.settings
                                .audio_enabled
                                .then_some(Message::SetAudioEnabled(false)),
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        sections = sections.push(
            container(
                column![
                    text("渲染器").size(16).color(ui::TEXT),
                    text("wgpu 会按机器自动选择 Vulkan/Metal/DX12/GL；显卡驱动异常时可改用 tiny-skia 软件渲染（重启后生效）。")
                        .size(11)
                        .color(ui::FAINT),
                    row![
                        btn(
                            "wgpu（自动）",
                            if self.settings.cpu_renderer {
                                ui::Kind::Secondary
                            } else {
                                ui::Kind::Selected
                            },
                            self.settings
                                .cpu_renderer
                                .then_some(Message::SetCpuRenderer(false)),
                        ),
                        btn(
                            "tiny-skia（CPU）",
                            if self.settings.cpu_renderer {
                                ui::Kind::Selected
                            } else {
                                ui::Kind::Secondary
                            },
                            (!self.settings.cpu_renderer)
                                .then_some(Message::SetCpuRenderer(true)),
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );
        let mut smc = column![
            text("Apple SMC 密钥（可选）").size(16).color(ui::TEXT),
            text("默认由 OpenCore VirtualSMC 提供 SMC，无需填写；仅在启用 QEMU isa-applesmc 兼容模式时需要自备 OSK。")
                .size(11)
                .color(ui::FAINT),
            self.osk_field(),
        ]
        .spacing(8);
        if self.is_vz() {
            smc = smc.push(
                text("当前为 Apple Virtualization 后端，不需要此兼容密钥。")
                    .size(11)
                    .color(ui::FAINT),
            );
        } else {
            smc = smc.push(
                row![
                    btn(
                        "VirtualSMC（默认）",
                        if self.settings.qemu_apple_smc {
                            ui::Kind::Secondary
                        } else {
                            ui::Kind::Selected
                        },
                        self.settings
                            .qemu_apple_smc
                            .then_some(Message::SetQemuAppleSmc(false)),
                    ),
                    btn(
                        "QEMU AppleSMC（兼容）",
                        if self.settings.qemu_apple_smc {
                            ui::Kind::Selected
                        } else {
                            ui::Kind::Secondary
                        },
                        (!self.settings.qemu_apple_smc).then_some(Message::SetQemuAppleSmc(true)),
                    ),
                ]
                .spacing(8),
            );
        }
        sections = sections.push(
            container(smc)
                .padding(18)
                .style(ui::card)
                .width(Length::Fill),
        );
        sections = sections.push(
            container(
                column![
                    text("界面与维护").size(16).color(ui::TEXT),
                    text(format!("数据目录：{}", paths::data_dir().display()))
                        .size(11)
                        .color(ui::MUTED),
                    row![
                        btn(
                            "重新显示首次引导",
                            ui::Kind::Secondary,
                            Some(Message::ShowOnboarding),
                        ),
                        btn(
                            "导出诊断",
                            ui::Kind::Secondary,
                            Some(Message::ExportDiagnostics),
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(8),
            )
            .padding(18)
            .style(ui::card)
            .width(Length::Fill),
        );

        let header = column![
            text("设置中心").size(24).color(ui::TEXT),
            text("集中管理虚拟机参数、全屏显示、可选 SMC 兼容密钥与界面行为")
                .size(12)
                .color(ui::MUTED),
        ]
        .spacing(4);

        column![header, sections].spacing(16).into()
    }

    fn panel_nav_item(
        &self,
        icon: &'static str,
        label: &'static str,
        section: PanelSection,
    ) -> Element<'_, Message> {
        let active = self.panel == Some(section);
        let indicator = container(Space::new())
            .width(Length::Fixed(3.0))
            .height(Length::Fixed(16.0))
            .style(if active {
                ui::accent_line
            } else {
                ui::invisible
            });
        let mut content = row![
            indicator,
            text(icon)
                .size(14)
                .color(if active { ui::ACCENT } else { ui::FAINT }),
            text(label)
                .size(13)
                .color(if active { ui::TEXT } else { ui::MUTED }),
            Space::new().width(Length::Fill),
        ]
        .spacing(9)
        .align_y(Alignment::Center);
        if section == PanelSection::Updates && self.update_available() {
            content = content.push(text("●").size(9).color(ui::ACCENT));
        }
        button(content)
            .width(Length::Fill)
            .padding([10, 12])
            .style(ui::nav(active))
            .on_press(Message::OpenPanel(section))
            .into()
    }

    fn view_panel(&self, section: PanelSection) -> Element<'_, Message> {
        let nav = container(
            column![
                text("偏好设置").size(18).color(ui::TEXT),
                text("Idunn 设置与信息").size(11).color(ui::FAINT),
                Space::new().height(Length::Fixed(10.0)),
                self.panel_nav_item("⚙", "设置", PanelSection::Settings),
                self.panel_nav_item("↻", "版本更新", PanelSection::Updates),
                self.panel_nav_item("ℹ", "关于", PanelSection::About),
                Space::new().height(Length::Fill),
                container(Space::new())
                    .width(Length::Fill)
                    .height(Length::Fixed(1.0))
                    .style(ui::line),
                Space::new().height(Length::Fixed(4.0)),
                text(format!("Idunn v{}", env!("CARGO_PKG_VERSION")))
                    .size(11)
                    .color(ui::FAINT),
                btn_width(
                    "关闭设置",
                    ui::Kind::Secondary,
                    Some(Message::ClosePanel),
                    Some(Length::Fill),
                ),
            ]
            .spacing(6)
            .height(Length::Fill)
            .width(Length::Fill),
        )
        .width(Length::Fixed(220.0))
        .height(Length::Fill)
        .padding(16)
        .style(ui::sidebar);
        let content: Element<'_, Message> = match section {
            PanelSection::Settings => self.settings_page_content(),
            PanelSection::Updates => self.update_page_content(),
            PanelSection::About => self.about_page_content(),
        };
        column![
            self.top_bar(),
            container(row![nav, scrollable(content)].spacing(22))
                .padding([18, 28])
                .width(Length::Fill)
                .height(Length::Fill),
            self.status_bar(),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn update_page_content(&self) -> Element<'_, Message> {
        let auto = self.settings.auto_check_updates;
        column![
            text("版本更新").size(24).color(ui::TEXT),
            text("直接从 GitHub Releases 检查新版本，并按当前平台下载与安装")
                .size(12)
                .color(ui::MUTED),
            container(
                column![
                    row![
                        text("启动时自动检查更新").size(12).color(ui::TEXT),
                        Space::new().width(Length::Fill),
                        btn(
                            if auto { "已开启" } else { "已关闭" },
                            ui::Kind::Secondary,
                            Some(Message::SetAutoCheckUpdates(!auto)),
                        ),
                    ]
                    .align_y(Alignment::Center)
                    .spacing(12),
                    text("开启后每次启动在后台检查一次；关闭后仍可在此页手动检查。")
                        .size(11)
                        .color(ui::FAINT),
                ]
                .spacing(6),
            )
            .padding(12)
            .style(ui::subtle)
            .width(Length::Fill),
            self.update_card(),
        ]
        .spacing(12)
        .width(Length::Fill)
        .max_width(980.0)
        .into()
    }

    fn update_available(&self) -> bool {
        matches!(
            &*self.update.lock().unwrap(),
            UpdateUiState::Available { .. }
        )
    }

    fn update_install_ready(&self) -> bool {
        self.session.is_none() && self.pipeline.is_none() && !self.vz_busy()
    }

    fn update_card(&self) -> Element<'_, Message> {
        let state = self.update.lock().unwrap().clone();
        let mut body = column![
            text("更新状态").size(16).color(ui::TEXT),
            text("直接读取 GitHub Releases 最新版本的标签、说明与平台安装包。")
                .size(11)
                .color(ui::FAINT),
            text(format!("当前版本 {}", env!("CARGO_PKG_VERSION")))
                .size(11)
                .color(ui::MUTED),
        ]
        .spacing(8);
        match state {
            UpdateUiState::Idle => {
                body = body.push(
                    text("点击检查更新，从 GitHub Releases 获取最新版本。")
                        .size(12)
                        .color(ui::MUTED),
                );
                body = body.push(btn(
                    "检查更新",
                    ui::Kind::Primary,
                    Some(Message::CheckUpdate),
                ));
            }
            UpdateUiState::Checking => {
                body = body.push(text("正在检查更新…").size(12).color(ui::MUTED));
                body = body.push(btn("检查中…", ui::Kind::Secondary, None));
            }
            UpdateUiState::UpToDate { latest } => {
                let version = latest.unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
                body = body.push(
                    text(format!("已是最新版本（{version}）"))
                        .size(12)
                        .color(ui::GREEN),
                );
                body = body.push(btn(
                    "再次检查",
                    ui::Kind::Secondary,
                    Some(Message::CheckUpdate),
                ));
            }
            UpdateUiState::Available { info } => {
                let mode_label = match info.mode {
                    UpdateMode::Force => "强制更新",
                    UpdateMode::Notify => "通知更新",
                    UpdateMode::Voluntary => "可选更新",
                };
                let mut title = row![
                    text(format!("发现新版本 {}", info.version))
                        .size(14)
                        .color(ui::TEXT)
                ]
                .spacing(8)
                .align_y(Alignment::Center);
                title = title.push(text(mode_label).size(11).color(
                    if info.mode == UpdateMode::Force {
                        ui::YELLOW
                    } else {
                        ui::FAINT
                    },
                ));
                body = body.push(title);
                if !info.changelog.trim().is_empty() {
                    body = body.push(
                        text(info.changelog.trim().to_string())
                            .size(12)
                            .color(ui::MUTED),
                    );
                }
                if !self.update_install_ready() {
                    body = body.push(text("安装前请先停止虚拟机。").size(11).color(ui::YELLOW));
                }
                body = body.push(
                    row![
                        btn(
                            "下载并安装",
                            ui::Kind::Primary,
                            self.update_install_ready()
                                .then_some(Message::DownloadUpdate),
                        ),
                        btn("重新检查", ui::Kind::Secondary, Some(Message::CheckUpdate),),
                    ]
                    .spacing(8),
                );
            }
            UpdateUiState::Downloading {
                version,
                downloaded,
                total,
            } => {
                let status = match total {
                    Some(total) if total > 0 => format!(
                        "正在下载 {version}… {} / {}",
                        format_bytes(downloaded),
                        format_bytes(total)
                    ),
                    _ => format!("正在下载 {version}… {}", format_bytes(downloaded)),
                };
                body = body.push(text(status).size(12).color(ui::MUTED));
                if let Some(total) = total.filter(|total| *total > 0) {
                    body = body.push(progress_bar(
                        0.0..=1.0,
                        (downloaded as f32 / total as f32).clamp(0.0, 1.0),
                    ));
                }
            }
            UpdateUiState::Applying { version } => {
                body = body.push(
                    text(format!("正在准备安装 {version}…"))
                        .size(12)
                        .color(ui::MUTED),
                );
            }
            UpdateUiState::Done { message } => {
                body = body.push(text(message).size(12).color(ui::GREEN));
            }
            UpdateUiState::Error { message } => {
                body = body.push(text(format!("更新失败：{message}")).size(12).color(ui::RED));
                body = body.push(btn(
                    "重试检查",
                    ui::Kind::Secondary,
                    Some(Message::CheckUpdate),
                ));
            }
        }
        container(body)
            .padding(18)
            .style(ui::card)
            .width(Length::Fill)
            .into()
    }

    fn about_page_content(&self) -> Element<'_, Message> {
        let backend = if self.is_vz() {
            "Apple Virtualization (VZ)"
        } else {
            "QEMU"
        };
        let body = column![
            row![text("关于 Idunn").size(24).color(ui::TEXT)]
                .align_y(Alignment::Center)
                .spacing(12),
            text(format!("版本 {}", env!("CARGO_PKG_VERSION")))
                .size(13)
                .color(ui::MUTED),
            container(
                column![
                    text("Idunn — 跨平台 macOS 虚拟机运行器").size(16).color(ui::TEXT),
                    text("启动时识别宿主 OS/CPU，准备 OpenCore 与 macOS 镜像，并通过 QEMU（KVM/WHPX/HVF）或 Apple Virtualization（Apple 芯片）运行 macOS。")
                        .size(12)
                        .color(ui::MUTED),
                    text(format!(
                        "当前平台：{} · 后端：{backend}",
                        self.platform.label()
                    ))
                    .size(12)
                    .color(ui::MUTED),
                    text(format!("数据目录：{}", paths::data_dir().display()))
                        .size(12)
                        .color(ui::MUTED),
                ]
                .spacing(8)
                .width(Length::Fill),
            )
            .padding(18)
            .style(ui::card),
            container(
                column![
                    text("许可与致谢").size(16).color(ui::TEXT),
                    text("许可证：GPL-3.0-or-later").size(12).color(ui::MUTED),
                    text("使用 Rust、iced、QEMU、OpenCore 及 Lilu/VirtualSMC/WhateverGreen 等组件；感谢所有开源作者。")
                        .size(12)
                        .color(ui::MUTED),
                    text("Idunn 与 Apple Inc. 无关联。macOS 是 Apple Inc. 的商标；本软件不包含 Apple 的固件、镜像或密钥，所需系统镜像由用户自行提供或获取。")
                        .size(12)
                        .color(ui::FAINT),
                ]
                .spacing(6)
                .width(Length::Fill),
            )
            .padding(18)
            .style(ui::card),
            container(
                column![
                    text("功能概览").size(16).color(ui::TEXT),
                    text("一键准备 / 安装 / 启动 macOS · 真全屏与鼠标键盘输入 · 模板快照 · 首次安装自动点击 · VFIO 特权 helper · 多布局界面")
                        .size(12)
                        .color(ui::MUTED),
                ]
                .spacing(6)
                .width(Length::Fill),
            )
            .padding(18)
            .style(ui::card),
        ]
        .spacing(14)
        .width(Length::Fill)
        .max_width(980.0);

        body.into()
    }

    fn top_bar(&self) -> Element<'_, Message> {
        let platform = self.platform.label().to_uppercase();
        let mut switcher = row![].spacing(4).align_y(Alignment::Center);
        for (style, name) in [
            (LayoutStyle::Console, "控制台"),
            (LayoutStyle::Wizard, "向导"),
            (LayoutStyle::Dashboard, "仪表盘"),
        ] {
            let active = self.settings.layout == style;
            let tab =
                button(
                    text(name)
                        .size(13)
                        .color(if active { ui::ACCENT } else { ui::MUTED }),
                )
                .padding([5, 8])
                .style(ui::plain_button);
            let tab: Element<'_, Message> = if active {
                tab.into()
            } else {
                tab.on_press(Message::SetLayout(style)).into()
            };
            switcher = switcher.push(tab);
        }
        let title_area = mouse_area(
            container(
                row![
                    logo_badge(),
                    text("IDUNN").size(18).color(ui::TEXT),
                    text("//").size(14).color(ui::ACCENT),
                    chip(platform),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center),
        )
        .on_press(Message::DragWindow);

        let bar = container(
            row![
                title_area,
                switcher,
                text_action(
                    if self.probing {
                        "检查中…"
                    } else {
                        "重新检查"
                    },
                    if self.can_probe() {
                        ui::MUTED
                    } else {
                        ui::FAINT
                    },
                    self.can_probe().then_some(Message::Probe),
                ),
                text_action("引导", ui::MUTED, Some(Message::ShowOnboarding),),
                text_action(
                    "⚙",
                    if self.panel.is_some() || self.update_available() {
                        ui::ACCENT
                    } else {
                        ui::MUTED
                    },
                    Some(Message::ToggleSettings),
                ),
                window_button("–", Message::MinimizeWindow, false),
                window_button("□", Message::ToggleMaximize, false),
                window_button("✕", Message::CloseWindow, true),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(48.0))
        .padding([0, 12])
        .style(ui::bar);
        column![
            bar,
            container(Space::new())
                .width(Length::Fill)
                .height(Length::Fixed(2.0))
                .style(ui::accent_line),
        ]
        .into()
    }

    fn readiness(&self) -> (&'static str, Color) {
        if self.probing {
            ("正在检查…", ui::YELLOW)
        } else if self.hardware.is_none() {
            ("尚未检查", ui::FAINT)
        } else if self.host_wired() && self.hw_ready() && self.smc_ready() {
            ("环境就绪", ui::GREEN)
        } else {
            ("需要处理", ui::YELLOW)
        }
    }

    fn status_pill(&self) -> Element<'_, Message> {
        let (color, label) = if self.session.is_some() || self.vz_running() {
            (ui::GREEN, "运行中")
        } else if self.pipeline.is_some() || self.vz_busy() {
            (ui::YELLOW, "准备中")
        } else {
            (ui::FAINT, "未运行")
        };
        container(
            row![dot(color), text(label).size(11).color(color)]
                .align_y(Alignment::Center)
                .spacing(6),
        )
        .padding([4, 10])
        .style(ui::pill)
        .into()
    }

    fn status_bar(&self) -> Element<'_, Message> {
        let color = self.status_color();
        container(
            row![
                dot(color),
                text(&self.status).size(12).color(ui::MUTED),
                Space::new().width(Length::Fill),
            ]
            .align_y(Alignment::Center)
            .spacing(10),
        )
        .padding([10, 20])
        .style(ui::bar)
        .height(Length::Fixed(46.0))
        .into()
    }

    /// Bottom bar with the real session actions (run/stop/template/auto-install).
    fn bottom_bar(&self) -> Element<'_, Message> {
        let mut actions = row![].spacing(2).align_y(Alignment::Center);
        if self.session.is_some() || self.vz_running() {
            actions = actions.push(text_action("■ 停止", ui::RED, Some(Message::Stop)));
            if self.session.is_some() {
                actions = actions.push(text_action("重启", ui::MUTED, Some(Message::ResetVm)));
                actions = actions.push(text_action(
                    if self.has_template() {
                        "更新模板"
                    } else {
                        "保存为模板"
                    },
                    ui::MUTED,
                    Some(Message::SaveTemplate),
                ));
                actions = actions.push(text_action(
                    "粘贴宿主剪贴板",
                    ui::MUTED,
                    Some(Message::PasteClipboard),
                ));
            }
            if self.auto_install_available() {
                actions = actions.push(text_action(
                    self.auto_install_label(),
                    ui::MUTED,
                    Some(Message::AutoInstall),
                ));
            }
            if let Some(label) = self.setup_label() {
                actions =
                    actions.push(text_action(label, ui::MUTED, Some(Message::SetupAssistant)));
            }
            if let Some(label) = self.manual_setup_label() {
                actions = actions.push(text_action(
                    label,
                    ui::MUTED,
                    Some(Message::MarkSetupComplete),
                ));
            }
        } else {
            if self.pipeline.is_some() || self.vz_busy() {
                actions = actions.push(text_action(
                    if self.vz_busy() {
                        "请稍候…"
                    } else {
                        "准备中…"
                    },
                    ui::FAINT,
                    None,
                ));
            } else {
                let ready = self.can_run();
                actions = actions.push(text_action(
                    "▶ 运行 macOS",
                    if ready { ui::ACCENT } else { ui::FAINT },
                    ready.then_some(Message::Run),
                ));
            }
            if self.is_vz() && self.vz_installed() && !self.vz_busy() {
                actions = actions.push(text_action(
                    "重新安装（VZ）",
                    ui::MUTED,
                    Some(Message::ResetTemplate),
                ));
            } else if self.has_template() && self.pipeline.is_none() && !self.vz_busy() {
                actions = actions.push(text_action(
                    "重置模板",
                    ui::MUTED,
                    Some(Message::ResetTemplate),
                ));
            }
        }
        let color = self.status_color();
        container(
            row![
                dot(color),
                text(&self.status).size(12).color(ui::MUTED),
                Space::new().width(Length::Fill),
                actions,
            ]
            .align_y(Alignment::Center)
            .spacing(10),
        )
        .padding([10, 20])
        .style(ui::bar)
        .height(Length::Fixed(46.0))
        .into()
    }

    /// The guest framebuffer (or a placeholder) with mouse forwarding.
    fn console_view(&self, fill_screen: bool) -> Element<'_, Message> {
        if let Some(display) = &self.display
            && let Some(handle) = &display.handle
            && display.width > 0
            && display.height > 0
        {
            let handle = handle.clone();
            let allocation = self.vnc_image.clone();
            let (frame_width, frame_height) = (display.width, display.height);
            let stretch = fill_screen && self.settings.fullscreen_fill;
            return responsive(move |size| {
                let inset = if fill_screen { 0.0 } else { 8.0 };
                let available_w = (size.width - inset).max(1.0);
                let available_h = (size.height - inset).max(1.0);
                let fb_width = frame_width as f32;
                let fb_height = frame_height as f32;
                // Fullscreen defaults to filling both axes (no black bars);
                // the user can opt into preserving aspect ratio in Settings.
                // Windowed mode always preserves aspect ratio.
                let (scale_x, scale_y) = if stretch {
                    (available_w / fb_width, available_h / fb_height)
                } else {
                    let mut scale = (available_w / fb_width).min(available_h / fb_height);
                    if !fill_screen {
                        scale = scale.min(1.0);
                    }
                    (scale, scale)
                };
                let screen = SyncImage {
                    handle: handle.clone(),
                    width: Length::Fixed(fb_width * scale_x),
                    height: Length::Fixed(fb_height * scale_y),
                    content_fit: if stretch {
                        iced::ContentFit::Fill
                    } else {
                        iced::ContentFit::Contain
                    },
                    allocation: allocation.clone(),
                };
                let area = mouse_area(screen)
                    .on_move(move |point| {
                        Message::PointerMove(
                            (point.x / scale_x).clamp(0.0, (fb_width - 1.0).max(0.0)),
                            (point.y / scale_y).clamp(0.0, (fb_height - 1.0).max(0.0)),
                        )
                    })
                    .on_press(Message::PointerButton(1, true))
                    .on_release(Message::PointerButton(1, false))
                    .on_middle_press(Message::PointerButton(2, true))
                    .on_middle_release(Message::PointerButton(2, false))
                    .on_right_press(Message::PointerButton(4, true))
                    .on_right_release(Message::PointerButton(4, false))
                    .on_scroll(Message::Scroll);
                container(area)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .style(ui::console)
                    .into()
            })
            .into();
        }
        match &self.display {
            Some(_) => self.console_placeholder("等待画面…"),
            None => self.console_placeholder(if self.is_vz() && self.vz_busy() {
                if self.vz_running() {
                    "macOS 显示在独立的 VZ 窗口中"
                } else {
                    "正在准备 macOS（VZ）…"
                }
            } else if self.pipeline.is_some() {
                "正在准备 macOS…（下载进度见上方）"
            } else {
                "点击「运行 macOS」后，这里会显示 macOS 画面"
            }),
        }
    }

    fn console_placeholder(&self, message: &'static str) -> Element<'_, Message> {
        container(text(message).size(13).color(ui::FAINT))
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .style(ui::console)
            .into()
    }

    /// Environment checks shared by the sidebar, the wizard's advanced section
    /// and the dashboard's inspector.
    fn env_checks(&self, compact: bool) -> Element<'static, Message> {
        let mut col = column![].spacing(4);
        match &self.hardware {
            None => {
                let label = if self.probing {
                    "检查中…"
                } else if self.platform.os == Os::Linux {
                    "尚未检查"
                } else {
                    "当前平台暂未接入环境探测"
                };
                col = col.push(text(label).size(12).color(ui::FAINT));
            }
            Some(hw) => {
                let (sym, color) = if hw.hardware_virtualization {
                    ("✓", ui::GREEN)
                } else {
                    ("✕", ui::RED)
                };
                let name = if self.platform.os == Os::Linux {
                    "KVM 硬件虚拟化"
                } else {
                    "硬件虚拟化"
                };
                col = col.push(env_line(
                    sym,
                    color,
                    name,
                    if hw.hardware_virtualization {
                        "可用"
                    } else {
                        "不可用"
                    },
                ));
                let (sym, color) = if hw.cpu_virtualization {
                    ("✓", ui::GREEN)
                } else {
                    ("✕", ui::RED)
                };
                col = col.push(env_line(
                    sym,
                    color,
                    "CPU 虚拟化",
                    if hw.cpu_virtualization {
                        "VT-x / AMD-V"
                    } else {
                        "未开启"
                    },
                ));
                let cpu_model = qemu::cpu_model(hw);
                let cpu_short = cpu_model.split(',').next().unwrap_or("默认");
                let cpu_value = if cpu_short == "host" {
                    "host（按宿主 CPU 匹配）".to_string()
                } else if hw.cpu.vendor.is_empty() {
                    cpu_short.to_string()
                } else {
                    format!("{cpu_short}（按宿主兼容）")
                };
                col = col.push(env_line("✓", ui::GREEN, "CPU 型号", cpu_value));
                let (sym, color) = if hw.vfio_pci {
                    ("✓", ui::GREEN)
                } else {
                    ("⚠", ui::YELLOW)
                };
                let iommu = if compact {
                    format!(
                        "{} 组 · {}",
                        hw.iommu_groups,
                        if hw.vfio_pci {
                            "vfio 已加载"
                        } else {
                            "未加载 vfio-pci"
                        }
                    )
                } else {
                    format!(
                        "{} 个组 · vfio-pci {}",
                        hw.iommu_groups,
                        if hw.vfio_pci {
                            "已加载"
                        } else {
                            "未加载"
                        }
                    )
                };
                col = col.push(env_line(sym, color, "IOMMU", iommu));
                let memory = if compact {
                    format!("{:.1} GB", hw.mem_gb)
                } else {
                    format!(
                        "{:.1} GB（至少 {:.0} GB，建议 {:.0} GB）",
                        hw.mem_gb, MIN_MEMORY_GB, RECOMMENDED_MEMORY_GB
                    )
                };
                col = col.push(env_line("✓", ui::GREEN, "内存", memory));
                col = col.push(env_line(
                    "✓",
                    ui::GREEN,
                    "磁盘可用",
                    format!("{:.0} GB", hw.disk_free_gb),
                ));
                let qemu_ok = hw.qemu_version.is_some();
                col = col.push(env_line(
                    if qemu_ok { "✓" } else { "✕" },
                    if qemu_ok { ui::GREEN } else { ui::RED },
                    "QEMU",
                    hw.qemu_version
                        .clone()
                        .unwrap_or_else(|| "未安装 qemu-system-x86_64".to_string()),
                ));
                for gpu in &hw.gpus {
                    col = col.push(env_line("✓", ui::GREEN, "GPU", gpu.label()));
                }
                let render = if self.is_vz() {
                    "Apple Virtualization 半虚拟化 GPU".to_string()
                } else {
                    match hw.acceleration() {
                        Acceleration::Software => "软件渲染".to_string(),
                        Acceleration::GpuPassthrough(gpu) => format!("GPU 直通：{}", gpu.label()),
                    }
                };
                col = col.push(env_line("✓", ui::GREEN, "渲染方式", render));
                col = col.push(env_line(
                    "✓",
                    ui::GREEN,
                    "加速策略",
                    hw.acceleration_note(&self.platform).to_string(),
                ));
                if let Some(note) = hw.reims_vgpu_note(&self.platform) {
                    col = col.push(env_line("•", ui::YELLOW, "reims-vgpu", note));
                }
                let issues = self.hw_issues();
                if !issues.is_empty() {
                    col = col.push(
                        text(format!("需要处理：{}", issues.join("；")))
                            .size(11)
                            .color(ui::YELLOW),
                    );
                }
            }
        }
        col.into()
    }

    fn gpu_controls(&self) -> Option<Element<'static, Message>> {
        let hw = self.hardware.as_ref()?;
        let Acceleration::GpuPassthrough(gpu) = hw.acceleration() else {
            return None;
        };
        let bound = gpu.driver.as_deref() == Some("vfio-pci");
        let (label, message) = if bound {
            ("恢复宿主驱动", Message::UnbindGpu(gpu.pci.clone()))
        } else {
            ("绑定到 VFIO", Message::BindGpu(gpu.pci.clone()))
        };
        let mut col = column![
            row![
                text("GPU 驱动").size(12).color(ui::MUTED),
                Space::new().width(Length::Fill),
                btn(label, ui::Kind::Secondary, Some(message)),
            ]
            .align_y(Alignment::Center)
        ]
        .spacing(4);
        if let Ok(peers) = idunn_core::vfio::group_peers(&gpu.pci)
            && !peers.is_empty()
        {
            col = col.push(
                text(format!(
                    "同 IOMMU 组：{} 个其他设备（绑定/恢复时会一并处理）",
                    peers.len()
                ))
                .size(11)
                .color(ui::FAINT),
            );
        }
        Some(col.into())
    }

    fn osk_field(&self) -> Element<'_, Message> {
        column![
            text("Apple SMC / OSK（兼容模式，可选）")
                .size(12)
                .color(ui::FAINT),
            row![
                text_input("填写 OSK（默认无需填写）", &self.osk_input)
                    .secure(true)
                    .on_input(Message::OskChanged)
                    .on_submit(Message::SaveSettings)
                    .padding([7, 10])
                    .size(13)
                    .width(Length::Fill),
                btn("保存", ui::Kind::Secondary, Some(Message::SaveSettings)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            text("仅保存在本机；默认 VirtualSMC 不需要")
                .size(10)
                .color(ui::FAINT),
        ]
        .spacing(5)
        .into()
    }

    fn setup_account_field(&self) -> Element<'_, Message> {
        column![
            text("用户名（Full Name）").size(12).color(ui::FAINT),
            text_input("例如 Idunn User", &self.setup_full_name)
                .on_input(Message::SetupFullNameChanged)
                .padding([7, 10])
                .size(13)
                .width(Length::Fill),
            text("密码").size(12).color(ui::FAINT),
            text_input("创建 macOS 本地用户的口令", &self.setup_password)
                .secure(true)
                .on_input(Message::SetupPasswordChanged)
                .padding([7, 10])
                .size(13)
                .width(Length::Fill),
        ]
        .spacing(5)
        .into()
    }

    fn config_controls(&self) -> Element<'_, Message> {
        let memory_options: Vec<MemoryOption> = MEMORY_CHOICES_GB
            .iter()
            .map(|gb| MemoryOption(*gb))
            .collect();
        let memory = pick_list(
            memory_options,
            Some(MemoryOption(self.settings.memory_mb / 1024)),
            Message::MemorySelected,
        )
        .padding([6, 10])
        .text_size(12)
        .width(Length::Fixed(110.0));

        let core_options: Vec<CoresOption> = CORE_CHOICES.iter().map(|n| CoresOption(*n)).collect();
        let cores = pick_list(
            core_options,
            Some(CoresOption(self.settings.cores)),
            Message::CoresSelected,
        )
        .padding([6, 10])
        .text_size(12)
        .width(Length::Fixed(110.0));

        column![
            config_row("内存", memory.into()),
            config_row("CPU 核心", cores.into()),
            config_row("显示", text("2560 × 1600").size(12).color(ui::TEXT).into()),
        ]
        .spacing(4)
        .into()
    }

    /// Download progress with speed and ETA while the pipeline is running.
    fn download_panel(&self) -> Option<Element<'static, Message>> {
        let state = self.pipeline.clone()?;
        let (stage, downloaded, total, speed, eta) = {
            let progress = state.lock().unwrap();
            (
                progress.stage.clone(),
                progress.downloaded,
                progress.total,
                progress.speed_bps,
                progress.eta,
            )
        };
        let (speed_text, speed_color) = if speed > 0.0 {
            (format!("{}/s", format_bytes(speed as u64)), ui::ACCENT)
        } else {
            ("计算速度中…".to_string(), ui::FAINT)
        };
        let mut panel = column![
            row![
                text(stage).size(12).color(ui::TEXT),
                Space::new().width(Length::Fill),
                text(speed_text).size(12).color(speed_color),
            ]
            .align_y(Alignment::Center)
            .spacing(10),
        ]
        .spacing(6);
        if let Some(total) = total.filter(|total| *total > 0) {
            let fraction = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
            panel = panel.push(
                progress_bar(0.0..=1.0, fraction)
                    .length(Length::Fill)
                    .girth(6.0)
                    .style(ui::progress),
            );
            let mut detail = format!(
                "{} / {} · {:.0}%",
                format_bytes(downloaded),
                format_bytes(total),
                fraction * 100.0
            );
            if let Some(eta) = eta {
                detail.push_str(&format!(" · 剩余约 {}", format_duration(eta)));
            }
            panel = panel.push(text(detail).size(11).color(ui::MUTED));
        } else if downloaded > 0 {
            panel = panel.push(
                text(format!("已下载 {}", format_bytes(downloaded)))
                    .size(11)
                    .color(ui::MUTED),
            );
        }
        Some(
            container(panel)
                .padding(10)
                .style(ui::subtle)
                .width(Length::Fill)
                .into(),
        )
    }

    /// Maximized VNC view: a slim bar (with the real window buttons) plus the
    /// console filling the rest of the window. F11 toggles it; Esc leaves it.
    fn view_vnc_fullscreen(&self) -> Element<'_, Message> {
        let console: Element<'_, Message> = container(self.console_view(true))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(ui::app)
            .into();
        let overlay: Element<'_, Message> = if self.fullscreen_bar {
            let bar = container(
                row![
                    logo_badge(),
                    text("IDUNN // 全屏").size(14).color(ui::TEXT),
                    Space::new().width(Length::Fill),
                    self.status_pill(),
                    btn(
                        "退出全屏",
                        ui::Kind::Secondary,
                        Some(Message::ToggleVncFullscreen),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fixed(44.0))
            .padding([0, 12])
            .style(ui::bar);
            mouse_area(bar)
                .on_enter(Message::SetFullscreenBar(true))
                .on_exit(Message::SetFullscreenBar(false))
                .into()
        } else {
            let mut top = column![
                mouse_area(
                    container(Space::new())
                        .width(Length::Fill)
                        .height(Length::Fixed(3.0)),
                )
                .on_enter(Message::SetFullscreenBar(true))
            ]
            .width(Length::Fill)
            .height(Length::Fill);
            if self
                .fullscreen_hint_until
                .is_some_and(|until| Instant::now() < until)
            {
                top = top.push(
                    container(
                        container(
                            text("F11 / Ctrl+Esc 退出全屏（macOS 也可用 ⌃⌘F）；Esc 会发送给 macOS")
                                .size(12)
                                .color(ui::TEXT),
                        )
                        .padding([6, 12])
                        .style(ui::pill),
                    )
                    .width(Length::Fill)
                    .center_x(Length::Fill),
                );
            }
            top.into()
        };
        iced::widget::stack([console, overlay])
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn view_console(&self) -> Element<'_, Message> {
        let mut sidebar = column![].spacing(8).width(Length::Fill);

        sidebar = sidebar.push(section_label("目标系统"));
        let (ready_text, ready_color) = self.readiness();
        let target_card: Element<'_, Message> = match self.target {
            Some(target) => container(
                column![
                    row![
                        text(target.name).size(18).color(ui::TEXT),
                        Space::new().width(Length::Fill),
                        chip(target.arch.label()),
                    ]
                    .align_y(Alignment::Center),
                    text(target.note).size(11).color(ui::MUTED),
                    hline(),
                    row![dot(ready_color), text(ready_text).size(12).color(ui::TEXT)]
                        .align_y(Alignment::Center)
                        .spacing(8),
                ]
                .spacing(8),
            )
            .padding(14)
            .style(ui::card)
            .into(),
            None => container(
                column![
                    text("当前平台暂无可用目标").size(15).color(ui::TEXT),
                    text("该平台的后端已列入路线图。").size(12).color(ui::MUTED),
                ]
                .spacing(4),
            )
            .padding(14)
            .style(ui::card)
            .into(),
        };
        sidebar = sidebar.push(target_card);

        if self.session.is_some() {
            sidebar = sidebar.push(wide_btn("■ 停止", ui::Kind::Danger, Some(Message::Stop)));
            let mut actions = row![].spacing(8);
            actions = actions.push(btn_width(
                "保存为模板",
                ui::Kind::Secondary,
                Some(Message::SaveTemplate),
                Some(Length::Fill),
            ));
            if self.auto_install_available() {
                actions = actions.push(btn_width(
                    self.auto_install_label(),
                    ui::Kind::Secondary,
                    Some(Message::AutoInstall),
                    Some(Length::Fill),
                ));
            }
            if let Some(label) = self.setup_label() {
                actions = actions.push(btn_width(
                    label,
                    ui::Kind::Secondary,
                    Some(Message::SetupAssistant),
                    Some(Length::Fill),
                ));
            }
            sidebar = sidebar.push(actions);
        } else if self.pipeline.is_some() {
            sidebar = sidebar.push(wide_btn("准备中…", ui::Kind::Secondary, None));
        } else {
            sidebar = sidebar.push(wide_btn(
                "▶ 运行 macOS",
                ui::Kind::Primary,
                self.can_run().then_some(Message::Run),
            ));
            if self.has_template() {
                sidebar = sidebar.push(wide_btn(
                    "重置模板",
                    ui::Kind::Secondary,
                    Some(Message::ResetTemplate),
                ));
            }
        }

        sidebar = sidebar.push(section_label("运行配置"));
        sidebar = sidebar.push(self.settings_shortcut());
        sidebar = sidebar.push(section_label("环境检查"));
        sidebar = sidebar.push(self.env_checks(true));
        if let Some(controls) = self.gpu_controls() {
            sidebar = sidebar.push(controls);
        }

        let mut console = column![].spacing(10).width(Length::Fill);
        console = console.push(
            row![
                text("控制台").size(15).color(ui::TEXT),
                Space::new().width(Length::Fill),
                self.status_pill(),
                btn(
                    "全屏",
                    ui::Kind::Secondary,
                    self.display
                        .is_some()
                        .then_some(Message::ToggleVncFullscreen),
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        if !self.has_template() {
            let mut info = column![
                text("首次安装 macOS").size(12).color(ui::ACCENT),
                text("在恢复界面抹盘（APFS / GUID）并重装系统，完成后保存为模板。")
                    .size(11)
                    .color(ui::MUTED),
            ]
            .spacing(2)
            .width(Length::Fill);
            if self.setup_account().is_none() {
                info = info.push(
                    text("自动安装前请在设置中填写「首次安装账户」（用户名 / 密码）。")
                        .size(11)
                        .color(ui::YELLOW),
                );
            }
            console = console.push(
                container(
                    row![
                        info,
                        btn(
                            if self.auto_install_armed.is_some() {
                                "确认自动安装？"
                            } else {
                                "开始自动安装"
                            },
                            ui::Kind::Primary,
                            self.auto_install_available()
                                .then_some(Message::AutoInstall),
                        ),
                    ]
                    .spacing(12)
                    .align_y(Alignment::Center),
                )
                .padding([8, 12])
                .style(ui::banner),
            );
        }
        if let Some(panel) = self.download_panel() {
            console = console.push(panel);
        }
        console = console.push(self.console_view(false));

        let content = container(
            row![
                container(sidebar)
                    .width(Length::Fixed(300.0))
                    .height(Length::Fill),
                container(console).width(Length::Fill).height(Length::Fill),
            ]
            .spacing(20)
            .height(Length::Fill),
        )
        .padding([12, 24])
        .width(Length::Fill)
        .height(Length::Fill);

        column![self.top_bar(), content, self.status_bar()]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn step_state(&self) -> [bool; 3] {
        let ready = self.host_wired() && self.hw_ready() && self.smc_ready();
        let active = self.pipeline.is_some() || self.session.is_some() || self.vz_busy();
        [ready, active, self.has_template()]
    }

    fn stepper(&self) -> Element<'_, Message> {
        let [ready, active, has_template] = self.step_state();
        let running = self.session.is_some();
        let steps: [(&'static str, &'static str, StepStatus); 4] = if has_template {
            [
                ("准备", "已完成", StepStatus::Done),
                ("安装系统", "已完成", StepStatus::Done),
                ("初始化", "已完成", StepStatus::Done),
                (
                    "运行",
                    if running { "进行中" } else { "待完成" },
                    if running {
                        StepStatus::Running
                    } else {
                        StepStatus::Pending
                    },
                ),
            ]
        } else if active {
            [
                ("准备", "已完成", StepStatus::Done),
                ("安装系统", "进行中", StepStatus::Running),
                ("初始化", "待完成", StepStatus::Pending),
                ("运行", "待完成", StepStatus::Pending),
            ]
        } else if ready {
            [
                ("准备", "已完成", StepStatus::Done),
                ("安装系统", "待完成", StepStatus::Pending),
                ("初始化", "待完成", StepStatus::Pending),
                ("运行", "待完成", StepStatus::Pending),
            ]
        } else if self.probing {
            [
                ("准备", "进行中", StepStatus::Running),
                ("安装系统", "待完成", StepStatus::Pending),
                ("初始化", "待完成", StepStatus::Pending),
                ("运行", "待完成", StepStatus::Pending),
            ]
        } else {
            [
                ("准备", "待完成", StepStatus::Pending),
                ("安装系统", "待完成", StepStatus::Pending),
                ("初始化", "待完成", StepStatus::Pending),
                ("运行", "待完成", StepStatus::Pending),
            ]
        };

        let mut line = row![].align_y(Alignment::Center).spacing(0);
        for (index, (name, sub, status)) in steps.into_iter().enumerate() {
            line = line.push(step_badge(index + 1, status));
            line = line.push(
                column![
                    text(name).size(13).color(ui::TEXT),
                    text(sub).size(10).color(step_color(status)),
                ]
                .spacing(1)
                .padding([0, 8]),
            );
            if index < 3 {
                line = line.push(
                    container(Space::new())
                        .width(Length::Fixed(90.0))
                        .height(Length::Fixed(2.0))
                        .style(ui::line),
                );
            }
        }
        container(line)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .padding([6, 0])
            .into()
    }

    fn progress_card(&self) -> Element<'_, Message> {
        let hw_ready = self.hw_ready();
        let first = if hw_ready {
            StepStatus::Done
        } else if self.probing {
            StepStatus::Running
        } else {
            StepStatus::Pending
        };
        let os_state = if self.smc_ready() {
            StepStatus::Done
        } else {
            StepStatus::Pending
        };
        let has_template = self.has_template();
        let installing = if has_template {
            StepStatus::Done
        } else if self.session.is_some() || self.vz_busy() {
            StepStatus::Running
        } else {
            StepStatus::Pending
        };
        let save_state = if has_template {
            StepStatus::Done
        } else {
            StepStatus::Pending
        };

        let mut card = column![text("安装进度").size(14).color(ui::TEXT)].spacing(4);
        card = card.push(progress_row("环境检查", first));
        card = card.push(progress_row("SMC（VirtualSMC）", os_state));
        card = card.push(progress_row("安装 macOS", installing));
        card = card.push(progress_row("保存为模板", save_state));
        if let Some(panel) = self.download_panel() {
            card = card.push(panel);
        }
        card = card.push(
            container(
                column![
                    text("提示").size(11).color(ui::ACCENT),
                    text(if has_template {
                        "模板已保存：下次启动会先把系统盘恢复到模板快照，再正常引导 macOS。"
                    } else if self.is_vz() {
                        "VZ 后端会自动下载恢复镜像并安装 macOS，完成后在独立窗口中显示。"
                    } else {
                        "在恢复界面打开 Disk Utility 抹盘，退出后选择 Reinstall macOS；进入桌面后再点「保存为模板」。"
                    })
                    .size(11)
                    .color(ui::MUTED),
                ]
                .spacing(3),
            )
            .padding(10)
            .style(ui::subtle)
            .width(Length::Fill),
        );
        let issues = self.hw_issues();
        if !issues.is_empty() {
            card = card.push(
                text(format!("需要处理：{}", issues.join("；")))
                    .size(11)
                    .color(ui::YELLOW),
            );
        }
        container(card)
            .padding(16)
            .style(ui::card)
            .width(Length::Fixed(380.0))
            .height(Length::Fill)
            .into()
    }

    fn view_onboarding(&self) -> Element<'_, Message> {
        let steps: &[&str] = if self.is_vz() {
            &[
                "点击「运行 macOS」：Idunn 会下载适合本机的 macOS 恢复镜像（IPSW），自动创建虚拟磁盘并安装系统。",
                "安装完成后 macOS 显示在独立窗口中；VZ 后端无需 Apple SMC 密钥。",
                "以后再次运行会直接启动已安装系统；需要重装时点底部「重新安装（VZ）」。",
                "在 macOS 内完成 Setup Assistant 并创建账户。",
            ]
        } else {
            &[
                "确认环境就绪：Linux 需要 KVM、QEMU、OVMF 与约 80GB 磁盘空间。",
                "默认由 OpenCore VirtualSMC 提供 SMC，无需填写 Apple SMC 密钥；仅兼容模式需要自备 OSK（IDUNN_QEMU_APPLESMC=1）。",
                "点击「运行 macOS」，在恢复界面打开 Disk Utility 抹掉磁盘并选择 Reinstall macOS，完成后完成系统设置。",
                "进入桌面后点「保存为模板」，以后启动会直接回到已安装的系统。",
            ]
        };
        let mut list = column![].spacing(8);
        for (index, line) in steps.iter().enumerate() {
            list = list.push(
                row![
                    text(format!("{}.", index + 1))
                        .size(12)
                        .color(ui::ACCENT)
                        .width(26),
                    text(*line).size(12).color(ui::MUTED),
                ]
                .align_y(Alignment::Center),
            );
        }
        let card = container(
            column![
                text("欢迎使用 Idunn").size(22).color(ui::TEXT),
                text("一台可重复使用的 macOS 虚拟机，从首次安装到一键启动。")
                    .size(12)
                    .color(ui::MUTED),
                list,
                container(
                    column![
                        text("提示").size(11).color(ui::ACCENT),
                        text("顶部可在控制台 / 向导 / 仪表盘之间切换；需要帮助时可在高级设置里「导出诊断」。")
                            .size(11)
                            .color(ui::MUTED),
                    ]
                    .spacing(3),
                )
                .padding(10)
                .style(ui::subtle)
                .width(Length::Fill),
                row![
                    Space::new().width(Length::Fill),
                    btn(
                        "开始使用",
                        ui::Kind::Primary,
                        Some(Message::DismissOnboarding),
                    ),
                ],
            ]
            .spacing(12),
        )
        .padding(24)
        .width(Length::Fixed(760.0))
        .style(ui::card);
        column![
            self.top_bar(),
            container(
                container(card)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .padding(24)
            .width(Length::Fill)
            .height(Length::Fill),
            self.status_bar(),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_wizard(&self) -> Element<'_, Message> {
        let body: Element<'_, Message> = responsive(move |size: iced::Size| {
            let grid_height = (size.height - 200.0).clamp(360.0, 1400.0);
            scrollable(self.wizard_body(grid_height))
                .height(Length::Fill)
                .width(Length::Fill)
                .into()
        })
        .into();
        column![
            self.top_bar(),
            container(body).height(Length::Fill).width(Length::Fill),
            self.bottom_bar(),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn wizard_body(&self, grid_height: f32) -> Element<'_, Message> {
        let target_name = self.target.map(|target| target.name).unwrap_or("macOS");
        let (heading, lead) = if self.has_template() {
            (
                format!("{target_name} 已就绪"),
                "模板已保存：点击「运行 macOS」会直接从模板恢复。".to_string(),
            )
        } else {
            (
                format!("首次安装 {target_name}"),
                "Idunn 会自动准备固件与磁盘，你只需在安装向导中确认。".to_string(),
            )
        };

        let grid = row![self.console_view(false), self.progress_card()]
            .spacing(16)
            .height(Length::Fixed(grid_height));

        let advanced = column![
            row![
                text("设置").size(13).color(ui::TEXT),
                text(self.settings_summary_text()).size(12).color(ui::FAINT),
                Space::new().width(Length::Fill),
                btn(
                    "设置中心",
                    ui::Kind::Secondary,
                    Some(Message::OpenPanel(PanelSection::Settings))
                ),
                btn(
                    "导出诊断",
                    ui::Kind::Secondary,
                    Some(Message::ExportDiagnostics),
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
        ]
        .spacing(8);

        let heading_row = row![
            column![
                text(heading).size(22).color(ui::TEXT),
                text(lead).size(13).color(ui::MUTED),
            ]
            .spacing(4)
            .width(Length::Fill),
            btn(
                "全屏 macOS",
                ui::Kind::Secondary,
                self.display
                    .is_some()
                    .then_some(Message::ToggleVncFullscreen),
            ),
        ]
        .spacing(12)
        .align_y(Alignment::End);
        let mut inner = column![heading_row, grid].spacing(8);
        inner = inner.push(container(advanced).padding(14).style(ui::card));
        let inner = container(inner).width(Length::Fill).max_width(2200.0);

        column![
            self.stepper(),
            container(inner).width(Length::Fill).center_x(Length::Fill),
        ]
        .spacing(10)
        .padding([8, 32])
        .into()
    }

    fn view_dashboard(&self) -> Element<'_, Message> {
        let platform = self.platform.label();
        let host_sub = match &self.hardware {
            Some(hw) => format!("{:.1} GB 内存", hw.mem_gb),
            None if self.probing => "检查中…".to_string(),
            None => "未检查".to_string(),
        };
        let (target_value, target_sub) = match self.target {
            Some(target) => (
                target.name.to_string(),
                format!("{} · 80 GB 磁盘", target.arch.label()),
            ),
            None => ("无可用目标".to_string(), String::new()),
        };
        let (session_label, session_color, session_sub) = if self.session.is_some() {
            (
                "运行中",
                ui::GREEN,
                self.display
                    .as_ref()
                    .filter(|display| display.width > 0)
                    .map(|display| format!("{} × {}", display.width, display.height))
                    .unwrap_or_else(|| "VNC 已连接".to_string()),
            )
        } else if self.pipeline.is_some() {
            ("准备中", ui::YELLOW, "正在准备虚拟机".to_string())
        } else {
            ("已停止", ui::FAINT, "尚未启动".to_string())
        };

        let stats = row![
            stat_card("宿主", platform, host_sub, None),
            stat_card("目标", target_value, target_sub, None),
            stat_card(
                "会话",
                session_label.to_string(),
                session_sub,
                Some(session_color)
            ),
        ]
        .spacing(14);

        let mut console_column = column![
            row![
                text("控制台").size(15).color(ui::TEXT),
                Space::new().width(Length::Fill),
                chip(match self.display.as_ref() {
                    Some(display) if display.width > 0 =>
                        format!("{} × {}", display.width, display.height),
                    _ => "VNC".to_string(),
                }),
                btn(
                    "全屏",
                    ui::Kind::Secondary,
                    self.display
                        .is_some()
                        .then_some(Message::ToggleVncFullscreen),
                ),
            ]
            .align_y(Alignment::Center)
            .spacing(8)
        ]
        .spacing(10);
        if let Some(panel) = self.download_panel() {
            console_column = console_column.push(panel);
        }
        console_column = console_column.push(self.console_view(false));
        let console_card = container(console_column)
            .padding(12)
            .style(ui::card)
            .width(Length::Fill)
            .height(Length::Fill);

        let inspector = container(
            column![
                row![
                    tab_button(
                        "环境",
                        InspectorTab::Env,
                        self.inspector_tab == InspectorTab::Env
                    ),
                    tab_button(
                        "参数",
                        InspectorTab::Params,
                        self.inspector_tab == InspectorTab::Params
                    ),
                    tab_button(
                        "帮助",
                        InspectorTab::Help,
                        self.inspector_tab == InspectorTab::Help
                    ),
                ]
                .spacing(22)
                .align_y(Alignment::End),
                hline(),
                scrollable(self.inspector_panel()).height(Length::Fill),
            ]
            .spacing(10),
        )
        .padding(14)
        .style(ui::card)
        .width(Length::Fixed(420.0))
        .height(Length::Fill);

        let main = row![console_card, inspector]
            .spacing(16)
            .height(Length::Fill);

        column![
            self.top_bar(),
            container(column![stats, main].spacing(14))
                .padding([12, 24])
                .width(Length::Fill)
                .height(Length::Fill),
            self.bottom_bar(),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn inspector_panel(&self) -> Element<'_, Message> {
        let mut panel = column![].spacing(6).width(Length::Fill);
        match self.inspector_tab {
            InspectorTab::Env => {
                panel = panel.push(self.env_checks(false));
                if let Some(controls) = self.gpu_controls() {
                    panel = panel.push(controls);
                }
            }
            InspectorTab::Params => {
                panel = panel.push(self.settings_shortcut());
                let has_template = self.has_template();
                let mut template_actions = row![].spacing(8);
                if self.session.is_some() {
                    template_actions = template_actions.push(btn(
                        "保存为模板",
                        ui::Kind::Primary,
                        Some(Message::SaveTemplate),
                    ));
                } else if self.pipeline.is_none() && has_template {
                    template_actions = template_actions.push(btn(
                        "重置模板",
                        ui::Kind::Secondary,
                        Some(Message::ResetTemplate),
                    ));
                }
                panel = panel.push(
                    container(
                        row![
                            column![
                                text("模板").size(12).color(ui::TEXT),
                                text(if has_template {
                                    "已保存安装模板"
                                } else {
                                    "尚未保存安装模板"
                                })
                                .size(11)
                                .color(ui::FAINT),
                            ]
                            .spacing(2)
                            .width(Length::Fill),
                            template_actions,
                        ]
                        .align_y(Alignment::Center)
                        .spacing(8),
                    )
                    .padding(10)
                    .style(ui::subtle)
                    .width(Length::Fill),
                );
            }
            InspectorTab::Help => {
                panel = panel.push(help_text(
                    "首次安装",
                    "在恢复界面打开 Disk Utility 抹盘（APFS / GUID），退出后选择 Reinstall macOS，按向导确认后等待安装。",
                ));
                panel = panel.push(help_text(
                    "保存模板",
                    "进入 macOS 桌面后点击「保存为模板」，下次启动直接从模板恢复。",
                ));
                panel = panel.push(help_text(
                    "键盘 / 鼠标",
                    "先点击画面获得焦点，然后直接输入；滚轮用于滚动。",
                ));
            }
        }
        panel.into()
    }
}

/// A raster image that forces the renderer to finish uploading the image before
/// drawing it. iced's wgpu backend uploads decoded images larger than 2MB
/// asynchronously; replacing the Handle every VNC frame before that upload
/// completes causes the picture to flicker (iced#3381). `load_image()` blocks
/// until the texture is ready, while small/fallback renderers stay cheap.
struct SyncImage {
    handle: image::Handle,
    width: Length,
    height: Length,
    content_fit: iced::ContentFit,
    /// Keeps the current GPU texture alive between frames.
    allocation: Arc<Mutex<Option<iced::advanced::image::Allocation>>>,
}

impl<Message, Theme, Renderer> iced::advanced::widget::Widget<Message, Theme, Renderer>
    for SyncImage
where
    Renderer: iced::advanced::image::Renderer<Handle = image::Handle>,
{
    fn size(&self) -> iced::Size<Length> {
        iced::Size::new(self.width, self.height)
    }

    fn layout(
        &mut self,
        _tree: &mut iced::advanced::widget::Tree,
        renderer: &Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        image::layout(
            renderer,
            limits,
            &self.handle,
            self.width,
            self.height,
            None,
            self.content_fit,
            Default::default(),
            false,
        )
    }

    fn draw(
        &self,
        _tree: &iced::advanced::widget::Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        _cursor: iced::mouse::Cursor,
        _viewport: &iced::Rectangle,
    ) {
        // Synchronous upload for >2MB images; hold the allocation in the app
        // so the renderer keeps the texture instead of trimming and
        // re-uploading the same frame on every redraw.
        if let Ok(allocation) = iced::advanced::image::Renderer::load_image(renderer, &self.handle)
            && let Ok(mut current) = self.allocation.lock()
        {
            *current = Some(allocation);
        }
        image::draw(
            renderer,
            layout,
            &self.handle,
            None,
            Default::default(),
            self.content_fit,
            Default::default(),
            Default::default(),
            1.0,
            1.0,
        );
    }
}

impl<'a, Message, Theme, Renderer> From<SyncImage> for iced::Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::image::Renderer<Handle = image::Handle>,
{
    fn from(widget: SyncImage) -> Self {
        iced::Element::new(widget)
    }
}

/// Plain text action used in the top and bottom bars: no background or border,
/// label color conveys danger/primary/muted/disabled, click still runs `message`.
fn text_action(
    label: impl Into<String>,
    color: Color,
    message: Option<Message>,
) -> Element<'static, Message> {
    let mut widget = button(text(label.into()).size(13).color(color))
        .padding([5, 8])
        .style(ui::plain_button);
    if let Some(message) = message {
        widget = widget.on_press(message);
    }
    widget.into()
}

fn btn(
    label: impl Into<String>,
    kind: ui::Kind,
    message: Option<Message>,
) -> Element<'static, Message> {
    btn_width(label, kind, message, None)
}

fn btn_width(
    label: impl Into<String>,
    kind: ui::Kind,
    message: Option<Message>,
    width: Option<Length>,
) -> Element<'static, Message> {
    // Keep a fixed height and center the label box on both axes inside the
    // button. Relying on symmetric padding alone left the glyph line box
    // visibly lower than the button center (worse in CJK labels).
    let content: Element<'static, Message> = container(text(label.into()).size(13))
        .width(if width.is_some() {
            Length::Fill
        } else {
            Length::Shrink
        })
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into();
    let mut widget = button(content)
        .height(Length::Fixed(26.0))
        .padding([0, 13])
        .style(ui::button_style(kind));
    if let Some(width) = width {
        widget = widget.width(width);
    }
    if let Some(message) = message {
        widget = widget.on_press(message);
    }
    widget.into()
}

fn wide_btn(
    label: impl Into<String>,
    kind: ui::Kind,
    message: Option<Message>,
) -> Element<'static, Message> {
    let content = container(text(label.into()).size(15))
        .width(Length::Fill)
        .align_x(Alignment::Center);
    let mut widget = button(content)
        .padding([10, 14])
        .width(Length::Fill)
        .style(ui::button_style(kind));
    if let Some(message) = message {
        widget = widget.on_press(message);
    }
    widget.into()
}

fn window_button(glyph: &'static str, message: Message, danger: bool) -> Element<'static, Message> {
    button(text(glyph).size(13).color(ui::MUTED))
        .padding([4, 9])
        .on_press(message)
        .style(ui::window_button(danger))
        .into()
}

fn chip(value: impl Into<String>) -> Element<'static, Message> {
    container(text(value.into()).size(11).color(ui::MUTED))
        .padding([2, 9])
        .style(ui::chip)
        .into()
}

fn logo_badge() -> Element<'static, Message> {
    container(text("I").size(14).color(ui::ON_ACCENT))
        .padding([2, 8])
        .style(ui::logo)
        .into()
}

fn section_label(value: &'static str) -> Element<'static, Message> {
    row![
        container(Space::new())
            .width(Length::Fixed(3.0))
            .height(Length::Fixed(12.0))
            .style(ui::accent_line),
        text(value).size(12).color(ui::MUTED),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
    .into()
}

fn hline<'a>() -> Element<'a, Message> {
    container(Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(ui::line)
        .into()
}

fn dot(color: Color) -> Element<'static, Message> {
    container(Space::new())
        .width(Length::Fixed(10.0))
        .height(Length::Fixed(10.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            border: Border {
                radius: 5.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn env_line(
    symbol: &'static str,
    color: Color,
    name: &'static str,
    value: impl Into<String>,
) -> Element<'static, Message> {
    row![
        text(symbol)
            .size(12)
            .color(color)
            .width(Length::Fixed(14.0)),
        text(name).size(12).color(ui::TEXT),
        Space::new().width(Length::Fill),
        text(value.into()).size(12).color(ui::MUTED),
    ]
    .align_y(Alignment::Center)
    .spacing(4)
    .into()
}

fn config_row<'a>(name: &'a str, control: Element<'a, Message>) -> Element<'a, Message> {
    row![
        text(name).size(12).color(ui::MUTED),
        Space::new().width(Length::Fill),
        control,
    ]
    .align_y(Alignment::Center)
    .into()
}

fn progress_row(label: &'static str, status: StepStatus) -> Element<'static, Message> {
    let (symbol, color, status_text) = match status {
        StepStatus::Done => ("✓", ui::GREEN, "已完成"),
        StepStatus::Running => ("●", ui::ACCENT, "进行中"),
        StepStatus::Pending => ("○", ui::FAINT, "待完成"),
    };
    row![
        text(symbol)
            .size(12)
            .color(color)
            .width(Length::Fixed(14.0)),
        text(label)
            .size(12)
            .color(if status == StepStatus::Pending {
                ui::FAINT
            } else {
                ui::TEXT
            }),
        Space::new().width(Length::Fill),
        text(status_text).size(10).color(color),
    ]
    .align_y(Alignment::Center)
    .into()
}

fn step_color(status: StepStatus) -> Color {
    match status {
        StepStatus::Done => ui::GREEN,
        StepStatus::Running => ui::ACCENT,
        StepStatus::Pending => ui::FAINT,
    }
}

fn step_badge<'a>(number: usize, status: StepStatus) -> Element<'a, Message> {
    let (background, foreground) = match status {
        StepStatus::Done => (ui::GREEN, ui::WHITE),
        StepStatus::Running => (ui::ACCENT, ui::ON_ACCENT),
        StepStatus::Pending => (ui::PANEL2, ui::FAINT),
    };
    let value = if status == StepStatus::Done {
        "✓".to_string()
    } else {
        number.to_string()
    };
    container(text(value).size(13).color(foreground))
        .width(Length::Fixed(30.0))
        .height(Length::Fixed(30.0))
        .center_x(Length::Fixed(30.0))
        .center_y(Length::Fixed(30.0))
        .style(move |_| container::Style {
            background: Some(Background::Color(background)),
            border: Border {
                radius: 15.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

fn tab_button<'a>(label: &'a str, tab: InspectorTab, active: bool) -> Element<'a, Message> {
    let mut column_ = column![
        button(
            text(label)
                .size(13)
                .color(if active { ui::TEXT } else { ui::MUTED })
        )
        .on_press(Message::SetTab(tab))
        .padding([3, 0])
        .style(ui::tab_button)
    ]
    .spacing(4)
    .width(Length::Shrink);
    if active {
        let underline = 13.0 * label.chars().count() as f32;
        column_ = column_.push(
            container(Space::new())
                .height(Length::Fixed(2.0))
                .width(Length::Fixed(underline))
                .style(ui::accent_line),
        );
    }
    column_.into()
}

fn stat_card<'a>(
    title: &'a str,
    value: String,
    sub: String,
    dot_color: Option<Color>,
) -> Element<'a, Message> {
    let mut value_row = row![].align_y(Alignment::Center).spacing(8);
    if let Some(color) = dot_color {
        value_row = value_row.push(dot(color));
    }
    value_row = value_row.push(text(value).size(16).color(ui::TEXT));
    value_row = value_row.push(Space::new().width(Length::Fill));
    value_row = value_row.push(text(sub).size(11).color(ui::FAINT));
    container(column![text(title).size(11).color(ui::FAINT), value_row].spacing(4))
        .padding(12)
        .style(ui::card)
        .width(Length::Fill)
        .height(Length::Fixed(72.0))
        .into()
}

fn help_text<'a>(title: &'a str, body: &'a str) -> Element<'a, Message> {
    column![
        text(title).size(12).color(ui::TEXT),
        text(body).size(11).color(ui::MUTED),
    ]
    .spacing(3)
    .into()
}

mod ui {
    use iced::widget::{button, container, progress_bar};
    use iced::{Background, Border, Color, Shadow, Theme};

    // Industrial-tech palette: gunmetal surfaces, warm white text, signal yellow accent.
    pub const BG: Color = Color::from_rgb(0.047, 0.050, 0.055);
    pub const TOP: Color = Color::from_rgb(0.067, 0.075, 0.082);
    pub const PANEL: Color = Color::from_rgb(0.086, 0.094, 0.102);
    pub const PANEL2: Color = Color::from_rgb(0.118, 0.129, 0.141);
    pub const BORDER: Color = Color::from_rgb(0.180, 0.196, 0.212);
    pub const TEXT: Color = Color::from_rgb(0.929, 0.922, 0.878);
    pub const MUTED: Color = Color::from_rgb(0.702, 0.694, 0.651);
    pub const FAINT: Color = Color::from_rgb(0.482, 0.490, 0.455);
    pub const ACCENT: Color = Color::from_rgb(0.961, 0.769, 0.000);
    pub const ACCENT_HOVER: Color = Color::from_rgb(1.000, 0.847, 0.302);
    pub const ACCENT_PRESSED: Color = Color::from_rgb(0.812, 0.659, 0.000);
    pub const ON_ACCENT: Color = Color::from_rgb(0.078, 0.078, 0.071);
    pub const GREEN: Color = Color::from_rgb(0.486, 0.702, 0.290);
    pub const YELLOW: Color = Color::from_rgb(1.000, 0.655, 0.157);
    pub const RED: Color = Color::from_rgb(0.937, 0.286, 0.302);
    pub const WHITE: Color = Color::from_rgb(1.0, 1.0, 1.0);
    pub const CONSOLE: Color = Color::from_rgb(0.039, 0.043, 0.047);

    pub fn app(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(BG)),
            ..Default::default()
        }
    }

    pub fn bar(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(TOP)),
            ..Default::default()
        }
    }

    pub fn card(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(PANEL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn console(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(CONSOLE)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn chip(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(MUTED),
            background: Some(Background::Color(PANEL2)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 4.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn logo(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(ON_ACCENT),
            background: Some(Background::Color(ACCENT)),
            border: Border {
                radius: 4.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub fn line(_: &Theme) -> container::Style {
        container::Style {
            background: Some(Background::Color(BORDER)),
            ..Default::default()
        }
    }

    pub fn accent_line(_: &Theme) -> container::Style {
        container::Style {
            background: Some(Background::Color(ACCENT)),
            ..Default::default()
        }
    }

    pub fn pill(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(MUTED),
            background: Some(Background::Color(PANEL2)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 12.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn subtle(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(PANEL2)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn sidebar(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(PANEL)),
            border: Border {
                color: BORDER,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        }
    }

    pub fn invisible(_: &Theme) -> container::Style {
        container::Style::default()
    }

    /// Sidebar navigation item: a soft accent tint and left bar when active,
    /// otherwise transparent with a subtle hover surface. No yellow fill.
    pub fn nav(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| {
            use button::Status::{Disabled, Hovered, Pressed};
            let transparent = Color::from_rgba(0.0, 0.0, 0.0, 0.0);
            let (background, text_color, border_color) = if active {
                (
                    Color::from_rgba(0.961, 0.769, 0.0, 0.12),
                    TEXT,
                    Color::from_rgba(0.961, 0.769, 0.0, 0.30),
                )
            } else {
                match status {
                    Hovered | Pressed => (PANEL2, TEXT, BORDER),
                    Disabled => (transparent, FAINT, transparent),
                    _ => (transparent, MUTED, transparent),
                }
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: Border {
                    color: border_color,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            }
        }
    }

    /// Plain text button used by the layout switcher: no background, border or
    /// selected fill; the label color alone marks the active layout.
    pub fn plain_button(_: &Theme, _: button::Status) -> button::Style {
        button::Style {
            background: None,
            text_color: TEXT,
            border: Border::default(),
            shadow: Shadow::default(),
            snap: true,
        }
    }

    pub fn banner(_: &Theme) -> container::Style {
        container::Style {
            text_color: Some(TEXT),
            background: Some(Background::Color(Color::from_rgb(0.110, 0.098, 0.047))),
            border: Border {
                color: Color::from_rgb(0.369, 0.310, 0.094),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Primary,
        Secondary,
        Danger,
        /// Highlighted segment (e.g. active panel button); stays accented even when not clickable.
        Selected,
    }

    pub fn button_style(kind: Kind) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| {
            use button::Status::{Active, Disabled, Hovered, Pressed};
            let (background, text_color, border_color) = match (kind, status) {
                (Kind::Selected, _) => (ACCENT, ON_ACCENT, ACCENT),
                (Kind::Primary, Disabled) => (PANEL2, FAINT, BORDER),
                (Kind::Primary, Hovered) => (ACCENT_HOVER, ON_ACCENT, ACCENT_HOVER),
                (Kind::Primary, Pressed) => (ACCENT_PRESSED, ON_ACCENT, ACCENT_PRESSED),
                (Kind::Primary, Active) => (ACCENT, ON_ACCENT, ACCENT),
                (Kind::Danger, Disabled) => (PANEL2, FAINT, BORDER),
                (Kind::Danger, Hovered) | (Kind::Danger, Pressed) => {
                    (Color::from_rgb(0.29, 0.16, 0.17), RED, RED)
                }
                (Kind::Danger, Active) => (Color::from_rgb(0.227, 0.133, 0.141), RED, RED),
                (Kind::Secondary, Disabled) => (PANEL2, FAINT, BORDER),
                (Kind::Secondary, Hovered) | (Kind::Secondary, Pressed) => {
                    (Color::from_rgb(0.227, 0.239, 0.263), TEXT, BORDER)
                }
                (Kind::Secondary, Active) => (PANEL2, MUTED, BORDER),
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: Border {
                    color: border_color,
                    width: 1.0,
                    radius: 5.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            }
        }
    }

    pub fn progress(_: &Theme) -> progress_bar::Style {
        progress_bar::Style {
            background: Background::Color(PANEL2),
            bar: Background::Color(ACCENT),
            border: Border {
                radius: 3.0.into(),
                ..Default::default()
            },
        }
    }

    pub fn window_button(danger: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
        move |_, status| {
            use button::Status::{Disabled, Hovered, Pressed};
            let transparent = Color::from_rgba(0.0, 0.0, 0.0, 0.0);
            let (background, text_color) = if danger {
                match status {
                    Hovered | Pressed => (Color::from_rgb(0.91, 0.16, 0.16), WHITE),
                    _ => (transparent, MUTED),
                }
            } else {
                match status {
                    Hovered | Pressed => (PANEL2, TEXT),
                    Disabled => (transparent, FAINT),
                    _ => (transparent, MUTED),
                }
            };
            button::Style {
                background: Some(Background::Color(background)),
                text_color,
                border: Border {
                    radius: 4.0.into(),
                    ..Default::default()
                },
                shadow: Shadow::default(),
                snap: true,
            }
        }
    }

    pub fn tab_button(_: &Theme, _: button::Status) -> button::Style {
        button::Style {
            background: None,
            text_color: MUTED,
            border: Border::default(),
            shadow: Shadow::default(),
            snap: true,
        }
    }
}

fn progress_text(progress: &PipelineState) -> String {
    let mut text = match progress.total {
        Some(total) if total > 0 => format!(
            "{}（{} / {}）",
            progress.stage,
            format_bytes(progress.downloaded),
            format_bytes(total)
        ),
        _ => progress.stage.clone(),
    };
    if progress.speed_bps > 0.0 {
        text.push_str(&format!(" · {}/s", format_bytes(progress.speed_bps as u64)));
    }
    if let Some(eta) = progress.eta {
        text.push_str(&format!(" · 剩余约 {}", format_duration(eta)));
    }
    text
}

/// Applies a check result only when the UI is still waiting on a check (so an
/// old background result cannot overwrite a later download/apply state).
fn store_update_result(shared: &Arc<Mutex<UpdateUiState>>, result: Result<CheckOutcome, String>) {
    let mut state = shared.lock().unwrap();
    if !matches!(&*state, UpdateUiState::Checking) {
        return;
    }
    *state = match result {
        Ok(CheckOutcome::UpToDate { latest, .. }) => UpdateUiState::UpToDate { latest },
        Ok(CheckOutcome::Available(info)) => UpdateUiState::Available { info },
        Err(message) => UpdateUiState::Error { message },
    };
}

/// Formats a byte count for download readouts ("512 B", "12.3 MB", "1.20 GB").
fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * KB;
    const GB: f64 = 1024.0 * MB;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.2} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    if seconds >= 3600 {
        format!("{} 小时 {} 分", seconds / 3600, (seconds % 3600) / 60)
    } else if seconds >= 60 {
        format!("{} 分 {} 秒", seconds / 60, seconds % 60)
    } else {
        format!("{} 秒", seconds)
    }
}

/// RFB wheel button bits for a scroll delta: positive y scrolls up (button 4,
/// bit 8), negative y down (button 5, bit 16), positive x right (button 7,
/// bit 64), negative x left (button 6, bit 32).
fn wheel_bits(x: f32, y: f32) -> u8 {
    let mut bits = 0;
    if y > 0.0 {
        bits |= 8;
    } else if y < 0.0 {
        bits |= 16;
    }
    if x > 0.0 {
        bits |= 64;
    } else if x < 0.0 {
        bits |= 32;
    }
    bits
}

/// Setup Assistant automation is offered only on a light screen (Setup
/// Assistant cards are light; recovery/installer screens are dark) of an
/// untemplated VM that has a pending phase marker and no script running.
fn setup_available_state(
    phase: Option<u8>,
    session: bool,
    template_exists: bool,
    auto_install_busy: bool,
    setup_running: bool,
    dark_ratio: f32,
    resolution_matches: bool,
) -> bool {
    session
        && !template_exists
        && phase.is_some()
        && !auto_install_busy
        && !setup_running
        && dark_ratio <= 0.4
        && resolution_matches
}

/// Inputs for deciding whether the pending Setup Assistant phase runs on its
/// own. Kept as a free function so the gating logic is unit-testable.
struct AutoSetupState {
    auto_flow: bool,
    auto_install_done: bool,
    phase: Option<u8>,
    session: bool,
    template_exists: bool,
    busy: bool,
    setup_running: bool,
    credentials: bool,
    screen_ready: bool,
}

fn auto_setup_phase_due(state: AutoSetupState) -> Option<u8> {
    (state.auto_flow
        && state.auto_install_done
        && state.session
        && !state.template_exists
        && !state.busy
        && !state.setup_running
        && state.credentials
        && state.screen_ready)
        .then_some(state.phase)
        .flatten()
}

fn no_target_status(platform: &Platform) -> String {
    if platform.hypervisor == idunn_core::platform::Hypervisor::None
        && matches!(platform.os, Os::Linux | Os::Windows | Os::MacOs)
    {
        match platform.os {
            Os::Linux => "未检测到 KVM：请确认 CPU 虚拟化已开启且 /dev/kvm 可用".to_string(),
            Os::Windows => "未检测到 WHPX：请在 Windows 功能中启用 Hypervisor Platform".to_string(),
            Os::MacOs => "当前 macOS 未提供 Hypervisor.framework (HVF)".to_string(),
            _ => unreachable!(),
        }
    } else {
        format!(
            "当前平台（{}）暂无可用后端，已列入路线图。",
            platform.label()
        )
    }
}

fn host_platform_wired(platform: &Platform) -> bool {
    matches!(platform.os, Os::Linux | Os::Windows) || platform.backend().is_some()
}

fn startup_is_installed(has_template: bool, setup_complete: bool, vz_installed: bool) -> bool {
    has_template || setup_complete || vz_installed
}

/// BaseSystem recovery media is needed only before an installed system exists.
/// With a saved template or completed Setup Assistant automation, MacHDD is
/// bootable on its own and the recovery volume would only compete for the
/// default OpenCore entry.
fn include_recovery_media(has_template: bool, setup_complete: bool) -> bool {
    !(has_template || setup_complete)
}
fn select_install_assistant_iso(
    has_template: bool,
    setup_complete: bool,
    explicit: Option<std::path::PathBuf>,
    vm_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
    let explicit = explicit.filter(|path| path.is_file());
    let local = (!(has_template || setup_complete))
        .then(|| idunn_core::offline::default_iso_path(vm_dir))
        .filter(|path| path.is_file());
    explicit.or(local)
}

fn should_build_offline_iso(
    has_template: bool,
    setup_complete: bool,
    explicit_iso: bool,
    iso_exists: bool,
) -> bool {
    !has_template && !setup_complete && !explicit_iso && !iso_exists
}

/// A first template may only be saved on a light screen (login/desktop);
/// recovery and installer screens are nearly black. Updating an existing
/// template stays allowed regardless of wallpaper brightness, but never while
/// the experimental install script is typing.
fn template_save_allowed(template_exists: bool, dark_ratio: f32, auto_install_busy: bool) -> bool {
    if auto_install_busy {
        return false;
    }
    template_exists || dark_ratio <= 0.6
}

/// Fraction of sampled RGBA pixels whose luminance is below ~60/255. Recovery
/// and installer screens are almost entirely dark; login, Setup Assistant and
/// desktop screens are light.
fn dark_fraction(pixels: &[u8], width: u16, height: u16) -> f32 {
    let width = usize::from(width);
    let height = usize::from(height);
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return 0.0;
    }
    let step = (width.max(height) / 64).max(1);
    let mut total = 0u32;
    let mut dark = 0u32;
    let mut y = 0;
    while y < height {
        let mut x = 0;
        while x < width {
            let index = (y * width + x) * 4;
            let luminance = (pixels[index] as u32 * 3
                + pixels[index + 1] as u32 * 6
                + pixels[index + 2] as u32)
                / 10;
            if luminance < 60 {
                dark += 1;
            }
            total += 1;
            x += step;
        }
        y += step;
    }
    if total == 0 {
        0.0
    } else {
        dark as f32 / total as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyStroke {
    keysym: u32,
    shift: bool,
}

const MAX_PASTE_CHARS: usize = 2000;

/// US-layout keystrokes for a printable ASCII character.
fn ascii_key(ch: char) -> (u32, bool) {
    if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
        return (ch as u32, false);
    }
    if ch.is_ascii_uppercase() {
        return (ch.to_ascii_lowercase() as u32, true);
    }
    let base = match ch {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        other => return (other as u32, false),
    };
    (base as u32, true)
}

/// Turns text into keystrokes for the guest: printable ASCII, newline and tab
/// are typed; other characters are skipped. Returns the strokes and the number
/// of skipped characters.
fn text_key_strokes(text: &str) -> (Vec<KeyStroke>, usize) {
    let mut strokes = Vec::new();
    let mut skipped = 0usize;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if strokes.len() >= MAX_PASTE_CHARS {
            skipped += 1 + chars.count();
            break;
        }
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                strokes.push(KeyStroke {
                    keysym: 0xff0d,
                    shift: false,
                });
            }
            '\n' => strokes.push(KeyStroke {
                keysym: 0xff0d,
                shift: false,
            }),
            '\t' => strokes.push(KeyStroke {
                keysym: 0xff09,
                shift: false,
            }),
            ' '..='~' => {
                let (keysym, shift) = ascii_key(ch);
                strokes.push(KeyStroke { keysym, shift });
            }
            _ => skipped += 1,
        }
    }
    (strokes, skipped)
}

struct SetupVncHost {
    input: Arc<Mutex<Option<VncInput>>>,
    ok: Arc<AtomicBool>,
}

impl setup_script::SetupHost for SetupVncHost {
    fn pointer(&mut self, x: u16, y: u16, buttons: u8) {
        let mut guard = self.input.lock().unwrap();
        match guard.as_mut() {
            Some(vnc) => {
                if vnc.pointer(x, y, buttons).is_err() {
                    self.ok.store(false, Ordering::Relaxed);
                }
            }
            None => {
                self.ok.store(false, Ordering::Relaxed);
            }
        }
    }

    fn type_text(&mut self, text: &str) {
        if self.input.lock().unwrap().is_none() {
            self.ok.store(false, Ordering::Relaxed);
            return;
        }
        let (strokes, _) = text_key_strokes(text);
        type_text_strokes(&self.input, &strokes);
    }

    fn wait(&mut self, wait_ms: u64) {
        std::thread::sleep(Duration::from_millis(wait_ms));
    }
}

fn type_text_strokes(input: &Arc<Mutex<Option<VncInput>>>, strokes: &[KeyStroke]) {
    for stroke in strokes {
        {
            let mut guard = input.lock().unwrap();
            let Some(vnc) = guard.as_mut() else {
                return;
            };
            if stroke.shift {
                let _ = vnc.key(0xffe1, true);
            }
            let _ = vnc.key(stroke.keysym, true);
            let _ = vnc.key(stroke.keysym, false);
            if stroke.shift {
                let _ = vnc.key(0xffe1, false);
            }
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Fraction of cells that must change brightness for a `ScreenChange` wait.
const SCREEN_CHANGE_THRESHOLD: u8 = 10;
const SCREEN_CHANGE_FRACTION: f32 = 0.001;

/// Moves the VNC pointer without pressing any button.
fn pointer_move(input: &Arc<Mutex<Option<VncInput>>>, x: u16, y: u16) -> Result<(), String> {
    let mut guard = input.lock().unwrap();
    let Some(vnc) = guard.as_mut() else {
        return Err("虚拟机输入不可用".to_string());
    };
    vnc.pointer(x, y, 0)
        .map_err(|error| format!("移动指针失败：{error}"))
}

/// Sends one scripted click (move + press/release, `count` times).
fn perform_click(
    click: &install_script::Click,
    input: &Arc<Mutex<Option<VncInput>>>,
) -> Result<(), String> {
    for _ in 0..click.count {
        for (mask, delay_ms) in [(0u8, 60u64), (1, 60), (0, 0)] {
            {
                let mut guard = input.lock().unwrap();
                let Some(vnc) = guard.as_mut() else {
                    return Err("虚拟机输入不可用".to_string());
                };
                vnc.pointer(click.x, click.y, mask)
                    .map_err(|error| format!("发送点击失败：{error}"))?;
            }
            if delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Copies the latest luminance grid, used as the reference for
/// `Wait::ScreenChange`.
fn snapshot_luma(frame: &Arc<Mutex<Frame>>) -> Result<screen::LumaGrid, String> {
    frame
        .lock()
        .unwrap()
        .luma
        .clone()
        .ok_or_else(|| "尚未收到虚拟机画面".to_string())
}

/// Waits until no new frame arrives for `stable`. Fails when the screen keeps
/// changing for 30 seconds (e.g. a spinner that never stops).
fn wait_until_settled(
    frame: &Arc<Mutex<Frame>>,
    input: &Arc<Mutex<Option<VncInput>>>,
    stable: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last_version = frame.lock().unwrap().version;
    let mut since = Instant::now();
    loop {
        if input.lock().unwrap().is_none() {
            return Err("虚拟机已停止".to_string());
        }
        std::thread::sleep(Duration::from_millis(120));
        let version = frame.lock().unwrap().version;
        if version != last_version {
            last_version = version;
            since = Instant::now();
        } else if since.elapsed() >= stable {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("画面持续变化，未稳定".to_string());
        }
    }
}

/// Polls the screen until the stage's precondition holds. Returns an error
/// with the wait's label after `timeout_ms`.
fn wait_for_stage(
    stage: &install_script::Stage,
    baseline: Option<&screen::LumaGrid>,
    frame: &Arc<Mutex<Frame>>,
    input: &Arc<Mutex<Option<VncInput>>>,
    timeout_ms: u64,
) -> Result<(), String> {
    use install_script::Wait;
    let start = Instant::now();

    if let Wait::Delay(ms) = stage.wait {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if input.lock().unwrap().is_none() {
                return Err("虚拟机已停止".to_string());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        return Ok(());
    }

    let probe = |grid: &screen::LumaGrid| -> bool {
        match stage.wait {
            Wait::Button { x, y } => screen::button_enabled(grid, x, y),
            Wait::DiskSelection => screen::disk_selection_visible(grid),
            Wait::RecoveryMenu => screen::recovery_menu_visible(grid),
            Wait::ScreenChange | Wait::ScreenChangeStable(_) => baseline.is_some_and(|before| {
                grid.changed_fraction(before, SCREEN_CHANGE_THRESHOLD) >= SCREEN_CHANGE_FRACTION
            }),
            Wait::Delay(_) => false,
        }
    };

    loop {
        if input.lock().unwrap().is_none() {
            return Err("虚拟机已停止".to_string());
        }
        let matched = {
            let guard = frame.lock().unwrap();
            guard.luma.as_ref().is_some_and(|grid| probe(grid))
        };
        if matched {
            match stage.wait {
                Wait::ScreenChange => {
                    // Give animations time to finish; a continuously updating
                    // progress screen (installation running) is still a valid
                    // transition, so a settle timeout is not an error here.
                    let _ = wait_until_settled(frame, input, Duration::from_millis(600));
                }
                Wait::ScreenChangeStable(ms) => {
                    let _ = wait_until_settled(frame, input, Duration::from_millis(ms));
                }
                _ => {
                    // Debounce: the control must still be visible a moment later.
                    std::thread::sleep(Duration::from_millis(150));
                    let still = frame.lock().unwrap().luma.clone();
                    if !still.as_ref().is_some_and(|grid| probe(grid)) {
                        continue;
                    }
                }
            }
            return Ok(());
        }
        if start.elapsed() >= Duration::from_millis(timeout_ms) {
            return Err(format!(
                "等待「{}」超时（{} 毫秒）",
                stage.wait.label(),
                timeout_ms
            ));
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Retry slice for one stage: if the expected screen does not appear within
/// this window, the previous click is re-issued (when the screen still looks
/// like the one before that click) and the wait continues, up to the stage's
/// overall timeout.
const STAGE_RETRY_SLICE_MS: u64 = 8_000;

/// True when the current screen is (almost) unchanged from the baseline
/// captured just before the previous click: that click had no visible effect
/// and can be safely retried.
fn screen_matches_baseline(
    baseline: Option<&screen::LumaGrid>,
    frame: &Arc<Mutex<Frame>>,
) -> bool {
    let Some(before) = baseline else {
        return false;
    };
    frame.lock().unwrap().luma.as_ref().is_some_and(|grid| {
        grid.changed_fraction(before, SCREEN_CHANGE_THRESHOLD) < 0.01
    })
}

/// Screen-aware recovery → installer automation. Each stage waits for the
/// control it is about to click (or for a page transition to settle) instead
/// of sleeping. If a step does not make progress within a short slice (e.g.
/// the click was swallowed by an animation or a user interaction), the
/// previous click is re-issued while the screen is still the same, and the
/// stage keeps waiting until its overall timeout.
fn run_install_automation(
    frame: &Arc<Mutex<Frame>>,
    input: &Arc<Mutex<Option<VncInput>>>,
) -> Result<(), String> {
    let stages = install_script::recovery_to_installer_stages();
    let mut baseline: Option<screen::LumaGrid> = None;
    for (index, stage) in stages.iter().enumerate() {
        let mut remaining_ms = stage.timeout_ms;
        loop {
            let slice_ms = remaining_ms.min(STAGE_RETRY_SLICE_MS);
            match wait_for_stage(stage, baseline.as_ref(), frame, input, slice_ms) {
                Ok(()) => break,
                Err(error) => {
                    if remaining_ms <= slice_ms || input.lock().unwrap().is_none() {
                        return Err(format!(
                            "阶段 {}（{}）失败：{error}",
                            index + 1,
                            stage.wait.label()
                        ));
                    }
                    remaining_ms -= slice_ms;
                    // Re-issue the previous click only if the screen is still
                    // the one that click was meant for; otherwise keep waiting
                    // (e.g. a slow transition is still in progress). Typed
                    // input is not retried (retyping would corrupt the shell
                    // command line).
                    let previous = index.checked_sub(1).and_then(|i| match &stages[i].action {
                        Some(install_script::Action::Click(click)) => Some(click),
                        _ => None,
                    });
                    if let Some(click) = previous
                        && screen_matches_baseline(baseline.as_ref(), frame)
                    {
                        baseline = Some(snapshot_luma(frame)?);
                        perform_click(click, input)?;
                    }
                }
            }
        }
        match &stage.action {
            Some(install_script::Action::Click(click)) => {
                // Move first and let the hover highlight settle, so the
                // baseline does not already include it when the next wait is
                // ScreenChange.
                pointer_move(input, click.x, click.y)?;
                std::thread::sleep(Duration::from_millis(180));
                baseline = Some(snapshot_luma(frame)?);
                perform_click(click, input)?;
            }
            Some(install_script::Action::Type(text)) => {
                baseline = Some(snapshot_luma(frame)?);
                type_into_guest(text, input)?;
            }
            Some(install_script::Action::Command(keysym)) => {
                baseline = Some(snapshot_luma(frame)?);
                command_key(*keysym, input)?;
            }
            None => {}
        }
    }
    Ok(())
}

/// Types printable ASCII text into the guest (US layout); `\n` presses Return.
fn type_into_guest(
    text: &str,
    input: &Arc<Mutex<Option<VncInput>>>,
) -> Result<(), String> {
    if input.lock().unwrap().is_none() {
        return Err("虚拟机输入不可用".to_string());
    }
    let (strokes, _) = text_key_strokes(text);
    type_text_strokes(input, &strokes);
    Ok(())
}

/// Sends Cmd+`keysym` to the guest (e.g. Cmd+Q to quit Recovery's Terminal).
fn command_key(
    keysym: u32,
    input: &Arc<Mutex<Option<VncInput>>>,
) -> Result<(), String> {
    let modifier = install_script::COMMAND_MODIFIER_KEYSYM;
    let mut guard = input.lock().unwrap();
    let Some(vnc) = guard.as_mut() else {
        return Err("虚拟机输入不可用".to_string());
    };
    vnc.key(modifier, true)
        .map_err(|error| format!("发送按键失败：{error}"))?;
    std::thread::sleep(Duration::from_millis(60));
    vnc.key(keysym, true)
        .map_err(|error| format!("发送按键失败：{error}"))?;
    std::thread::sleep(Duration::from_millis(60));
    vnc.key(keysym, false)
        .map_err(|error| format!("发送按键失败：{error}"))?;
    std::thread::sleep(Duration::from_millis(60));
    vnc.key(modifier, false)
        .map_err(|error| format!("发送按键失败：{error}"))?;
    Ok(())
}

fn key_event(event: &iced::keyboard::Event) -> Option<(iced::keyboard::Key, bool)> {
    match event {
        iced::keyboard::Event::KeyPressed { key, .. } => Some((key.clone(), true)),
        iced::keyboard::Event::KeyReleased { key, .. } => Some((key.clone(), false)),
        _ => None,
    }
}

/// Maps iced keys to X11 keysyms, which is what RFB key events carry.
fn key_to_keysym(key: &iced::keyboard::Key) -> Option<u32> {
    use iced::keyboard::key::Named;
    match key {
        iced::keyboard::Key::Character(text) => {
            let ch = text.chars().next()?;
            let code = ch as u32;
            if ch.is_ascii_alphanumeric() {
                Some(ch.to_ascii_lowercase() as u32)
            } else if (0x20..0x7f).contains(&code) {
                Some(code)
            } else {
                Some(0x0100_0000 | code)
            }
        }
        iced::keyboard::Key::Named(named) => Some(match named {
            Named::Backspace => 0xff08,
            Named::Tab => 0xff09,
            Named::Enter => 0xff0d,
            Named::Escape => 0xff1b,
            Named::Delete => 0xffff,
            Named::Insert => 0xff63,
            Named::Home => 0xff50,
            Named::End => 0xff57,
            Named::PageUp => 0xff55,
            Named::PageDown => 0xff56,
            Named::ArrowLeft => 0xff51,
            Named::ArrowUp => 0xff52,
            Named::ArrowRight => 0xff53,
            Named::ArrowDown => 0xff54,
            Named::Space => 0x20,
            Named::Shift => 0xffe1,
            Named::Control => 0xffe3,
            Named::Alt => 0xffe9,
            Named::AltGraph => 0xfe03,
            Named::Meta | Named::Super => 0xffeb,
            Named::CapsLock => 0xffe5,
            Named::F1 => 0xffbe,
            Named::F2 => 0xffbf,
            Named::F3 => 0xffc0,
            Named::F4 => 0xffc1,
            Named::F5 => 0xffc2,
            Named::F6 => 0xffc3,
            Named::F7 => 0xffc4,
            Named::F8 => 0xffc5,
            Named::F9 => 0xffc6,
            Named::F10 => 0xffc7,
            Named::F11 => 0xffc8,
            Named::F12 => 0xffc9,
            Named::F13 => 0xffca,
            Named::F14 => 0xffcb,
            Named::F15 => 0xffcc,
            Named::F16 => 0xffcd,
            Named::F17 => 0xffce,
            Named::F18 => 0xffcf,
            Named::F19 => 0xffd0,
            Named::F20 => 0xffd1,
            Named::F21 => 0xffd2,
            Named::F22 => 0xffd3,
            Named::F23 => 0xffd4,
            Named::F24 => 0xffd5,
            Named::PrintScreen => 0xff61,
            Named::ScrollLock => 0xff14,
            Named::Pause => 0xff13,
            Named::NumLock => 0xff7f,
            Named::ContextMenu => 0xff67,
            Named::Help => 0xff6a,
            _ => return None,
        }),
        iced::keyboard::Key::Unidentified => None,
    }
}

/// The worker thread: prepare images and OpenCore, start QEMU, then start the
/// VNC reader thread for its display.
fn run_pipeline(
    target: &Target,
    state: &Arc<Mutex<PipelineState>>,
    options: LaunchOptions,
) -> Result<(VmSession, DisplaySource), String> {
    let LaunchOptions {
        memory_mb,
        cores,
        osk,
        restore_template,
        audio_enabled,
        network_enabled,
        qemu_apple_smc,
    } = options;
    let vm_dir = paths::vm_dir(target.id);
    let skip_recovery = vmstate::has_template(&vm_dir) || setup_script::is_complete(&vm_dir);
    let prepared = if skip_recovery {
        prepare::prepare_installed(
            target,
            |stage| {
                state.lock().unwrap().set_stage(stage.label());
            },
            |downloaded, total| {
                state.lock().unwrap().update_progress(downloaded, total);
            },
        )
    } else {
        prepare::prepare(
            target,
            |stage| {
                state.lock().unwrap().set_stage(stage.label());
            },
            |downloaded, total| {
                state.lock().unwrap().update_progress(downloaded, total);
            },
        )
    }
    .map_err(|error| error.to_string())?;

    state.lock().unwrap().stage = "启动 QEMU".to_string();
    let hardware = Hardware::probe();
    let vnc_display =
        qemu::find_vnc_display().ok_or_else(|| "没有空闲的 VNC 端口（5900–5999）".to_string())?;
    let mut config = prepared.qemu_config(
        memory_mb,
        cores,
        (!osk.is_empty()).then_some(osk),
        vnc_display,
    );
    config.cpu = qemu::cpu_model(&hardware);
    config.apple_hid = qemu::apple_hid_available();
    let has_template = vmstate::has_template(&prepared.vm_dir);
    let setup_complete = setup_script::is_complete(&prepared.vm_dir);
    // The installed macOS has its own Recovery volume; keeping the BaseSystem
    // install media attached triggers a "can't repair macOS Base System"
    // warning at every login. Once Setup Assistant automation has completed we
    // also skip BaseSystem, so the next restart boots the installed system
    // directly instead of possibly selecting recovery.
    config.include_recovery = include_recovery_media(has_template, setup_complete);
    config.audio_enabled = audio_enabled;
    config.network_enabled = network_enabled;
    config.qemu_apple_smc = qemu_apple_smc;
    // An offline installer ISO is attached only before macOS is installed, or
    // explicitly through IDUNN_INSTALL_ASSISTANT_ISO. This keeps a leftover
    // ISO out of normal boot once a template/setup-complete marker exists.
    let explicit_iso =
        std::env::var_os("IDUNN_INSTALL_ASSISTANT_ISO").map(std::path::PathBuf::from);
    let local_iso = idunn_core::offline::default_iso_path(&prepared.vm_dir);
    if should_build_offline_iso(
        has_template,
        setup_complete,
        explicit_iso.is_some(),
        local_iso.is_file(),
    ) && let Some(pkg) =
        std::env::var_os("IDUNN_INSTALL_ASSISTANT_PKG").map(std::path::PathBuf::from)
    {
        if !pkg.is_file() {
            return Err(format!(
                "IDUNN_INSTALL_ASSISTANT_PKG 指向的安装包不存在：{}",
                pkg.display()
            ));
        }
        state.lock().unwrap().stage = "生成离线安装 ISO".to_string();
        eprintln!(
            "从本地安装包生成离线 ISO：{} → {}",
            pkg.display(),
            local_iso.display()
        );
        idunn_core::offline::build_installer_iso(&pkg, &local_iso)
            .map_err(|error| format!("生成离线安装 ISO 失败：{error}"))?;
    }
    config.install_assistant_iso =
        select_install_assistant_iso(has_template, setup_complete, explicit_iso, &prepared.vm_dir);
    if let Some(iso) = &config.install_assistant_iso {
        eprintln!("已挂载离线安装 ISO：{}", iso.display());
    }
    if has_template && restore_template {
        // Disk-only template: revert it before QEMU opens the image. QEMU's
        // savevm is unavailable because macOS needs the non-migratable
        // invariant-TSC CPU feature, so the template carries the installed
        // disk state and the next start boots macOS from it.
        match vmstate::restore_disk_template(&prepared.vm_dir) {
            Ok(()) => eprintln!("已以模板磁盘快照为基底启动"),
            Err(error) => {
                // A stale marker (disk replaced or snapshot deleted) would
                // otherwise claim "template ready" forever. If the snapshot
                // really is gone, clear the marker so the UI matches reality.
                if !vmstate::disk_has_snapshot(&prepared.vm_dir, vmstate::TEMPLATE_SNAPSHOT) {
                    let _ = vmstate::clear_template(&prepared.vm_dir);
                    eprintln!("模板快照不存在，已清除模板标记：{error}");
                } else {
                    eprintln!("模板恢复失败，继续按当前磁盘启动：{error}");
                }
            }
        }
    } else if has_template {
        eprintln!("模板恢复已关闭，继续使用当前系统盘状态");
    }
    eprintln!("QEMU CPU 型号：{}", config.cpu);
    let command = qemu::command(&config, &hardware);
    let session = VmSession::start(&command, &config.qmp, &prepared.vm_dir.join("qemu.log"))
        .map_err(|error| error.to_string())?;
    #[cfg(unix)]
    QEMU_PID.store(session.pid() as i32, Ordering::Relaxed);

    let frame = Arc::new(Mutex::new(Frame::default()));
    let input = Arc::new(Mutex::new(None));
    spawn_vnc(
        format!("127.0.0.1:{}", qemu::vnc_port(vnc_display)),
        frame.clone(),
        input.clone(),
    );
    Ok((session, DisplaySource { frame, input }))
}

/// Reads framebuffer updates from QEMU's VNC server into the shared frame and
/// publishes the input stream for the UI.
fn spawn_vnc(address: String, frame: Arc<Mutex<Frame>>, input_slot: Arc<Mutex<Option<VncInput>>>) {
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut client = loop {
            match VncClient::connect(&address) {
                Ok(client) => break client,
                Err(error) => {
                    if Instant::now() >= deadline {
                        frame.lock().unwrap().error = Some(error.to_string());
                        notify_frame();
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        };
        match client.input() {
            Ok(input) => *input_slot.lock().unwrap() = Some(input),
            Err(error) => {
                frame.lock().unwrap().error = Some(error.to_string());
                notify_frame();
            }
        }
        if let Err(error) = client.request_update(false) {
            frame.lock().unwrap().error = Some(error.to_string());
            notify_frame();
            return;
        }
        loop {
            let (before_width, before_height) = (client.width(), client.height());
            if let Err(error) = client.read_update() {
                frame.lock().unwrap().error = Some(error.to_string());
                notify_frame();
                break;
            }
            let changed = client.take_dirty();
            let resized = client.width() != before_width || client.height() != before_height;
            if changed {
                let (width, height) = (client.width(), client.height());
                let pixels = client.pixels();
                // Build the renderable image on this thread: the UI thread only
                // swaps a cloned handle, so window drags stay responsive while
                // the guest screen is changing 30 times a second (installation).
                let image = image::Handle::from_rgba(width as u32, height as u32, pixels.to_vec());
                let dark_ratio = dark_fraction(pixels, width, height);
                let luma = screen::LumaGrid::from_rgba(pixels, width, height);
                {
                    let mut snapshot = frame.lock().unwrap();
                    snapshot.width = width;
                    snapshot.height = height;
                    snapshot.image = Some(image);
                    snapshot.dark_ratio = dark_ratio;
                    snapshot.luma = Some(luma);
                    snapshot.version += 1;
                }
                notify_frame();
            }
            // After a mode switch the server expects a non-incremental update
            // for the whole new framebuffer.
            if let Err(error) = client.request_update(!resized) {
                frame.lock().unwrap().error = Some(error.to_string());
                notify_frame();
                break;
            }
        }
    });
}

/// Starts the privileged helper through pkexec; authentication is handled by
/// polkit and the helper itself performs the sysfs writes.
fn launch_helper(arguments: &[&str]) -> String {
    if !std::path::Path::new("/usr/libexec/idunn-helper").is_file() {
        return "未安装 idunn-helper：先运行 scripts/install-helper.sh".to_string();
    }
    match std::process::Command::new("pkexec")
        .arg("/usr/libexec/idunn-helper")
        .args(arguments)
        .spawn()
    {
        Ok(_) => "已请求授权（pkexec），完成后点击「重新检查」".to_string(),
        Err(error) => format!("无法启动 pkexec：{error}"),
    }
}

/// Terminates the QEMU child when Idunn is asked to exit by signal, so it does
/// not keep the disk images locked as an orphan. Normal exits are handled by
/// `VmSession`'s `Drop`; on SIGTERM/SIGINT destructors do not run.
#[cfg(unix)]
fn install_signal_cleanup() {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1, SIGUSR2};
    use signal_hook::iterator::Signals;

    // Automation hooks: SIGUSR1 saves a template, SIGUSR2 writes diagnostics.
    unsafe {
        let _ = signal_hook::low_level::register(SIGUSR1, || {
            SAVE_TEMPLATE_REQUESTED.store(true, Ordering::Relaxed);
        });
        let _ = signal_hook::low_level::register(SIGUSR2, || {
            EXPORT_DIAGNOSTICS_REQUESTED.store(true, Ordering::Relaxed);
        });
    }

    let Ok(mut signals) = Signals::new([SIGINT, SIGTERM, SIGHUP]) else {
        return;
    };
    std::thread::spawn(move || {
        if signals.forever().next().is_none() {
            return;
        }
        let pid = QEMU_PID.load(Ordering::Relaxed);
        if pid > 0 {
            // SIGTERM lets QEMU close its images cleanly; wait briefly for the
            // disk lock to be released before Idunn exits.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
            std::thread::sleep(Duration::from_millis(800));
        }
        // Do not run Rust/C atexit cleanup from this signal thread while the
        // winit/wgpu threads are still alive; that could crash during shutdown.
        // QEMU was already asked to exit, so terminate immediately.
        unsafe {
            libc::_exit(0);
        }
    });
}

#[cfg(not(unix))]
fn install_signal_cleanup() {}

/// Handles `--version`/`--help` before starting the GUI. Returns `false` when
/// the process should exit immediately.
fn handle_info_flags() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("idunn {}", env!("CARGO_PKG_VERSION"));
        return false;
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("Idunn {} — 跨平台 macOS 运行器", env!("CARGO_PKG_VERSION"));
        println!("用法：idunn [--version] [--help]");
        println!(
            "环境变量：IDUNN_DATA_DIR / IDUNN_OSK / IDUNN_AUTORUN / IDUNN_FULLSCREEN / IDUNN_NET_OFF / IDUNN_OPEN_SETTINGS / IDUNN_OPEN_UPDATES / IDUNN_OPEN_ABOUT / IDUNN_NO_UPDATE_CHECK / IDUNN_UPDATE_URL / IDUNN_QEMU / IDUNN_QEMU_IMG / IDUNN_OVMF_CODE / IDUNN_OVMF_VARS / IDUNN_INSTALL_ASSISTANT_ISO / IDUNN_RENDERER=cpu / IDUNN_AUDIO_OFF / IDUNN_BASESYSTEM_DMG / IDUNN_QEMU_APPLESMC / IDUNN_INSTALL_ASSISTANT_PKG / IDUNN_SETUP_FULL_NAME / IDUNN_SETUP_PASSWORD"
        );
        return false;
    }
    true
}

fn effective_network_enabled(configured: bool, net_off_env: bool, vz: bool) -> bool {
    configured && (vz || !net_off_env)
}

fn window_size_from_settings(settings: &Settings) -> iced::Size {
    let width = if (1080..=7680).contains(&settings.window_width) {
        settings.window_width as f32
    } else {
        1280.0
    };
    let height = if (720..=4320).contains(&settings.window_height) {
        settings.window_height as f32
    } else {
        820.0
    };
    iced::Size::new(width, height)
}

/// One GUI instance per data directory: two instances would share the same VM
/// disk and race on snapshots. The lock is released when the process exits.
fn acquire_instance_lock() -> Option<std::fs::File> {
    acquire_instance_lock_at(&idunn_core::paths::data_dir())
}

fn acquire_instance_lock_at(dir: &std::path::Path) -> Option<std::fs::File> {
    std::fs::create_dir_all(dir).ok()?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("idunn.lock"))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

fn renderer_request(env: Option<&str>, setting: bool) -> bool {
    match env {
        Some(value) if value.eq_ignore_ascii_case("cpu") => true,
        Some(value) if value.eq_ignore_ascii_case("gpu") || value.eq_ignore_ascii_case("wgpu") => {
            false
        }
        _ => setting,
    }
}

fn apply_renderer_override() {
    let env = std::env::var("IDUNN_RENDERER").ok();
    if !renderer_request(env.as_deref(), idunn_core::config::load().cpu_renderer) {
        return;
    }
    // Force wgpu's backend selection to fail so iced uses its tiny-skia
    // fallback. This is the portable way to select software rendering without
    // rebuilding the application.
    let unsupported = if cfg!(target_os = "windows") {
        "metal"
    } else {
        "dx12"
    };
    // SAFETY: called before any worker threads are started and before iced or
    // winit reads the environment.
    unsafe {
        std::env::set_var("WGPU_BACKEND", unsupported);
    }
    eprintln!("CPU 软件渲染：已强制 iced 使用 tiny-skia");
}

pub fn main() -> iced::Result {
    if !handle_info_flags() {
        return Ok(());
    }
    apply_renderer_override();
    let _instance_lock = match acquire_instance_lock() {
        Some(lock) => lock,
        None => {
            eprintln!(
                "Idunn 已在运行（数据目录 {} 被另一个实例占用）",
                idunn_core::paths::data_dir().display()
            );
            return Ok(());
        }
    };
    install_signal_cleanup();
    iced::application(App::boot, App::update, App::view)
        .subscription(App::subscription)
        .window(iced::window::Settings {
            size: window_size_from_settings(&idunn_core::config::load()),
            min_size: Some(iced::Size::new(1080.0, 720.0)),
            decorations: false,
            ..Default::default()
        })
        .theme(iced::Theme::Dark)
        .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_lock_is_exclusive_and_released() {
        let dir = std::env::temp_dir().join(format!("idunn-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = acquire_instance_lock_at(&dir).expect("first lock");
        assert!(acquire_instance_lock_at(&dir).is_none());
        drop(first);
        assert!(acquire_instance_lock_at(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_target_status_is_actionable_per_os() {
        use idunn_core::platform::{Arch, Hypervisor};
        let cases = [
            (
                Platform {
                    os: Os::Linux,
                    arch: Arch::X86_64,
                    hypervisor: Hypervisor::None,
                },
                "KVM",
            ),
            (
                Platform {
                    os: Os::Windows,
                    arch: Arch::X86_64,
                    hypervisor: Hypervisor::None,
                },
                "WHPX",
            ),
            (
                Platform {
                    os: Os::MacOs,
                    arch: Arch::Aarch64,
                    hypervisor: Hypervisor::None,
                },
                "Hypervisor.framework",
            ),
        ];
        for (platform, needle) in cases {
            assert!(no_target_status(&platform).contains(needle));
        }
    }

    #[test]
    fn host_platform_wired_includes_intel_mac_hvf() {
        use idunn_core::platform::{Arch, Hypervisor};
        let intel_mac = Platform {
            os: Os::MacOs,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Hvf,
        };
        assert!(host_platform_wired(&intel_mac));
        let no_hvf = Platform {
            os: Os::MacOs,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::None,
        };
        assert!(!host_platform_wired(&no_hvf));
        let linux = Platform {
            os: Os::Linux,
            arch: Arch::X86_64,
            hypervisor: Hypervisor::Kvm,
        };
        assert!(host_platform_wired(&linux));
    }

    #[test]
    fn startup_installed_skips_disk_precheck_only_when_installed() {
        assert!(startup_is_installed(true, false, false));
        assert!(startup_is_installed(false, true, false));
        assert!(startup_is_installed(false, false, true));
        assert!(!startup_is_installed(false, false, false));
    }

    #[test]
    fn offline_iso_auto_build_only_before_install() {
        assert!(should_build_offline_iso(false, false, false, false));
        assert!(!should_build_offline_iso(true, false, false, false));
        assert!(!should_build_offline_iso(false, true, false, false));
        assert!(!should_build_offline_iso(false, false, true, false));
        assert!(!should_build_offline_iso(false, false, false, true));
    }

    #[test]
    fn install_assistant_iso_selection_respects_install_state() {
        let dir = std::env::temp_dir().join(format!("idunn-iso-select-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let local = idunn_core::offline::default_iso_path(&dir);
        std::fs::write(&local, b"iso").unwrap();

        assert_eq!(
            select_install_assistant_iso(false, false, None, &dir),
            Some(local.clone())
        );
        assert_eq!(select_install_assistant_iso(true, false, None, &dir), None);
        assert_eq!(select_install_assistant_iso(false, true, None, &dir), None);

        let explicit = dir.join("explicit.iso");
        std::fs::write(&explicit, b"iso").unwrap();
        assert_eq!(
            select_install_assistant_iso(true, true, Some(explicit.clone()), &dir),
            Some(explicit)
        );
        assert_eq!(
            select_install_assistant_iso(false, false, Some(dir.join("missing.iso")), &dir),
            Some(local)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pressed_key_tracker_deduplicates_and_releases() {
        let mut keys = Vec::new();
        track_pressed_key(&mut keys, 0xffe1, true);
        track_pressed_key(&mut keys, 0xffe1, true);
        track_pressed_key(&mut keys, 'a' as u32, true);
        assert_eq!(keys, vec![0xffe1, 'a' as u32]);
        track_pressed_key(&mut keys, 0xffe1, false);
        assert_eq!(keys, vec!['a' as u32]);
        track_pressed_key(&mut keys, 'a' as u32, false);
        assert!(keys.is_empty());
    }

    #[test]
    fn renderer_request_prefers_env_then_setting() {
        assert!(renderer_request(Some("cpu"), false));
        assert!(renderer_request(Some("CPU"), false));
        assert!(!renderer_request(Some("gpu"), true));
        assert!(!renderer_request(Some("wgpu"), true));
        assert!(renderer_request(None, true));
        assert!(!renderer_request(None, false));
        assert!(renderer_request(Some("invalid"), true));
    }

    #[test]
    fn text_key_strokes_maps_ascii_and_skips_unicode() {
        let (strokes, skipped) = text_key_strokes("Hi!\n你\r\n");
        assert_eq!(
            strokes,
            vec![
                KeyStroke {
                    keysym: 'h' as u32,
                    shift: true
                },
                KeyStroke {
                    keysym: 'i' as u32,
                    shift: false
                },
                KeyStroke {
                    keysym: '1' as u32,
                    shift: true
                },
                KeyStroke {
                    keysym: 0xff0d,
                    shift: false
                },
                KeyStroke {
                    keysym: 0xff0d,
                    shift: false
                },
            ]
        );
        assert_eq!(skipped, 1);
        let (strokes, skipped) = text_key_strokes("a\tb ");
        assert_eq!(strokes.len(), 4);
        assert_eq!(strokes[1].keysym, 0xff09);
        assert_eq!(skipped, 0);
    }

    #[test]
    fn effective_network_state_respects_qemu_net_off_only() {
        assert!(effective_network_enabled(true, false, false));
        assert!(!effective_network_enabled(true, true, false));
        assert!(!effective_network_enabled(false, false, false));
        // VZ does not consume IDUNN_NET_OFF.
        assert!(effective_network_enabled(true, true, true));
    }

    #[test]
    fn window_size_falls_back_when_out_of_range() {
        let mut settings = Settings::default();
        assert_eq!(window_size_from_settings(&settings).width, 1280.0);
        settings.window_width = 2000;
        settings.window_height = 1200;
        let size = window_size_from_settings(&settings);
        assert_eq!((size.width, size.height), (2000.0, 1200.0));
        settings.window_width = 100;
        assert_eq!(window_size_from_settings(&settings).width, 1280.0);
    }

    #[test]
    fn recovery_media_is_only_for_initial_install() {
        assert!(include_recovery_media(false, false));
        assert!(!include_recovery_media(true, false));
        assert!(!include_recovery_media(false, true));
        assert!(!include_recovery_media(true, true));
    }

    #[test]
    fn setup_automation_requires_light_setup_screen() {
        assert!(setup_available_state(
            Some(1),
            true,
            false,
            false,
            false,
            0.1,
            true
        ));
        assert!(!setup_available_state(
            Some(1),
            true,
            false,
            false,
            false,
            0.8,
            true
        ));
        assert!(!setup_available_state(
            Some(1),
            true,
            true,
            false,
            false,
            0.1,
            true
        ));
        assert!(!setup_available_state(
            None, true, false, false, false, 0.1, true
        ));
        assert!(!setup_available_state(
            Some(1),
            true,
            false,
            true,
            false,
            0.1,
            true
        ));
        assert!(!setup_available_state(
            Some(1),
            true,
            false,
            false,
            true,
            0.1,
            true
        ));
        assert!(!setup_available_state(
            Some(1),
            false,
            false,
            false,
            false,
            0.1,
            true
        ));
        assert!(!setup_available_state(
            Some(1),
            true,
            false,
            false,
            false,
            0.1,
            false
        ));
    }

    fn auto_state() -> AutoSetupState {
        AutoSetupState {
            auto_flow: true,
            auto_install_done: true,
            phase: Some(1),
            session: true,
            template_exists: false,
            busy: false,
            setup_running: false,
            credentials: true,
            screen_ready: true,
        }
    }

    #[test]
    fn auto_setup_starts_only_when_the_pending_phase_is_ready() {
        assert_eq!(auto_setup_phase_due(auto_state()), Some(1));
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                phase: Some(2),
                ..auto_state()
            }),
            Some(2)
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                auto_flow: false,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                auto_install_done: false,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                phase: None,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                session: false,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                template_exists: true,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                busy: true,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                setup_running: true,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                credentials: false,
                ..auto_state()
            }),
            None
        );
        assert_eq!(
            auto_setup_phase_due(AutoSetupState {
                screen_ready: false,
                ..auto_state()
            }),
            None
        );
    }

    #[test]
    fn template_saves_only_on_light_first_boot() {
        assert!(template_save_allowed(false, 0.2, false));
        assert!(!template_save_allowed(false, 0.8, false));
        assert!(template_save_allowed(true, 0.8, false));
        assert!(!template_save_allowed(true, 0.2, true));
    }

    #[test]
    fn wheel_bits_match_rfb_buttons() {
        assert_eq!(wheel_bits(0.0, 1.0), 8);
        assert_eq!(wheel_bits(0.0, -1.0), 16);
        assert_eq!(wheel_bits(1.0, 0.0), 64);
        assert_eq!(wheel_bits(-1.0, 0.0), 32);
        assert_eq!(wheel_bits(0.0, 0.0), 0);
        assert_eq!(wheel_bits(-2.0, 2.0), 8 | 32);
    }

    #[test]
    fn dark_fraction_detects_dark_frames() {
        let white = vec![255u8; 64 * 64 * 4];
        let black = vec![0u8; 64 * 64 * 4];
        assert_eq!(dark_fraction(&white, 64, 64), 0.0);
        assert_eq!(dark_fraction(&black, 64, 64), 1.0);
        let mut half = white.clone();
        for y in 0..64 {
            for x in 0..32 {
                let index = (y * 64 + x) * 4;
                half[index] = 0;
                half[index + 1] = 0;
                half[index + 2] = 0;
            }
        }
        let ratio = dark_fraction(&half, 64, 64);
        assert!((ratio - 0.5).abs() < 0.06, "{ratio}");
    }

    #[test]
    fn formats_download_readouts() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(2_621_440), "2.5 MB");
        assert_eq!(format_bytes(1_288_490_188), "1.20 GB");
        assert_eq!(format_duration(Duration::from_secs(45)), "45 秒");
        assert_eq!(format_duration(Duration::from_secs(125)), "2 分 5 秒");
        assert_eq!(format_duration(Duration::from_secs(3725)), "1 小时 2 分");
    }

    #[test]
    fn tracks_download_speed_eta_and_resets_per_stage() {
        let mut state = PipelineState::new();
        state.set_stage("下载并校验 macOS 恢复镜像");
        state.update_progress(0, Some(1_000_000));
        std::thread::sleep(Duration::from_millis(200));
        state.update_progress(100_000, Some(1_000_000));
        assert!(state.speed_bps > 0.0);
        assert!(state.eta.is_some());

        // A new file starts: the byte counter drops and the ETA baseline resets.
        state.update_progress(500, Some(50_000));
        assert_eq!(state.downloaded, 500);
        assert_eq!(state.speed_bps, 0.0);
        assert!(state.eta.is_none());

        // Entering a non-download stage clears all download readouts.
        state.set_stage("创建 qcow2 系统盘");
        assert_eq!(state.downloaded, 0);
        assert_eq!(state.total, None);
        assert_eq!(state.speed_bps, 0.0);
    }

    #[test]
    fn maps_character_and_named_keys_to_keysyms() {
        assert_eq!(
            key_to_keysym(&iced::keyboard::Key::Character("a".into())),
            Some(0x61)
        );
        assert_eq!(
            key_to_keysym(&iced::keyboard::Key::Character("A".into())),
            Some(0x61)
        );
        assert_eq!(
            key_to_keysym(&iced::keyboard::Key::Named(
                iced::keyboard::key::Named::Enter
            )),
            Some(0xff0d)
        );
        assert_eq!(
            key_to_keysym(&iced::keyboard::Key::Character("你".into())),
            Some(0x0100_4f60)
        );
        let named = |name| key_to_keysym(&iced::keyboard::Key::Named(name));
        use iced::keyboard::key::Named;
        assert_eq!(named(Named::F13), Some(0xffca));
        assert_eq!(named(Named::F24), Some(0xffd5));
        assert_eq!(named(Named::PrintScreen), Some(0xff61));
        assert_eq!(named(Named::ScrollLock), Some(0xff14));
        assert_eq!(named(Named::Pause), Some(0xff13));
        assert_eq!(named(Named::NumLock), Some(0xff7f));
        assert_eq!(named(Named::ContextMenu), Some(0xff67));
        assert_eq!(named(Named::Help), Some(0xff6a));
        assert_eq!(named(Named::F25), None);
    }
}

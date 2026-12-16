// SPDX-License-Identifier: GPL-3.0-or-later

//! Optional scripted input for the first installation. Coordinates were
//! verified against the English macOS 26 recovery/installer UI rendered at
//! 2560x1600 (OVMF + OpenCore + QEMU vmware-svga). Anything else must use the
//! interactive VNC display instead.

/// One pointer action: click at `(x, y)` `count` times, then wait `wait_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Click {
    pub x: u16,
    pub y: u16,
    pub count: u8,
    pub wait_ms: u64,
}

/// Screen size the script was verified for.
pub const SCRIPT_WIDTH: u16 = 2560;
pub const SCRIPT_HEIGHT: u16 = 1600;

/// Shell command that erases the largest internal physical disk (the 80 GiB
/// install target) as a fresh APFS/GPT "Untitled" volume. The device
/// identifier is looked up by capacity, so changing disk numbering does not
/// matter.
pub const ERASE_DISK_COMMAND: &str = "diskutil eraseDisk APFS Untitled GPT \"$(diskutil list internal | awk '/GUID_partition_scheme/ && $4==\"GB\" && substr($3,2)+0 > 50 {print $NF}')\"\n";

/// Keysym of the Command modifier (Super_L in RFB) used by [`Action::Command`].
pub const COMMAND_MODIFIER_KEYSYM: u32 = 0xffeb;

/// Keysym for Cmd+Q (quit the focused app, here Recovery's Terminal).
pub const QUIT_KEYSYM: u32 = 0x71;

/// Condition the screen-aware automation waits for before acting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Wait until the standard pill button centered at `(x, y)` is enabled.
    Button { x: u16, y: u16 },
    /// Wait until the installer disk-selection page is visible (the
    /// "Untitled" volume icon).
    DiskSelection,
    /// Wait until the recovery main menu is visible (Disk Utility entry).
    RecoveryMenu,
    /// Wait until the screen differs from the frame captured just before the
    /// previous action, and then settles.
    ScreenChange,
    /// Like `ScreenChange`, but then wait until the screen stays unchanged
    /// for `ms` milliseconds, e.g. for a freshly opened window whose list is
    /// still loading.
    ScreenChangeStable(u64),
    /// Plain delay for transitions without a reliable visual probe.
    Delay(u64),
}

impl Wait {
    /// Human-readable name used in status/error messages.
    pub fn label(&self) -> &'static str {
        match self {
            Wait::Button { .. } => "启用按钮出现",
            Wait::DiskSelection => "磁盘选择页出现",
            Wait::RecoveryMenu => "恢复主菜单出现",
            Wait::ScreenChange => "画面切换",
            Wait::ScreenChangeStable(_) => "画面切换并稳定",
            Wait::Delay(_) => "延时",
        }
    }
}

/// One input action a stage performs once its wait condition holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Click at `(x, y)` `count` times.
    Click(Click),
    /// Type printable ASCII text (US layout); `\n` presses Return.
    Type(String),
    /// Press `keysym` with Command held (e.g. Cmd+Q = `QUIT_KEYSYM`).
    Command(u32),
}

impl Action {
    /// Human-readable name used in status/error messages.
    pub fn label(&self) -> &'static str {
        match self {
            Action::Click(_) => "点击",
            Action::Type(_) => "输入文本",
            Action::Command(_) => "快捷键",
        }
    }
}

/// One stage of the screen-aware installer automation: wait for `wait`, then
/// perform `action` (the last verification stage has no action).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub wait: Wait,
    pub action: Option<Action>,
    /// Upper bound for waiting on `wait`.
    pub timeout_ms: u64,
}

fn click_action(x: u16, y: u16, count: u8) -> Option<Action> {
    Some(Action::Click(Click {
        x,
        y,
        count,
        wait_ms: 0,
    }))
}

fn type_action(text: impl Into<String>) -> Option<Action> {
    Some(Action::Type(text.into()))
}

fn stage(wait: Wait, action: Option<Action>, timeout_ms: u64) -> Stage {
    Stage {
        wait,
        action,
        timeout_ms,
    }
}

/// Screen-aware automation from the recovery main menu to a started macOS
/// install. The 80 GiB target is erased through Recovery's Terminal and
/// `diskutil` instead of the Disk Utility window: Disk Utility's sidebar order
/// (which rows exist depends on the disk state) and its window position vary,
/// making fixed clicks unreliable — the earlier Disk Utility flow could erase
/// the OpenCore EFI disk or stall on a disabled Erase button.
pub fn recovery_to_installer_stages() -> Vec<Stage> {
    use Wait::*;
    vec![
        // Recovery main menu: open the Utilities menu in the menu bar.
        stage(RecoveryMenu, click_action(257, 15, 1), 300_000),
        // Pick Terminal in the opened menu.
        stage(ScreenChange, click_action(250, 92, 1), 30_000),
        // Terminal window opens; wait for it to settle, then run the erase.
        stage(
            ScreenChangeStable(2_500),
            type_action(ERASE_DISK_COMMAND),
            60_000,
        ),
        // Wait for the erase output to settle, then quit Terminal with Cmd+Q.
        stage(
            ScreenChangeStable(3_000),
            Some(Action::Command(QUIT_KEYSYM)),
            120_000,
        ),
        // Back at the recovery main menu: select "Reinstall macOS Tahoe".
        stage(RecoveryMenu, click_action(1272, 460, 1), 60_000),
        // Continue (recovery menu button) starts the installer.
        stage(ScreenChange, click_action(1463, 725, 1), 30_000),
        // Installer welcome page: wait for its enabled Continue button.
        stage(
            Button { x: 1279, y: 844 },
            click_action(1279, 844, 1),
            300_000,
        ),
        // License agreement: only click once the enabled Agree button is
        // visible (the installer can take minutes to load its information).
        stage(
            Button { x: 1321, y: 849 },
            click_action(1321, 849, 1),
            300_000,
        ),
        // Confirmation sheet for agreeing to the license.
        stage(ScreenChange, click_action(1321, 652, 1), 60_000),
        // Disk-selection page (the freshly erased "Untitled" volume first).
        stage(DiskSelection, click_action(1205, 700, 1), 60_000),
        // Continue becomes enabled once the volume is selected.
        stage(
            Button { x: 1321, y: 849 },
            click_action(1321, 849, 1),
            30_000,
        ),
        // Installation progress page: the disk-selection page has changed.
        stage(ScreenChange, None, 120_000),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_fit_the_screen_and_end_with_installation_progress() {
        let stages = recovery_to_installer_stages();
        assert!(stages.len() >= 10);
        assert!(stages.iter().all(|stage| stage.timeout_ms > 0));
        for stage in &stages {
            if let Some(Action::Click(click)) = &stage.action {
                assert!(click.x < SCRIPT_WIDTH && click.y < SCRIPT_HEIGHT);
                assert!(click.count >= 1);
                assert_eq!(click.wait_ms, 0);
            }
            if let Some(Action::Type(text)) = &stage.action {
                assert!(!text.is_empty());
            }
        }
        let last = stages.last().unwrap();
        assert!(last.action.is_none());
        assert_eq!(last.wait, Wait::ScreenChange);
    }

    #[test]
    fn erase_goes_through_recovery_terminal_and_diskutil() {
        let stages = recovery_to_installer_stages();
        let types: Vec<&str> = stages
            .iter()
            .filter_map(|stage| match &stage.action {
                Some(Action::Type(text)) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(types
            .iter()
            .any(|text| text.contains("diskutil eraseDisk APFS Untitled GPT")));
        // After the erase the runner quits Terminal with Cmd+Q; no Disk
        // Utility click remains.
        assert!(stages.iter().any(|stage| {
            stage.action == Some(Action::Command(QUIT_KEYSYM))
        }));
        // The Utilities menu is opened first (menu-bar item) and Terminal
        // second; no Disk Utility click remains.
        assert_eq!(stages[0].wait, Wait::RecoveryMenu);
        assert_eq!(stages[1].wait, Wait::ScreenChange);
        assert!(matches!(
            stages[1].action,
            Some(Action::Click(Click { x: 250, y: 92, .. }))
        ));
    }

    #[test]
    fn license_agree_is_guarded_by_an_enabled_button_probe() {
        let stages = recovery_to_installer_stages();
        let index = stages
            .iter()
            .position(|stage| stage.wait == Wait::Button { x: 1321, y: 849 })
            .expect("license Agree stage");
        let Some(Action::Click(click)) = &stages[index].action else {
            panic!("Agree action");
        };
        assert_eq!((click.x, click.y, click.count), (1321, 849, 1));
        assert!(stages[index].timeout_ms >= 60_000);
        // The confirm click is guarded by a screen change (the sheet).
        assert_eq!(stages[index + 1].wait, Wait::ScreenChange);
        let Some(Action::Click(confirm)) = &stages[index + 1].action else {
            panic!("confirm Agree action");
        };
        assert_eq!((confirm.x, confirm.y), (1321, 652));
    }
}

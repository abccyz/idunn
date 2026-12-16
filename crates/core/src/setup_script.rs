// SPDX-License-Identifier: GPL-3.0-or-later

//! Scripted Setup Assistant input for a fresh macOS 26 installation.
//!
//! Coordinates were verified against the English/US Setup Assistant rendered
//! at 2560x1600 (QEMU vmware-svga) after a fresh install; see
//! `docs/setup-assistant.md`. Account creation sits between the two phases and
//! stays manual: Phase A stops on the "Create a Mac Account" screen, and
//! Phase B starts on "Sign In to Your Apple Account" once the account exists.
//! The final software-update step may wait on Apple endpoints, so automation
//! ends right after issuing that click.

/// Screen size the script was verified for.
use std::path::Path;

pub const SCRIPT_WIDTH: u16 = 2560;
pub const SCRIPT_HEIGHT: u16 = 1600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupAction {
    /// Single left click at guest pixel coordinates.
    Click { x: u16, y: u16 },
    /// Type printable ASCII text.
    Type(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStep {
    pub action: SetupAction,
    pub wait_ms: u64,
}

fn click(x: u16, y: u16, wait_ms: u64) -> SetupStep {
    SetupStep {
        action: SetupAction::Click { x, y },
        wait_ms,
    }
}

fn type_text(text: impl Into<String>, wait_ms: u64) -> SetupStep {
    SetupStep {
        action: SetupAction::Type(text.into()),
        wait_ms,
    }
}

/// Country/Region → Transfer → Languages → Accessibility → Data & Privacy,
/// stopping at "Create a Mac Account".
pub fn before_account() -> Vec<SetupStep> {
    vec![
        click(1280, 800, 400),           // focus country list
        type_text("United States", 900), // type-select the region
        click(1598, 1060, 1_800),        // Continue (country)
        click(1111, 972, 500),           // Set up as new
        click(1598, 1060, 1_800),        // Continue (transfer)
        click(1598, 1060, 1_800),        // Continue (languages)
        click(1598, 1060, 3_000),        // Not Now (accessibility)
        click(1598, 1060, 2_500),        // Continue (Internet Connection)
        click(1598, 1060, 2_000),        // Continue (data & privacy)
    ]
}

/// Phase A for an offline VM. macOS 26 inserts an Internet Connection page
/// before Data & Privacy; without DHCP the Continue button waits and then
/// shows a confirmation dialog. Clicking the disabled button and waiting for
/// the dialog is the observed offline path.
pub fn before_account_offline() -> Vec<SetupStep> {
    vec![
        click(1280, 800, 400),
        type_text("United States", 900),
        click(1598, 1060, 1_800),
        click(1111, 972, 500),
        click(1598, 1060, 1_800),
        click(1598, 1060, 1_800),
        click(1598, 1060, 3_000),  // Not Now (accessibility)
        click(1598, 1060, 20_000), // Internet Connection: wait for DHCP timeout dialog
        click(1333, 868, 20_000),  // Continue without internet; wait for Data & Privacy
        click(1598, 1060, 2_000),  // Continue (data & privacy)
    ]
}

/// Optional credentials for fully automatic account creation. The password is
/// supplied only through the process environment and never persisted.
pub fn configured_account() -> Option<(String, String)> {
    let password = std::env::var("IDUNN_SETUP_PASSWORD").ok()?;
    let full_name = std::env::var("IDUNN_SETUP_FULL_NAME").ok();
    configured_account_from(Some(&password), full_name.as_deref())
}

/// Validates the account fields typed in the GUI before the automatic
/// install/setup flow starts. Both a full name and a password are required
/// and must be printable ASCII; the password is kept only in memory.
pub fn account_credentials(full_name: &str, password: &str) -> Option<(String, String)> {
    let full_name = full_name.trim();
    if full_name.is_empty() || password.is_empty() {
        return None;
    }
    if !is_typable_ascii(full_name) || !is_typable_ascii(password) {
        return None;
    }
    Some((full_name.to_string(), password.to_string()))
}

fn configured_account_from(
    password: Option<&str>,
    full_name: Option<&str>,
) -> Option<(String, String)> {
    let password = password?;
    if !is_typable_ascii(password) {
        return None;
    }
    let full_name = full_name
        .filter(|value| is_typable_ascii(value) && !value.trim().is_empty())
        .unwrap_or("Idunn User")
        .to_string();
    Some((full_name, password.to_string()))
}

fn is_typable_ascii(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
}

fn account_creation_steps(full_name: &str, password: &str) -> Vec<SetupStep> {
    vec![
        click(1264, 759, 400), // Full Name
        type_text(full_name, 600),
        click(1131, 865, 300), // Password
        type_text(password, 400),
        click(1387, 865, 300), // Verify Password
        type_text(password, 400),
        click(1598, 1060, 60_000), // Continue, wait for account creation
    ]
}

/// Phase A with optional automatic local account creation.
pub fn before_account_with_account(full_name: &str, password: &str) -> Vec<SetupStep> {
    let mut steps = before_account();
    steps.extend(account_creation_steps(full_name, password));
    steps
}

/// Offline Phase A with optional automatic local account creation.
pub fn before_account_offline_with_account(full_name: &str, password: &str) -> Vec<SetupStep> {
    let mut steps = before_account_offline();
    steps.extend(account_creation_steps(full_name, password));
    steps
}

/// Apple Account → Terms → Age → Location → Time Zone → Analytics →
/// Screen Time → Appearance → software update choice.
pub fn after_account() -> Vec<SetupStep> {
    vec![
        click(978, 1058, 900),    // Other Sign-In Options
        click(1005, 1106, 1_800), // Sign in Later in Settings
        click(1339, 899, 2_000),  // Skip (confirm)
        click(1598, 1062, 1_800), // Agree (terms)
        click(1339, 869, 2_000),  // Agree (confirm)
        click(1260, 971, 1_800),  // Adult (age range)
        click(1598, 1060, 1_800), // Continue (location)
        click(1280, 837, 1_800),  // Don't Use (location services)
        click(1598, 1060, 1_800), // Continue (time zone)
        click(1064, 779, 400),    // uncheck Share Mac Analytics
        click(1598, 1060, 1_800), // Continue (analytics)
        click(1450, 1062, 1_800), // Set Up Later (screen time)
        click(1598, 1060, 1_800), // Continue (appearance)
        click(987, 1062, 1_000),  // Only Download Automatically
    ]
}

/// Phase B for an offline VM. macOS 26 skips Apple Account and Age Range when
/// no network is available and goes from Create Account to Terms, then to
/// Location Services. The final update choice still may wait on Apple services.
pub fn after_account_offline() -> Vec<SetupStep> {
    vec![
        click(1598, 1062, 2_000), // Agree (Terms)
        click(1339, 869, 20_000), // Agree (confirmation); terms processing is slow offline
        click(1598, 1060, 1_800), // Continue (Location Services, not checked)
        click(1280, 837, 1_800),  // Don't Use (location services)
        click(1598, 1060, 1_800), // Continue (time zone)
        click(1064, 779, 400),    // uncheck Share Mac Analytics
        click(1598, 1060, 1_800), // Continue (analytics)
        click(1450, 1062, 1_800), // Set Up Later (screen time)
        click(1598, 1060, 1_800), // Continue (appearance)
        click(987, 1062, 1_000),  // Only Download Automatically
    ]
}

/// Host sink used to execute setup steps (the VNC client in the app, a
/// recorder in tests). Clicks are guest pixel coordinates.
pub trait SetupHost {
    fn pointer(&mut self, x: u16, y: u16, buttons: u8);
    fn type_text(&mut self, text: &str);
    fn wait(&mut self, wait_ms: u64);
}

/// Runs the click/type sequence. A click moves the pointer, presses, then
/// releases it (60 ms between transitions), followed by the step's own wait.
pub fn run(steps: &[SetupStep], host: &mut impl SetupHost) {
    for step in steps {
        match &step.action {
            SetupAction::Click { x, y } => {
                host.pointer(*x, *y, 0);
                host.wait(60);
                host.pointer(*x, *y, 1);
                host.wait(60);
                host.pointer(*x, *y, 0);
            }
            SetupAction::Type(text) => host.type_text(text),
        }
        host.wait(step.wait_ms);
    }
}

const PHASE_FILE: &str = "setup-phase";
const COMPLETE_FILE: &str = "setup-complete";

/// Records that Setup Assistant automation completed, so subsequent starts can
/// skip the BaseSystem recovery media and boot the installed system directly
/// (even before a template is saved).
pub fn mark_complete(vm_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(vm_dir).map_err(|error| format!("创建 VM 目录失败：{error}"))?;
    std::fs::write(vm_dir.join(COMPLETE_FILE), "1")
        .map_err(|error| format!("写入 Setup Assistant 完成标记失败：{error}"))
}

/// Returns whether Setup Assistant automation has completed for this VM.
pub fn is_complete(vm_dir: &Path) -> bool {
    std::fs::read_to_string(vm_dir.join(COMPLETE_FILE))
        .map(|text| text.trim() == "1")
        .unwrap_or(false)
}

/// Clears the completion marker (a fresh install will need recovery again).
pub fn clear_complete(vm_dir: &Path) {
    let _ = std::fs::remove_file(vm_dir.join(COMPLETE_FILE));
}

/// Reads the Setup Assistant automation phase marker from a VM directory.
pub fn read_phase(vm_dir: &Path) -> Option<u8> {
    std::fs::read_to_string(vm_dir.join(PHASE_FILE))
        .ok()
        .and_then(|text| text.trim().parse::<u8>().ok())
        .filter(|phase| (1..=2).contains(phase))
}

/// Persists the current automation phase (1 = before account, 2 = after it).
pub fn write_phase(vm_dir: &Path, phase: u8) -> Result<(), String> {
    if !(1..=2).contains(&phase) {
        return Err(format!("非法 Setup Assistant 阶段：{phase}"));
    }
    std::fs::create_dir_all(vm_dir).map_err(|error| format!("创建 VM 目录失败：{error}"))?;
    std::fs::write(vm_dir.join(PHASE_FILE), phase.to_string())
        .map_err(|error| format!("写入 Setup Assistant 阶段失败：{error}"))
}

/// Removes the phase marker (automation finished or the installation changed).
pub fn clear_phase(vm_dir: &Path) {
    let _ = std::fs::remove_file(vm_dir.join(PHASE_FILE));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_fit_the_verified_screen_and_have_waits() {
        for step in before_account()
            .into_iter()
            .chain(before_account_with_account("Idunn User", "secret"))
            .chain(before_account_offline())
            .chain(before_account_offline_with_account("Idunn User", "secret"))
            .chain(after_account())
            .chain(after_account_offline())
        {
            match step.action {
                SetupAction::Click { x, y } => {
                    assert!(x < SCRIPT_WIDTH, "x out of range: {x}");
                    assert!(y < SCRIPT_HEIGHT, "y out of range: {y}");
                }
                SetupAction::Type(text) => assert!(!text.is_empty()),
            }
            assert!(step.wait_ms > 0);
        }
    }

    #[derive(Default)]
    struct Recorder {
        events: Vec<String>,
    }

    impl SetupHost for Recorder {
        fn pointer(&mut self, x: u16, y: u16, buttons: u8) {
            self.events
                .push(format!("pointer {x},{y} buttons={buttons}"));
        }

        fn type_text(&mut self, text: &str) {
            self.events.push(format!("type {text}"));
        }

        fn wait(&mut self, wait_ms: u64) {
            self.events.push(format!("wait {wait_ms}"));
        }
    }

    #[test]
    fn run_executes_clicks_types_and_waits_in_order() {
        let steps = vec![click(10, 20, 300), type_text("United States", 500)];
        let mut host = Recorder::default();
        run(&steps, &mut host);
        assert_eq!(
            host.events,
            vec![
                "pointer 10,20 buttons=0".to_string(),
                "wait 60".to_string(),
                "pointer 10,20 buttons=1".to_string(),
                "wait 60".to_string(),
                "pointer 10,20 buttons=0".to_string(),
                "wait 300".to_string(),
                "type United States".to_string(),
                "wait 500".to_string(),
            ]
        );
    }

    #[test]
    fn optional_account_creation_fills_credentials_and_continues() {
        let steps = before_account_with_account("Idunn User", "secret");
        let texts: Vec<&str> = steps
            .iter()
            .filter_map(|step| match &step.action {
                SetupAction::Type(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"Idunn User"));
        assert_eq!(texts.iter().filter(|text| **text == "secret").count(), 2);
        assert_eq!(
            steps.last().unwrap().action,
            SetupAction::Click { x: 1598, y: 1060 }
        );
        assert!(steps.last().unwrap().wait_ms >= 60_000);
    }

    #[test]
    fn configured_account_rejects_control_characters() {
        assert_eq!(
            configured_account_from(Some("secret"), None),
            Some(("Idunn User".to_string(), "secret".to_string()))
        );
        assert_eq!(configured_account_from(Some("secret\n"), None), None);
        assert_eq!(
            configured_account_from(Some("secret\t"), Some("\u{00e9}")),
            None
        );
        assert_eq!(
            configured_account_from(Some("secret"), Some("Idunn User")),
            Some(("Idunn User".to_string(), "secret".to_string()))
        );
    }

    #[test]
    fn account_credentials_require_both_typable_ascii_fields() {
        assert_eq!(
            account_credentials("  Idunn User  ", "secret"),
            Some(("Idunn User".to_string(), "secret".to_string()))
        );
        assert_eq!(account_credentials("", "secret"), None);
        assert_eq!(account_credentials("Idunn User", ""), None);
        assert_eq!(account_credentials("   ", "secret"), None);
        assert_eq!(account_credentials("Idunn\nUser", "secret"), None);
        assert_eq!(account_credentials("Idunn User", "sec\tret"), None);
        assert_eq!(account_credentials("Idunn\u{00e9}", "secret"), None);
    }

    #[test]
    fn offline_scripts_cover_macos26_internet_and_terms_paths() {
        let before = before_account_offline();
        assert!(
            before
                .iter()
                .any(|step| { step.action == SetupAction::Click { x: 1333, y: 868 } })
        );
        let after = after_account_offline();
        assert_eq!(
            after.first().unwrap().action,
            SetupAction::Click { x: 1598, y: 1062 }
        );
        assert!(
            after
                .iter()
                .any(|step| { step.action == SetupAction::Click { x: 1280, y: 837 } })
        );
        // The non-existent Apple Account reset checkbox is not clicked.
        assert!(
            !account_creation_steps("Idunn User", "secret")
                .iter()
                .any(|step| { step.action == SetupAction::Click { x: 1062, y: 921 } })
        );
    }

    #[test]
    fn completion_marker_roundtrip() {
        let dir = crate::test_support::TestDir::new("setup-complete");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!is_complete(&dir));
        mark_complete(&dir).unwrap();
        assert!(is_complete(&dir));
        clear_complete(&dir);
        assert!(!is_complete(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phase_marker_roundtrip_and_validation() {
        let dir = crate::test_support::TestDir::new("setup-phase");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(read_phase(&dir), None);
        write_phase(&dir, 1).unwrap();
        assert_eq!(read_phase(&dir), Some(1));
        write_phase(&dir, 2).unwrap();
        assert_eq!(read_phase(&dir), Some(2));
        assert!(write_phase(&dir, 0).is_err());
        assert!(write_phase(&dir, 3).is_err());
        clear_phase(&dir);
        assert_eq!(read_phase(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn phases_split_around_manual_account_creation() {
        let before = before_account();
        let after = after_account();
        assert!(before.len() >= 8);
        assert!(after.len() >= 14);
        assert!(before.iter().any(
            |step| matches!(&step.action, SetupAction::Type(text) if *text == "United States")
        ));
        assert_eq!(
            before.last().unwrap().action,
            SetupAction::Click { x: 1598, y: 1060 }
        );
        assert_eq!(
            after.first().unwrap().action,
            SetupAction::Click { x: 978, y: 1058 }
        );
        assert_eq!(
            after.last().unwrap().action,
            SetupAction::Click { x: 987, y: 1062 }
        );
    }
}

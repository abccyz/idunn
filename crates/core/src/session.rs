// SPDX-License-Identifier: GPL-3.0-or-later

//! Runs a QEMU VM: spawns the process with logs to a file, waits for the QMP
//! socket and keeps the QMP connection for status and shutdown.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::qemu::{QemuCommand, QmpEndpoint};
use crate::qmp::Qmp;

const QMP_TIMEOUT: Duration = Duration::from_secs(30);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum SessionError {
    Io(io::Error),
    Spawn(io::Error),
    Qmp(String),
    Exited(String),
    Timeout(String),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionError::Io(error) => write!(f, "读写失败：{error}"),
            SessionError::Spawn(error) => write!(f, "无法启动 QEMU：{error}"),
            SessionError::Qmp(message) => write!(f, "QMP 错误：{message}"),
            SessionError::Exited(message) => write!(f, "QEMU 已退出：{message}"),
            SessionError::Timeout(message) => write!(f, "等待超时：{message}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// A running QEMU instance controlled over QMP.
pub struct VmSession {
    child: Child,
    qmp: Qmp,
    log_path: PathBuf,
}

impl VmSession {
    /// Spawns `command`, waits up to 30 s for the QMP socket and connects.
    pub fn start(
        command: &QemuCommand,
        endpoint: &QmpEndpoint,
        log_path: &Path,
    ) -> Result<Self, SessionError> {
        #[cfg(unix)]
        if let QmpEndpoint::UnixSocket(socket) = endpoint
            && socket.exists()
        {
            let _ = fs::remove_file(socket);
        }
        if let Some(parent) = log_path.parent() {
            fs::create_dir_all(parent).map_err(SessionError::Io)?;
        }
        let log = File::create(log_path).map_err(SessionError::Io)?;
        let log_err = log.try_clone().map_err(SessionError::Io)?;

        let mut child = Command::new(&command.program)
            .args(&command.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(log_err))
            // The app reads these host-side; QEMU does not need them, and the
            // VM process should not carry setup secrets in its environment.
            .env_remove("IDUNN_SETUP_PASSWORD")
            .env_remove("IDUNN_OSK")
            .env_remove("IDUNN_SETUP_FULL_NAME")
            .spawn()
            .map_err(SessionError::Spawn)?;

        let deadline = Instant::now() + QMP_TIMEOUT;
        let qmp = loop {
            let connected = match endpoint {
                #[cfg(unix)]
                QmpEndpoint::UnixSocket(socket) => Qmp::connect(socket),
                QmpEndpoint::Tcp(address) => Qmp::connect_tcp(address),
            };
            match connected {
                Ok(qmp) => break qmp,
                Err(error) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        return Err(SessionError::Exited(format!(
                            "状态 {status}：{}",
                            log_tail(log_path)
                        )));
                    }
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(SessionError::Timeout(format!(
                            "QMP 未在 {} 秒内就绪：{error}",
                            QMP_TIMEOUT.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        };

        Ok(VmSession {
            child,
            qmp,
            log_path: log_path.to_path_buf(),
        })
    }

    /// The VM's run state, e.g. `running`, `paused` or `shutdown`.
    /// OS process id of the running QEMU instance.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn status(&mut self) -> Result<String, SessionError> {
        self.qmp
            .status()
            .map_err(|error| SessionError::Qmp(error.to_string()))
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Resets the guest (QMP `system_reset`); QEMU and the QMP connection stay
    /// up, so the VNC session keeps working across the reboot.
    pub fn reset(&mut self) -> Result<(), SessionError> {
        self.qmp
            .execute("system_reset", None)
            .map(|_| ())
            .map_err(|error| SessionError::Qmp(error.to_string()))
    }

    /// Sends QMP `quit` and waits for the process; kills it if it lingers.
    pub fn stop(&mut self) -> Result<(), SessionError> {
        let _ = self.qmp.quit();
        let deadline = Instant::now() + STOP_TIMEOUT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(100));
                }
                Ok(None) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Ok(());
                }
                Err(error) => return Err(SessionError::Io(error)),
            }
        }
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Runs an HMP command (e.g. `info status`) and returns its output.
    pub fn hmp(&mut self, command: &str) -> Result<String, SessionError> {
        self.qmp
            .human_monitor(command)
            .map_err(|error| SessionError::Qmp(error.to_string()))
    }

    /// Saves an internal snapshot of the VM's qcow2 disks.
    pub fn save_snapshot(&mut self, name: &str) -> Result<(), SessionError> {
        validate_snapshot_name(name)?;
        self.hmp(&format!("savevm {name}")).map(|_| ())
    }

    /// Restores an internal snapshot saved with [`Self::save_snapshot`].
    pub fn load_snapshot(&mut self, name: &str) -> Result<(), SessionError> {
        validate_snapshot_name(name)?;
        self.hmp(&format!("loadvm {name}")).map(|_| ())
    }

    /// Deletes an internal snapshot.
    /// Saves a disk-only snapshot (no VM RAM state).
    ///
    /// macOS needs the invariant-TSC CPUID bit, which makes the VM state
    /// non-migratable and therefore rules out `savevm`. A paused internal disk
    /// snapshot still captures the installed system, and the next launch boots
    /// from it after reverting the disk.
    pub fn save_disk_snapshot(&mut self, name: &str) -> Result<(), SessionError> {
        validate_snapshot_name(name)?;
        self.qmp
            .stop()
            .map_err(|error| SessionError::Qmp(error.to_string()))?;
        // Re-saving a template refreshes it: drop the previous internal
        // snapshot first. "not found" is the normal first-save case and is
        // ignored; a real failure will surface when creating the new snapshot.
        let _ = self.qmp.snapshot_internal_delete_sync("MacHDD", name);
        let saved = self.qmp.snapshot_internal_sync("MacHDD", name);
        let resumed = self.qmp.cont();
        saved.map_err(|error| SessionError::Qmp(error.to_string()))?;
        resumed.map_err(|error| SessionError::Qmp(error.to_string()))?;
        Ok(())
    }

    pub fn delete_snapshot(&mut self, name: &str) -> Result<(), SessionError> {
        validate_snapshot_name(name)?;
        self.hmp(&format!("delvm {name}")).map(|_| ())
    }
}

/// Snapshot names become part of an HMP command, so allow only a simple
/// identifier.
pub fn validate_snapshot_name(name: &str) -> Result<(), SessionError> {
    if name.is_empty()
        || name.len() > 32
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Err(SessionError::Qmp(format!("非法的快照名：{name}")))
    } else {
        Ok(())
    }
}

impl Drop for VmSession {
    fn drop(&mut self) {
        // Never leave an orphaned QEMU behind.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.qmp.quit();
            for _ in 0..20 {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn log_tail(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .rev()
        .take(8)
        .rev()
        .copied()
        .collect::<Vec<_>>()
        .join(" | ")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn qemu_available() -> bool {
        Command::new("qemu-system-x86_64")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
            && Path::new("/dev/kvm").exists()
    }

    #[test]
    fn starts_minimal_qemu_and_reads_status() {
        if !qemu_available() {
            return;
        }
        let dir = crate::test_support::TestDir::new("session");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("qmp.sock");
        let disk = dir.join("disk.qcow2");
        let created = Command::new(crate::qemu::qemu_img_binary())
            .args(["create", "-f", "qcow2"])
            .arg(&disk)
            .arg("64M")
            .status()
            .unwrap();
        assert!(created.success());
        let command = QemuCommand::new(vec![
            "-machine".into(),
            "q35,accel=kvm".into(),
            "-m".into(),
            "128".into(),
            "-display".into(),
            "none".into(),
            "-monitor".into(),
            "none".into(),
            "-nodefaults".into(),
            "-drive".into(),
            format!("id=hd0,if=none,format=qcow2,file={}", disk.display()),
            "-device".into(),
            "ide-hd,drive=hd0".into(),
            "-qmp".into(),
            format!("unix:{},server=on,wait=off", socket.display()),
        ]);
        let endpoint = QmpEndpoint::UnixSocket(socket);
        let mut session = VmSession::start(&command, &endpoint, &dir.join("qemu.log")).unwrap();
        let status = session.status().unwrap();
        assert!(
            matches!(status.as_str(), "running" | "paused"),
            "unexpected status: {status}"
        );
        assert!(session.is_running());
        assert!(
            session
                .hmp("info status")
                .unwrap()
                .to_lowercase()
                .contains("running")
        );

        session.save_snapshot("base").unwrap();
        assert!(
            session.hmp("info snapshots").unwrap().contains("base"),
            "snapshot not listed"
        );
        session.load_snapshot("base").unwrap();
        session.delete_snapshot("base").unwrap();
        assert!(!session.hmp("info snapshots").unwrap().contains("base"));
        session.reset().unwrap();
        assert!(session.is_running());
        session.stop().unwrap();
        assert!(!session.is_running());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_names_must_be_simple_identifiers() {
        assert!(validate_snapshot_name("installed").is_ok());
        assert!(validate_snapshot_name("base_1").is_ok());
        assert!(validate_snapshot_name("").is_err());
        assert!(validate_snapshot_name("a b").is_err());
        assert!(validate_snapshot_name("x; quit").is_err());
        assert!(validate_snapshot_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn exited_process_error_includes_log_tail() {
        let dir = crate::test_support::TestDir::new("session-exit");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("qmp.sock");
        let command = QemuCommand {
            program: "/bin/sh".to_string(),
            args: vec![
                "-c".to_string(),
                "echo boom-from-qemu >&2; exit 3".to_string(),
            ],
        };
        let error = match VmSession::start(
            &command,
            &QmpEndpoint::UnixSocket(socket),
            &dir.join("qemu.log"),
        ) {
            Ok(_) => panic!("expected the process to fail before QMP connect"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(message.contains("boom-from-qemu"), "{message}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_spawn_failure() {
        let dir = crate::test_support::TestDir::new("session-bad");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("qmp.sock");
        let command = QemuCommand {
            program: "idunn-no-such-qemu-binary".to_string(),
            args: vec![],
        };
        let endpoint = QmpEndpoint::UnixSocket(socket);
        match VmSession::start(&command, &endpoint, &dir.join("qemu.log")) {
            Err(SessionError::Spawn(_)) => {}
            Err(other) => panic!("expected spawn failure, got {other}"),
            Ok(_) => panic!("expected spawn failure, got a session"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

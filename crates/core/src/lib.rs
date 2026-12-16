// SPDX-License-Identifier: GPL-3.0-or-later

//! Host-side logic for running macOS in a VM on x86_64 Linux.
//!
//! The GUI (`idunn`) is a thin layer over this crate: probe the host, prepare
//! OpenCore/images, build the QEMU command line, and talk to QEMU over QMP.

pub mod config;
pub mod diagnostics;
pub mod dmg;
pub mod esp;
pub mod image;
pub mod install_script;
pub mod kexts;
pub mod offline;
pub mod opencore;
pub mod paths;
pub mod pkg;
pub mod platform;
pub mod prepare;
pub mod probe;
pub mod qemu;
pub mod qmp;
pub mod recovery;
pub mod screen;
pub mod session;
pub mod setup_script;
pub mod targets;
pub mod update;
pub mod vfio;
pub mod vmstate;
pub mod vnc;
#[cfg(target_os = "macos")]
pub mod vz;

#[cfg(test)]
pub(crate) mod test_support {
    use std::ffi::OsStr;
    use std::ops::Deref;
    use std::path::{Path, PathBuf};

    /// Test-only temporary directory removed when the test function returns.
    #[derive(Debug)]
    pub(crate) struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        pub(crate) fn new(prefix: &str) -> Self {
            Self {
                path: std::env::temp_dir().join(format!("idunn-{prefix}-{}", std::process::id())),
            }
        }
    }

    impl Deref for TestDir {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.path
        }
    }

    impl AsRef<Path> for TestDir {
        fn as_ref(&self) -> &Path {
            &self.path
        }
    }

    impl AsRef<OsStr> for TestDir {
        fn as_ref(&self) -> &OsStr {
            self.path.as_os_str()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

// SPDX-License-Identifier: GPL-3.0-or-later

//! Application updates directly from GitHub Releases.
//!
//! [`RELEASE_API_URL`] is the public GitHub REST endpoint for the latest
//! release. The release tag supplies the version, its body supplies the
//! changelog, and the best matching platform asset supplies the download URL,
//! size and optional SHA-256 digest. No separate update manifest is used.
//! Downloading is shared; applying is platform-specific:
//!
//! - Linux: replace the running AppImage in place, or launch the `.deb`
//!   installer through `pkexec apt-get` when available.
//! - macOS: unpack an `Idunn.app` zip and let a helper replace the bundle after
//!   the current process exits; `.dmg`/`.pkg` are opened for manual install.
//! - Windows: unpack a zip and let a batch helper replace the exe after exit;
//!   `.exe`/`.msi` installers are launched directly.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Fixed update source: the latest public GitHub Release.
pub const RELEASE_API_URL: &str = "https://api.github.com/repos/abccyz/idunn/releases/latest";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The GitHub Releases API URL, overridable with `IDUNN_UPDATE_URL` for
/// mirrors and tests.
pub fn release_api_url() -> String {
    std::env::var("IDUNN_UPDATE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| RELEASE_API_URL.to_string())
}

/// Platform key used to select the release asset for this build.
pub const fn platform_key() -> &'static str {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "macos-x86_64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x86_64"
    } else {
        "unknown"
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpdateMode {
    Force,
    Notify,
    #[default]
    Voluntary,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// GitHub asset digest, usually `sha256:<64 hex digits>` when present.
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current: String,
        latest: Option<String>,
    },
    Available(UpdateInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub platform: String,
    pub version: String,
    pub current_version: String,
    pub download_url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
    pub changelog: String,
    pub mode: UpdateMode,
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub message: String,
}

fn valid_version(version: &str) -> bool {
    let version = version.trim().trim_start_matches('v');
    !version.is_empty()
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

/// Compares dotted numeric versions, padding missing segments with zero.
pub fn version_cmp(left: &str, right: &str) -> i32 {
    let parse = |version: &str| -> Vec<u64> {
        version
            .trim()
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.trim().parse::<u64>().unwrap_or(0))
            .collect()
    };
    let left = parse(left);
    let right = parse(right);
    for index in 0..left.len().max(right.len()) {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        if a != b {
            return if a < b { -1 } else { 1 };
        }
    }
    0
}

fn asset_format(name: &str) -> Option<String> {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.trim().to_ascii_lowercase())
        .filter(|extension| !extension.is_empty())
}

/// Assigns a preference rank to a release asset for `platform`; lower is
/// preferred. Assets naming another architecture or operating system are
/// rejected so a release can carry several platform packages at once.
fn asset_priority(platform: &str, asset: &GithubReleaseAsset) -> Option<u8> {
    let (os, arch) = platform.split_once('-')?;
    let name = asset.name.to_ascii_lowercase();
    let format = asset_format(&name)?;

    let mentions_arch = ["x86_64", "amd64", "x64", "aarch64", "arm64"]
        .iter()
        .any(|token| name.contains(token));
    let matches_arch = match arch {
        "x86_64" => ["x86_64", "amd64", "x64"]
            .iter()
            .any(|token| name.contains(token)),
        "aarch64" => ["aarch64", "arm64"]
            .iter()
            .any(|token| name.contains(token)),
        _ => false,
    };
    if mentions_arch && !matches_arch {
        return None;
    }

    match os {
        "linux" => {
            if name.contains("windows") || name.contains("macos") || name.contains("darwin") {
                return None;
            }
            match format.as_str() {
                "appimage" => Some(0),
                "deb" => Some(1),
                _ => None,
            }
        }
        "macos" => {
            if name.contains("windows") || name.contains("linux") {
                return None;
            }
            if !(name.contains("macos") || name.contains("darwin") || name.contains("osx")) {
                return None;
            }
            match format.as_str() {
                "zip" => Some(0),
                "pkg" => Some(1),
                "dmg" => Some(2),
                _ => None,
            }
        }
        "windows" => {
            if name.contains("macos") || name.contains("linux") {
                return None;
            }
            match format.as_str() {
                "zip" if name.contains("windows") || name.contains("win64") => Some(0),
                "exe" => Some(1),
                "msi" => Some(2),
                _ => None,
            }
        }
        _ => None,
    }
}

fn select_asset<'a>(release: &'a GithubRelease, platform: &str) -> Option<&'a GithubReleaseAsset> {
    release
        .assets
        .iter()
        .filter_map(|asset| asset_priority(platform, asset).map(|priority| (priority, asset)))
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, asset)| asset)
}

fn asset_sha256(asset: &GithubReleaseAsset) -> Result<Option<String>, String> {
    let Some(digest) = asset.digest.as_deref().map(str::trim) else {
        return Ok(None);
    };
    let Some((algorithm, value)) = digest.split_once(':') else {
        return Ok(None);
    };
    if !algorithm.trim().eq_ignore_ascii_case("sha256") {
        return Ok(None);
    }
    let value = value.trim();
    if value.len() != 64 || !value.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("GitHub Release 资产 sha256 格式非法".to_string());
    }
    Ok(Some(value.to_ascii_lowercase()))
}

/// Parses a GitHub Release response and selects the update for
/// `platform`/`current`.
pub fn parse_release(text: &str, platform: &str, current: &str) -> Result<CheckOutcome, String> {
    let release: GithubRelease = serde_json::from_str(text)
        .map_err(|error| format!("GitHub Release 响应解析失败：{error}"))?;
    if release.draft || release.prerelease {
        return Err("GitHub Release 不是正式发布版本".to_string());
    }
    let latest = release.tag_name.trim().trim_start_matches('v').to_string();
    if !valid_version(&latest) {
        return Err(format!(
            "GitHub Release tag 版本号非法：{}",
            release.tag_name
        ));
    }
    if version_cmp(current, &latest) >= 0 {
        return Ok(CheckOutcome::UpToDate {
            current: current.to_string(),
            latest: Some(latest),
        });
    }
    let Some(asset) = select_asset(&release, platform) else {
        return Err(format!(
            "GitHub Release {latest} 中没有适用于 {platform} 的安装包"
        ));
    };
    if !(asset.browser_download_url.starts_with("https://")
        || asset.browser_download_url.starts_with("http://"))
    {
        return Err("GitHub Release 资产下载地址不是 http(s) URL".to_string());
    }
    let changelog = release
        .body
        .as_deref()
        .filter(|body| !body.trim().is_empty())
        .or(release.name.as_deref())
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(CheckOutcome::Available(UpdateInfo {
        platform: platform.to_string(),
        version: latest,
        current_version: current.to_string(),
        download_url: asset.browser_download_url.clone(),
        sha256: asset_sha256(asset)?,
        size: (asset.size > 0).then_some(asset.size),
        changelog,
        mode: UpdateMode::Voluntary,
        format: asset_format(&asset.name),
    }))
}

fn user_agent() -> String {
    format!("Idunn/{}", CURRENT_VERSION)
}

fn agent() -> Result<ureq::Agent, String> {
    // ureq's `native-tls` feature only provides the adapter; the connector
    // must be installed explicitly. Without it HTTPS fails with "no TLS
    // backend is configured".
    let connector = ureq::native_tls::TlsConnector::builder()
        .build()
        .map_err(|error| format!("初始化 TLS 连接器失败：{error}"))?;
    Ok(ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(connector))
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build())
}

/// Fetches the latest GitHub Release and evaluates the update for the current
/// platform.
pub fn check() -> Result<CheckOutcome, String> {
    check_from(&release_api_url(), platform_key(), CURRENT_VERSION)
}

const CHECK_ATTEMPTS: u32 = 3;

fn retryable_check_error(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Status(code, _) => *code == 429 || (500..=599).contains(code),
        ureq::Error::Transport(_) => true,
    }
}

/// Fetches a GitHub Releases API URL and evaluates it (used by tests and
/// mirrors).
/// Transient failures (network transport, 429, 5xx) are retried up to
/// [`CHECK_ATTEMPTS`] times with a short backoff.
pub fn check_from(url: &str, platform: &str, current: &str) -> Result<CheckOutcome, String> {
    let separator = if url.contains('?') { '&' } else { '?' };
    let agent = agent()?;
    let mut last_error = String::new();
    for attempt in 0..CHECK_ATTEMPTS {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let attempt_url = format!("{url}{separator}t={stamp}");
        match agent
            .get(&attempt_url)
            .set("User-Agent", &user_agent())
            .set("Accept", "application/vnd.github+json")
            .set("X-GitHub-Api-Version", "2022-11-28")
            .call()
        {
            Ok(response) => {
                let mut text = String::new();
                match response
                    .into_reader()
                    .take(4 * 1024 * 1024)
                    .read_to_string(&mut text)
                {
                    Ok(_) => return parse_release(&text, platform, current),
                    Err(error) => {
                        last_error = format!("读取 GitHub Release 失败：{error}");
                    }
                }
            }
            Err(error) => {
                last_error = format!("检查更新失败：{error}");
                if !retryable_check_error(&error) || attempt + 1 == CHECK_ATTEMPTS {
                    break;
                }
            }
        }
        if attempt + 1 < CHECK_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(300 * u64::from(attempt + 1)));
        }
    }
    Err(last_error)
}

/// Directory where downloaded update artifacts and staging files live.
pub fn update_dir() -> PathBuf {
    crate::paths::data_dir().join("updates")
}

/// Derives a safe local file name from the artifact URL.
pub fn artifact_name(url: &str) -> String {
    let path = url
        .split('#')
        .next()
        .unwrap_or(url)
        .split('?')
        .next()
        .unwrap_or(url);
    let raw = path.rsplit('/').next().unwrap_or("idunn-update");
    let decoded = raw.replace("%20", " ");
    let name: String = decoded
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name.chars().all(|c| c == '.') {
        "idunn-update".to_string()
    } else {
        name
    }
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Streams the artifact to the updates directory, verifying size and SHA-256.
pub fn download_update(
    info: &UpdateInfo,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    download_update_to(&update_dir(), info, progress)
}

/// Downloads into an explicit directory (used by tests and mirrors).
pub fn download_update_to(
    dir: &Path,
    info: &UpdateInfo,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    const DOWNLOAD_ATTEMPTS: u32 = 3;
    let mut last_error = String::new();
    for attempt in 0..DOWNLOAD_ATTEMPTS {
        match download_once(dir, info, &mut progress) {
            Ok(path) => return Ok(path),
            Err(error) => {
                last_error = error;
                if attempt + 1 < DOWNLOAD_ATTEMPTS {
                    std::thread::sleep(Duration::from_millis(300 * u64::from(attempt + 1)));
                }
            }
        }
    }
    Err(last_error)
}

fn download_once(
    dir: &Path,
    info: &UpdateInfo,
    progress: &mut impl FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|error| format!("创建更新目录失败：{error}"))?;
    let dest = dir.join(artifact_name(&info.download_url));
    let part = dest.with_file_name(format!(
        "{}.part",
        dest.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "idunn-update".to_string())
    ));
    let _ = fs::remove_file(&part);
    let response = agent()?
        .get(&info.download_url)
        .set("User-Agent", &user_agent())
        .call()
        .map_err(|error| format!("下载更新失败：{error}"))?;
    let total = info.size.or_else(|| {
        response
            .header("Content-Length")
            .and_then(|value| value.parse().ok())
    });
    let mut reader = response.into_reader();
    let mut file = fs::File::create(&part).map_err(|error| format!("创建更新文件失败：{error}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    let outcome: Result<(), String> = (|| {
        loop {
            let read = reader
                .read(&mut buffer)
                .map_err(|error| format!("读取更新文件失败：{error}"))?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])
                .map_err(|error| format!("写入更新文件失败：{error}"))?;
            hasher.update(&buffer[..read]);
            downloaded += read as u64;
            progress(downloaded, total);
        }
        file.flush()
            .map_err(|error| format!("刷新更新文件失败：{error}"))?;
        if let Some(size) = info.size
            && downloaded != size
        {
            return Err(format!(
                "下载不完整：Release 声明 {size} 字节，实际 {downloaded} 字节"
            ));
        }
        if let Some(expected) = &info.sha256 {
            let actual = hex(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!(
                    "SHA-256 校验失败（期望 {expected}，实际 {actual}）"
                ));
            }
        }
        Ok(())
    })();
    if let Err(error) = outcome {
        let _ = fs::remove_file(&part);
        return Err(error);
    }
    drop(file);
    if let Err(error) = fs::rename(&part, &dest) {
        let _ = fs::remove_file(&part);
        return Err(format!("保存更新文件失败：{error}"));
    }
    Ok(dest)
}

fn artifact_kind(info: &UpdateInfo) -> String {
    if let Some(format) = &info.format {
        return format.trim().trim_start_matches('.').to_ascii_lowercase();
    }
    info.download_url
        .split('?')
        .next()
        .unwrap_or("")
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(target_os = "linux")]
fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

#[cfg(target_os = "linux")]
fn spawn_detached(command: &mut Command) -> Result<(), std::io::Error> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)
        .map_err(|error| format!("读取文件权限失败：{error}"))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).map_err(|error| format!("设置文件权限失败：{error}"))
}

/// Copies `source` next to `target` and atomically renames it into place.
#[cfg(unix)]
#[cfg(target_os = "linux")]
fn replace_file(source: &Path, target: &Path, executable: bool) -> Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "目标路径没有父目录".to_string())?;
    let file_name = target
        .file_name()
        .ok_or_else(|| "目标路径没有文件名".to_string())?;
    let temp = parent.join(format!(".{}.new", file_name.to_string_lossy()));
    fs::copy(source, &temp).map_err(|error| format!("复制更新文件失败：{error}"))?;
    if executable && let Err(error) = make_executable(&temp) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(format!("替换文件失败：{error}"));
    }
    Ok(())
}

/// Applies a verified download according to the host platform.
pub fn apply_update(path: &Path, info: &UpdateInfo) -> Result<ApplyOutcome, String> {
    #[cfg(target_os = "linux")]
    {
        linux_apply(path, info)
    }
    #[cfg(target_os = "macos")]
    {
        macos_apply(path, info)
    }
    #[cfg(target_os = "windows")]
    {
        windows_apply(path, info)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = info;
        Ok(ApplyOutcome {
            message: format!("更新已下载到 {}，请手动安装。", path.display()),
        })
    }
}

#[cfg(target_os = "linux")]
fn linux_apply(path: &Path, info: &UpdateInfo) -> Result<ApplyOutcome, String> {
    match artifact_kind(info).as_str() {
        "appimage" => {
            let Some(target) = std::env::var_os("APPIMAGE").filter(|value| !value.is_empty())
            else {
                return Ok(ApplyOutcome {
                    message: format!(
                        "更新已下载到 {}。当前不是从 AppImage 启动，请退出后改用新文件。",
                        path.display()
                    ),
                });
            };
            let target = PathBuf::from(target);
            replace_file(path, &target, true)?;
            Ok(ApplyOutcome {
                message: format!(
                    "新版本已写入 {}，请退出并重新打开 Idunn 完成更新。",
                    target.display()
                ),
            })
        }
        "deb" => {
            if command_exists("pkexec") && command_exists("apt-get") {
                let mut command = Command::new("pkexec");
                command
                    .args([
                        "apt-get",
                        "install",
                        "-y",
                        "--allow-downgrades",
                        "--reinstall",
                    ])
                    .arg(path);
                if let Err(error) = spawn_detached(&mut command) {
                    return Err(format!("启动安装程序失败：{error}"));
                }
                Ok(ApplyOutcome {
                    message: "已启动系统安装程序（可能要求管理员密码），完成后请重新打开 Idunn。"
                        .to_string(),
                })
            } else {
                Ok(ApplyOutcome {
                    message: format!("安装包已下载到 {}，请手动安装。", path.display()),
                })
            }
        }
        _ => Ok(ApplyOutcome {
            message: format!("更新包已下载到 {}，请手动安装。", path.display()),
        }),
    }
}

#[cfg(target_os = "macos")]
fn macos_apply(path: &Path, info: &UpdateInfo) -> Result<ApplyOutcome, String> {
    match artifact_kind(info).as_str() {
        "zip" => macos_stage_bundle_update(path),
        "dmg" | "pkg" => {
            Command::new("open")
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| format!("打开更新安装包失败：{error}"))?;
            Ok(ApplyOutcome {
                message: "已打开更新安装包，请按系统提示完成安装。".to_string(),
            })
        }
        _ => Ok(ApplyOutcome {
            message: format!("更新包已下载到 {}，请手动安装。", path.display()),
        }),
    }
}

#[cfg(any(target_os = "macos", test))]
fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

#[cfg(any(target_os = "macos", test))]
fn macos_installer_script(pid: u32, bundle: &Path, staged_app: &Path) -> String {
    format!(
        "#!/bin/sh\nwhile kill -0 {pid} 2>/dev/null; do sleep 1; done\nrm -rf {bundle}\nmv {staged} {bundle}\nopen {bundle}\n",
        bundle = shell_quote(bundle),
        staged = shell_quote(staged_app),
    )
}

#[cfg(target_os = "macos")]
fn macos_stage_bundle_update(path: &Path) -> Result<ApplyOutcome, String> {
    let current = std::env::current_exe().map_err(|error| format!("定位当前程序失败：{error}"))?;
    let bundle = current
        .parent()
        .and_then(|path| path.parent())
        .and_then(|path| path.parent())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .map(Path::to_path_buf);
    let Some(bundle) = bundle else {
        return Ok(ApplyOutcome {
            message: format!(
                "更新包已下载到 {}。当前不是 .app 安装，请退出后手动替换应用。",
                path.display()
            ),
        });
    };
    let staging = update_dir().join(format!("macos-staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| format!("创建更新目录失败：{error}"))?;
    let status = Command::new("ditto")
        .args(["-x", "-k"])
        .arg(path)
        .arg(&staging)
        .status()
        .map_err(|error| format!("解压更新包失败：{error}"))?;
    if !status.success() {
        return Err("解压更新包失败（ditto 返回错误）".to_string());
    }
    let staged_app = fs::read_dir(&staging)
        .map_err(|error| format!("读取更新目录失败：{error}"))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .ok_or_else(|| "更新包中没有 Idunn.app".to_string())?;
    let script = update_dir().join("install-update.sh");
    let script_text = macos_installer_script(std::process::id(), &bundle, &staged_app);
    fs::write(&script, script_text).map_err(|error| format!("写入更新脚本失败：{error}"))?;
    make_executable(&script)?;
    Command::new("/bin/sh")
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("启动更新脚本失败：{error}"))?;
    Ok(ApplyOutcome {
        message: "更新已准备好，退出 Idunn 后将自动替换并重新打开。".to_string(),
    })
}

#[cfg(target_os = "windows")]
fn windows_apply(path: &Path, info: &UpdateInfo) -> Result<ApplyOutcome, String> {
    match artifact_kind(info).as_str() {
        "zip" => windows_stage_exe_update(path),
        "msi" => {
            Command::new("msiexec")
                .arg("/i")
                .arg(path)
                .spawn()
                .map_err(|error| format!("启动 MSI 安装程序失败：{error}"))?;
            Ok(ApplyOutcome {
                message: "已启动更新安装程序，请按提示完成升级。".to_string(),
            })
        }
        "exe" => {
            Command::new(path)
                .spawn()
                .map_err(|error| format!("启动更新安装程序失败：{error}"))?;
            Ok(ApplyOutcome {
                message: "已启动更新安装程序，请按提示完成升级。".to_string(),
            })
        }
        _ => Ok(ApplyOutcome {
            message: format!("更新包已下载到 {}，请手动安装。", path.display()),
        }),
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_installer_batch(pid: u32, staged_exe: &Path, current_exe: &Path) -> String {
    format!(
        "@echo off\r\n:wait\r\ntasklist /FI \"PID eq {pid}\" 2>NUL | find \"{pid}\" >NUL\r\nif not errorlevel 1 (\r\n  ping -n 2 127.0.0.1 >NUL\r\n  goto wait\r\n)\r\ncopy /Y \"{staged}\" \"{current}\" >NUL\r\nstart \"\" \"{current}\"\r\ndel \"%~f0\"\r\n",
        staged = staged_exe.display(),
        current = current_exe.display(),
    )
}

#[cfg(target_os = "windows")]
fn windows_stage_exe_update(path: &Path) -> Result<ApplyOutcome, String> {
    let current = std::env::current_exe().map_err(|error| format!("定位当前程序失败：{error}"))?;
    let staging = update_dir().join(format!("windows-staging-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging).map_err(|error| format!("创建更新目录失败：{error}"))?;
    let file = fs::File::open(path).map_err(|error| format!("打开更新包失败：{error}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("读取更新包失败：{error}"))?;
    archive
        .extract(&staging)
        .map_err(|error| format!("解压更新包失败：{error}"))?;
    let staged_exe = fs::read_dir(&staging)
        .map_err(|error| format!("读取更新目录失败：{error}"))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("idunn.exe"))
        })
        .ok_or_else(|| "更新包中没有 idunn.exe".to_string())?;
    let batch = update_dir().join("install-update.bat");
    let script = windows_installer_batch(std::process::id(), &staged_exe, &current);
    fs::write(&batch, script).map_err(|error| format!("写入更新脚本失败：{error}"))?;
    Command::new("cmd")
        .args(["/C", "start", "", "/b"])
        .arg(&batch)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("启动更新脚本失败：{error}"))?;
    Ok(ApplyOutcome {
        message: "更新已准备好，退出 Idunn 后将自动替换并重新启动。".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, url: &str, size: u64, digest: Option<&str>) -> String {
        let digest = digest
            .map(|value| format!(r#","digest":"{value}""#))
            .unwrap_or_default();
        format!(r#"{{"name":"{name}","browser_download_url":"{url}","size":{size}{digest}}}"#)
    }

    fn release(tag: &str, assets: &[String]) -> String {
        format!(
            r#"{{"tag_name":"{tag}","name":"Idunn {tag}","body":"release notes for {tag}","draft":false,"prerelease":false,"assets":[{}]}}"#,
            assets.join(",")
        )
    }

    fn release_assets(version: &str) -> Vec<String> {
        let base = format!("https://github.com/abccyz/idunn/releases/download/v{version}");
        vec![
            asset(
                &format!("idunn-{version}-windows-x86_64.zip"),
                &format!("{base}/idunn-{version}-windows-x86_64.zip"),
                5000,
                None,
            ),
            asset(
                &format!("Idunn-{version}-macos.zip"),
                &format!("{base}/Idunn-{version}-macos.zip"),
                6000,
                None,
            ),
            asset(
                &format!("idunn_{version}_aarch64.AppImage"),
                &format!("{base}/idunn_{version}_aarch64.AppImage"),
                7000,
                None,
            ),
            asset(
                &format!("idunn_{version}_amd64.deb"),
                &format!("{base}/idunn_{version}_amd64.deb"),
                2048,
                None,
            ),
            asset(
                &format!("idunn_{version}_x86_64.AppImage"),
                &format!("{base}/idunn_{version}_x86_64.AppImage"),
                4096,
                Some("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
            ),
        ]
    }

    #[test]
    fn version_cmp_orders_numeric_parts() {
        assert_eq!(version_cmp("0.1.0", "0.1.0"), 0);
        assert_eq!(version_cmp("0.1.10", "0.1.2"), 1);
        assert_eq!(version_cmp("0.1.2", "0.1.10"), -1);
        assert_eq!(version_cmp("0.2", "0.2.0"), 0);
        assert_eq!(version_cmp("v1.0.0", "0.9.9"), 1);
    }

    #[test]
    fn selects_the_platform_asset_from_the_latest_release() {
        let text = release("v0.2.0", &release_assets("0.2.0"));
        let outcome = parse_release(&text, "linux-x86_64", "0.1.0").unwrap();
        let CheckOutcome::Available(info) = outcome else {
            panic!("expected an available update");
        };
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.mode, UpdateMode::Voluntary);
        assert_eq!(info.sha256.as_deref().map(str::len), Some(64));
        assert_eq!(info.format.as_deref(), Some("appimage"));
        assert_eq!(info.size, Some(4096));
        assert!(info.download_url.ends_with("idunn_0.2.0_x86_64.AppImage"));
        assert_eq!(info.changelog, "release notes for v0.2.0");

        let outcome = parse_release(&text, "linux-aarch64", "0.1.0").unwrap();
        let CheckOutcome::Available(info) = outcome else {
            panic!("expected aarch64 update");
        };
        assert!(info.download_url.ends_with("idunn_0.2.0_aarch64.AppImage"));
        assert!(info.sha256.is_none());

        let outcome = parse_release(&text, "macos-aarch64", "0.1.0").unwrap();
        let CheckOutcome::Available(info) = outcome else {
            panic!("expected macOS update");
        };
        assert_eq!(info.format.as_deref(), Some("zip"));
        assert!(info.download_url.ends_with("Idunn-0.2.0-macos.zip"));

        let outcome = parse_release(&text, "windows-x86_64", "0.1.0").unwrap();
        let CheckOutcome::Available(info) = outcome else {
            panic!("expected Windows update");
        };
        assert_eq!(info.format.as_deref(), Some("zip"));
        assert!(
            info.download_url
                .ends_with("idunn-0.2.0-windows-x86_64.zip")
        );
    }

    #[test]
    fn current_or_newer_versions_are_up_to_date() {
        let text = release("v0.1.0", &[]);
        let outcome = parse_release(&text, "linux-x86_64", "0.1.0").unwrap();
        assert!(matches!(
            outcome,
            CheckOutcome::UpToDate { latest: Some(version), .. } if version == "0.1.0"
        ));
        let outcome = parse_release(&text, "windows-x86_64", "0.2.0").unwrap();
        assert!(matches!(
            outcome,
            CheckOutcome::UpToDate { latest: Some(version), .. } if version == "0.1.0"
        ));
    }

    #[test]
    fn newer_release_without_matching_asset_is_reported() {
        let error = parse_release(&release("v0.2.0", &[]), "linux-x86_64", "0.1.0").unwrap_err();
        assert!(error.contains("没有适用于 linux-x86_64 的安装包"));

        let assets = vec![asset(
            "idunn_0.2.0_x86_64.AppImage",
            "https://example.test/idunn_0.2.0_x86_64.AppImage",
            4096,
            None,
        )];
        let error =
            parse_release(&release("v0.2.0", &assets), "linux-aarch64", "0.1.0").unwrap_err();
        assert!(error.contains("没有适用于 linux-aarch64 的安装包"));
    }

    #[test]
    fn rejects_invalid_or_prerelease_github_release_data() {
        assert!(parse_release("not json", "linux-x86_64", "0.1.0").is_err());
        assert!(parse_release(&release("nightly", &[]), "linux-x86_64", "0.1.0").is_err());
        let prerelease =
            release("v0.2.0", &[]).replace("\"prerelease\":false", "\"prerelease\":true");
        assert!(parse_release(&prerelease, "linux-x86_64", "0.1.0").is_err());
        let draft = release("v0.2.0", &[]).replace("\"draft\":false", "\"draft\":true");
        assert!(parse_release(&draft, "linux-x86_64", "0.1.0").is_err());
        let assets = vec![asset(
            "idunn_0.2.0_x86_64.AppImage",
            "https://example.test/idunn_0.2.0_x86_64.AppImage",
            4096,
            Some("sha256:not-a-digest"),
        )];
        assert!(parse_release(&release("v0.2.0", &assets), "linux-x86_64", "0.1.0").is_err());
    }

    #[test]
    fn artifact_names_are_sanitized() {
        assert_eq!(
            artifact_name("https://example.test/a/Idunn_0.1.0_x86_64.AppImage?x=1"),
            "Idunn_0.1.0_x86_64.AppImage"
        );
        assert_eq!(
            artifact_name("https://example.test/a/My%20App%2Fevil.zip"),
            "My_App_2Fevil.zip"
        );
        assert_eq!(artifact_name("https://example.test/"), "idunn-update");
    }

    #[test]
    fn macos_installer_script_waits_for_exit_and_swaps_bundle() {
        let script = macos_installer_script(
            4242,
            Path::new("/Applications/Idunn's App.app"),
            Path::new("/tmp/staging/Idunn.app"),
        );
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("kill -0 4242"));
        assert!(script.contains("rm -rf '/Applications/Idunn'\\''s App.app'"));
        assert!(script.contains("mv '/tmp/staging/Idunn.app' '/Applications/Idunn'\\''s App.app'"));
        assert!(script.contains("open '/Applications/Idunn'\\''s App.app'"));
    }

    #[test]
    fn windows_installer_batch_waits_for_exit_and_copies_exe() {
        let script = windows_installer_batch(
            77,
            Path::new(r"C:\stage\idunn.exe"),
            Path::new(r"C:\Apps\idunn.exe"),
        );
        assert!(script.starts_with("@echo off\r\n"));
        assert!(script.contains(r#"tasklist /FI "PID eq 77""#));
        assert!(script.contains(r#"copy /Y "C:\stage\idunn.exe" "C:\Apps\idunn.exe""#));
        assert!(script.contains(r#"start "" "C:\Apps\idunn.exe""#));
    }

    #[test]
    fn update_source_is_the_latest_github_release_api() {
        assert_eq!(
            RELEASE_API_URL,
            "https://api.github.com/repos/abccyz/idunn/releases/latest"
        );
    }

    #[test]
    fn retries_transient_release_errors() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = release("v0.1.0", &[]);
        let server = std::thread::spawn(move || {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer);
                if index == 0 {
                    let _ = stream.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                } else {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(body.as_bytes());
                }
            }
        });
        let url = format!("http://{addr}/releases/latest");
        let outcome = check_from(&url, "linux-x86_64", "0.1.0").unwrap();
        assert!(matches!(outcome, CheckOutcome::UpToDate { .. }));
        server.join().unwrap();
    }

    #[test]
    fn retries_transient_download_errors() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let payload = b"retry-download-payload".to_vec();
        let digest = Sha256::digest(&payload);
        let sha = hex(&digest);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let digest = format!("sha256:{sha}");
        let body = release(
            "v0.2.0",
            &[asset(
                "idunn_0.2.0_x86_64.AppImage",
                &format!("http://{addr}/artifact.bin"),
                payload.len() as u64,
                Some(&digest),
            )],
        )
        .into_bytes();
        let payload_clone = payload.clone();
        let server = std::thread::spawn(move || {
            let mut artifact_requests = 0u32;
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 2048];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                if request.starts_with("GET /releases/latest") {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes());
                    let _ = stream.write_all(&body);
                } else {
                    artifact_requests += 1;
                    if artifact_requests == 1 {
                        let _ = stream.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_clone.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&payload_clone);
                    }
                }
            }
        });

        let url = format!("http://{addr}/releases/latest");
        let CheckOutcome::Available(info) = check_from(&url, "linux-x86_64", "0.1.0").unwrap()
        else {
            panic!("expected update");
        };
        let dir = crate::test_support::TestDir::new("update-download-retry");
        let _ = fs::remove_dir_all(&dir);
        let path = download_update_to(&dir, &info, |_, _| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), payload);
        let _ = fs::remove_dir_all(&dir);
        server.join().unwrap();
    }

    #[test]
    fn checks_and_downloads_from_a_local_http_server() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let payload = b"idunn-update-integration-payload".to_vec();
        let digest = Sha256::digest(&payload);
        let sha = hex(&digest);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let digest = format!("sha256:{sha}");
        let body = release(
            "v0.2.0",
            &[asset(
                "idunn_0.2.0_x86_64.AppImage",
                &format!("http://{addr}/artifact.bin"),
                payload.len() as u64,
                Some(&digest),
            )],
        )
        .into_bytes();
        let payload_clone = payload.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 2048];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]);
                let body: &[u8] = if request.starts_with("GET /releases/latest") {
                    &body
                } else {
                    &payload_clone
                };
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let url = format!("http://{addr}/releases/latest");
        let outcome = check_from(&url, "linux-x86_64", "0.1.0").unwrap();
        let CheckOutcome::Available(info) = outcome else {
            panic!("expected an available update");
        };
        assert_eq!(info.version, "0.2.0");
        let dir = crate::test_support::TestDir::new("update-http");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = download_update_to(&dir, &info, |_, _| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), payload);
        assert_eq!(path.file_name().unwrap(), "artifact.bin");
        assert!(
            !dir.join(format!(
                "{}.part",
                path.file_name().unwrap().to_string_lossy()
            ))
            .exists()
        );
        let _ = fs::remove_dir_all(&dir);
        server.join().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn appimage_replacement_is_atomic_and_executable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::test_support::TestDir::new("update-replace");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("new.AppImage");
        let target = dir.join("old.AppImage");
        fs::write(&source, b"new bytes").unwrap();
        fs::write(&target, b"old bytes").unwrap();
        replace_file(&source, &target, true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new bytes");
        let mode = fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111);
        let _ = fs::remove_dir_all(&dir);
    }
}

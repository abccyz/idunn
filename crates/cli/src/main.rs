// SPDX-License-Identifier: GPL-3.0-or-later

//! Headless diagnostics for Idunn: print what the app would detect on this
//! host (platform, chosen target, virtualization, memory/disk, QEMU, GPUs).

use std::path::Path;
use std::process::ExitCode;

use idunn_core::config;
use idunn_core::diagnostics;
use idunn_core::image;
use idunn_core::platform::{Backend, Platform};
use idunn_core::prepare;
use idunn_core::probe::Hardware;
use idunn_core::update::{self, CheckOutcome, UpdateMode};
use idunn_core::vnc::VncClient;
use idunn_core::{paths, setup_script, targets, vmstate};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("probe") => {
            probe(&args[1..]);
            ExitCode::SUCCESS
        }
        Some("settings") => {
            settings(&args[1..]);
            ExitCode::SUCCESS
        }
        Some("prepare") => {
            prepare_target();
            ExitCode::SUCCESS
        }
        Some("diagnose") => diagnose(args.get(1).map(String::as_str)),
        Some("screenshot") => screenshot(&args[1..]),
        Some("extract-pkg") => extract_pkg(&args[1..]),
        Some("list-pkg") => list_pkg(&args[1..]),
        Some("offline-iso") => offline_iso(&args[1..]),
        Some("extract-payload") => extract_payload(&args[1..]),
        Some("check-update") => check_update(),
        Some("download-update") => download_update(),
        Some("download-installer") => download_installer(&args[1..]),
        Some("version") | Some("-V") | Some("--version") => {
            println!("idunn-cli {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("help") | Some("-h") | Some("--help") | None => {
            usage();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("idunn-cli: 未知命令 {other}");
            usage();
            ExitCode::from(2)
        }
    }
}

fn usage() {
    println!(
        "用法：idunn-cli <probe|settings|prepare|diagnose|screenshot|extract-pkg|list-pkg|offline-iso|extract-payload|check-update|download-update|download-installer>"
    );
    println!("       idunn-cli --version");
    println!("  probe [--json]  打印当前平台、目标、虚拟化和硬件探测结果（--json 为机器可读输出）");
    println!("  settings [--json]  打印已保存的设置（JSON 同样脱敏，密钥只显示是否已设置）");
    println!("  prepare   下载/校验镜像并组装 OpenCore 与 qcow2 磁盘");
    println!("  diagnose [OUT]  导出诊断包（默认当前目录 idunn-diagnostics.zip，密钥脱敏）");
    println!("  screenshot [OUT] [--port PORT]  抓取运行中 VM 的 VNC 画面为 PPM（默认 5900 端口）");
    println!(
        "  extract-pkg <InstallAssistant.pkg> <OUT_DIR> [--only 子串]  解包 XAR .pkg（可只解路径含子串的条目）"
    );
    println!("  list-pkg <InstallAssistant.pkg>  列出 XAR 包内路径，不读取文件数据");
    println!(
        "  offline-iso <InstallAssistant.pkg> [OUT.iso]  生成离线 ISO；省略输出路径时直接写入当前平台实例目录"
    );
    println!("  extract-payload <Payload> <OUT_DIR>  解包 pbzx/gzip/newc cpio 的安装载荷");
    println!("  check-update   读取 GitHub Releases 最新发布并输出 JSON（状态/平台/最新版本）");
    println!("  download-update  检查更新并下载、校验更新包（不安装）；无更新时不下载");
    println!(
        "  download-installer [--info] [--allow-sha1-mismatch] [OUT.pkg]  选择当前目标最新的 InstallAssistant.pkg；--info 只查询不下载"
    );
}

fn mode_name(mode: UpdateMode) -> &'static str {
    match mode {
        UpdateMode::Force => "force",
        UpdateMode::Notify => "notify",
        UpdateMode::Voluntary => "voluntary",
    }
}

fn extract_pkg(args: &[String]) -> ExitCode {
    let (Some(pkg), Some(dest)) = (args.first(), args.get(1)) else {
        eprintln!("用法：idunn-cli extract-pkg <InstallAssistant.pkg> <输出目录> [--only 子串]");
        return ExitCode::from(2);
    };
    let mut only: Option<&str> = None;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--only" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("extract-pkg: --only 需要一个路径子串");
                    return ExitCode::from(2);
                };
                only = Some(value);
                index += 2;
            }
            other => {
                eprintln!("extract-pkg: 未知参数 {other}");
                return ExitCode::from(2);
            }
        }
    }
    let result = match only {
        Some(filter) => {
            idunn_core::pkg::extract_xar_selected(Path::new(pkg), Path::new(dest), |rel| {
                rel.contains(filter)
            })
        }
        None => idunn_core::pkg::extract_xar(Path::new(pkg), Path::new(dest)),
    };
    match result {
        Ok(files) => {
            println!("已解包 {} 个文件/链接到 {dest}", files.len());
            if let Some(dmg) = files.iter().find(|rel| rel.ends_with("SharedSupport.dmg")) {
                println!("SharedSupport.dmg: {}", Path::new(dest).join(dmg).display());
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("extract-pkg: {error}");
            ExitCode::from(1)
        }
    }
}

fn list_pkg(args: &[String]) -> ExitCode {
    let Some(pkg) = args.first() else {
        eprintln!("用法：idunn-cli list-pkg <InstallAssistant.pkg>");
        return ExitCode::from(2);
    };
    match idunn_core::pkg::list_xar(Path::new(pkg)) {
        Ok(entries) => {
            for entry in entries {
                println!("{entry}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("list-pkg: {error}");
            ExitCode::from(1)
        }
    }
}

fn offline_iso(args: &[String]) -> ExitCode {
    let Some(pkg) = args.first() else {
        eprintln!("用法：idunn-cli offline-iso <InstallAssistant.pkg> [输出.iso]");
        return ExitCode::from(2);
    };
    let out = match args.get(1) {
        Some(out) => std::path::PathBuf::from(out),
        None => {
            let Some(target) = targets::for_platform(&Platform::detect())
                .into_iter()
                .next()
            else {
                eprintln!("offline-iso: 当前平台没有可用的目标");
                return ExitCode::from(2);
            };
            idunn_core::offline::default_iso_path(&idunn_core::paths::vm_dir(target.id))
        }
    };
    match idunn_core::offline::build_installer_iso(Path::new(pkg), &out) {
        Ok(()) => {
            println!("离线安装 ISO 已生成：{}", out.display());
            println!(
                "把 ISO 放到实例目录并命名为 InstallAssistant.iso（启动时自动挂载），或设置 IDUNN_INSTALL_ASSISTANT_ISO。"
            );
            if let Some(target) = targets::for_platform(&Platform::detect())
                .into_iter()
                .next()
            {
                let expected =
                    idunn_core::offline::default_iso_path(&idunn_core::paths::vm_dir(target.id));
                println!("当前平台自动挂载位置示例：{}", expected.display());
            }
            println!(
                "恢复环境 Terminal 中运行：sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<目标卷>"
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("offline-iso: {error}");
            ExitCode::from(1)
        }
    }
}

fn extract_payload(args: &[String]) -> ExitCode {
    let (Some(payload), Some(dest)) = (args.first(), args.get(1)) else {
        eprintln!("用法：idunn-cli extract-payload <Payload> <输出目录>");
        return ExitCode::from(2);
    };
    match idunn_core::pkg::extract_payload(Path::new(payload), Path::new(dest)) {
        Ok(files) => {
            println!("已解包 {} 个文件/链接到 {dest}", files.len());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("extract-payload: {error}");
            ExitCode::from(1)
        }
    }
}

fn check_update() -> ExitCode {
    let platform = update::platform_key();
    let source = update::release_api_url();
    match update::check() {
        Ok(CheckOutcome::UpToDate { current, latest }) => {
            println!(
                "{}",
                serde_json::json!({
                    "status": "up_to_date",
                    "current": current,
                    "latest": latest,
                    "platform": platform,
                    "source": source,
                })
            );
            ExitCode::SUCCESS
        }
        Ok(CheckOutcome::Available(info)) => {
            println!(
                "{}",
                serde_json::json!({
                    "status": "update_available",
                    "current": info.current_version,
                    "latest": info.version,
                    "mode": mode_name(info.mode),
                    "platform": info.platform,
                    "download_url": info.download_url,
                    "sha256": info.sha256,
                    "size": info.size,
                    "changelog": info.changelog,
                    "source": source,
                })
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({
                    "status": "error",
                    "message": error,
                    "platform": platform,
                    "source": source,
                })
            );
            eprintln!("check-update: {error}");
            ExitCode::from(1)
        }
    }
}

fn download_update() -> ExitCode {
    match update::check() {
        Ok(CheckOutcome::UpToDate { current, latest }) => {
            println!(
                "{}",
                serde_json::json!({
                    "status": "up_to_date",
                    "current": current,
                    "latest": latest,
                    "platform": update::platform_key(),
                })
            );
            ExitCode::SUCCESS
        }
        Ok(CheckOutcome::Available(info)) => {
            let mut last_report = 0u64;
            match update::download_update(&info, |downloaded, total| {
                if downloaded >= last_report + 1024 * 1024 {
                    last_report = downloaded;
                    eprintln!("下载中：{downloaded}/{total:?} 字节");
                }
            }) {
                Ok(path) => {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "downloaded",
                            "version": info.version,
                            "platform": info.platform,
                            "path": path,
                            "sha256": info.sha256,
                            "size": info.size,
                        })
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    println!(
                        "{}",
                        serde_json::json!({"status": "error", "message": error, "platform": info.platform})
                    );
                    eprintln!("download-update: {error}");
                    ExitCode::from(1)
                }
            }
        }
        Err(error) => {
            println!(
                "{}",
                serde_json::json!({"status": "error", "message": error, "platform": update::platform_key()})
            );
            eprintln!("download-update: {error}");
            ExitCode::from(1)
        }
    }
}

fn screenshot(args: &[String]) -> ExitCode {
    let mut output = "idunn-screenshot.ppm".to_string();
    let mut port = 5900u16;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--port" => {
                let Some(value) = args.get(index + 1) else {
                    eprintln!("screenshot: --port 需要一个端口号");
                    return ExitCode::from(2);
                };
                match value.parse::<u16>() {
                    Ok(parsed) => port = parsed,
                    Err(_) => {
                        eprintln!("screenshot: 非法端口：{value}");
                        return ExitCode::from(2);
                    }
                }
                index += 2;
            }
            other if !other.starts_with("--") => {
                output = other.to_string();
                index += 1;
            }
            other => {
                eprintln!("screenshot: 未知参数 {other}");
                return ExitCode::from(2);
            }
        }
    }
    let address = format!("127.0.0.1:{port}");
    let mut client = match VncClient::connect(&address) {
        Ok(client) => client,
        Err(error) => {
            eprintln!("无法连接 VNC {address}：{error}");
            return ExitCode::from(1);
        }
    };
    if let Err(error) = client.request_update(false) {
        eprintln!("请求画面失败：{error}");
        return ExitCode::from(1);
    }
    for _ in 0..5 {
        if let Err(error) = client.read_update() {
            eprintln!("读取画面失败：{error}");
            return ExitCode::from(1);
        }
        if client.pixels().iter().any(|&byte| byte != 0) {
            break;
        }
    }
    match write_ppm(&output, client.width(), client.height(), client.pixels()) {
        Ok(()) => {
            println!(
                "已保存 VNC 截图：{output}（{}x{}）",
                client.width(),
                client.height()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("保存截图失败：{error}");
            ExitCode::from(1)
        }
    }
}

fn write_ppm(path: &str, width: u16, height: u16, pixels: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::File::create(path).map_err(|error| error.to_string())?;
    write!(file, "P6\n{width} {height}\n255\n").map_err(|error| error.to_string())?;
    let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
    for pixel in pixels.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    file.write_all(&rgb).map_err(|error| error.to_string())
}

fn prepare_target() {
    let platform = Platform::detect();
    let Some(target) = targets::for_platform(&platform).into_iter().next() else {
        eprintln!("当前平台没有可用的目标");
        return;
    };
    println!("preparing {} ({})", target.id, platform.label());
    if platform.backend() == Some(Backend::AppleVirtualization) {
        #[cfg(target_os = "macos")]
        {
            let settings = config::load();
            let vm_dir = idunn_core::paths::vm_dir(target.id);
            let mut last = u64::MAX;
            let result = idunn_core::vz::prepare_install(
                &vm_dir,
                settings.cores as usize,
                u64::from(settings.memory_mb) * 1024 * 1024,
                |done, total| {
                    let step = done / (256 * 1024 * 1024);
                    if step != last {
                        last = step;
                        println!("  {done} / {total:?}");
                    }
                },
            );
            match result {
                Ok(prepared) => {
                    println!("prepared VZ image: {}", vm_dir.display());
                    println!("restore image: {}", prepared.restore_image.display());
                    println!("start Idunn on this Mac to install and run the virtual machine");
                }
                Err(error) => eprintln!("prepare failed: {error}"),
            }
            return;
        }
        #[cfg(not(target_os = "macos"))]
        {
            eprintln!("Apple Virtualization backend requires macOS");
            return;
        }
    }
    let mut last = u64::MAX;
    let result = prepare::prepare(
        &target,
        |stage| println!("stage: {}", stage.label()),
        |done, total| {
            let step = done / (32 * 1024 * 1024);
            if step != last {
                last = step;
                println!("  {done} / {total:?}");
            }
        },
    );
    match result {
        Ok(vm) => println!("prepared: {}", vm.vm_dir.display()),
        Err(error) => eprintln!("prepare failed: {error}"),
    }
}

fn diagnose(out: Option<&str>) -> ExitCode {
    let path = out
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("idunn-diagnostics.zip"));
    match diagnostics::export_bundle(&path) {
        Ok(path) => {
            println!("diagnostics: {}", path.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("diagnose failed: {error}");
            ExitCode::from(1)
        }
    }
}

fn probe(args: &[String]) {
    let json = args.iter().any(|arg| arg == "--json");
    let platform = Platform::detect();
    let target = targets::for_platform(&platform).into_iter().next();
    let installed = target.is_some_and(|target| {
        let vm_dir = paths::vm_dir(target.id);
        if platform.backend() == Some(Backend::AppleVirtualization) {
            #[cfg(target_os = "macos")]
            {
                idunn_core::vz::installation_complete(&vm_dir)
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = vm_dir;
                false
            }
        } else {
            vmstate::has_template(&vm_dir) || setup_script::is_complete(&vm_dir)
        }
    });
    let hardware = Hardware::probe();
    let issues = hardware.issues_for_install(&platform, installed);

    if json {
        let ready = issues.is_empty();
        let value = serde_json::json!({
            "platform": {
                "label": platform.label(),
                "os": format!("{:?}", platform.os),
                "arch": platform.arch.label(),
                "hypervisor": platform.hypervisor.label(),
                "backend": platform.backend().map(|backend| format!("{backend:?}")),
            },
            "target": target.map(|target| target.id),
            "target_name": target.map(|target| target.name),
            "installed": installed,
            "ready": ready,
            "issues": issues,
            "memory_gb": hardware.mem_gb,
            "disk_free_gb": hardware.disk_free_gb,
            "virtualization": {
                "hardware": hardware.hardware_virtualization,
                "cpu": hardware.cpu_virtualization,
            },
            "cpu": {
                "vendor": hardware.cpu.vendor,
                "features": hardware.cpu.features,
                "hypervisor": hardware.cpu.hypervisor,
            },
            "qemu": hardware.qemu_version,
            "qemu_apple_hid": idunn_core::qemu::apple_hid_available(),
            "gpus": hardware.gpus.iter().map(|gpu| gpu.label()).collect::<Vec<_>>(),
        });
        println!("{value}");
        return;
    }

    println!("platform: {}", platform.label());
    println!("backend: {:?}", platform.backend());
    match target {
        Some(target) => println!(
            "target: {} ({}) [{}]",
            target.name,
            target.arch.label(),
            target.id
        ),
        None => println!("target: (none)"),
    }
    println!("installed: {}", if installed { "yes" } else { "no" });
    println!(
        "virtualization: hardware={} cpu={}",
        hardware.hardware_virtualization, hardware.cpu_virtualization
    );
    println!(
        "iommu: {} groups, vfio-pci={}",
        hardware.iommu_groups, hardware.vfio_pci
    );
    println!(
        "memory: {:.1} GB, disk free: {:.1} GB",
        hardware.mem_gb, hardware.disk_free_gb
    );
    println!(
        "qemu_apple_hid: {}",
        if idunn_core::qemu::apple_hid_available() {
            "yes"
        } else {
            "no"
        }
    );
    let key_features: Vec<&str> = ["avx", "avx2", "fma"]
        .into_iter()
        .filter(|feature| hardware.cpu.has(feature))
        .collect();
    println!(
        "cpu: vendor={} hypervisor={} features={} (total={})",
        if hardware.cpu.vendor.is_empty() {
            "unknown"
        } else {
            &hardware.cpu.vendor
        },
        hardware.cpu.hypervisor,
        if key_features.is_empty() {
            "none".to_string()
        } else {
            key_features.join(",")
        },
        hardware.cpu.features.len()
    );
    println!(
        "qemu: {}",
        hardware
            .qemu_version
            .clone()
            .unwrap_or_else(|| "not found".to_string())
    );
    for gpu in &hardware.gpus {
        println!("gpu: {}", gpu.label());
    }
    println!("guest_gpu: {}", hardware.acceleration_note(&platform));
    if let Some(note) = hardware.reims_vgpu_note(&platform) {
        println!("reims_vgpu: {note}");
    }
    if issues.is_empty() {
        println!("ready: yes");
    } else {
        println!("ready: no");
        for issue in issues {
            println!("- {issue}");
        }
    }
}

fn parse_installer_args(
    args: &[String],
) -> Result<(Option<std::path::PathBuf>, bool, bool), String> {
    let mut output = None;
    let mut allow_sha1_mismatch = false;
    let mut info_only = false;
    for arg in args {
        match arg.as_str() {
            "--allow-sha1-mismatch" => allow_sha1_mismatch = true,
            "--info" => info_only = true,
            value if value.starts_with("--") => return Err(format!("未知参数：{value}")),
            value if output.is_none() => output = Some(std::path::PathBuf::from(value)),
            _ => return Err("只能指定一个输出路径".to_string()),
        }
    }
    Ok((output, allow_sha1_mismatch, info_only))
}

fn download_installer(args: &[String]) -> ExitCode {
    let (output_arg, allow_sha1_mismatch, info_only) = match parse_installer_args(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("download-installer: {error}");
            return ExitCode::from(2);
        }
    };
    let platform = Platform::detect();
    let Some(target) = targets::for_platform(&platform).into_iter().next() else {
        eprintln!("download-installer: 当前平台没有可用的目标");
        return ExitCode::from(1);
    };
    let output =
        output_arg.unwrap_or_else(|| paths::image_dir(target.id).join("InstallAssistant.pkg"));
    println!("正在查询当前目标的最新安装包…");
    let installer = match image::latest_installer(&target) {
        Ok(installer) => installer,
        Err(error) => {
            eprintln!("download-installer: 查询镜像目录失败：{error}");
            return ExitCode::from(1);
        }
    };
    println!(
        "安装包：{} {} ({}) {} bytes, sha1={}",
        installer.title,
        installer.version,
        installer.build,
        installer.size_bytes,
        installer.sha1.as_deref().unwrap_or("(none)")
    );
    if info_only {
        println!("URL：{}", installer.package_url);
        return ExitCode::SUCCESS;
    }
    println!("下载到：{}", output.display());
    if allow_sha1_mismatch {
        eprintln!(
            "警告：已启用 --allow-sha1-mismatch；不会校验 catalog SHA-1，下载后将检查大小与 XAR TOC。"
        );
    }
    let mut last_step = u64::MAX;
    let expected_sha1 = if allow_sha1_mismatch {
        None
    } else {
        installer.sha1.as_deref()
    };
    let result = image::download(
        &installer.package_url,
        &output,
        expected_sha1,
        |done, total| {
            let step = done / (64 * 1024 * 1024);
            if step != last_step {
                last_step = step;
                match total {
                    Some(total) if total > 0 => {
                        eprintln!(
                            "  {done} / {total} bytes ({:.0}%)",
                            done as f64 * 100.0 / total as f64
                        )
                    }
                    _ => eprintln!("  {done} bytes"),
                }
            }
        },
    );
    if let Err(error) = result {
        eprintln!("download-installer: {error}");
        return ExitCode::from(1);
    }
    if allow_sha1_mismatch {
        match std::fs::metadata(&output) {
            Ok(metadata) if metadata.len() == installer.size_bytes => {}
            Ok(metadata) => {
                eprintln!(
                    "download-installer: 大小不一致：期望 {}，实际 {}",
                    installer.size_bytes,
                    metadata.len()
                );
                return ExitCode::from(1);
            }
            Err(error) => {
                eprintln!("download-installer: 检查下载大小失败：{error}");
                return ExitCode::from(1);
            }
        }
        match idunn_core::pkg::list_xar(&output) {
            Ok(entries) => {
                eprintln!(
                    "警告：SHA-1 未校验；XAR TOC 可读（{} 项），大小与目录一致。",
                    entries.len()
                );
            }
            Err(error) => {
                eprintln!("download-installer: 下载文件不是可读 XAR：{error}");
                return ExitCode::from(1);
            }
        }
    }
    println!("完成：{}", output.display());
    ExitCode::SUCCESS
}

fn settings(args: &[String]) {
    let settings = config::load();
    if args.iter().any(|arg| arg == "--json") {
        println!("{}", settings_json_value(&settings));
        return;
    }
    for line in settings_summary(&settings) {
        println!("{line}");
    }
}

fn settings_json_value(settings: &config::Settings) -> serde_json::Value {
    let mut value = serde_json::to_value(settings).unwrap_or(serde_json::Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.remove("osk");
        object.insert(
            "osk_set".to_string(),
            serde_json::Value::Bool(settings.osk().is_some()),
        );
    }
    value
}

fn settings_summary(settings: &config::Settings) -> Vec<String> {
    vec![
        format!("memory_mb: {}", settings.memory_mb),
        format!("cores: {}", settings.cores),
        format!(
            "osk: {}",
            if settings.osk().is_some() {
                "set"
            } else {
                "unset"
            }
        ),
        format!("restore_template: {}", settings.restore_template),
        format!("cpu_renderer: {}", settings.cpu_renderer),
        format!("audio_enabled: {}", settings.audio_enabled),
        format!("network_enabled: {}", settings.network_enabled),
        format!("qemu_apple_smc: {}", settings.qemu_apple_smc),
        format!("auto_check_updates: {}", settings.auto_check_updates),
        format!("fullscreen_fill: {}", settings.fullscreen_fill),
        format!("layout: {:?}", settings.layout),
        format!(
            "window: {}x{}",
            settings.window_width, settings.window_height
        ),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn installer_args_handle_mismatch_flag_and_output() {
        let default = parse_installer_args(&[]).unwrap();
        assert!(default.0.is_none());
        assert!(!default.1);
        assert!(!default.2);
        let parsed =
            parse_installer_args(&["--allow-sha1-mismatch".to_string(), "out.pkg".to_string()])
                .unwrap();
        assert_eq!(parsed.0.unwrap(), std::path::PathBuf::from("out.pkg"));
        assert!(parsed.1);
        assert!(!parsed.2);
        let info = parse_installer_args(&["--info".to_string()]).unwrap();
        assert!(info.2);
        assert!(parse_installer_args(&["--unknown".to_string()]).is_err());
    }

    use super::*;

    #[test]
    fn settings_json_redacts_osk() {
        let settings = config::Settings {
            osk: "secret-osk".to_string(),
            ..Default::default()
        };
        let value = settings_json_value(&settings);
        assert!(value.get("osk").is_none());
        assert_eq!(value["osk_set"], true);
        assert_eq!(value["memory_mb"], 8192);
        assert_eq!(value["qemu_apple_smc"], false);
    }

    #[test]
    fn settings_summary_includes_new_toggles() {
        let lines = settings_summary(&config::Settings::default());
        for expected in [
            "restore_template: true",
            "cpu_renderer: false",
            "audio_enabled: true",
            "network_enabled: true",
            "qemu_apple_smc: false",
            "auto_check_updates: true",
            "fullscreen_fill: true",
            "osk: unset",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{expected} missing"
            );
        }
    }

    #[test]
    fn writes_binary_ppm_from_rgba() {
        let path = std::env::temp_dir().join(format!("idunn-cli-ppm-{}.ppm", std::process::id()));
        let name = path.to_str().unwrap();
        write_ppm(name, 2, 1, &[255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..11], b"P6\n2 1\n255\n");
        assert_eq!(&bytes[11..], [255, 0, 0, 0, 255, 0]);
        let _ = std::fs::remove_file(&path);
    }
}

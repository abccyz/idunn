<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Idunn

**中文** | [English](README.en.md)

在 Linux、macOS 与 Windows 上一键运行 macOS 的桌面应用，参考 iDroid 的一键式体验：
打开应用、选目标系统、点「运行」。

名字取自北欧神话中掌管青春苹果的女神 Iðunn——苹果在 Linux 上重生。

## 运行截图

以下截图来自 Idunn 实际启动的 macOS Tahoe 虚拟机（x86_64），覆盖进入恢复环境、磁盘工具、选择目标磁盘和安装 macOS 的过程：

| macOS 恢复环境 | 磁盘工具 |
| --- | --- |
| ![macOS 恢复环境](docs/recovery-screen.png) | ![磁盘工具](docs/disk-utility.png) |
| **安装器选择目标磁盘** | **macOS 安装进度** |
| ![安装器选择目标磁盘](docs/installer-select-disk.png) | ![macOS 安装进度](docs/installer.png) |

## 当前状态

- `idunn-core`：硬件探测（KVM、VT-x/AMD-V、IOMMU、GPU、内存、磁盘）、QEMU 命令行生成、
  QMP 客户端、VFIO 直通规划、目标系统列表；镜像流水线（Apple 软件更新目录解析、按架构选择
  安装器、断点续传下载与 SHA-1 校验；osrecovery 恢复镜像协议、chunklist 解析、RSA 签名与
  逐块 SHA-256 校验）。`cargo test -p idunn-core`。
  真实服务校验：`cargo test -p idunn-core -- --ignored live_`。
- `idunn`：iced 0.14 界面，提供三套可实时切换的布局——控制台优先 / 首次安装向导（默认）/
  仪表盘；顶栏切换器与 `Ctrl+1/2/3`，选择持久化。三套布局共用运行/停止/重启、VNC 画面嵌入与键鼠
  转发（窗口失焦时自动释放已按下的键与鼠标按钮）、粘贴宿主剪贴板（ASCII 按键模拟）、保存（可覆盖更新）/重置模板、自动安装（实验性，需二次确认）、可选 QEMU AppleSMC 兼容密钥、内存/CPU 选择、环境检查与 VFIO
  操作，VNC 端口动态选择，设置持久化；首次启动显示引导卡片（顶栏「引导」可重新打开），GUI
  同数据目录单实例保护；音频通过 QEMU USB Audio Class 设备提供（macOS 原生
  驱动；启动时查询 QEMU audio drivers，首选不可用则回退到平台候选或 none），模板就绪后不再挂载恢复安装介质。窗口为无边框样式：顶栏右上角自带最小化 / 最大化 /
  关闭按钮，标题区域可拖动、双击最大化（快捷键 Ctrl+1/2/3 切换三套布局）。
  界面采用工业科技黄主题（暗色机身 + 信号黄强调色）；宿主窗口在 Linux/macOS/Windows 上均启用 iced wgpu，启动时按机器图形能力自动选择后端（Vulkan/Metal/DX12/GL），不可用时自动回退 tiny-skia；VNC 大图通过自定义 SyncImage 在 draw 前同步上传并持有纹理，避免大图异步上传造成的闪烁；顶栏齿轮图标打开统一设置面板，左侧菜单分为「设置」（内存/CPU、全屏缩放模式、可选 OSK、数据目录/诊断/首次引导）、「版本更新」（检查/下载/按平台安装）与「关于」（版本、平台/后端、许可致谢）；
  下载资源时显示进度条、实时速度
  （约 150ms 采样的平滑值）与预计剩余时间。布局随窗口缩放自适应，VNC 画面等比放大；
  各布局的「全屏 macOS」按钮或 F11 进入真全屏：默认按屏幕宽高铺满（无黑边；设置中心可切换为保持比例）、无应用顶栏/底栏，鼠标移到屏幕顶边显示退出栏；F11、Ctrl+Esc 或 macOS 的 ⌃⌘F 退出全屏（全屏时 Esc 仍发送给 macOS）。窗口尺寸会记住并在下次启动恢复。
- `idunn-cli`：无头诊断（`probe` / `settings` / `prepare` / `diagnose` / `screenshot [OUT] [--port N]`，截图抓取运行中 VM 的 VNC 画面；`extract-pkg <InstallAssistant.pkg> <dir> [--only 子串]` / `list-pkg <pkg>` / `offline-iso <pkg> <OUT.iso>` / `extract-payload <Payload> <dir>`，解包 XAR 与 cpio（newc/odc）pbzx/gzip/bzip2/xz payload 的基础；XAR 解包会校验 TOC 摘要与文件校验和，支持 MD5/SHA-1/SHA-256/SHA-512，并支持 raw/zlib/xz/lzma/bzip2 编码，其中 zlib/bzip2/xz/lzma 压缩条目均流式解压；XAR/cpio 提取恢复文件与目录的 rwx 权限（不传播 setuid/setgid）），以及 `check-update` / `download-update` / `download-installer`（可用 `--info` 只查询最新包；当前 Apple catalog 哈希与实际包不一致时可用 `--allow-sha1-mismatch`，会改为校验大小与 XAR TOC）。
- 版本更新：直接读取 GitHub Releases 最新发布（`https://api.github.com/repos/abccyz/idunn/releases/latest`），由 Release tag、说明与平台资产决定版本、更新日志与安装包，不依赖单独的清单文件；统一设置面板的「版本更新」页检查更新并按平台下载校验/安装（Linux AppImage 原地替换、deb 走 pkexec；macOS zip 退出后替换 .app；Windows zip 退出后替换 exe）。说明见 [docs/updates.md](docs/updates.md)。
- 诊断包：应用「导出诊断」（或 `idunn-cli diagnose [OUT]`）导出 zip，含平台/硬件报告、脱敏设置与各 VM 的 QEMU 日志尾部。
- `idunn-helper`：窄权限 VFIO 绑定 helper（polkit）；绑定前检查 IOMMU 组设备类，只允许显示/音频/USB 控制器，遇到桥、存储、网络等设备拒绝整组绑定。
- QEMU 输入设备自动匹配：QEMU 提供 `apple-magic-keyboard` / `apple-mighty-mouse` 时自动使用 Apple HID（避免首次启动的 Keyboard Setup Assistant），否则回退 `usb-kbd` / `usb-tablet`。
- 跨平台：启动时识别宿主 OS/架构/虚拟化后端，自动选中对应架构的目标（x86_64 或 arm64），
  无可用后端的平台在界面中明确提示。进度见 [ROADMAP.md](ROADMAP.md)。

路线是 QEMU + OpenCore 的完整 macOS 虚拟机（Linux KVM / Windows WHPX / Intel Mac HVF），不移植 iDroid 的 arm64 用户态垫片；Apple Silicon Mac 走 Apple Virtualization（应用侧流程已接入，待 Apple Silicon 真机验证）。
macOS 26 是最后一个支持 Intel 的版本，因此 x86_64 宿主机上最高运行到 macOS 26。

## 运行

```sh
cd idunn
cargo run -p idunn
```

首次运行会自动从 Apple 获取恢复镜像、组装 OpenCore（Lilu/VirtualSMC/WhateverGreen 等
kext 自动下载）并创建磁盘；随后进入 macOS 恢复环境。首次安装步骤见
[docs/install.md](docs/install.md)。
若手动完成 Setup Assistant 且未保存模板，可在运行中的 QEMU 窗口底部点击「标记设置完成」（5 秒内再次确认），下次启动将跳过恢复介质直接引导已安装系统。
如需无人值守创建本地账户，可在启动前设置 `IDUNN_SETUP_PASSWORD`（可配 `IDUNN_SETUP_FULL_NAME`，默认 `Idunn User`）；Phase A 会填写 Full Name、密码/确认密码、取消 Apple 账户重置勾选并继续。密码只通过环境变量传入，不写入设置；仅支持 ASCII 可键入字符。
完成后点「保存为模板」，下次启动会先把系统盘恢复到模板快照，再从该磁盘引导 macOS；可在设置「启动状态」中关闭“每次恢复模板”，改为保留上次系统盘状态。已安装产物齐全时直接复用，不再依赖 OpenCore/kexts 缓存或恢复镜像。
默认由 OpenCore 的 VirtualSMC 提供 SMC，OSK 可为空；可在设置中心切换「SMC 后端」到 QEMU AppleSMC（兼容，需要 OSK），或设置环境变量 `IDUNN_QEMU_APPLESMC=1`。

若宿主 wgpu 驱动异常，可在设置中心切换「渲染器」到 tiny-skia（重启生效），或设置 `IDUNN_RENDERER=cpu` 强制使用 tiny-skia 软件渲染。若宿主 QEMU 音频驱动异常，可在设置中心关闭音频（重启生效），或设置 `IDUNN_AUDIO_OFF=1` 完全省略音频设备。设置中心也可关闭网络（重启生效），或设置 `IDUNN_NET_OFF=1`。开发验证可用 `IDUNN_FULLSCREEN=1 cargo run -p idunn`：画面就绪后自动进入全屏；`IDUNN_OPEN_SETTINGS=1` / `IDUNN_OPEN_UPDATES=1` / `IDUNN_OPEN_ABOUT=1` 直接打开对应面板；启动时会在后台自动检查更新（可在「版本更新」页开关，或用 `IDUNN_NO_UPDATE_CHECK=1` 临时关闭）；`IDUNN_UPDATE_URL` 可覆盖 GitHub Releases API 地址。
数据目录默认为 `~/.local/share/idunn`，可用 `IDUNN_DATA_DIR` 指定。安装期间系统盘会增长到
数十 GB，请把数据目录放在有足够空间的真实文件系统上，不要放在 `/tmp`（16 GB tmpfs）。
全新安装需要至少 80GB 可用磁盘空间；已保存模板、完成 Setup Assistant 或 VZ 安装完成的实例启动时不再重复这项 80GB 检查，但仍会检查虚拟化、QEMU/OVMF 与内存等条件。

## 构建与打包

```sh
# release 二进制
cargo build --release -p idunn -p idunn-helper -p idunn-cli
# Debian 包（需要 dpkg-deb）
sh scripts/package-linux.sh dist
# AppImage（需要 appimagetool，可设 APPIMAGETOOL 指定路径）
APPIMAGETOOL=/path/to/appimagetool sh scripts/package-appimage.sh dist
```

Linux 打包产物会安装 `/usr/bin/idunn`、`/usr/bin/idunn-cli`、`/usr/libexec/idunn-helper`、polkit action、desktop 文件、
SVG 图标与 copyright；AppImage 亦包含 CLI；macOS `.app` 带 `idunn.icns` 图标，默认仅 ad-hoc 签名；设置 `IDUNN_CODESIGN_IDENTITY` 可用 Developer ID 签名。Windows 可选 `scripts/package-windows-installer.ps1` 生成 Inno Setup 安装包（需 ISCC.exe）（macOS 上若存在 `pkgbuild`，`package-macos.sh` 还会生成 `.pkg`；可用 `IDUNN_INSTALLER_SIGN_IDENTITY` 给安装包签名）
（hardened runtime + 时间戳），同时设置 `IDUNN_NOTARY_PROFILE` 会执行 `notarytool` 公证并 `stapler` 装订后重新打包 zip。安装依赖为 `qemu-system-x86`、`ovmf`、`qemu-utils`。验证环境无 root 时
可用 `dpkg-deb -x` 或 `--appimage-extract` 解包后直接运行 `usr/bin/idunn`。

## 离线安装（实验）

已有 `InstallAssistant.pkg` 时，可以生成携带离线安装脚本的 ISO：

```sh
# 直接写入当前平台实例目录的 InstallAssistant.iso（应用启动时自动挂载）
idunn-cli offline-iso /path/to/InstallAssistant.pkg
# 或显式输出路径
idunn-cli offline-iso /path/to/InstallAssistant.pkg /path/to/InstallAssistant.iso
```

- 未指定输出路径时，`offline-iso` 会直接写入当前平台的实例目录；启动时会自动挂到 SATA 5；也可用
  `IDUNN_INSTALL_ASSISTANT_ISO=/path/to/iso` 显式指定。已保存模板或已完成设置的实例不会自动挂载本地 ISO。
- ISO 打包使用 ISO-9660 level 3，已用 4.5 GiB 文件验证超过 4 GiB 的文件可完整写入并读取（genisoimage 与 xorriso 两条工具路径均验证）。
- 启动仍需要恢复镜像（`BaseSystem.img`；首次可能需要联网下载并缓存）。若实例目录中已有有效（≥64MB）的
  `BaseSystem.img`，准备流程会直接复用并跳过恢复镜像下载/校验；过小文件会重新生成。也可用
  `IDUNN_BASESYSTEM_DMG=/path/BaseSystem.dmg` 提供本地恢复 dmg，准备流程会直接转换为
  `BaseSystem.img` 并跳过下载/校验（仍需本地或已缓存的 OpenCore/kext 资源）。
- 在恢复环境的 Utilities → Terminal 中运行：
  `sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<目标卷>`
- 若本地已有 `InstallAssistant.pkg`，可设置 `IDUNN_INSTALL_ASSISTANT_PKG=/path/InstallAssistant.pkg`：全新安装且没有显式 ISO 时，Idunn 会自动生成/复用默认离线 ISO 并挂载（需要 genisoimage/mkisofs/xorriso）。
可先用 `IDUNN_OFFLINE_CHECK=1 sh /Volumes/InstallAssistant/run_offline.sh /Volumes/<目标卷>`
  做安全预检：只验证目标卷、恢复 app 与 pkg，不复制文件、不启动安装器。
  目标磁盘需先在磁盘工具中格式化为 APFS。脚本默认使用 `/Volumes/macOS`；若不存在且仅有一个可写卷（排除 InstallAssistant 与隐藏项，例如默认的 Untitled），会自动选用该卷；否则列出 `/Volumes` 并要求把卷挂载点作为第一个参数传入。
- 脚本沿用 OSX-KVM 的离线安装工作流：把恢复环境自带的 `/Install macOS*.app` 复制到目标卷，并将
  `InstallAssistant.pkg` 放入其 `Contents/SharedSupport/SharedSupport.dmg` 后启动
  `InstallAssistant_springboard`。恢复环境必须包含 `/Install macOS*.app`。
- 静态核验当前 macOS 26 `BaseSystem.img`（GPT/HFS+）确认包含 `/Install macOS Tahoe.app` 及其
  `Contents/MacOS/InstallAssistant_springboard`（镜像内没有 `SharedSupport.dmg`，由 ISO 注入）。
- 2026-12-16 已在真实环境中完成端到端安装：18.4GB `InstallAssistant.pkg`（macOS Tahoe 26.7.4 / 25G429）构建离线 ISO，scratch 80GB 磁盘经 Disk Utility 抹盘、Recovery Terminal 运行 `run_offline.sh`，安装后重启进入 Setup Assistant，创建账户并登录桌面；VirtualSMC 路径有效（无 `isa-applesmc`）。当前 Apple catalog 的 Digest 与实际包不一致，可用 `idunn-cli download-installer --allow-sha1-mismatch`（校验大小与 XAR TOC）或使用已有本地包。

## 已知限制

- 图形加速自动匹配：Idunn 宿主窗口在各桌面平台使用 wgpu（按机器自动选择 Vulkan/Metal/DX12/GL 后端，SyncImage 同步上传避免闪烁），不可用时回退 tiny-skia。guest 加速按机器条件选择：Linux 且同时具备 IOMMU、vfio-pci、macOS 可用 AMD GPU，且该 GPU 的 IOMMU 组只含显示/音频/USB 设备时启用 VFIO 直通（优先非主显示 GPU）；Apple Silicon 走 VZ 半虚拟 GPU；其余机器使用 QEMU `vmware-svga` 软件渲染（壁纸可能显示为纯白、交互偏慢）。非直通机器要让 guest 使用 GPU，需要接入 reims-vgpu（要求 Linux 7.2+ / macOS 26.4+）。
- 首次安装：恢复界面 → 安装器开始安装可由「自动安装（实验性）」全自动完成（安装器内 Continue
  仍需人工确认）。Setup Assistant 页面自动化已接入（实验）：安装脚本完成后写入 `setup-phase` 标记，
  在 Setup Assistant 亮色画面显示「自动完成设置（到账户页）」，手动创建账户后显示
  「继续自动设置（账户已创建）」完成剩余页面，按钮带 5 秒二次确认；已在真实 macOS 26 全新安装中逐页验证坐标，并新增在线/离线两套脚本（0.2.73），整段自动重跑仍待复验。
- 首次登录桌面时，若 QEMU 无 Apple HID 支持，macOS 可能弹出 Keyboard Setup Assistant；点击 `Quit` 即可关闭，之后输入正常（真实安装已验证）。离线安装脚本会尝试预置 `com.apple.keyboardtype.plist`（QEMU `usb-kbd`，ANSI），安装器可能覆盖该文件。
  macOS 14+ 在已有本地用户时删除 `/var/db/.AppleSetupDone` 不再触发 Setup Assistant，验证需全新安装或抹掉设备。
- Windows 与 Linux arm64 的运行时路径已接通但未在这些平台实测。
- macOS arm64 的 Apple Virtualization.framework 后端已实现配置构造、恢复镜像获取/加载、
  安装启动与结果轮询，并在应用中接入安装→启动→VZVirtualMachineView 独立窗口显示、安装标记与
  重装；尚无 Apple Silicon 真机验证（恢复镜像下载、安装、键盘/指针需实机确认）。
- 本仓库不捆绑 Apple 固件/密钥；镜像与 kext 在运行时从 Apple/GitHub 获取。

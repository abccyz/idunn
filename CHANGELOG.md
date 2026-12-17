<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Changelog

## 未发布

### 自动安装
- 每步增加重试：画面在 8 秒内未达到预期时，若仍停留在上一步点击前的画面，就自动重新发送上一步点击并继续等待，直到该步总超时；被动画或干扰吞掉的一次点击会自动补发，不再整段中止。
- 自动化运行期间（安装脚本或 Setup Assistant 脚本）暂停宿主鼠标/键盘向虚拟机转发，并在脚本开始时释放残留按键/鼠标状态；用户移动鼠标、点击窗口不会打断或误操作当前步骤。
- 抹盘阶段改用 Recovery 的 Terminal + `diskutil`：打开 Utilities → Terminal，输入一条按容量（>50 GB）自动定位最大内部盘的 `diskutil eraseDisk APFS Untitled GPT ...` 命令，输出稳定后 Cmd+Q 退出终端，再继续 Reinstall 流程。磁盘工具窗口路径因侧边栏条目随机型/分区状态变化（磁盘已有分区后第一行会变成 68MB 的 OpenCore EFI 盘、Erase 按钮不可用导致卡住）以及窗口位置漂移而不可靠，已不再使用。阶段脚本新增 `Action::Type` / `Action::Command` 动作（ASCII 文本输入复用现有键位映射，`\n` 为回车；`Command(QUIT_KEYSYM)` 为 Cmd+Q）。
- 恢复/安装器自动安装由固定等待改为**按画面检测**：新增 `idunn_core::screen` 亮度网格探针（4×4 降采样）+ `install_script` 阶段脚本；每一步先等待目标控件/页面出现（如安装器许可协议的 Agree 按钮启用后才点击），点击后等待画面切换稳定，失败时重试上一击两次，超时给出明确状态。
- 新增对恢复主菜单、磁盘选择页、安装器按钮的探针，解决安装器加载慢于固定 12 秒时 Agree/确认/选卷/Continue 全部点空的问题。
- 自动安装开始前必须在设置页填写「首次安装账户」（用户名 Full Name + 密码，仅 ASCII、仅内存保存）；未填写时点击自动安装会自动打开设置页并提示。凭据优先于 `IDUNN_SETUP_FULL_NAME`/`IDUNN_SETUP_PASSWORD` 环境变量。
- 全程自动：自动安装脚本结束后，当系统进入画面稳定、浅色的 Setup Assistant 时自动执行阶段一（含用上述凭据创建账户）并在阶段完成后自动执行阶段二，无需再点「继续自动设置」；VM 停止/重启/重置时自动流复位。

### 环境检测
- reims-vgpu 前置检查修正：`reims-ctl` 不再只查 `PATH`，还查 `~/.cargo/bin`、`~/.local/bin`、`/usr/local/bin`、`/usr/bin`（桌面启动的 GUI 的 PATH 往往不含这些目录，会误报“未检测到 reims-ctl”）；所有缺失分支都标注“Idunn 尚未接入该后端”；新增 `reims_ctl_in_dirs` 单测。
- 本机（RTX 5070 Ti / Linux 7.3）已安装 reims-vgpu 预编译包（GitHub Releases 2026-12-14.9260837，SHA-256 校验通过，解压在 `~/.local/share/reims-vgpu/…`，`reims-ctl`/`reims-util`/`reims-restore` 链接到 `~/.cargo/bin`）；`reims-ctl doctor` 全项 ok（`/dev/kvm`、`/dev/udmabuf`、Vulkan NVIDIA ICD 可用），`idunn-cli probe` 显示“环境前置条件已具备……Idunn 尚未接入该后端”。

### 镜像
- 修复 `fetch_sample_plist` 仍走 `ureq::get` 快捷调用导致的必现失败（`default-features = false` + `native-tls` 下默认 agent 无 TLS 连接器，报 "no TLS backend is configured"）：改用配置了 native-tls 连接器与瞬时重试的 `image::fetch_bytes`。
- OpenCore `Sample.plist` 与发布 zip 增加 SHA-256 固定校验；直连 GitHub 失败或不符固定值时按序回退镜像（raw→jsDelivr、releases→gh-proxy），已有 zip 校验不通过时自动重新下载。新增镜像候选单测。

### 打包
- Windows 打包脚本输出带版本的 `idunn-<version>-windows-x86_64.zip`，zip 内包含 README.md 与 CHANGELOG.md；若本机提供 Python，打包后自动运行 PE 子系统校验（idunn.exe=windows、idunn-cli.exe=console）。

## 0.2.81 (2026-12-16)

### 离线安装
- `run_offline.sh` 在安装前 best-effort 写入目标卷 `Library/Preferences/com.apple.keyboardtype.plist`：QEMU usb-kbd 标识 `1-1575-0`，ANSI=40，尝试避免首次登录的 Keyboard Setup Assistant；写入失败不阻断安装。新增脚本测试覆盖 dry-run 不写入与真实路径写入内容。

## 0.2.80 (2026-12-16)

### 镜像
- Apple 软件更新 catalog 请求增加 3 次退避重试，catalog 瞬时失败不再直接中断 `download-installer`/`--info`；复用现有 retry_transient。

## 0.2.79 (2026-12-16)

### 镜像
- 安装器 `.dist` 抓取增加 3 次退避重试；并发抓取中单个 `.dist` 瞬时失败不再直接丢弃对应版本，降低最新 install 版本在 catalog 查询间跳动的概率。新增重试单测。

## 0.2.78 (2026-12-16)

### 诊断
- `idunn-cli probe`（文本与 --json）与诊断报告新增 `qemu_apple_hid`：显示当前 QEMU 是否提供 Apple HID（apple-magic-keyboard/apple-mighty-mouse），帮助判断首次登录是否会出现 Keyboard Setup Assistant。

## 0.2.77 (2026-12-16)

### CLI 镜像下载
- `idunn-cli download-installer` 新增 `--info`：只查询并打印当前目标最新的 InstallAssistant.pkg 信息（标题/版本/构建/大小/SHA-1/URL），不写入文件。新增参数解析断言。

## 0.2.76 (2026-12-16)

### Setup Assistant
- 修正离线脚本选择：QEMU 的 `IDUNN_NET_OFF=1` 现在同时影响 Setup Assistant 在线/离线脚本与状态文案；此前仅关闭 NIC，仍可能误选在线脚本。VZ 仍按 Settings.network_enabled 判断。新增 effective_network_enabled 单测。

## 0.2.75 (2026-12-16)

### Setup Assistant
- 离线（`network.enabled=false`）自动创建账户后，状态文案显示进入 Terms 页而非 Apple Account 页；无账户手动流程文案保持不变。

## 0.2.74 (2026-12-16)

### CLI 镜像下载
- `idunn-cli download-installer` 新增显式 `--allow-sha1-mismatch`：默认仍严格校验 catalog SHA-1；启用后跳过 SHA-1，改为校验期望文件大小并解析 XAR TOC，并明确打印警告。
- 新增安装器参数解析测试；适用于当前 Apple catalog 哈希滞后于实际包的情况。

## 0.2.73 (2026-12-16)

### 真实安装验证与 macOS 26 Setup Assistant 修正
- 完成真实 18.4GB `InstallAssistant.pkg`（macOS Tahoe 26.7.4 / 25G429）离线安装：全新 80GB 磁盘、Disk Utility 抹盘、`run_offline.sh` 复制安装 app/SharedSupport、重启进入 Setup Assistant、创建本地账户并登录桌面；VirtualSMC（无 `isa-applesmc`）路径有效。
- 根据真实屏幕修正 Setup Assistant：新增 Internet Connection 页面步骤；无网络时按 DHCP 超时弹出的提示继续；账户创建页移除 macOS 26 不存在的 Apple 账户重置复选框；账户创建等待改为 60s。
- 新增离线变体 `before_account_offline()` / `before_account_offline_with_account()` / `after_account_offline()`，app 按 `Settings.network_enabled` 选择在线或离线脚本。
- 真实验证发现 Apple catalog 对当前包的 Digest 与实际下载不一致（期望 13c7…，两次独立下载均 6d27…）；XAR TOC/`list-pkg` 有效，未放宽 SHA-1 校验逻辑。

## 0.2.72 (2026-12-16)

### 镜像与 CLI
- 修复 image 流水线 HTTPS：ureq 的 native-tls 必须显式安装 TlsConnector，agent()/download() 现在配置 native-tls；Apple 软件更新目录、InstallAssistant.pkg 下载、VZ IPSW 下载不再报“no TLS backend configured”。
- 新增 `idunn-cli download-installer [OUT.pkg]`：选择当前目标最新 InstallAssistant.pkg，使用 SHA-1 校验与断点续传，默认写入 image 目录；实测可解析 Tahoe 26.7.4 (25G429) 18.4GB 包并开始高速下载。
- 新增 tls_agent_can_be_constructed 测试。

## 0.2.71 (2026-12-16)

### 打包
- `package-windows-installer.ps1` 改为在当前 PowerShell 进程调用 `package-windows.ps1`，不再硬编码 `pwsh`；兼容 Windows PowerShell 5.1 与 PowerShell 7。仍未在 Windows 真机执行。

## 0.2.70 (2026-12-16)

### 诊断
- diagnostics::report() 检测已安装状态并输出 `installed`，使用 installed-aware issues（与 GUI/CLI probe 一致），已安装实例的磁盘预检不会在诊断报告中误报；报告测试补充字段断言。

## 0.2.69 (2026-12-16)

### 首次安装自动化
- 自动创建账户凭据只接受 printable ASCII（0x20-0x7e）且非空，拒绝换行/Tab 等控制字符；Full Name 非可键入时回退 Idunn User；抽成 configured_account_from/is_typable_ascii 并新增测试。

## 0.2.68 (2026-12-16)

### 安全
- QEMU 子进程启动时移除 `IDUNN_SETUP_PASSWORD`、`IDUNN_OSK`、`IDUNN_SETUP_FULL_NAME` 环境变量；这些仅由 app 读取，不应放入 VM 进程环境。

## 0.2.67 (2026-12-16)

### 首次安装自动化
- 可选自动创建本地账户：设置 `IDUNN_SETUP_PASSWORD`（可选 `IDUNN_SETUP_FULL_NAME`，默认 Idunn User）时，Setup Assistant Phase A 自动填写 Full Name/密码/确认密码、取消 Apple 账户密码重置勾选并继续；未设置时保持手动创建账户。密码只通过环境变量传入，不写入设置；新增步骤测试。

## 0.2.66 (2026-12-16)

### 打包
- 新增 Windows Inno Setup 安装包：`packaging/idunn.iss` 与 `scripts/package-windows-installer.ps1`；脚本复用现有 Windows 打包生成 exe/文档，查找 PATH 或常见安装目录中的 ISCC.exe，以 /DMyAppVersion 传入版本；缺少 Inno Setup 时明确报错。未在 Windows 真机执行。

## 0.2.65 (2026-12-16)

### 打包
- `package-macos.sh` 在 macOS 检测到 `pkgbuild` 时额外生成 `Idunn-<version>-macos.pkg`（根目录 Idunn.app，安装到 /Applications，identifier run.idunn.app）；可在签名/公证后封装，支持 `IDUNN_INSTALLER_SIGN_IDENTITY`；脚本保留 zip 输出。用假 pkgbuild 在 Linux 上验证生成参数与产物路径。

## 0.2.64 (2026-12-15)

### CLI
- `idunn-cli settings --json` 输出完整设置 JSON，OSK 字段被移除并以 `osk_set` 布尔值表示是否设置；新增脱敏测试；原文本输出保留。

## 0.2.63 (2026-12-15)

### 界面
- 无可用目标时按平台给出可操作提示：Linux 无 KVM、Windows 无 WHPX、macOS 无 Hypervisor.framework 不再显示“已列入路线图”；About 页后端文案补充 QEMU KVM/WHPX/HVF；新增对应状态测试。

## 0.2.62 (2026-12-15)

### 平台
- 修复 Intel Mac 启动遗漏：App::host_wired() 此前仍只接受 Linux/Windows 或 VZ，导致 macOS x86_64 + HVF 虽已映射到 QEMU 但 Probe/Run/自动启动仍被拒绝；抽取 host_platform_wired 纯函数，boot 与实例方法共用，并新增 Intel Mac/无 HVF/Linux 测试。

## 0.2.61 (2026-12-15)

### 平台
- 按平台区分硬件虚拟化错误提示：macOS 无 HVF 时不再提示“BIOS 开启 VT-x/AMD-V”，改为 Hypervisor.framework 专属提示；新增 macOS 无 HVF 测试。

## 0.2.60 (2026-12-15)

### 平台
- VZ 原生后端接入音频设置：VzSpec 增加 audio_enabled，启用时创建 VZVirtioSoundDeviceConfiguration + 输出流 + VZHostAudioOutputStreamSink，禁用时为空；build_install_with_options 同时接收网络与音频开关，app 传入 settings；VZ 设置页恢复显示音频卡片（文案区分 QEMU USB 音频 / VZ Virtio Sound），仅模板卡片隐藏。

## 0.2.59 (2026-12-15)

### 平台
- VZ 原生后端接入网络设置：VzSpec 增加 network_enabled，build() 按需添加/移除 VZNATNetworkDeviceAttachment；新增 build_install_with_network，应用启动 VZ 时传入 settings.network_enabled；VZ 设置页恢复显示网络卡片（文案区分 QEMU user/VZ NAT），音频与模板卡片仍隐藏。CLI prepare 默认保持网络启用。

## 0.2.58 (2026-12-15)

### 安装流程
- 「标记设置完成」仅在浅色桌面/登录画面（dark_ratio < 0.4）显示与执行，避免在恢复/安装暗屏误标；隐藏条件增加 VZ/模板/脚本运行/暗屏。

## 0.2.57 (2026-12-15)

### 安装流程
- 手动完成 Setup Assistant 但未保存模板的 QEMU 实例，底部新增「标记设置完成」动作（5 秒二次确认）：写入 setup-complete、清除 setup-phase，下次启动跳过 BaseSystem 直接引导已安装系统；VZ/已有模板/脚本运行中隐藏。

## 0.2.56 (2026-12-15)

### CLI
- `idunn-cli probe --json` 输出机器可读 JSON（平台/后端/目标/installed/ready/issues/内存磁盘/CPU 特性/GPU/QEMU）；原有文本输出保持不变。

## 0.2.55 (2026-12-15)

### CLI
- `idunn-cli probe` 增加 CPU 诊断行：vendor、hypervisor、关键特性 avx/avx2/fma 与特性总数，便于核对跨平台 AVX2/FMA 预检依据。

## 0.2.54 (2026-12-15)

### 平台
- Windows/macOS x86_64 的 CPUID 探测加入 hypervisor 位（leaf1 ECX bit31）并写入 CpuInfo.hypervisor；macOS 与 sysctl 结果按 OR 合并，嵌套虚拟化主机的 QEMU CPU 模型选择（Skylake-Client / Haswell-v2）更准确。

## 0.2.53 (2026-12-15)

### 平台
- CPU 特性探测扩展到 Windows/macOS x86_64：通过 CPUID 填充 FMA/AVX/AVX2；AVX2/FMA 预检从仅 Linux 扩展到所有非 TCG x86_64 QEMU 宿主，新增 Windows WHPX 与 macOS HVF 预检测试。

## 0.2.52 (2026-12-15)

### CLI
- `idunn-cli settings` 扩展输出：restore_template、cpu_renderer、audio_enabled、network_enabled、qemu_apple_smc、auto_check_updates、fullscreen_fill、layout、window；新增 settings_summary 单测。

## 0.2.51 (2026-12-15)

### CLI
- `idunn-cli probe` 现在检测已安装状态（QEMU 模板/setup-complete 或 VZ installed），输出 `installed: yes/no`；已安装时使用 installed-aware 预检，低磁盘不再报告 80GB 全新安装磁盘项，与 GUI 行为一致。

## 0.2.50 (2026-12-15)

### 界面
- VZ 后端设置页隐藏 QEMU 专属的「启动状态（模板恢复）」「网络」「音频」卡片；这些设置在 VZ 路径当前不生效，避免误导。QEMU 路径保持不变。

## 0.2.49 (2026-12-15)

### 界面与测试
- VZ 后端设置中隐藏 QEMU AppleSMC 兼容后端按钮，只保留说明；QEMU 路径保持 VirtualSMC/QEMU AppleSMC 切换。
- 已安装预检判断抽取为 startup_is_installed（模板 / setup-complete / VZ installed）并新增组合测试；新增 Windows WHPX/无 WHPX 平台映射测试；docs/updates 设置说明同步。

## 0.2.48 (2026-12-15)

### 可用性
- 已安装实例不再重复 80GB 全新安装磁盘预检：Hardware 新增 issues_for_install / is_ready_for_install；app 在存在模板、setup-complete 或 VZ installed 标记时跳过磁盘空间项，其余硬件检查保留；新增 installed 磁盘预检测试。

## 0.2.47 (2026-12-15)

### 平台
- 新增 Intel Mac 宿主支持：Platform::backend() 将 macOS x86_64 + HVF 映射到 QEMU；host_wired 接受任何已选出后端的 macOS 宿主；新增 Intel Mac 有/无 HVF 平台测试；README/ROADMAP 平台矩阵同步（Windows WHPX、macOS VZ、Intel HVF 均标注已接入、真机待验证）。

## 0.2.46 (2026-12-15)

### 设置
- 设置中心新增「SMC 后端」：VirtualSMC（默认）/ QEMU AppleSMC（兼容）。选择兼容模式需要已填写 OSK；持久化 Settings.qemu_apple_smc 并传入 VmConfig，环境变量 IDUNN_QEMU_APPLESMC 仍可强制覆盖；新增 QEMU config opt-in 测试与环境变量兼容回退说明。

## 0.2.45 (2026-12-15)

### 安装与镜像
- 新增 `IDUNN_INSTALL_ASSISTANT_PKG`：全新安装且没有显式/本地 ISO 时，启动流水线自动用本地 InstallAssistant.pkg 生成默认离线 ISO 并挂载；已有 ISO 直接复用，模板/setup-complete 后不再生成。新增 should_build 逻辑测试。

## 0.2.44 (2026-12-15)

### 清理
- 移除 VirtualSMC 默认后不再可达的“未设置 Apple SMC 密钥”状态分支；环境检查保存/设置保存直接显示成功。
- 更新网站说明：QEMU 路径默认无需 OSK，仅 `IDUNN_QEMU_APPLESMC=1` 兼容模式需要自备。

## 0.2.43 (2026-12-15)

### 安装与系统
- 默认改由 OpenCore 的 VirtualSMC.kext 提供 SMC：QEMU 命令不再传 `isa-applesmc`，OSK 变为可选，没有 OSK 也能启动；修复 QEMU AppleSMC 只实现部分命令导致的 SMC 占用/关机重启异常（实测无 AppleSMC 下可登录，`sudo shutdown -r now` 成功重启回 OpenCore）。
- 保留兼容回退：设置 `IDUNN_QEMU_APPLESMC=1` 且提供 OSK 时仍加入 QEMU `isa-applesmc`；设置中心/帮助/README 说明同步更新；新增默认无 SMC 设备的测试和 AppleSMC opt-in 单测。

## 0.2.42 (2026-12-15)

### 安装与镜像
- BaseSystem.dmg→raw 转换改为原子提交：先写入 BaseSystem.img.part，成功后再替换 BaseSystem.img（Unix rename 原子替换，Windows 成功后删除旧文件再改名）；转换失败清理临时文件并保留旧状态；新增 commit 测试。

## 0.2.41 (2026-12-15)

### 安装与镜像
- offline-iso 改为临时输出后替换：ISO 工具成功生成 `.tmp` 文件后才替换目标，失败保留已有 ISO；Unix 使用 rename 原子替换，Windows 在成功后删除旧文件再改名；成功测试检查无临时残留。

## 0.2.40 (2026-12-15)

### 安装与镜像
- 修复半成品 BaseSystem.img 被永久复用：prepare 仅在 BaseSystem.img 大小 ≥64MB 时跳过下载/转换；过小文件会记录日志并重新生成（本地 dmg 或恢复镜像下载路径）。新增 recovery_raw_ready 阈值测试。

## 0.2.39 (2026-12-15)

### 安装与镜像
- 修复 offline-iso 数据安全：输出路径与输入 InstallAssistant.pkg 相同（含符号链接/相对路径解析后相同）时拒绝构建，避免先删除输出文件导致安装包被删；新增保持原文件内容不变的测试。

## 0.2.38 (2026-12-15)

### QEMU 与网络
- 设置中心新增「网络」启用/禁用开关，持久化到 Settings.network_enabled（默认启用），重启后生效；QEMU 仅在设置启用且未设置 IDUNN_NET_OFF 时添加 user/net0 与 virtio-net-pci；VmConfig 增加 network_enabled。

## 0.2.37 (2026-12-15)

### 安装与镜像
- `run_offline.sh` 新增 `IDUNN_OFFLINE_CHECK=1` 预检模式：只验证目标卷、恢复 app 与 pkg 并打印路径，不复制、不启动安装器；端到端测试先验证 dry-run 无副作用，再验证真实复制与 launcher 执行。

## 0.2.36 (2026-12-15)

### 安装与镜像
- 新增 `IDUNN_BASESYSTEM_DMG`：prepare 在没有 BaseSystem.img 时可用本地 BaseSystem.dmg 直接转换，跳过恢复镜像下载与校验；scratch 集成验证使用 960MB 缓存 dmg 生成 2.5GB BaseSystem.img，无下载阶段。

## 0.2.35 (2026-12-15)

### QEMU 与音频
- 设置中心新增「音频」启用/禁用开关，持久化到 Settings.audio_enabled（默认启用），重启后生效；QEMU 命令仅在设置启用且未设置 IDUNN_AUDIO_OFF 时添加音频设备；VmConfig 增加 audio_enabled。

## 0.2.34 (2026-12-15)

### 显示
- 设置中心新增「渲染器」：wgpu（自动）或 tiny-skia（CPU），持久化到 Settings.cpu_renderer，重启后生效；`IDUNN_RENDERER` 环境变量优先（cpu/gpu/wgpu）；新增 renderer_request 优先级测试。

## 0.2.33 (2026-12-15)

### 稳定性
- 修复 Unix 信号退出路径：SIGTERM/SIGINT/SIGHUP 处理线程向 QEMU 发送 SIGTERM 并等待后，改用 `libc::_exit(0)`，避免在 winit/wgpu 线程仍存活时运行退出清理而触发段错误。
- 验证 `IDUNN_AUDIO_OFF=1` 时 QEMU 参数不含 `-audiodev` 与 `usb-audio`，仍保留 xHCI 键鼠；普通模式包含两者。

## 0.2.32 (2026-12-15)

### QEMU 与音频
- 新增 `IDUNN_AUDIO_OFF`：设置后不添加 `-audiodev` 与 `usb-audio` 设备，保留 xHCI 键鼠；用于 QEMU 音频初始化/宿主音频服务异常时排查与绕过；帮助与 README 已更新。

## 0.2.31 (2026-12-15)

### 输入
- 订阅 iced 窗口事件；窗口失焦（Unfocused）时向 VNC guest 释放所有已转发的按键并清零/发送鼠标按钮释放，避免修饰键或按键卡在 macOS；按 keysym 去重跟踪并按释放移除，新增 tracker 单测。

## 0.2.30 (2026-12-15)

### QEMU 与音频
- QEMU 命令生成前查询 `qemu-system -audiodev help`：首选后端（Linux pipewire / Windows dsound / macOS coreaudio）未列出时按平台候选回退（Linux pa→alsa→none，Windows wav→none，macOS wav→none）；探测失败或无 qemu 时保持原默认；新增 help 输出解析测试。

## 0.2.29 (2026-12-15)

### 安装与镜像
- `idunn-cli offline-iso <pkg>` 省略输出路径时，直接写入当前平台目标实例目录的 `InstallAssistant.iso`（应用未安装启动时自动挂载）；显式输出路径用法保持兼容；帮助与 README 更新。

## 0.2.28 (2026-12-15)

### 安装与镜像
- XAR xz/lzma 压缩条目也改为流式：先流式校验 compressed 区间，再回读并用 lzma-rs 的 BufRead 接口流式解密；移除最后一个 1 GiB 压缩条目大小上限（MAX_COMPRESSED_XAR_ENTRY）。新增 XAR xz+lzma 合成测试。

## 0.2.27 (2026-12-15)

### 安装与镜像
- XAR 的 zlib 与 bzip2 压缩条目改为流式处理：先流式计算 archived 校验和，再回读归档流式解压并计算 extracted 校验；不再把压缩数据整体读入内存，取消这两个编码的 1 GiB 压缩大小限制（xz/lzma 仍保留上限）。现有 XAR zlib/bzip2 测试全部通过。

## 0.2.26 (2026-12-15)

### 显示
- 新增 `IDUNN_RENDERER=cpu`：启动早期把 wgpu 后端设为平台不支持的值，使 iced 回退 tiny-skia 软件渲染；真机验证强制模式无 NVIDIA 进程占用且模板 VM 正常启动，普通模式仍占用约 102 MiB GPU。帮助与 README 已记录。

## 0.2.25 (2026-12-15)

### 安装与镜像
- `extract_payload` 新增直接 xz（`FD 37 7A 58 5A 00`）压缩 cpio 支持：解压到目标目录旁的临时文件后走 newc/odc 提取，成功或失败均清理临时文件；新增 xz payload 测试（内容、0755 权限与临时文件清理）。

## 0.2.24 (2026-12-15)

### 安装与镜像
- `run_offline.sh` 目标卷选择改进：优先 `/Volumes/macOS`；不存在时若只有一个可写候选卷（排除 InstallAssistant、隐藏项）则自动选用（如 Untitled）；多个候选时列出 `/Volumes` 并要求传入挂载点，避免选错磁盘。

## 0.2.23 (2026-12-15)

### 安装与镜像
- 防回归：`esp::build_esp` 在 `OC/config.plist` 尚未生成时直接失败，避免再次产出 OpenCore 无法加载配置的 ESP；新增缺失 config 单测。
- `idunn --help` 环境变量列表补充 `IDUNN_INSTALL_ASSISTANT_ISO`；`idunn-cli offline-iso` 输出当前平台实例目录下自动挂载位置示例。

## 0.2.22 (2026-12-15)

### 安装与镜像
- 修复全新安装失败：`prepare_with_recovery` 曾在生成最终 `config.plist` 之前构建 `opencore.img`，导致 ESP 中没有 config.plist，OpenCore 报 `Failed to load configuration!`；现在 ESP 在 config.plist 生成（含 kext 列表与 SMBIOS）之后再构建。
- 独立 scratch 数据目录验证：fresh prepare 后 ESP 含 config.plist，成功启动到 Recovery；Recovery Terminal 中确认测试 ISO 挂载为 `/Volumes/InstallAssistant`，且 `/Install macOS Tahoe.app` 存在。

## 0.2.21 (2026-12-15)

### 安装与镜像
- `extract_payload` 新增直接 bzip2（`BZh` 魔数）压缩 cpio 的支持：流式解码后走 newc/odc 提取，保留权限；新增 bzip2+cpio 载荷测试（内容与 0755 权限断言）。

## 0.2.20 (2026-12-15)

### 安装与镜像
- XAR 新增 `application/x-bzip2`（x-bzip2）数据编码支持：复用 Cargo 已锁定的纯 Rust bzip2 0.6.1（libbz2-rs-sys），支持流式解压与 archived/extracted 校验；新增合成 bzip2 XAR 测试。

## 0.2.19 (2026-12-15)

### 安装与镜像
- XAR 提取恢复条目权限：解析 TOC `<mode>`（八进制），文件立即应用 rwx，目录深度优先延后应用；不传播 setuid/setgid；新增 XAR 权限单测。
- 真实 sendspin-cli 0.1.3 pkg 复验：目录 `Resources`/`sendspin-cli.pkg` 为 0700，`Bom`/`Payload` 为 0644；TOC 未提供 mode 的条目保持默认权限。

## 0.2.18 (2026-12-15)

### 安装与镜像
- 修复 0.2.17 的 clippy `unnecessary_sort_by` 告警：目录权限排序改用 `sort_by_key` + `Reverse`；行为不变。

## 0.2.17 (2026-12-15)

### 安装与镜像
- cpio 提取恢复归档权限：文件写入后立即设置 rwx，目录延后按深度优先设置，避免受限目录阻塞子项；硬链接共享 canonical 权限；不传播 setuid/setgid；新增权限单测。
- 真实 pkg 验证：第三方 sendspin-cli 0.1.3 macOS arm64 pkg（XAR，zlib 压缩）列表/提取 5 个条目成功；gzip cpio Payload 提取 4 项，`bin/sendspin-cli` 恢复为 0755、文档 0644、目录 0755。

## 0.2.16 (2026-12-15)

### 安装与镜像
- 离线/重装优化：prepare 在实例目录已有 `BaseSystem.img` 时跳过恢复镜像下载与校验，直接复用该原始镜像；新增 recovery_download_needed 单测。

## 0.2.15 (2026-12-15)

### 安装与镜像
- 实验性离线安装：新增 `idunn-cli offline-iso <InstallAssistant.pkg> <OUT.iso>`，校验 XAR 包含 SharedSupport.dmg，生成通用 `run_offline.sh` 并打包 ISO（ISO level 3、graft-points，支持 >4GB 包）；QEMU 在未安装实例目录发现 `InstallAssistant.iso` 时自动挂到 SATA 5（或 `IDUNN_INSTALL_ASSISTANT_ISO` 显式指定）；脚本语法、ISO 内容与合成包端到端测试通过。
- 限制：仍需恢复镜像；真实 `InstallAssistant.pkg` 与恢复环境（需包含 `/Install macOS*.app`）的端到端离线安装未验证。

## 0.2.14 (2026-12-15)

### 启动与设置
- 新增「启动状态」设置：默认保持每次启动恢复模板快照（原行为），可切换为“保留上次状态”继续使用当前系统盘；旧 settings.json 缺省为恢复模板；设置页按钮即时保存。启动日志分别记录“已以模板磁盘快照为基底启动”或“模板恢复已关闭”；两种模式均完成真实 VM 验证。

## 0.2.13 (2026-12-15)

### 系统与打包
- 启动前预检补齐 qemu-img 与 OVMF：找到 qemu-system 但缺少任一资源时在环境检查阶段立即提示（Apple Virtualization 后端跳过）；新增 qemu_asset_issues 单测。

## 0.2.12 (2026-12-15)

### 安装与镜像
- XAR 工具新增 `list_xar` 与 `extract_xar_selected`；CLI 新增 `list-pkg <pkg>` 与 `extract-pkg ... --only <子串>`，可在不读取文件数据的情况下列出包内容，只解出需要的条目（例如 SharedSupport.dmg），避免大包全量解包。

## 0.2.11 (2026-12-15)

### 安装与镜像
- 已安装/模板启动快速路径：`prepare_installed` 在 `disk.qcow2`、`opencore.img`、`OVMF_VARS.fd`、`efi/OC/OpenCore.efi`、`efi/OC/config.plist` 齐全时直接复用，跳过 OpenCore/kexts/固件准备与所有下载；实测移走 OpenCore/kexts 缓存后仍能模板启动。新增产物就绪判定测试。

## 0.2.10 (2026-12-15)

### 安装与镜像
- XAR 硬链接支持：解析 `<type link="original">hardlink</type>` 与 `<type link="ID">hardlink</type>`，按 file id 延迟解析并在原始文件提取后创建硬链接；新增合成 XAR 硬链接测试（Unix 校验 inode 相同）。

## 0.2.9 (2026-12-15)

### 安装与镜像
- XAR 完整性校验增加 MD5 支持（头部算法 2 与 `style="md5"`）：覆盖 TOC 摘要与文件 archived/extracted 校验和，兼容使用 MD5 的旧包；新增合成 MD5 正/负校验测试。

## 0.2.8 (2026-12-15)

### 安装与镜像
- 修复 GNU cpio 生成的 odc 硬链接归档：odc 会在每个链接条目重复存放数据，此前会解成独立文件；同 inode 且已有 canonical 文件时改为消费重复数据并创建硬链接。用真实 GNU cpio 2.15 的 odc/newc 归档验证：硬链接 inode 一致、符号链接正常。

## 0.2.7 (2026-12-15)

### 安装与镜像
- cpio payload 支持 odc（070707，`pkgbuild` 默认的 76 字节八进制头、无对齐格式）；解析器自动识别 newc/odc，硬链接、符号链接、路径穿越防护与长度校验在两种格式下保持一致。新增 odc 载荷测试。

## 0.2.6 (2026-12-15)

### GPU / VFIO
- guest GPU 自动选择增加 IOMMU 组安全检查：探测阶段逐 GPU 读取组成员 class，组内仅显示/音频/USB 控制器才允许 VFIO 直通；组内含 PCI 桥/存储/网络等设备时自动回退软件渲染，并在加速策略中说明原因。
- 新增假 sysfs 的 IOMMU 组类安全探测测试。

## 0.2.5 (2026-12-15)

### 系统与打包
- VFIO helper 增加 IOMMU 组类安全预检：仅允许显示控制器、GPU 音频、USB/USB4 控制器；组内含 PCI 桥、NVMe、网卡等设备时在绑定任何设备前拒绝整组绑定，避免误伤宿主。新增核心判定与假 sysfs 测试。

## 0.2.4 (2026-12-15)

### 安装与镜像
- cpio payload 硬链接支持：按 (device, inode) 跟踪 newc 硬链接组，数据到达后为之前出现的 0 字节链接创建硬链接；从未携带数据的组最终创建空文件并互链，避免真实 payload 中出现空文件。
- 新增合成 cpio 硬链接测试（Unix 额外校验 inode 相同）。

## 0.2.3 (2026-12-15)

### 安装与镜像
- XAR 解包完整性校验：验证 TOC 压缩数据摘要（SHA-1 / SHA-256 / SHA-512）以及文件的 archived/extracted 校验和；raw 大文件在流式复制时计算哈希，压缩条目解压时同步校验；未识别的摘要算法跳过验证，长度/大小与边界检查仍生效。

## 0.2.2 (2026-12-15)

### 打包
- macOS `.app` 加入应用图标 `idunn.icns`，Info.plist 增加 `CFBundleIconFile`、`CFBundleVersion`、`LSApplicationCategoryType`；新增 `scripts/gen-icons.py`。

### 输入与 QEMU
- QEMU 输入设备自动匹配：探测到 `apple-magic-keyboard` / `apple-mighty-mouse` 时使用 Apple VID/PID HID 以避开 Keyboard Setup Assistant，否则回退 `usb-kbd` / `usb-tablet`；新增设备列表解析与命令行单测。

## 0.2.1 (2026-12-15)

### 安装与镜像
- 新增 newc cpio payload 解包：自动识别 pbzx / gzip / 明文 cpio，pbzx 流式解码 raw/xz 块，支持目录/文件/符号链接与长度校验、路径穿越防护。
- 新增 `idunn-cli extract-payload <Payload> <输出目录>`；离线安装流程仍未接入。

## 0.2.0 (2026-12-15)

### 界面
- 统一设置面板（设置 / 版本更新 / 关于），顶栏与底栏操作改为纯文本样式。
- 窗口缩放模式（铺满 / 保持比例）、窗口大小持久化、全屏铺满与首次引导。
- 版本更新页：自动检查、可关闭开关、可用更新圆点提示、下载/校验/按平台安装。

### 显示与 GPU
- 宿主 UI 在 Linux/macOS/Windows 启用 iced wgpu，按机器图形能力自动选后端，失败回退 tiny-skia。
- `SyncImage` 在绘制前同步上传大图并持有纹理，修复 wgpu 下 VNC 画面闪烁。
- 跨平台 GPU 型号探测；guest 加速按机器能力自动选择（AMD VFIO / Apple VZ / 软件渲染），显示选择原因。
- Linux 上检测 Vulkan ICD、内核版本与 `reims-ctl` 等 reims-vgpu 前置条件（后端尚未接入）。

### 安装与镜像
- 保存模板或完成 Setup Assistant 后启动不再依赖/重建 BaseSystem 恢复镜像。
- Setup Assistant 两阶段自动化按钮与 2560×1600 分辨率门禁；自动安装流程保持实验性。
- 新增 XAR/pbzx 解包基础与 `idunn-cli extract-pkg`（离线安装流程尚未接入）。

### 系统与打包
- VFIO helper 支持整组绑定/恢复每个设备的原始驱动；应用按钮改用组操作。
- 发布工具默认拒绝同版本不同哈希覆盖和降级，可用 `--force` 明确覆盖。
- Windows release GUI 使用 windows 子系统，不弹出控制台窗口。
- Linux 更新源发布 AppImage；`idunn-cli check-update` / `download-update` 支持更新发现与校验下载。

### 已知限制
- NVIDIA/Intel 宿主机上的 guest macOS 仍使用 QEMU `vmware-svga` 软件渲染；guest GPU 需要 AMD VFIO（需硬件实测）或 reims-vgpu 后端接入。
- Windows/macOS 真机、Apple Silicon VZ、macOS 签名/公证仍待对应硬件与证书验证。

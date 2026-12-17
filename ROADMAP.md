<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Idunn Roadmap

目标：用户打开 Idunn，应用根据宿主平台自动选中并下载对应架构的 macOS 镜像，点击「运行」进入系统。
每个里程碑以「可编译、可测试、有验收标准」收口。

## 平台矩阵

| 宿主 | 虚拟化后端 | 目标镜像 | 状态 |
| --- | --- | --- | --- |
| Linux x86_64 | QEMU + KVM | macOS 26 x86_64 | 已接入（主路径，真机验证） |
| Windows x86_64 | QEMU + WHPX | macOS 26 x86_64 | 已接入（真机待验证） |
| macOS x86_64（Intel） | QEMU + HVF | macOS 26 x86_64 | 已接入（真机待验证） |
| macOS arm64（Apple Silicon） | Apple Virtualization.framework | macOS 26 arm64 | 已接入（真机待验证） |
| Linux arm64 | QEMU（TCG，实验性） | macos-26-x86_64（仿真） | 研究阶段 |
| 无硬件虚拟化 | 不启动 | — | 应用给出可操作提示 |

镜像按「guest 架构 = 宿主架构」选择；不支持的组合在启动时明确拒绝而不是静默降级到极慢路径。

## 里程碑

### M0 · 工程骨架（完成）
- [x] Rust workspace：`idunn-core`（无 GUI 依赖）+ `idunn`（iced 0.14，tiny-skia 渲染）
- [x] 硬件探测、QEMU 命令行生成、QMP 客户端、VFIO 规划、目标列表
- [x] `cargo test -p idunn-core` 通过，应用可启动

### M1 · 平台识别与目标选择（本次）
- [x] `Platform::detect()`：OS（Linux/macOS/Windows）、架构（x86_64/arm64）、虚拟化（KVM/HVF/WHPX）
- [x] 后端选择：Linux/Windows x86_64 → QEMU；macOS arm64 → Apple Virtualization
- [x] 目标矩阵 `TARGETS`（x86_64 / arm64 两个 macOS 26 目标），启动时自动选中匹配项
- [x] 界面展示当前平台；无可用后端时明确提示
- [x] 单元测试：平台 × 目标的兼容矩阵
- 验收：Linux x86_64 启动即选中 `macos-26-x86_64`；arm64 macOS 选中 `macos-26-arm64`

### M2 · 镜像流水线（进行中）
- [x] `idunn-core::image`：解析 Apple softwareupdate catalog，按目标架构选择安装器
  - 通过 `.dist` 的 `supportedDeviceIDs` 是否包含 `VMM-x86_64` 判断该产品支持 x86_64 虚拟机
  - 发布号匹配目标（如 26.x）并按版本号取最新；arm64 目标走恢复镜像（IPSW），不走此目录
  - 实测选择结果：macOS Tahoe 26.7.4（25G429），18.39 GB
- [x] 断点续传下载（`.part` + HTTP Range，服务端不支持 Range 时自动重下）+ SHA-1 校验
- [x] x86_64 恢复镜像（`BaseSystem.dmg`）获取：osrecovery 协议（session cookie → POST board id/MLB/os → asset token cookie 下载）
- [x] chunklist 解析 + RSA-2048 签名校验（Apple EFI ROM 公钥，OpenCorePkg 来源）+ 逐块 SHA-256 校验
  - 实测：Tahoe 恢复镜像 92 块 / 960,530,321 字节，chunklist 签名验证通过
- [x] 跨平台数据目录（`paths::data_dir`：XDG / macOS Application Support / Windows LOCALAPPDATA，可用 `IDUNN_DATA_DIR` 覆盖）
- [x] 下载器分段 Range 窗口（16 MB）+ `.part` 续传 + 尝试前校验已下载完整 chunk，避免把坏块续传到底
- [x] 目标到恢复镜像板型的映射（`Target::recovery_board`）与 `ensure_recovery`：缓存完整且验签/逐块通过时直接复用
- [x] 真实数据前缀校验：下载到 20,971,520 字节的 BaseSystem.dmg 前缀，通过 RSA 签名 chunklist 的逐块 SHA-256 校验
- [x] 整包 960 MB 下载实测：后续网络恢复，真实 BaseSystem/18.4GB InstallAssistant.pkg 下载与校验链路均已验证（2026-12-16）
- [x] 解包 `InstallAssistant.pkg`（xar/pbzx）作为离线安装路径（extract-pkg/offline-iso + 真实 18.4GB 包离线安装 E2E 验证）
  - [x] 未安装实例真实 Recovery 验证：第二个数据目录 fresh prepare + 本地测试 ISO 启动，VNC 进入 Recovery Terminal，`ls /Volumes` 确认 InstallAssistant 已挂载，`ls -d "/Install macOS"*.app` 确认 `/Install macOS Tahoe.app` 存在
  - [x] 恢复镜像静态核验：用 7-Zip 读取 BaseSystem.img（GPT/HFS+）确认存在 `Install macOS Tahoe.app`、`Contents/MacOS/InstallAssistant_springboard`；镜像内无 `SharedSupport.dmg`（由 ISO 注入），与 run_offline.sh 工作流一致
  - [x] 大文件 ISO 验证：用 4.5 GiB（4,831,838,208 字节）文件按 `genisoimage -allow-limited-size ... -iso-level 3` 生成 ISO，7z 完整列出该大小、xorriso 可列出 ISO 根目录文件；xorriso `-as mkisofs -iso-level 3` 回退路径同样用 4.5 GiB 文件验证通过
  - [x] ESP 防御校验：`build_esp` 在 `OC/config.plist` 缺失时返回明确错误并拒绝生成镜像，新增单测；帮助补充 `IDUNN_INSTALL_ASSISTANT_ISO`，`offline-iso` 打印自动挂载位置示例
- [x] 修复 fresh prepare 的 ESP 构建顺序：OpenCore config.plist（含最终 kext/SMBIOS）生成后再 build_esp；scratch 实测修复前 ESP 缺 config（Failed to load configuration），修复后 ESP 含 config 并能启动 Recovery
- [x] BaseSystem 转换原子提交：DMG→raw 先写 BaseSystem.img.part，成功后再替换；失败清理临时文件；commit 单测通过
- [x] BaseSystem.img 完整性阈值：只剩 ≥64MB 才视为完整；半成品重新生成并记录日志，新增阈值测试
- [x] 本地 BaseSystem.dmg：`IDUNN_BASESYSTEM_DMG` 跳过恢复镜像下载并直接 dmg→raw；scratch 使用真实 960MB dmg 验证生成 2.5GB BaseSystem.img，无下载阶段
- [x] fresh prepare 集成验证：scratch 数据目录硬链接 BaseSystem.img、符号链接 OpenCore/kexts 缓存后运行 `idunn-cli prepare`，日志出现“复用已有 BaseSystem.img，跳过恢复镜像下载与校验”，无恢复下载/转换阶段，成功生成 OpenCore、kexts、OVMF、config 与 80GB qcow2
  - [x] 复用已有 BaseSystem.img：include_recovery 且 VM 目录存在 BaseSystem.img 时跳过恢复镜像下载与校验（新增 recovery_download_needed 单测）
  - [x] 离线脚本多卷拒绝测试：模拟 Alpha/Beta 两个候选卷，脚本退出失败并列出可用卷
  - [x] offline-iso 默认输出到当前平台实例目录：单参数模式写入 vms/<target>/InstallAssistant.iso，应用未安装启动自动挂载；显式路径兼容
  - [x] offline-iso 原子输出：先生成同目录 .tmp，成功后再替换目标（Unix rename；Windows 成功后删除旧文件），失败保留旧 ISO；成功测试检查无 .tmp 残留
  - [x] offline-iso 同路径保护：输出与输入 pkg 相同（含 canonicalize）时拒绝更早删除，新增测试确认 pkg 内容未被改动
  - [x] run_offline.sh dry-run：IDUNN_OFFLINE_CHECK=1 仅验证目标卷/恢复 app/pkg；测试覆盖 dry-run 无复制/无 launcher，再跑真实路径
  - [x] run_offline.sh 目标卷自动选择：/Volumes/macOS 不存在且只有一个可写候选时选用（如 Untitled），否则列出卷并要求传参；脚本 sh -n 与 ISO 端到端通过；新增 Unix 端到端脚本测试（模拟唯一目标卷 Test Target、恢复 app 与可执行 springboard，验证自动选卷、复制 SharedSupport.dmg 与 launcher 执行）
  - [x] 实验性离线 ISO：`idunn-cli offline-iso <pkg> <out.iso>` 校验 XAR 含 SharedSupport.dmg，生成 `run_offline.sh`，用 genisoimage/mkisofs/xorriso 以 ISO level 3 + graft-points 打包；QEMU 自动挂载未安装实例的 `InstallAssistant.iso`/`IDUNN_INSTALL_ASSISTANT_ISO` 到 SATA 5；合成 XAR 端到端、ISO 内容、`sh -n` 与命令行测试通过；应用层 ISO 选择逻辑单测（显式 ISO 始终可用，本地 ISO 仅未安装且文件存在时自动挂载），并用小型 ISO 实测 QEMU 命令行出现 `ide-hd,bus=sata.5,drive=InstallAssistantISO` 且模板启动成功
  - [x] 真实 `InstallAssistant.pkg` + 恢复环境端到端安装验证（2026-12-16：18.4GB Tahoe 26.7.4 包、离线 ISO、全新 80GB scratch、Disk Utility + `run_offline.sh`、重启进入 Setup Assistant、创建账户并登录桌面；VirtualSMC；Apple catalog Digest 与实际包不一致，见 0.2.73/0.2.74 记录）
- [x] 回退路径验证：`WGPU_BACKEND=dx12` 强制 wgpu 失败后，真实 VM 在 tiny-skia 下启动成功、无 Vulkan 映射/GPU 占用且 VNC 画面正常；补充 gzip cpio 与 raw pbzx cpio 的 `extract_payload` 测试
- [x] cpio 权限恢复：文件 rwx 立即应用、目录深度优先延后应用、硬链接共享 canonical 权限、不传播 setuid/setgid；新增权限单测；用真实 sendspin-cli 0.1.3 pkg（XAR+gzip cpio）验证 `bin/sendspin-cli` 0755/文档 0644/目录 0755
- [x] cpio 硬链接：newc 按 (dev, ino) 跟踪 nlink>1 条目，0 字节先到者延迟、数据到达后全部硬链接；无数据的组创建空文件并互链；合成测试覆盖三链接且 Unix 校验 inode 相同
- [x] 修复 odc 硬链接重复数据：odc 每个硬链接条目都携带数据，已有 canonical 文件时跳过重复数据并创建硬链接；新增 odc 硬链接单测，并用系统 GNU cpio 2.15 生成真实 odc/newc 归档验证（inode 一致、link 计数 2、符号链接目标正确）
- [x] cpio odc（070707）支持：`pkgbuild` 默认的 76 字节八进制头、无对齐格式；解析器自动识别 newc/odc；硬链接/符号链接/安全路径/长度检查兼容；新增 odc 载荷测试
- [x] 直接 xz payload 支持：`extract_payload` 识别 xz 魔数，解压到目标旁临时文件后提取 cpio，并清理临时文件；新增测试
- [x] 直接 bzip2 payload 支持：`extract_payload` 识别 `BZh` 并用纯 Rust bzip2 解码 cpio；合成载荷测试通过（内容与权限）
- [x] cpio payload 解包：`core::pkg::extract_payload` 自动识别 pbzx/gzip/明文 newc cpio；`PbzxReader` 流式解码 raw/xz 块；支持目录/文件/延迟创建符号链接、数据长度校验与路径穿越防护；`idunn-cli extract-payload`；1 个 pbzx+cpio、1 个目录/文件、1 个路径穿越单测
- [x] XAR zlib/bzip2 大条目流式处理：两遍流式计算 archived 校验、流式解压写入并计算 extracted 校验，取消 1 GiB 压缩条目内存限制；现有压缩 XAR 测试通过；xz/lzma 同样改为流式并移除 MAX_COMPRESSED_XAR_ENTRY，新增 xz+lzma 测试
- [x] XAR bzip2 编码支持：`application/x-bzip2` 流式解压，复用纯 Rust bzip2 0.6.1；合成 bzip2 XAR 测试通过
- [x] XAR MD5 校验支持：头部算法 2 与 style="md5"，覆盖 TOC 摘要、archived/extracted 校验和；新增合成 MD5 校验测试
- [x] XAR 完整性校验：TOC 压缩数据摘要（SHA-1/SHA-256/SHA-512）与文件 archived/extracted 校验和；raw 流式哈希、压缩条目解压哈希；合成归档的正/负校验测试；未知算法跳过
- [x] XAR 列表与按需解包：`list_xar` 只解析 TOC 列出路径；`extract_xar_selected` 按谓词只提取匹配条目；CLI `list-pkg` 与 `extract-pkg --only <子串>`；合成包与 CLI 端到端验证
- [x] XAR 规范边界测试：空文件无 `<data>`、`<ea>` 扩展属性与直接 `<data>/<name>` 不混淆、无前导零八进制 mode（755）；依据 go-filesystems/xar 文档核对 x-gzip=zlib 与实际包 bzip2 元数据
- [x] XAR 符号链接测试：`link type="file"` 条目在文件提取后创建并验证；真实 sendspin-cli pkg 在 0.2.28 流式改动后复验 XAR 权限（目录 700、Bom/Payload 644）与 gzip/cpio 权限（bin 755、LICENSE 644）
- [x] XAR 权限恢复：解析 TOC 八进制 `<mode>`，文件 rwx、目录深度优先延后应用、不传播 setuid/setgid；新增单测；真实 sendspin-cli pkg 复验（目录 0700、Bom/Payload 0644）
- [x] XAR 硬链接：支持 `type=hardlink` 的 `link="original"` 与 `link="ID"`，按 file id 延迟解析并创建硬链接；新增合成测试（Unix 校验 inode 相同）
- [x] XAR/pbzx 解包基础：`core::pkg::extract_xar` 解析 28 字节 XAR 头 + zlib TOC + heap，流式提取 raw/zlib/xz/lzma 条目，支持目录/符号链接与路径穿越防护；`pbzx_decompress` 解析 raw/xz 块；`idunn-cli extract-pkg` 可手动解包；3 个合成归档单测。尚未接入 `prepare` 的离线安装流程

- [x] arm64 目标的恢复镜像（IPSW）获取路径（core：`vz::fetch_latest_restore_image` / `download_restore_image` / `prepare_install`；需 Apple Silicon 真机验证）
- 验收：`idunn image fetch macos-26-x86_64` 得到完整安装介质，重复执行幂等

- [x] 启动状态设置：Settings.restore_template 默认 true（旧配置缺省 true）；设置页“每次恢复模板 / 保留上次状态”按钮即时保存；真实 VM 验证关闭时日志“模板恢复已关闭”、开启时恢复模板
- [x] 已安装产物复用快速路径：disk/opencore.img/OVMF_VARS/EFI OpenCore+config 齐全时跳过 OpenCore/kexts/固件准备与下载；移走 data/opencore 与 data/kexts 缓存后实测模板启动成功；新增就绪判定测试
- [x] 已安装启动不再依赖恢复镜像：`prepare::prepare_installed` 跳过 `ensure_recovery`/BaseSystem 转换（OpenCore、kexts、系统盘仍会确保）；模板或 `setup-complete` 时应用调用该路径；`PreparedVm.include_recovery` 随准备路径设置并单测。实测移走 2.6GB `BaseSystem.img` 后模板启动成功、日志模板恢复、QEMU 无 InstallMedia 且该文件未被重建
### M3 · OpenCore 与磁盘准备（进行中）
- [x] OpenCore 配置生成（`opencore.rs`）：获取上游 1.0.8 Sample.plist，生成 `config.plist`
  - SMBIOS iMac20,1、随机序列号/MLB/UUID、`boot-args`、`SecureBootModel=Disabled`
  - 无 kext 阶段自动禁用全部 `Kernel/Add`，驱动只启用 OpenRuntime/HfsPlus
  - 实测：真实 Sample.plist（57,956 字节）生成 58,228 字节配置并通过解析回读断言
  - 待办：随机序列号为占位值，iCloud 等服务需要按机型派生的有效序列号（macserial 算法）
- [x] UDIF→raw 转换（`dmg.rs`，MIT 许可的 `udif` crate 流式解压主分区，round-trip 单测通过）
- [x] OpenCore 发布包地址固定 1.0.8；`ensure_release_zip` 下载、`extract_release` 只提取 `X64/EFI/**`（zip crate，防路径穿越单测）
  - 实测发布包内驱动为 `OpenHfsPlus.efi`（非 `HfsPlus.efi`），配置生成已修正
  - 待网络正常环境实测下载（本环境 GitHub release 资产速度约 6 KB/s）
- [x] 跨平台 OVMF 查找：Linux 发行版路径、QEMU share（PATH 推导 / Homebrew / `%ProgramFiles%\qemu\share`）、`IDUNN_OVMF_CODE` / `IDUNN_OVMF_VARS` 覆盖；code/vars 必须同根成对匹配（4M 优先），单测覆盖“不跨根混配”
- [x] qcow2 系统盘创建（`qemu-img create -f qcow2` 80 GiB）+ `prepare` 编排
  - 阶段：恢复镜像校验 → DMG 转 raw → OpenCore 解压 → OVMF 固件（复制 VARS 到实例目录）→ config → 磁盘
  - `PreparedVm::qemu_config` 直接产出 QEMU 配置
- [x] QEMU 命令行：OVMF pflash、OpenCore EFI 目录（vvfat，只读驱动会被 QEMU 拒绝）、`BaseSystem.img`、`disk.qcow2`、SATA 总线、virtio-net-pci、Skylake-Client CPU、可选 `isa-applesmc`
- [x] OpenCore 启动盘由 vvfat 改为真实 GPT + EFI 系统分区：`esp.rs` 用 `fatfs` 格式化 64 MiB FAT32 并写入 GPT（分区表 CRC32、主/备 GPT、EFI System 分区类型 GUID），把 `BOOT/` `OC/` 放到 `EFI/` 下；单测挂载验证文件可读
- [x] 配置生成修正：`Misc/Security/Vault = Optional`（否则 OpenCore 报 "Configuration requires vault but no vault provided"）
- [x] 真实环境局部验证（经镜像下载 OpenCore 1.0.8 发布包）：OVMF → 从我们的 ESP 加载 BOOTx64.efi → OpenCore 读取生成的 config.plist 成功 → 显示 "System has no boot entries"（因为测试 VM 未放 macOS 恢复镜像）；截图确认 1280×800 → 2560×1600 的 OpenCore 画面
- [x] OSK 策略：用户通过设置界面（`settings.json`）或 `IDUNN_OSK` 提供，不捆绑；界面未设置时禁止运行
- [x] 资源落盘在实例目录，不捆绑任何 Apple 二进制（真实 E2E 使用外部下载包；仓库仅保存脚本/代码）
- 验收：`idunn prepare macos-26-x86_64` 后 QEMU 能进入安装界面

### M4 · 启动与显示（进行中）
- [x] `session.rs`：spawn QEMU（日志落盘）、30 秒内等待 QMP 就绪并握手、`query-status`、`quit` + 超时强杀、Drop 时清理孤儿进程
  - 单元测试：最小 QEMU 虚拟机启动 → 读到 running → 停止；错误二进制报 Spawn 错误
- [x] 应用接入一键流程：点击「运行」在后台线程执行 prepare → QEMU 启动，250 ms 订阅轮询进度并显示下载 MB 数；「停止」按钮；检测虚拟机退出
  - 界面执行器由 thread-pool 改为 tokio（time 订阅需要）
  - `IDUNN_OSK` 环境变量提供 Apple SMC key（可选，不捆绑）
- [x] `vnc.rs`：最小 RFB 3.8 客户端（无密码认证、ServerInit、SetPixelFormat 32bpp RGBA、SetEncodings 仅 Raw、FramebufferUpdateRequest、更新解析、DesktopSize、pointer/key 编码）
  - 真实 QEMU VNC 测试：握手 → 请求更新 → 收到非空画面，pixels 长度 = w*h*4
- [x] 事件驱动 VNC 画面：`VncClient::take_dirty` 跳过空更新；读线程仅在像素变化时构建 `image::Handle`（含 `dark_ratio`）并通过 mpsc + `Subscription::run` 发送 `FrameReady` 唤醒 UI，不再用 33/120ms 帧轮询；UI 线程只克隆 Handle；空闲 housekeeping 为 1000ms（全屏 5000ms）；会话退出检查并入 FrameReady/PollHooks；`mouse_area` 转发指针与左右中键；`keyboard::listen` + X11 keysym 映射转发按键（字母数字、方向键、修饰键、F1–F24、PrintScreen、ScrollLock、Pause、NumLock、ContextMenu、Help 等）
- [x] 动态 VNC 端口：`find_vnc_display` 在 5900–5999 里探测空闲端口，QEMU 与 VNC 客户端共用同一 display 号
- [x] 滚轮转发：`mouse_area::on_scroll` → RFB 轮子上/下（8/16）与左/右（32/64）按钮位按下+抬起，`wheel_bits` 有单测
- [x] 客户机重启：`VmSession::reset()` 发送 QMP `system_reset`（QEMU/VNC 连接保持）；会话运行中底部栏显示「重启」按钮；最小 QEMU 会话测试中验证 reset 后进程仍运行
- [x] QEMU 失败可观测性：启动即退出的错误已包含 `qemu.log` 尾部（新增 `/bin/sh` 假进程单测）；运行中检测到 QEMU 退出时状态栏附加日志最后 3 个非空行
- [x] 会话快照能力（M5 基础）：`hmp`、`save_snapshot`/`load_snapshot`/`delete_snapshot`（QMP `human-monitor-command` + 快照名校验），真实 QEMU qcow2 上保存/列出/恢复/删除全通过
- [ ] 剪贴板、输入法与键盘焦点抓取
  - [x] 窗口失焦释放：订阅 iced 窗口事件，Unfocused 时释放已转发 keysym 与鼠标按钮；按 keysym 去重跟踪；新增单测
（更多键位已补 F13–F24 / PrintScreen / ScrollLock / Pause / NumLock / ContextMenu / Help 并加单测；已实现宿主→guest 的 ASCII 文本按键模拟粘贴，见下）
- [x] 宿主剪贴板 → guest 粘贴：`iced::clipboard::read()` 读取宿主剪贴板，可打印 ASCII 按 US 布局转 keysym（大写/符号附 Shift）、换行与 Tab 为 Enter/Tab，跳过非 ASCII 与超长部分（上限 2000 字符）；后台线程逐键加锁发送；运行中底部栏显示「粘贴宿主剪贴板」；`text_key_strokes` 有单测；已用直连 VNC 验证 Shift+符号/数字 keysym 在 macOS guest 生效（guest→host 与中文输入待做）
- [x] 声音（PipeWire）验证：QEMU 音频输出改为 `usb-audio`（USB Audio Class 1.0，挂在 qemu-xhci 上）——QEMU 内置 HDA codec 的 vendor ID 是 0x1af4，macOS 下没有可用驱动。guest 的 System Information 能看到 QEMU USB 音频输出（2 声道 / 48kHz），`afplay /System/Library/Sounds/Glass.aiff` 播放无报错，宿主 PipeWire 出现 qemu 输出流并连到实际 sink
- [x] 真实端到端验证（Linux x86_64 KVM，经镜像下载 OpenCore 1.0.8 与 Apple 恢复镜像）：
  - 首次安装流程文档：`docs/install.md`
  - 完整下载 BaseSystem.dmg（960,530,321 字节）并通过签名 chunklist 校验
  - 修正 DMG 转 raw：解出整盘（含 GPT 分区表），不再只解主分区（否则 macOS 卡在 `Still waiting for root device`）
  - 修正 `OpenHfsPlus.efi` 驱动名、`Vault=Optional`、`ScanPolicy=0`、`HideAuxiliary=false`
  - 加入 Lilu 1.7.2 / VirtualSMC 1.3.8 / WhateverGreen 1.7.1 后，QEMU 经 OVMF → OpenCore → macOS 内核 → **macOS 恢复界面**（截图 `docs/recovery-screen.png`）
- [x] kext 供应纳入 `prepare`：`kexts.rs` 固定 Lilu 1.7.2 / VirtualSMC 1.3.8 / WhateverGreen 1.7.1，下载、解压 `*.kext`、装入 `EFI/OC/Kexts` 并在 config 中启用；重新生成 config 时保留原 SMBIOS
- [x] 默认语言：`NVRAM/Add/.../prev-lang:kbd = en:252`；注意 OVMF VARS 会持久化旧值，需重置 VARS（重新 prepare 时会复制新的）
- [x] 产品 `prepare` 产物直接启动到英文 macOS 恢复界面（截图 `docs/recovery-screen.png`）
- [x] VNC 输入链路实测：用 `VncClient`/`VncInput` 双击恢复界面的「Disk Utility」成功打开磁盘工具（截图 `docs/disk-utility.png`）
- [x] 恢复界面内的安装流程已用 VNC 输入逐步骤验证（测试驱动器经我们自己的 `VncClient` 指纹点击，非产品内自动化）：
  - Disk Utility → 选 80GB QEMU HARDDISK → Erase（APFS / GUID Partition Map）→ Done → 退出
  - Reinstall macOS Tahoe → Continue → 同意许可协议 ×2 → 选择 `Untitled` 磁盘 → Continue → 安装开始（截图 `docs/installer.png`，`docs/installer-select-disk.png`）
  - 安装界面预计约 3 小时 20 分（8GB / 4 vCPU）；/tmp（16 GB tmpfs）版本中途因空间不足被清理；最终改为在 `/home/chenyz/dev_work/idunn-data`（大容量真实文件系统）上通过真实 GUI 安装
- [x] **产品 GUI 安装进行中**（Linux x86_64，GUI 会话 + `IDUNN_DATA_DIR=/home/chenyz/dev_work/idunn-data`）：安装器进入安装阶段（独立 VNC 抓屏确认：`docs/gui-installer-installing.png`，进度条接近本阶段末尾，剩余约 1 小时 40 分），12:42 系统盘约 12 GB
  - 12:44 左右 GUI 应用与 VM 进程全部消失（当时并发运行了第二个测试 VM，最可能是内存压力/环境回收）
  - 12:46 重新以 GUI 启动，12:46:56 点击「自动安装（实验性）」：延长等待后的脚本完整跑通 恢复界面 → Disk Utility 抹盘 → Reinstall macOS → 同意协议 → 选盘 → Continue → 12:48:48 进入安装阶段（截图 `docs/gui-auto-install-success.png`），安装器在后台运行
- [x] **产品 GUI 端到端验证**（Linux x86_64，IDUNN_AUTORUN）：iced 窗口内显示 OpenCore 启动菜单 → macOS 恢复界面（`docs/gui-recovery.png`）→ 点击「自动安装（实验性）」后经 VNC 输入打开 Disk Utility（`docs/gui-auto-install-disk-utility.png`）→ 选择 Reinstall macOS 进入安装对话框（`docs/gui-insaller-dialog.png`）→ 在窗口内手动点击 Continue 进入 Preparing（`docs/gui-installer-preparing.png`），系统盘开始写入（约 1.1 GB）
  - 过程中修复两个 VNC bug：PIXEL_FORMAT 字段解析（16 字节，shift 为 U8，颜色由全红恢复正常）与 DesktopSize 伪编码声明 + 尺寸变化后全量刷新（修复分辨率切换后只显示左上角）
  - 自动安装脚本的 Continue 等待时间太短导致未命中（手动点击成功）；已把 `install_script.rs` 各处等待延长（2.8s / 14s / 16s 等），待重新验证
- [x] 键盘输入实测（OVMF + 我们自己的 RFB KeyEvent）：方向键移动启动菜单选中项并成功进入 EFI Shell；字符键输入 `elp` + Enter 被执行（`h` 被 shell 的启动提示吞掉），截图 `docs/uefi-keyboard.png`、`docs/uefi-shell.png`
- [x] 界面在未保存模板时显示首次安装提示（磁盘工具抹盘 → Reinstall macOS → 保存为模板）
- [x] 二次 VNC 抓屏验证：VM 画面为安装进度界面（非 VNC 线程冻结）
- [x] SIGTERM/SIGINT/SIGHUP 清理：应用收到信号时向自己启动的 QEMU 发 SIGTERM 并退出（`QEMU_PID` + `signal_hook`），避免孤儿 QEMU 占用磁盘锁；`VmSession::pid()` 暴露进程号；实测 SIGTERM 与 SIGHUP 后应用与其 QEMU 均退出
- [x] 单实例锁：GUI 启动时对 `<data>/idunn.lock` 调用 `File::try_lock`，第二实例打印提示后退出；实测同数据目录第二实例立即退出且首实例存活，单测覆盖互斥与释放
- [x] 自动安装二次确认：首次点击按钮进入 5 秒确认态（按钮文字变「确认自动安装？」，状态栏提示），5 秒内再次点击才执行；过期自动解除；避免安装器/亮色画面误触
- [x] 「自动安装（实验性）」按钮仅在未保存模板且脚本未运行时显示（有模板/已安装桌面不再显示，避免把恢复界面坐标点击发到正常应用）；运行中互斥，防止重复点击并发执行脚本
- [x] 向导进度卡在缺少 Apple SMC 密钥时提供「展开高级设置填写 SMC 密钥」按钮（`Message::OpenAdvanced`）
- [x] 首启引导页：全新数据目录（无 settings.json）显示「欢迎使用 Idunn」卡片，按 QEMU / VZ 给出步骤；顶栏「引导」可重新打开；点「开始使用」写入 `settings.onboarding_dismissed=true`。旧 settings.json 缺该字段时按已关闭处理，避免升级后挡住老用户；单测 `legacy_settings_do_not_show_onboarding`，截图验证新目录显示与关闭后隐藏
- [x] 自动安装更严格门限：另需画面为暗色（`dark_fraction` 采样亮度，>0.6，登录/Setup Assistant/桌面等亮色界面不显示）且每个 VM 会话最多执行一次；脚本结束后状态栏更新为「自动安装脚本已执行完毕，请在窗口中确认安装界面」；`dark_fraction` 有单元测试
- [x] 产品化半自动安装：`install_script.rs` 记录经测试驱动器验证的点击序列（英文 2560x1600 恢复界面 → 抹盘 → Reinstall macOS → 同意协议 → 选盘 → 开始安装），界面在会话运行且屏幕匹配时显示「自动安装（实验性）」按钮，经 VNC 输入在后台执行；有单元测试（62 个 core 测试通过）
  - 产品内实测（12:46）：延长等待后的脚本全自动跑通到安装器开始安装（无人工点击，截图 `docs/gui-auto-install-success.png`）；Setup Assistant 阶段仍未自动化
- [x] 质量清理：`cargo clippy --workspace --fix` 修复 19 处警告（unused imports、可合并 if、deref），`cargo clippy --workspace --all-targets` 与 macOS 目标 clippy 均为 0 警告；62 个 core + 1 个 app 测试通过；GUI 冒烟运行 7 秒无错误
- 验收：点击「运行」进入 macOS 安装/桌面并能在 Idunn 窗口内操作

- [x] 宿主 UI GPU 渲染（全桌面平台自动匹配）：Linux/macOS/Windows 均启用 iced wgpu（Vulkan/Metal/DX12/GL 由 iced 按机器自动选择），初始化失败自动回退 tiny-skia；自定义 `SyncImage` 在 draw 前调用 `renderer.load_image()` 同步完成 >2MB VNC 帧上传，并在应用状态持有 Allocation 避免重复上传/纹理回收，修复 iced#3381 闪烁；移除未使用的 iced `sysinfo` feature，解除 Windows 上 windows crate 冲突（Windows 交叉检查通过）；实测 Linux NVIDIA 占用显存、窗口/画面正常；macOS 交叉检查仅剩上游 `block 0.1.6` future-incompat 提示
### M5 · 安装自动化与快照（进行中）
- [x] 模板状态 `vmstate.rs`：`installed` 标记文件的读写（有模板 / 标记 / 清除），单元测试通过
- [x] 模板保存保护：首次保存模板仅在亮色画面（登录/桌面）允许（暗色恢复/安装界面拒绝）；自动安装脚本运行中禁止保存；更新已有模板不受壁纸亮度限制；`template_save_allowed` 单测
- [x] 模板自愈：启动恢复快照失败且磁盘确实没有 `installed` 快照时（`disk_has_snapshot` 用 `qemu-img snapshot -l` 判断）清除过期标记；单测覆盖快照存在/删除；真实 VM 验证：删除快照保留标记 → 日志「模板快照不存在，已清除模板标记」→ 正常引导 → SIGUSR1 重新保存模板
- [x] 运行中「保存为模板」按钮（已有模板时显示「更新模板」并覆盖刷新：先删除旧内部快照再创建）：暂停 VM → QMP `blockdev-snapshot-internal-sync`（磁盘级内部快照 `installed`，设备 MacHDD）→ 恢复运行 → 写标记；下次启动前用 `qemu-img snapshot -a installed` 恢复系统盘，再正常引导 macOS。macOS 26 必需的 `+invtsc` 会让 RAM 状态不可迁移，因此不再使用 `savevm/loadvm`；恢复失败则按当前磁盘继续启动
- [x] 快照原语（save/load/delete、HMP、快照名校验）已在真实 QEMU qcow2 上验证
- [x] 恢复界面 → 安装器由产品内「自动安装（实验性）」驱动（安装器内 Continue 仍需人工）；Setup Assistant 无官方无人值守接口，由 VNC 接管
- [x] Setup Assistant 触发条件实测（macOS 26）：macOS 14+ 在已有本地用户时删除 `/var/db/.AppleSetupDone` 不再进入 Setup Assistant（[Apple 说明](https://support.apple.com/or-in/guide/deployment/depdeff4a547/web)）；本 VM 删除并重启后直接回到登录界面且该文件被重建。自动化验证需在全新安装或抹掉设备后进行；实验后已恢复原模板快照（恢复日志确认）
- [x] Setup Assistant 完成标记：Phase B 成功执行（VNC 输入全程可用）后写 `setup-complete`；存在模板或该标记时 `include_recovery=false`，无需保存模板也能直接引导已安装系统；保存/重置模板、重新自动安装时清理标记；VNC 输入不可用时不推进阶段并提示。实测（移除模板标记 + 写 `setup-complete`）：应用启动的 QEMU 命令行仅有 `MacHDD`、无 `InstallMedia`，画面进入已安装 macOS 登录界面
- [x] 安装器/首次启动的自动重启在一次全新安装中出现卡住：控制台停在 `done Reboot` / `IOPlatformHaltRestartAction -> AppleSMC`（无自动重启、QEMU 仍在运行）；强制终止并重新启动 QEMU 后，已安装系统正常进入 Setup Assistant。0.2.43 起默认改用 OpenCore VirtualSMC 并移除 QEMU isa-applesmc；已在正式实例验证已安装系统 `sudo shutdown -r now` 约 30 秒重启回登录界面（app/QEMU PID 不变）；2026-12-16 真实 InstallAssistant 全新安装后自动重启到 Setup Assistant，VirtualSMC 路径复验通过
- [x] Setup Assistant 核心脚本数据：`core::setup_script` 的 `before_account()`（国家/迁移/语言/无障碍/隐私，止于创建账户页）与 `after_account()`（Apple Account 跳过/条款/年龄/定位/时区/分析/Screen Time/外观/软件更新）；3 个单测覆盖屏幕范围、等待时间、阶段切分与 `setup-phase` 标记
- [x] Setup Assistant 界面接线（实验）：按钮与执行入口仅在 2560×1600 画面（脚本验证分辨率）显示/运行；自动安装脚本结束后写 `setup-phase=1`；步骤执行抽成 `core::setup_script::SetupHost` + `run()`（点击移动/按下/释放 60ms 间隔、文本输入、步骤等待顺序有单测）；亮色画面显示「自动完成设置（到账户页）」，Phase A 完成切到 Phase 2 并显示「继续自动设置（账户已创建）」，Phase B 完成清除标记；按钮 5 秒二次确认；保存/重置模板时清除标记；`setup_available_state` 单测覆盖门控。已用最新构建在真实实例（人工加 `setup-complete` 使其从已安装系统直接启动、并加 `setup-phase=1`）验证登录界面亮色下底部显示「自动完成设置（到账户页）」且 QEMU 无 InstallMedia；完整 Setup Assistant 脚本流程曾待全新安装；2026-12-16 已做真实全新安装并逐页手动验证，0.2.73 修正脚本，整段自动重跑仍待复验
- [ ] 未保存模板时重启，OpenCore 可能默认进入 Recovery（BaseSystem 同时挂载）——Setup Assistant 自动化完成路径已由 `setup-complete` 标记规避（实测无 InstallMedia、直接进登录界面）；手动路径已提供底部「标记设置完成」（5 秒二次确认，0.2.57）写入同一标记，自动检测仍待实现
- [x] Setup Assistant 全流程实测采集（全新安装、2560×1600 英文/美区）：国家→迁移→语言→无障碍→隐私→创建账户→Apple Account 跳过→条款→年龄→定位→时区→分析→Screen Time→外观→软件更新 共 15 屏，坐标与等待记录在 `docs/setup-assistant.md`；测试账户 `Idunn User` / `idunn` 创建成功。最后一步「Update Mac Automatically」在带网络（virtio-net-pci）时转圈等待 Apple 端点超过 5 分钟未结束（与 `IDUNN_NET_OFF` 注释中的已知情况一致）。上述采集时脚本尚未实现；后续已实现并依据 2026-12-16 真实离线安装修正为在线/离线两套（0.2.73），整段自动重跑仍待复验。
- [x] macOS 26 Setup Assistant 真实屏幕修正：Internet Connection 页、离线 DHCP 提示、移除密码重置复选框、60s 账户等待；新增在线/离线脚本变体（0.2.73）
- [x] image HTTPS 修复：ureq native-tls 显式 TlsConnector，Apple catalog/InstallAssistant.pkg/VZ IPSW 下载可用；新增 `idunn-cli download-installer`，实测解析 macOS Tahoe 26.7.4 (25G429) 18.4GB 并高速下载
- [x] 可选无人值守账户创建：`IDUNN_SETUP_PASSWORD`/`IDUNN_SETUP_FULL_NAME` 让 Phase A 自动填写账户表单并继续（0.2.67）；未设置时保留手动创建，步骤有单测
- [ ] 更自动的「安装完成」检测（当前由用户点击保存模板）
- [x] 重置模板入口：`reset_template` 用 `qemu-img snapshot -d` 删除快照并清标记（真实 qcow2 离线测试通过），界面在停止状态显示「重置模板」
- [x] 模板就绪后不再挂载 BaseSystem 安装介质（`VmConfig.include_recovery=false`），避免每次登录弹出“无法修复 macOS Base System”；已用真实模板二次启动验证
- 验收：新机器从点击到桌面全流程可完成；二次启动 < 1 分钟

### M6 · VFIO/IOMMU 特权 helper（进行中）
- [x] `vfio.rs`：PCI 地址/驱动名校验、IOMMU 组内设备读取（真实 sysfs 测试）、直通步骤改为 helper 命令
- [x] `idunn-helper` crate：`vfio-bind <pci>` / `vfio-unbind <pci> <driver>`，只接受校验过的参数，sysfs 写入集中在此
- [x] polkit action（`packaging/idunn-helper.policy`，exec.path 指向 `/usr/libexec/idunn-helper`）+ 安装脚本（`scripts/install-helper.sh`）
- [x] 应用侧按钮：「绑定到 VFIO」/「恢复宿主驱动」经 `pkexec /usr/libexec/idunn-helper` 异步启动；虚拟机运行时禁止切换
- [x] 同 IOMMU 组设备检查 `group_peers`，界面提示同组其他设备数量
- [x] 同组其他设备自动一并绑定：helper 新增 `vfio-bind-group <pci>`，界面按钮改用它
- [x] VFIO 组类安全预检：helper 绑定前读取组内每个设备 class，仅允许显示（0x03）、音频（0x0403）与 USB/USB4 控制器（0x0c03/0x0c80）；PCI 桥/存储/网络等在写入任何 sysfs 前拒绝并说明；假 sysfs 测试
- [x] VFIO 组完整恢复：应用按钮改用 `vfio-bind-group` / `vfio-unbind-group`；helper 在 `/run/idunn-vfio` 记录每设备原始驱动（权限/目录由 helper 创建），组恢复时逐个解绑 vfio-pci 并绑定回各自原驱动，缺少记录会报错；假 sysfs 单测覆盖 amdgpu + snd_hda_intel 两设备绑定记录/恢复/缺失记录
- [x] VFIO helper 加固：`vfio_bind_at`/`vfio_unbind_at` 将 sysfs 根目录参数化；已绑定 vfio-pci / 已回到目标驱动时幂等跳过；unbind 可从任意当前驱动解绑；非法参数在写 sysfs 前拒绝；使用临时假 sysfs 的 4 个单测覆盖 bind/unbind/幂等/非法参数（真实 GPU 直通仍需 AMD 硬件）
- [x] IOMMU 组安全纳入自动选择：探测阶段逐 GPU 计算组内设备 class 是否仅为显示/音频/USB；不安全组自动回退软件渲染并在加速策略中显示原因；Linux 假 sysfs 组探测单测（安全/含 PCI 桥）
- [x] guest GPU 加速按机器条件自动匹配：仅当 Linux 具备 IOMMU 组、vfio-pci 且存在 macOS 可用的 AMD GPU 时选择 VFIO 直通；优先非 boot_vga GPU，其次已绑定 vfio-pci 的设备；NVIDIA/Intel/未知厂商按软件渲染；Apple Silicon 由 VZ 提供半虚拟 GPU；新增 `gpu_passthrough_requires_machine_support`、`gpu_passthrough_prefers_non_boot_gpu` 单测
- [x] 跨平台 GPU 探测与策略展示：Linux sysfs、Windows `Win32_VideoController`（PowerShell CIM）、macOS `system_profiler SPDisplaysDataType -json`；`Gpu.name` 记录型号，`Hardware.acceleration_note(&Platform)` 输出自动选择原因；UI 环境页 / `idunn-cli probe` / 诊断报告均显示 `guest_gpu`，Apple VZ 显示半虚拟化 GPU；新增 Windows/macOS 解析与策略说明 3 个单测
- [x] Vulkan / reims-vgpu 前置条件检测：按 GPU 厂商匹配 Vulkan ICD、读取 Linux 内核版本（reims-vgpu 当前要求 ≥7.2）、检测 PATH 中的 `reims-ctl`；环境页 / `idunn-cli probe` / 诊断报告显示缺失项，并明确“Idunn 尚未接入该后端”；本机正确显示 Vulkan 可用但内核 7.0.0-48 < 7.2；新增内核版本解析与前置条件说明单测
- [x] reims-ctl 检测修正 + 本机装好前置：`reims-ctl` 除 `PATH` 外还查 `~/.cargo/bin`、`~/.local/bin`、`/usr/local/bin`、`/usr/bin`（桌面启动的 GUI 的 PATH 常缺 `~/.cargo/bin`，会误报“未检测到 reims-ctl”），各缺失分支都标注“Idunn 尚未接入该后端”；本机经 gh-proxy 镜像下载 GitHub Releases 2026-12-14.9260837 预编译包（SHA-256 校验通过）解压到 `~/.local/share/reims-vgpu/…`，把 `reims-ctl`/`reims-util`/`reims-restore` 链接到 `~/.cargo/bin`；`reims-ctl doctor` 显示内核 7.3、Vulkan（RTX 5070 Ti）、`/dev/kvm`、`/dev/udmabuf` 均可用，`idunn-cli probe` 显示前置条件已具备（后端仍未接入）
- [ ] 直通实测（本机为 NVIDIA，不适用；需 AMD 显卡机器）
- 验收：有 AMD 显卡的机器上直通后 macOS 使用硬件渲染

### M7 · 跨平台后端（进行中）
- [x] 可移植性：QMP 客户端同时支持 Unix socket 与 TCP（`QmpEndpoint`）；HTTP/TLS 改用系统 TLS（native-tls），消除交叉编译时 ring 的 C 构建依赖
- [x] 硬件探测跨平台：`sysinfo` 提供内存与磁盘（Linux/Windows/macOS），虚拟化按平台探测，IOMMU/GPU 仅 Linux
- [x] QEMU 参数按平台生成：加速器（KVM/WHPX/HVF/TCG）、CPU 模型、音频后端（pipewire/dsound/coreaudio）、QMP 端点（Unix socket / TCP）
- [x] CPU 型号按宿主/加速器选择（`qemu::cpu_model_for`）：Intel 裸机/未知厂商 → Skylake-Client，AMD/Hygon/嵌套 → Haswell-v2；KVM 才带 `kvm=on`；WHPX/HVF/TCG 路径同样保留 macOS 必需的 `+invtsc`、`vmware-cpuid-freq=on` 与 AVX2/FMA；Windows（`PROCESSOR_IDENTIFIER`）与 macOS（`sysctl machdep.cpu.vendor`）探测 CPU 厂商
- [x] 交叉编译检查：`x86_64-pc-windows-gnu` workspace check 0 警告（修复 Unix 原子类型导入在 Windows 的未使用警告）；`aarch64-apple-darwin` workspace check 通过（VZ 代码）；`x86_64-apple-darwin` 通过
- [x] QEMU 二进制定位：`find_qemu_binary()` / `find_qemu_img()` 支持 `IDUNN_QEMU` / `IDUNN_QEMU_IMG` 覆盖、PATH、`%ProgramFiles%\qemu`、Homebrew 目录；`QemuCommand.program` 使用解析后的路径，`qemu-img` 调用（prepare / 模板恢复 / 重置 / 会话测试）统一走解析结果
- [x] Apple Virtualization 环境检查不再要求安装 QEMU（`issues_for` 对 VZ 后端跳过 QEMU 检查），新增单元测试
- [x] Windows 接入 `host_wired`（QEMU/WHPX 代码路径：准备、启动、QMP、VNC、显示、输入）
- [x] `cargo check` 通过：本机 Linux、`x86_64-pc-windows-gnu`、`x86_64-apple-darwin`（core 与 app）
- [x] QEMU Apple HID 自动匹配：探测 `-device help` 中是否同时存在 `apple-magic-keyboard` / `apple-mighty-mouse`；可用时替代 `usb-kbd` / `usb-tablet`，避免首次启动 Keyboard Setup Assistant，否则回退；设备列表解析与命令生成单测。本机 QEMU 10.2.1 尚不含 Apple HID，实测仍走 usb-kbd/usb-tablet
- [ ] Windows 真机实测（本环境无 Windows）
- [x] macOS arm64：Apple Virtualization.framework 后端基础层（`vz.rs`，macOS 专属 objc2 绑定）
  - `build()` 从 raw 磁盘镜像、auxiliary storage、hardware model 数据、machine identifier 构造并校验 `VZVirtualMachineConfiguration`（MacPlatform + MacOSBootLoader + Virtio 磁盘/网络/熵 + 显示配置）
  - 通过 `cargo check -p idunn --target x86_64-apple-darwin` 编译验证（0 警告）；未改动 Linux 路径
  - 新增 `fetch_latest_restore_image()`（VZMacOSRestoreImage 查询最新受支持恢复镜像）、`load_restore_image()`（读取本地 IPSW 元数据：URL/版本/build/hardware model/最低 CPU 与内存）、`download_restore_image()`（复用 image::download 断点续传）、`begin_install()` + `InstallHandle`（创建 VZVirtualMachine/VZMacOSInstaller 并轮询安装结果）；x86_64-apple-darwin clippy 0 警告；需主线程调用 begin_install（VZVirtualMachine 主队列语义），未在 Apple Silicon 实机测试
  - `VzVm` 会话层：`new` / `from_retained` / `start` / `stop`（异步结果通道，主线程调用）、`display_view()` 创建主线程 `VZVirtualMachineView`（`capturesSystemKeys`、`automaticallyReconfiguresDisplay`）；`InstallHandle::into_vm()` 安装完成后转运行
  - 交叉编译：`aarch64-apple-darwin` 与 `x86_64-apple-darwin` workspace check 通过
  - `prepare_install()`：本地无 IPSW 时 `VZMacOSRestoreImage` 取最新受支持镜像并断点下载，创建 64 GiB 稀疏 `disk.img`，持久化 `hardware-model.bin` / `machine-id.bin`，按最低 CPU/内存要求构造并校验配置，返回 `PreparedVz { built, restore_image }`
  - `idunn-cli prepare` 在 macOS arm64 上分派到 `vz::prepare_install`（不再误走 x86 OpenCore 流水线）
  - 线程拆分：`prepare_install_files()`（工作线程：下载 IPSW/建盘，返回 `VzImageFiles` 纯数据）→ `build_install()`（主线程：持久化 hardware model/machine id 并构建配置）→ `begin_install`（主线程）
  - `VzDisplayWindow`：用 AppKit `NSWindow` 承载 `VZVirtualMachineView`（标题、可缩放、关闭/释放管理，主线程创建；`Drop` 关闭窗口）
  - 应用侧接入（仅在 arm64 macOS 编译）：`host_wired` 纳入 Apple Virtualization；`Run`/`IDUNN_AUTORUN` → `Task::perform(vz::prepare_install_files)` → 主线程 `build_install`/`begin_install` → 每 400ms 轮询安装结果 → `VzVm::start` + `VzDisplayWindow` 显示；`Stop` 走异步 `Stopping` 状态；VZ 路径不要求 OSK，隐藏 QEMU 专属的模板/自动安装按钮，步骤与提示适配 VZ
  - 安装状态标记 `vz-installed`：`VZMacOSInstaller` 成功完成后写入；后续 `Run` 检测到标记即跳过安装器，直接用同一硬件配置启动已安装的 `disk.img`
  - VZ 重装：`vz::reset_installation` 删除 `disk.img`、aux storage、machine id 与 `vz-installed`（保留 IPSW 与 hardware model），界面在已安装且非运行状态显示「重新安装（VZ）」，`ResetTemplate` 在 VZ 下分派到该逻辑
  - 待做：Apple Silicon 真机实测（IPSW 下载、安装、显示/输入与停止流程），以及 VZ 路径的模板/重置支持（当前仅 QEMU qcow2）
- [ ] macOS arm64：Apple Virtualization.framework 后端（原生）
- [x] Linux arm64：`Backend::QemuTcg`，目标矩阵自动选中 x86_64 镜像；QEMU 用 `-accel tcg` 与带 invtsc 的 CPU 配置；TCG 平台不要求硬件虚拟化（`issues_for`）
  - 注：`aarch64-unknown-linux-gnu` 标准库目标已安装；`cargo check` 因本环境缺少 aarch64 交叉 OpenSSL 工具链（`aarch64-linux-gnu-gcc`、aarch64 libssl-dev）被 `openssl-sys` 阻断，未做完整交叉编译与真机验证
- [x] 持久化设置 `config.rs`：内存/CPU/Apple SMC 密钥存 `settings.json`（Unix 0600，临时文件 + 原子改名），单测通过；界面提供 OSK 输入框（掩码）与保存按钮，未保存时可用 `IDUNN_OSK` 环境变量兜底
- 验收：三个平台各有可运行的 `prepare + launch` 路径与对应测试

### M8 · 打包发布（进行中）
- [x] Linux `.deb`：`scripts/package-linux.sh` 组装 `/usr/bin/idunn`、`/usr/bin/idunn-cli`、`/usr/libexec/idunn-helper`、polkit action、desktop 文件、SVG 图标、copyright、control（Depends: qemu-system-x86, ovmf, qemu-utils）
  - 用 debug 二进制实测生成 `idunn_0.1.0_amd64.deb` 并核对文件清单与元数据
- [x] `IDUNN_AUTORUN` 开发开关（探测通过后自动开始准备+启动）与恢复镜像 `readonly=on` 挂载
- [x] release 构建（idunn 18.8 MB、helper 585 KB、cli 2.9 MB）与 `scripts/package-linux.sh` / `scripts/package-appimage.sh` 生成 `idunn_0.1.0_amd64.deb`（4.6 MB）与 `idunn_0.1.0_x86_64.AppImage`（6.4 MB）验证通过（用当前源码重新构建）
- [x] Windows 打包脚本 `scripts/package-windows.ps1`（release 构建 + zip）与 macOS `scripts/package-macos.sh`（`Idunn.app` 结构、Info.plist、ad-hoc 签名、zip）
- [x] CI Linux 作业新增 AppImage 打包：下载 appimagetool（curl `--retry-all-errors`）并以 `APPIMAGE_EXTRACT_AND_RUN=1` 运行，避免依赖 FUSE；本地按同命令验证生成 0.2.12 AppImage
- [x] CI 增加 release 构建、Linux deb / macOS app / Windows zip 打包与 artifact 上传（本地未实际在 GitHub 运行）
- [x] macOS 应用图标：`scripts/gen-icons.py` 按 SVG 样式生成 `packaging/idunn.icns`（11 个 PNG 尺寸块）；`package-macos.sh` 复制图标，Info.plist 增加 `CFBundleIconFile` / `CFBundleVersion` / `LSApplicationCategoryType`；用假 Mach-O 文件验证 `.app` 资源、plist 与本机 zip 生成通过
- [x] macOS 打包脚本在 Linux 上做结构验证：生成 `Idunn.app`（Contents/MacOS/idunn 与 idunn-cli、Resources/idunn.svg、Info.plist 字段正确）与 `Idunn-0.1.0-macos.zip`（含 CLI 后复验；codesign 在 Linux 上跳过，需在 macOS 上实跑）
- [x] macOS 打包脚本支持可选 Developer ID 签名（`IDUNN_CODESIGN_IDENTITY`，hardened runtime + timestamp + verify）与 notarytool 公证/装订（`IDUNN_NOTARY_PROFILE`）；未设置时维持 ad-hoc/跳过；Linux 上验证默认路径与缺 codesign 的错误提示，真实签名/公证需 Apple 证书与 macOS
- [x] 设置中心 + 关于页：顶栏单个齿轮图标入口，统一面板左侧菜单「设置」「版本更新」「关于」；设置页集中管理内存/CPU、全屏缩放（铺满/保持比例）、Apple SMC 密钥、数据目录、诊断与首次引导；向导/控制台/仪表盘内联参数控件替换为摘要卡片 + 设置中心入口；关于页显示版本、平台/后端、许可致谢；Esc 关闭面板且暂停向 guest 转发键盘；`IDUNN_OPEN_SETTINGS`/`IDUNN_OPEN_UPDATES`/`IDUNN_OPEN_ABOUT` 开发钩子截图验证（设置/版本更新/关于三页均已截图）
- [x] 版本更新：`core::update`（直接读取 GitHub Releases API 的最新正式发布：tag 作为版本、body 作为更新说明、assets 按平台/架构选择安装包；平台键 `linux-x86_64/linux-aarch64/macos-aarch64/macos-x86_64/windows-x86_64`、版本比较、sha256/size 校验、TLS 连接器）；平台应用：Linux AppImage 原子替换 / deb 经 pkexec apt-get、macOS zip 退出后替换 .app / dmg/pkg 打开、Windows zip 退出后替换 exe / exe/msi 启动；关于页“版本更新”卡片检查/下载/安装（已迁移为统一面板独立「版本更新」菜单页，关于页只保留版本/信息）；CLI `check-update`/`download-update`；`IDUNN_CHECK_UPDATE`/`IDUNN_UPDATE_URL` 开发钩子；13 个 core update 单测（含本地 HTTP 服务器检查+下载+校验、Release 与下载的瞬时 503 重试、平台资产选择、macOS/Windows 安装脚本生成）+ 旧 settings.json 缺省 fullscreen_fill 兼容单测 + CLI 本地 mock 下载/校验实测
- [x] 云端发布（历史）：0.1.0 曾通过 OSS 发布；更新源现已迁移为直接读取 GitHub Releases API 与平台安装包资产。
- [x] 0.2.0 版本发布与更新实测：版本 0.1.0 → 0.2.0；旧 0.1.0 CLI `check-update` 返回 `update_available`（latest 0.2.0），`download-update` 下载 10,998,976 字节 AppImage 并通过 SHA-256 校验；新 0.2.0 CLI 返回 `up_to_date`；新增 CHANGELOG.md
- [ ] 发布 macOS/Windows 真实产物并实测更新安装（macOS 需在 macOS 上打包/签名；Windows 需对应 zip/exe），首个 Release 计划包含 linux-x86_64 0.2.81
- [x] `scripts/package-macos.sh` 校验 Mach-O magic（thin/universal），拒绝把 Linux ELF 打进 `Idunn.app`；Linux 上实测默认 Linux 产物报错退出、伪造 Mach-O 二进制可生成 zip；清理了 dist 中历史伪 macOS 产物
- [x] `scripts/publish-update.py` 发布工具：计算 SHA-256/大小 → 通过 GitHub REST API 创建或复用 Release 并上传安装包；支持 dry-run / `--apply`、URL 安全文件名校验、同内容跳过与 `--force` 替换；`--apply` 需要 `GITHUB_TOKEN`
- [x] 启动前依赖预检：`issues_for` 在 QEMU 存在但缺 qemu-img 或 OVMF 时提前给出安装/路径提示（VZ 跳过）；新增纯函数测试
- [x] Windows 本地打包增强：版本化 zip（`idunn-<version>-windows-x86_64.zip`）包含 README/CHANGELOG；有 Python 时在打包后调用 `check-pe.py` 校验 GUI/console 子系统
- [x] Windows 产物 PE 校验：新增 `scripts/check-pe.py`（MZ/PE、机器类型、GUI/console 子系统）；CI Windows 作业在打包后校验 `dist/idunn.exe`=windows、`dist/idunn-cli.exe`=console；合成 PE 正/负用例本地验证通过
- [x] Windows 发布版 GUI 设置 `windows_subsystem = "windows"`，避免双击打开控制台窗口；debug 构建保留控制台；交叉检查通过
- [x] `scripts/publish-update.py` 防误覆盖：同名资产内容不同默认报错，需 `--force` 替换
- [ ] Windows 安装器（Inno Setup 脚本已新增，需 Windows 真机/ISCC 验证）；macOS `.pkg` 打包脚本已支持（需真机 pkgbuild/签名/公证实测）
- [x] `idunn-cli screenshot [OUT] [--port PORT]`：连接运行中 VM 的 VNC 抓取一帧保存为二进制 PPM（默认 5900 端口，默认 idunn-screenshot.ppm）；真实 VM 实测得到 2560×1600 登录画面；`write_ppm` 单测
- [x] 诊断包：`idunn-core::diagnostics` 收集平台/硬件/CPU 型号/QEMU/目标/问题与设置（OSK 脱敏），zip 内附各 VM 的 `qemu.log` 尾部；`idunn-cli diagnose [OUT]` 与界面「导出诊断」按钮/SIGUSR2 自动化钩子均可导出（实测状态栏显示路径与 zip 内容）
- [x] 首次启动引导页/安装向导 UI（引导卡见上；向导布局含 4 步安装进度与当前状态提示）
- [x] `idunn-cli` 诊断工具：`probe`（平台/后端/目标/虚拟化/IOMMU/内存/磁盘/QEMU/GPU/就绪问题）与 `settings`（密钥只显示 set/unset）
- [x] CI 工作流 `.github/workflows/idunn.yml`：Linux/Windows/macOS 运行 `cargo test --workspace` 与所有平台 host `cargo clippy -D warnings`，构建 CLI/helper/GUI，Linux 上额外执行 probe、`cargo fmt --check`、安装 `qemu-utils`，以及三个交叉目标（`x86_64-pc-windows-gnu` / `x86_64-apple-darwin` / `aarch64-apple-darwin`）的 `cargo clippy --all-targets --target ... -- -D warnings`（本地交叉 clippy 已实测 0 告警；未在 GitHub 上实际运行）
- [x] `idunn --version` / `idunn --help`（GUI 启动前处理参数，含环境变量列表）与 `idunn-cli --version`；实测输出与退出码
- [x] 发布包包含诊断 CLI：deb/AppImage 的 `/usr/bin/idunn-cli`、Windows zip 的 `idunn-cli.exe` + README、macOS `.app/Contents/MacOS/idunn-cli`；本地验证 deb/AppImage 内容
- [x] Linux 安装产物实测：deb 解包运行、AppImage 解包运行均能启动 GUI 并完成环境检查；deb 内 release 二进制用真实数据目录启动，确认模板磁盘恢复日志与 macOS 登录界面（验证环境无 root，未做系统级 `dpkg -i`）
- [ ] Windows 安装器（Inno Setup 脚本已新增，待 Windows 真机验证）；macOS `.pkg` 脚本已生成，待真机验证
- 验收：全新系统只靠安装包完成「安装 → 点击运行」

## 工程约定
- 每个 crate 新文件首行 `SPDX-License-Identifier: GPL-3.0-or-later`
- 不捆绑 Apple 固件/镜像/密钥；运行时从 Apple 获取，OSK 由用户环境提供
- 新增平台能力必须带对应的兼容性单元测试

## 界面布局（已实现）

- 三套布局可在应用内实时切换：**控制台优先（稿 A）/ 首次安装向导（稿 B，默认）/ 仪表盘（稿 C）**
- 顶栏分段切换器（当前项高亮），快捷键 `Ctrl+1 / Ctrl+2 / Ctrl+3`；选择写入 `settings.json` 的 `layout` 字段并持久化；旧配置文件与全新安装默认 `wizard`
- 三套布局共用全部真实功能：运行/停止、VNC 画面与键鼠转发、保存/重置模板、自动安装（实验性）、Apple SMC 密钥、内存/CPU 选择、环境检查、VFIO 绑定/恢复
- 窗口尺寸调整为 1280×820；VNC 画面缩放按布局自适应；窗口尺寸持久化到 `settings.json`（Resize 事件防抖保存，重启按上次尺寸打开，限制 1080×720 ～ 7680×4320）
- 实测（`xshot2` 按 PID 截屏 + XTest 输入）：全新数据目录默认打开向导布局；`Ctrl+1/3/2` 依次切换到控制台/仪表盘/向导并正确渲染；重启后保持上次选择的布局
- 说明：窗口被其他窗口遮挡时鼠标点击会落到上层窗口（X11 正常行为）；快捷键不受影响

## 自定义窗口边框（已实现）

- 窗口使用 `decorations: false` 隐藏系统标题栏（X11 下为无边框顶层窗口）
- 应用顶栏右上角提供最小化（–）、最大化/还原（□）、关闭（✕）按钮；最多化/还原使用 `window::toggle_maximize`，最小化 `window::minimize`，关闭 `window::close`
- 顶栏标题区域可按住拖动（`window::drag`）；双击标题区域最大化/还原（400ms 内二次按下由应用判定）
- 实测（XTest + xwininfo）：拖动位移与鼠标位移一致；双击/按钮最大化 1280×820 ↔ 2560×1408，再次操作还原；最小化后 `_NET_WM_STATE_HIDDEN`；关闭后窗口消失且进程退出
- 布局切换快捷键：`Ctrl+1/2/3`（同时不再向 guest 转发）

## 下载进度与工业科技黄主题（已实现）

- `PipelineState` 新增速度/ETA 跟踪：每次进度回调更新 downloaded/total，按采样窗口（≥150ms）计算瞬时
  速度并做 EMA 平滑（0.6 旧值 + 0.4 新值），ETA = 剩余字节 / 平滑速度；下载计数回落时视为新文件、重置基准；
  阶段切换清空下载读数
- `progress_text`（状态栏）与各布局中的下载面板显示：阶段名、`已下载 / 总量`、百分比、`x.x MB/s`、
  `剩余约 …`；下载面板使用自定义 `progress_bar`（黄色填充）
- 主题色调整：枪灰底 `#0C0D0E`、面板 `#16181A`、暖白文字、**信号黄 `#F5C400`** 强调色 + 深色文字；
  顶栏 `IDUNN //` 标识 + 黄色下划线；侧栏分组标题带黄色竖条；按钮/卡片圆角收窄；进度条/选中态/主按钮统一黄色
- 单元测试覆盖字节/时长格式化与速度、ETA、阶段重置逻辑；真实运行验证：GUI 下载恢复镜像时显示
  `384.4 MB / 916.0 MB · 42% · 62.6 MB/s · 剩余约 8 秒`，仪表盘与向导布局均正常渲染

## 交付状态快照（Round 40）

已实测通过：
- 平台/目标选择、QEMU 命令行、KVM 启动；通过我们自己的 VNC 客户端完成指针/滚轮/键盘输入；
- CPU 按宿主匹配：Intel 裸机用 Skylake-Client，AMD/Hygon 或嵌套虚拟化用 Haswell-v2，均保留 macOS 必需的 `+invtsc`；缺少 AVX2/FMA 会在环境检查中报出；
- 真实 macOS 安装完成并进入桌面（idunn 账户，Setup Assistant 跑完）；应用内「保存为模板」经磁盘快照成功（SIGUSR1 自动化钩子触发），重启应用后日志确认 `已以模板磁盘快照为基底启动`，VNC 显示 macOS 登录界面；
- Apple 恢复镜像下载与验签（960 MB）、DMG→含 GPT 整盘 raw、OpenCore 1.0.8 + Lilu/VirtualSMC/WhateverGreen、OVMF；
- 真实 GUI 应用（iced）内嵌 OpenCore 启动菜单与 macOS 恢复界面；窗口↓ 指针转发；
- 「自动安装（实验性）」全自动跑通恢复界面 → 抹盘 → 重装 → 安装器开始安装（12:48:48 开始，VM 后台运行中）；
- 模板快照原语（savevm/loadvm/删除）在真实 qcow2 上验证；磁盘级模板（blockdev 内部快照 + qemu-img 恢复）已在真实安装盘上验证；Linux deb / AppImage / macOS bundle 结构打包；release 构建；
- SIGTERM/SIGINT/SIGHUP 清理 QEMU（单实例实测）；单实例文件锁；SIGUSR1/SIGUSR2 自动化钩子（保存模板/导出诊断包）；USB 音频（AppleUSBAudio）与 `afplay` 播放实测；模板二次启动无 BaseSystem 告警；clippy 全目标 0 警告；core 96 + app 11 + helper 6 + cli 1 测试通过；
- 交叉编译检查：x86_64-apple-darwin（含 VZ 后端）、x86_64-pc-windows-gnu。

尚未完成/未实测：
- 首次安装向导的产品化自动化（当前人工配合 VNC 完成，未做无人值守）；
- macOS arm64 VZ 后端的 VM 启动/显示接入与真机运行；
- Windows 与 Linux arm64 真机运行；
- release 构建的安装实测、CI 在 GitHub 上的实际运行；
- 界面重设计：三稿在 `docs/design/`，等待用户确认后实施。

## 响应式布局与 VNC 最大化（已实现）

- 按钮标签水平居中：`wide_btn` / 指定 Fill 宽度的按钮使用 Fill 容器 + 居中文本（此前宽按钮文字左对齐）
- VNC 画面改用 `responsive` 组件：布局时测量控制台可用区域，按 framebuffer 宽高比等比缩放并居中；
  指针坐标由渲染比例直接换算为 framebuffer 坐标，不再依赖固定最大尺寸
- 向导布局：body 外层 `responsive` 测量可用高度 → 网格高度 = (高度 - 200).clamp(360,1400)，最大宽度 2200，
  最大化/拉伸时控制台与进度卡一起增高；控制台优先/仪表盘布局本身为 Fill，随窗口伸展
- 真全屏（取代旧「最大化控制台」窗口内布局）：开发测试钩子 `IDUNN_FULLSCREEN=1` 会在画面就绪后自动进入全屏；三套布局的「全屏 macOS」与 F11 调用
  `iced::window::set_mode(Mode::Fullscreen)`；视图只保留铺满的 VNC 画面（无应用顶/底栏），鼠标移到屏幕
  顶边 3 px 显示退出栏；进入后 4 秒提示退出快捷键；F11 / Ctrl+Esc / macOS ⌃⌘F 退出，全屏时 Esc 仍发送给
  guest；全屏画面按宽/高分别缩放铺满屏幕（image `ContentFit::Fill`，无黑边；窗口模式仍等比且不放大）；全屏期间及退出后 600 ms 忽略 resize，
  避免把全屏尺寸写入窗口尺寸记忆
- 窗口最小尺寸 1080×720；窗口快捷键 Ctrl+1/2/3、F11、Ctrl+Esc 与（macOS）⌃⌘F 不转发给 guest；其余键（含 Esc）转发
- 旧版窗口内「最大化控制台」曾用临时钩子截图验证，已被真全屏取代
- 真全屏实测（X11，2560×1440）：`IDUNN_FULLSCREEN=1` 启动后窗口几何 2560×1440+0+0，VNC 画面按宽/高铺满（无黑边）、无应用栏；顶边悬停栏与退出快捷键需人工交互验证
- 空闲主线程 CPU 实测：无 VM 0%；窗口模式约 3%（1 次/秒 housekeeping）；全屏约 13%（X11 全屏下 iced 仍持续重绘，较修复前 27% 降低）
- 安装期窗口拖动修复：VNC 共享帧不再保存并让 UI 线程每帧拷贝 16 MB pixels；改为 VNC 读线程构造
  `image::Handle` 与 `dark_ratio`，UI 线程只克隆 Handle；自动安装点击序列改为每个 pointer 事件短暂加锁、
  不在锁内 sleep；降低画面持续变化时主线程饥饿与窗口拖动卡顿

- [x] 正常关闭窗口验证：通过 X11 WM_DELETE_WINDOW 关闭当前窗口，Idunn 退出且 QEMU 进程数 0（VmSession Drop 清理生效）
- [x] 信号退出稳定性：SIGTERM 测试发现进程在退出阶段段错误；信号线程改用 libc::_exit(0)（QEMU 已收到 SIGTERM），避免 winit/wgpu 线程存活时执行退出清理
- [x] `IDUNN_AUDIO_OFF`：完全省略 `-audiodev` 与 usb-audio 设备（保留 xHCI 键鼠），用于绕过宿主机音频初始化问题
- [x] QEMU 音频后端回退：解析 `-audiodev help`，首选不可用时按平台候选回退；探测失败用默认
- [x] 测试临时目录 RAII：core 新增 TestDir（Drop 自动删除），替换 5 个 temp_dir helper 与所有 inline 临时路径；`cargo test --workspace` 后 `/tmp/idunn-*` 残留 0
- [x] SMC 后端设置：Settings.qemu_apple_smc 持久化并传入 VmConfig；设置中心可切换 VirtualSMC（默认）/ QEMU AppleSMC（需 OSK），env 仍覆盖；新增测试
- [x] SMC 默认 VirtualSMC（0.2.43）：QEMU 命令不再传 isa-applesmc，OSK 可选；`IDUNN_QEMU_APPLESMC=1` + OSK 兼容回退实测恢复 applesmc 设备；无 OSK 启动已安装系统、全新恢复环境及正式实例内 guest 重启均验证通过
- [x] `IDUNN_INSTALL_ASSISTANT_PKG` scratch 端到端验证：合成 XAR pkg（含 SharedSupport.dmg）→ 自动生成 854K ISO → QEMU 参数包含 InstallAssistant.iso，无 OSK/无 AppleSMC，成功进入 macOS Recovery 界面

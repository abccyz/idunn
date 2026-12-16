# Setup Assistant 流程记录（macOS 26 Tahoe / 2560×1600）

在全新安装（无本地用户）后，用直连 VNC 在英文/US、2560×1600 的 QEMU 画面上逐屏验证。
坐标为 guest 像素（左上角原点），等待时间为实测可用值；所有按钮位置均在居中卡片内。

| # | 画面 | 操作（坐标 / 键） | 等待 |
|---|------|-------------------|------|
| 1 | Select Your Country or Region | 点击列表 `1280,800`，键盘输入 `United States`；点击 Continue `1598,1060` | 1.5 s |
| 2 | Transfer Your Data to This Mac | 点击 `Set up as new` `1111,972`；Continue `1598,1060` | 1.5 s |
| 3 | Written and Spoken Languages | Continue `1598,1060` | 1.5 s |
| 4 | Accessibility | `Not Now` (`1598,1060`) | 3 s（等待 Internet 页加载） |
| 5 | Your Internet Connection | 有网：等 DHCP 后 Continue `1598,1060`；无网：约 15 s 后弹出 “Mac isn't connected”，点 Continue `1333,868`，再等约 15–20 s 到 Data & Privacy | 最长约 20 s |
| 6 | Data & Privacy | Continue `1598,1060` | 2 s |
| 7 | Create a Mac Account | 见下；macOS 26 **没有** Apple 账户重置密码复选框；Continue `1598,1060` | 创建账户约 60 s |
| 8 | Terms and Conditions（无网时；有网可能先经过 Apple Account / Age Range） | `Agree` `1598,1062` → 确认 `Agree` `1339,869` | 离线处理可能 20+ s |
| 9 | Enable Location Services（无网离线路径跳过 Age Range） | Continue `1598,1060`（不勾选）→ `Don't Use` `1280,837` | 1.8 s |
| 10 | Select Your Time Zone | Continue `1598,1060`（默认 Pacific / Cupertino） | 1.5 s |
| 11 | Analytics | 取消勾选 `Share Mac Analytics with Apple` `1064,779`；Continue `1598,1060` | 1.5 s |
| 12 | Screen Time | `Set Up Later` `1450,1062` | 1.5 s |
| 13 | Choose Your Look | Continue `1598,1060`（默认 Light） | 1.5 s |
| 14 | Update Mac Automatically | `Only Download Automatically` `987,1062` | 离线可能等待 Apple 端点 |

## Create a Mac Account 字段坐标
在 Idunn 设置页的「首次安装账户（自动安装用）」填写用户名（Full Name）与密码后开始自动安装：Phase A 会自动填写并继续，密码只保存在内存中、支持 ASCII；环境变量 `IDUNN_SETUP_PASSWORD`（可选 `IDUNN_SETUP_FULL_NAME`，默认 `Idunn User`）仍作为兼容后备。未填写时仍会在此页停下等待手动创建账户。自动安装开始后，Setup Assistant 的阶段一与阶段二会在画面进入稳定的浅色 Setup Assistant 时自动衔接执行，无需再点「继续自动设置」。

- Full Name：`1264,759`（示例 `Idunn User`，自动推导 Account Name；实测 `Idunn User` → `idunnuser`）
- Account Name：自动生成，无需填写
- Password：`1131,865`；Verify Password：`1387,865`（两个输入框很窄，点击需在其内部）
- macOS 26 此页没有 “Allow computer account password to be reset with your Apple Account” 复选框；旧脚本中的 `1062,921` 已删除
- Continue：`1598,1060`；等待约 60 s 完成账户创建

## 真实 macOS 26 验证（2026-12-16）
- 使用 `idunn-cli download-installer` 下载 Apple `InstallAssistant.pkg`（macOS Tahoe 26.7.4 / 25G429，18,391,199,226 bytes），构建离线 ISO，在全新 scratch 80GB 磁盘上经 Disk Utility 抹盘、Terminal 运行 `run_offline.sh` 完成真实安装。
- 安装后成功重启到 Setup Assistant；按本页坐标完整创建 `Idunn User` 账户并完成 Terms → Location → Time Zone → Analytics → Screen Time → Appearance 页面；随后以 `setup-complete` 标记直接启动已安装磁盘并成功登录桌面。未使用 `isa-applesmc`（VirtualSMC 路径）。
- 重要：当前 Apple catalog 给该包的 Digest 为 `13c7d3...`，但两次独立完整下载均得到 `6d277f...`；XAR TOC 与 `list-pkg` 完整，属于 catalog 元数据与实际包不一致。`download-installer` 的严格 SHA-1 校验会拒绝该包；真实安装验证使用保留的已校验 XAR 副本。0.2.74 新增显式 `--allow-sha1-mismatch`（跳过 SHA-1，但校验大小与 XAR TOC），默认行为仍严格。
- 真实屏幕确认 macOS 26 在 Accessibility 与 Data & Privacy 之间增加了 Internet Connection 页面；离线时出现 “Mac isn't connected to the Internet” 对话框。Create a Mac Account 页没有旧文档中的密码重置复选框。

## 已知问题
- 若 QEMU 没有 Apple HID 设备，首次登录桌面可能弹出 Keyboard Setup Assistant（`usb-kbd` 被 macOS 识别）；点 `Quit` 即可关闭，之后输入正常。QEMU 支持 Apple HID 时 Idunn 会自动改用 `apple-magic-keyboard`/`apple-mighty-mouse`。本次真实安装登录桌面后确实出现该窗口，需手动 Quit。离线脚本现已 best-effort 预置 `com.apple.keyboardtype.plist`（QEMU `usb-kbd` = `1-1575-0`，ANSI=40），但安装器可能覆盖，仍需真机复验。
- 离线时第 14 步选择后 Setup Assistant 底部转圈并可能长时间等待 Apple 端点；本次无网络运行在旋转处停止，之后用 `setup-complete` 标记以网络开启直接启动到登录界面。`IDUNN_NET_OFF=1` 场景下需允许后续页面超时。
- macOS 14+ 在已有本地用户时删除 `/var/db/.AppleSetupDone` 不会再次触发 Setup Assistant，验证此流程必须使用全新安装或抹掉设备。

## 代码对应
- 核心脚本数据在 `crates/core/src/setup_script.rs`：有网 `before_account()` / `after_account()`，无网 `before_account_offline()` / `after_account_offline()` 及对应含账户自动创建版本；app 按 `Settings.network_enabled` 选择。坐标与本表一致；界面已接线（`setup-phase` 标记 + 两阶段按钮 + 5 秒二次确认）。真实屏幕已逐页手动验证，两套脚本的自动运行仍待后续复验。

## 完成标记
- Phase B 成功执行（VNC 输入可用）后会写入 `<VM 目录>/setup-complete`，并清除 `setup-phase`。
- 存在模板或 `setup-complete` 时启动不再挂 BaseSystem 恢复介质，直接引导已安装系统；保存/重置模板、重新自动安装会清理该标记。
- 实测：移除模板标记并写入 `setup-complete` 后启动，QEMU 无 `InstallMedia` 且画面直接进入 macOS 登录界面。

<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# 首次安装 macOS

Idunn 启动准备好的虚拟机后进入 macOS 恢复环境（语言默认 English）。首次安装需要在
Idunn 的 VNC 画面里手动完成以下步骤（快捷键与界面文字可能随 macOS 版本略有不同）：

1. 恢复主界面选择 **Disk Utility**，双击打开。
2. 左侧选中目标磁盘（约 80 GB 的 `QEMU HARDDISK Media`，显示为 Uninitialized）。
3. 点工具栏 **Erase**：Format 选 `APFS`，Scheme 选 `GUID Partition Map`，点 **Erase** 确认。
4. 等待抹盘完成后点 **Done**，再从菜单 `Disk Utility → Quit Disk Utility` 退出。
5. 恢复主界面选择 **Reinstall macOS Tahoe** → **Continue**。
6. 在安装器里 **Continue** → 同意许可协议（两次确认）。
7. 磁盘选择界面选中刚抹好的卷（`Untitled`）→ **Continue**，安装开始。
8. 安装期间虚拟机会保持运行；完成后自动重启进入 Setup Assistant，按提示创建账户。
9. 进入桌面后在 Idunn 里点 **保存为模板**，下次启动会直接从模板恢复。

## 实测记录（Linux x86_64，QEMU 10.2.1，8 GB / 4 vCPU）

- 恢复界面与磁盘工具可正常打开（见 `recovery-screen.png`、`disk-utility.png`）。
- 上述 1–8 步在测试里由临时 VNC 驱动器用坐标点击逐步走通到「安装进行中」；
  安装界面给出的预计时间约 3 小时 20 分（取决于网络与机器性能）。
- 恢复界面 → 安装器开始安装由应用内「自动安装（实验性）」按画面检测完成：每一步等待目标按钮启用或页面切换稳定（例如许可协议页的 Agree 按钮真正出现后才点击），不再依赖固定延时；每步在 8 秒内未达到预期且画面仍停在上一步点击前时，会自动重发上一步点击并继续等待（直到该步超时）。自动化运行期间宿主鼠标/键盘向虚拟机转发会暂停（开始时释放残留按键），手动移动鼠标或点击不会打断当前步骤。开始自动安装前需在设置页填写「首次安装账户」的用户名与密码，脚本结束后系统进入 Setup Assistant 时会自动衔接两阶段自动设置。2026-12-16 曾用真实 18.4GB `InstallAssistant.pkg` + 离线 ISO + 全新 scratch 完成安装、重启进入 Setup Assistant、创建账户并登录桌面（手动按坐标逐页验证；VirtualSMC）；坐标见 `docs/setup-assistant.md`，按画面检测的新流程仍需实机复验。
- 自动安装的抹盘步骤不使用磁盘工具窗口（其侧边栏条目随分区状态变化，磁盘已有分区时第一行会变成 68MB 的 OpenCore EFI 盘且窗口位置会漂移，导致选错盘/Erase 不可用）：改为打开 Utilities → Terminal，输入一条按容量（>50 GB）定位最大内部盘并 `diskutil eraseDisk APFS Untitled GPT` 的命令，输出稳定后 Cmd+Q 退出终端，再继续 Reinstall 流程。
- 保存模板后启动不再下载/转换 BaseSystem 恢复镜像，离线也可用模板启动。
- 注意：macOS 14+ 在已有本地用户时删除 `/var/db/.AppleSetupDone` 不会重新进入 Setup Assistant（Apple 官方行为），Setup Assistant 自动化只能在全新安装或抹掉设备后验证。

## 前置条件

- 宿主安装 QEMU（`qemu-system-x86`）、`ovmf`（或 Windows/macOS 上 QEMU 自带的 OVMF）。
- 默认由 OpenCore VirtualSMC 提供 SMC，无需填写 OSK；可在设置中心切换 SMC 后端到 QEMU AppleSMC（兼容），或设置 `IDUNN_QEMU_APPLESMC=1`；启用该兼容模式时需要通过设置界面或 `IDUNN_OSK` 提供 OSK（项目不捆绑）。
- 需要 ~15 GB 可用磁盘用于镜像与系统盘（实际会随安装增长）。

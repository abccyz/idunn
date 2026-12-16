# 版本更新

Idunn 直接读取 GitHub Releases 的最新正式发布：发布 tag 提供版本号，Release 说明提供更新日志，Release 资产提供安装包、大小和 SHA-256。更新流程不依赖单独的 JSON 清单，也不需要在 Release 中上传清单文件。

## 更新源

```
https://api.github.com/repos/abccyz/idunn/releases/latest
```

- 代码常量在 `crates/core/src/update.rs` 的 `RELEASE_API_URL`；开发/镜像/测试可用 `IDUNN_UPDATE_URL` 覆盖为该形状的 GitHub Releases API 地址。
- `tag_name` 去掉可选的 `v` 前缀后作为版本号；`body` 作为更新说明（为空时回退到 Release 标题 `name`）。
- `assets` 中按当前平台与架构选择安装包，使用 `browser_download_url` 下载、`size` 校验字节数；`digest` 为 `sha256:<64 位十六进制>` 时校验 SHA-256。
- 草稿（`draft`）和预发布（`prerelease`）不会通过 GitHub 的 `latest` 端点发布，解析时也会拒绝。
- 未认证的 GitHub API 按客户端 IP 限流（通常每小时 60 次）；检查更新失败时界面会显示错误并允许重试。GitHub 返回 429/5xx 或网络瞬时错误时自动重试 3 次。

## 资产选择

| 平台 | 候选资产（优先级从高到低） | 名称要求 |
| --- | --- | --- |
| `linux-x86_64` | `.AppImage`、`.deb` | 架构标记匹配 `x86_64` / `amd64` / `x64` |
| `linux-aarch64` | `.AppImage`、`.deb` | 架构标记匹配 `aarch64` / `arm64` |
| `macos-aarch64` / `macos-x86_64` | zip、`.pkg`、`.dmg` | 名称包含 `macos` / `darwin` / `osx`；显式的其它架构资产会被跳过，未写架构的通用资产两个 macOS 平台都可用 |
| `windows-x86_64` | zip、`.exe`、`.msi` | zip 名称需包含 `windows` / `win64`；架构标记匹配 `x86_64` / `amd64` / `x64` |

- 当前版本不低于最新 Release 版本时判定为已是最新，即使该 Release 没有当前平台的资产。
- 最新版本更高但没有匹配资产时，检查更新返回明确错误，不会误报已是最新。
- 资产命名沿用打包脚本：`idunn_<version>_x86_64.AppImage`、`idunn_<version>_amd64.deb`、`Idunn-<version>-macos.zip`、`idunn-<version>-windows-x86_64.zip` 等。

## 各平台应用方式

| 平台 / 格式 | 行为 |
| --- | --- |
| Linux AppImage | 若从 AppImage 运行（`APPIMAGE` 环境变量），复制到同目录临时文件、`chmod 755`、原子 rename 覆盖；提示退出后重新打开 |
| Linux `.deb` | 有 `pkexec` + `apt-get` 时后台启动 `pkexec apt-get install -y --allow-downgrades --reinstall <file>`；否则提示安装包路径，手动安装 |
| macOS zip（含 `Idunn.app`） | 用 `ditto` 解压；写一个等待当前进程退出的安装脚本，退出后替换当前 `.app` 并 `open` 重新启动 |
| macOS `.dmg` / `.pkg` | 打开安装包，由系统安装流程处理 |
| Windows zip（含 `idunn.exe`） | 解压到更新目录，写等待当前 PID 退出的 `.bat`，退出后覆盖 exe 并启动 |
| Windows `.exe` / `.msi` | 直接启动安装程序 |

“安装前需停止虚拟机”，UI 中会有对应禁用提示。更新包下载目录为数据目录下的 `updates/`。

## 界面与 CLI

- 顶栏齿轮图标打开统一设置面板，左侧菜单：「设置」「版本更新」「关于」。
- 「设置」集中管理内存/CPU、全屏缩放、SMC 后端/可选 OSK、音频/网络开关、引导与诊断入口；「关于」显示版本、平台/后端、许可与致谢；「版本更新」页负责检查更新 → 发现新版本 → 下载并安装。
- `idunn-cli check-update`：输出单行 JSON（`status`: `up_to_date` / `update_available` / `error`）；`source` 为当前使用的 GitHub Releases API 地址。
- `idunn-cli download-update`：检查并下载、校验更新包（不安装；无更新时不下载）。
- 启动时会在后台自动检查一次更新（不阻塞界面）；可在「版本更新」页开关“启动时自动检查更新”（保存到 `settings.auto_check_updates`，默认开启），`IDUNN_NO_UPDATE_CHECK=1` 可临时禁用；也可在「版本更新」页手动再次检查。
- 开发/截图钩子：`IDUNN_OPEN_SETTINGS=1`、`IDUNN_OPEN_UPDATES=1`、`IDUNN_OPEN_ABOUT=1`。

## 发布流程

`scripts/publish-update.py` 把构建好的安装包直接上传到 GitHub Release；不需要生成或上传 `stable.json`：

```sh
# 干跑：只计算哈希/大小并打印资产地址，不改文件、不上传
python3 scripts/publish-update.py \
  --artifact dist/idunn_0.2.81_x86_64.AppImage \
  --version 0.2.81 \
  --changelog "本次更新说明"

# 创建/复用 Release v0.2.81 并上传安装包
export GITHUB_TOKEN=[GitHub PAT，需对该仓库有 Contents: Read and write 权限]
python3 scripts/publish-update.py \
  --artifact dist/idunn_0.2.81_x86_64.AppImage \
  --version 0.2.81 \
  --changelog "本次更新说明" --apply
```

- `--apply` 默认发布到 `abccyz/idunn`，tag 为 `v<version>`；可用 `--repo OWNER/REPO`、`--tag TAG`、`--target main` 覆盖。
- 缺失的 Release 先以草稿创建，上传资产后发布并标记为 latest；复用已发布 Release 时直接上传资产。同一资产的名称、大小与 SHA-256 一致时跳过上传。
- 同名资产内容不同默认报错，确认替换时加 `--force`。
- 同一版本有多个平台产物时，用同一 `--version`/`--tag` 多次执行 `--apply`，分别上传各平台资产。首个产物会创建并发布 Release，后续产物追加到该 Release。
- Release 说明来自创建时的 `--changelog`，因此应在首次发布该版本时提供更新说明。
- 发布更新所用的安装包应当由已切换到 GitHub Releases 更新源的提交构建，否则旧版本程序仍会使用其内置的旧更新源。

发布后验证：

```sh
curl -fsSL https://api.github.com/repos/abccyz/idunn/releases/latest
cargo run -q -p idunn-cli -- check-update
```

说明：macOS 产物需在 macOS 上用 `scripts/package-macos.sh` 构建（zip 内含 `Idunn.app`，最好完成签名/公证；脚本会校验 Mach-O magic，拒绝非 macOS 二进制）；Windows 产物用 `scripts/package-windows.ps1` 构建 zip。当前版本为 0.2.81，首个 GitHub Release 需要包含 `linux-x86_64` 的 AppImage；其它平台资产在对应构建完成后追加到 Release。不要在仓库中写入令牌或账号密码。

<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Idunn 官网

`idunn/docs/website` 是 Idunn 的静态官网首页：无构建步骤、无外部依赖，直接用浏览器打开或由任意静态文件服务器托管。

## 本地预览

在仓库根目录执行：

```sh
python3 -m http.server 41800 --bind 127.0.0.1 --directory idunn/docs/website
# 打开 http://127.0.0.1:41800/
```

## 文件

| 路径 | 内容 |
| --- | --- |
| `index.html` | 首页结构、文案、SVG 图标与结构化数据 |
| `style.css` | 工业科技黄视觉、响应式布局、动效与可访问性适配 |
| `script.js` | 界面截图切换、运行流程阶段切换、移动端导航、FAQ 与复制按钮 |
| `assets/app-dashboard.png` | 仪表盘界面截图（来自 `docs/design/app-yellow-dashboard.png`） |
| `assets/app-wizard.png` | 首次安装向导截图（来自 `docs/design/app-yellow-wizard.png`） |
| `assets/installer-running.png` | macOS 安装器运行截图（来自 `docs/gui-installer-installing.png`） |
| `assets/favicon.svg` | 站点图标 |

## 维护说明

- 功能与状态描述以 [`README.md`](../README.md)、[`ROADMAP.md`](../ROADMAP.md) 和 [`docs/install.md`](../install.md) 为准；平台支持状态变化时同步更新首页下载区、常见问题与 JSON-LD。
- 首页 `#credits` 鸣谢清单列出直接使用或随 iced 引入的主要开源项目；增删依赖或调整许可时，同步更新该清单与 [`Cargo.lock`](../../Cargo.lock)。
- 主下载按钮指向 GitHub Releases 最新发布页；`.deb` 按钮指向 `v0.2.81` Release 资产。发布新版本时同步更新首页的版本号、下载链接与 JSON-LD。
- 页面交互均带键盘与 `aria-*` 支持，并在 `prefers-reduced-motion` 下关闭动效。

<div align="center">
  <img height="76" src="./images/clash-macaron-icon.png" alt="Clash Macaron">
  <h1>Clash Macaron</h1>
  <p>基于 <a href="https://github.com/mihomo-party-org/clash-party">mihomo-party-org/clash-party</a> 的纯 Rust 原生马卡龙美学 <a href="https://github.com/MetaCubeX/mihomo">Mihomo</a> / Smart Core 桌面客户端</p>
  <p>
    <strong>简体中文</strong> ·
    <a href="./README_EN.md">English</a> ·
    <a href="./rust-gui/README.md">开发与同步指南</a>
  </p>
  <p>
    <a href="https://github.com/nix18/clash-macaron/releases/latest">
      <img src="https://img.shields.io/github/v/release/nix18/clash-macaron?label=Release&color=4A4560" alt="Latest Release">
    </a>
    <a href="https://github.com/nix18/clash-macaron/actions/workflows/ci-rust.yml">
      <img src="https://img.shields.io/github/actions/workflow/status/nix18/clash-macaron/ci-rust.yml?branch=rust-native&label=CI%20Rust&color=238566" alt="CI Rust">
    </a>
    <a href="./LICENSE">
      <img src="https://img.shields.io/github/license/nix18/clash-macaron?color=2F6FA8" alt="GPL-3.0">
    </a>
  </p>
</div>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-light.png">
    <img width="94%" src="./images/preview-desktop-light.png" alt="Clash Macaron — 燕麦奶霜浅色与午夜可可深色真实界面预览">
  </picture>
</p>

## 为什么选择 Clash Macaron

**Clash Macaron** 是基于 [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) 的纯 Rust 原生马卡龙美学重构版（本仓库默认主分支 `rust-native`），使用 `eframe` / `egui` (`glow`) + `tokio` 构建，彻底移除 Chromium 与 Node.js 运行时，同时 **100% 无损兼容 Clash Party 配置目录与 YAML 格式**，随时可与原版双向无缝切换。

- **版本号规范**：遵循四段式版本号 `上游版本.N`（当前 `v2.0.5.10`），持续跟进上游 `smart_core` 特性迭代并保持原生桌面端快速演进。
- **跨端统一马卡龙生态**：与 Android 端 [Clash Macaron Android](https://github.com/nix18/clash-macaron-android) 共享统一品牌图标、柔和护眼马卡龙视觉语言与无损 YAML 配置格式。
- **100% 无损兼容 Clash Party 配置**：默认读写 `%APPDATA%\mihomo-party`（Windows）/ `~/Library/Application Support/mihomo-party`（macOS）/ `~/.config/mihomo-party`（Linux），通过 `#[serde(flatten)]` 完整保留上游全部扩展 YAML 字段，并原生承接 `clash://`、`mihomo://` 与 `clash-macaron://` 协议。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-pill-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-pill-light.png">
    <img width="88%" src="./images/preview-desktop-pill-light.png" alt="Clash Macaron 紧凑悬浮胶囊真实预览">
  </picture>
</p>

## 桌面小组件（Shadowrocket × 马卡龙风格）

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-widgets-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-widgets-light.png">
    <img width="92%" src="./images/preview-desktop-widgets-light.png" alt="Clash Macaron — Shadowrocket × 马卡龙桌面小组件真实预览（Small / Medium / Large）">
  </picture>
</p>

Clash Macaron 在 `v2.0.5.7` 起引入 **双轨桌面小组件架构**，将 Shadowrocket 的直觉操作效率与马卡龙柔和配色融为一体（提供 `Small 170×170`、`Medium 364×170`、`Large 364×364` 三种规格）：

- **Track 1 — 零证书开箱即用的桌面壁纸层马卡龙小组件**：内置于纯 Rust 主程序，无需 Apple Developer 证书即可在 macOS 立即使用（并支持 Windows / Linux 跨平台复用）。在 macOS 上自动锚定于**桌面壁纸图标层上方且位于普通应用窗口下方**，支持自由拖拽、位置锁定及「桌面层 / 置顶浮窗」一键切换；关闭主窗口退居托盘后仍保持 `1 Hz` 独立低耗保活，随时一键启停代理、切换规则/全局/直连模式、查看双曲线流量与快速切换节点。
- **Track 2 — 原生 SwiftUI `WidgetKit` + `AppIntents` 扩展工程（[`rust-gui/macos-widget/`](./rust-gui/macos-widget/README.md)）**：零第三方 Swift 依赖，完整支持 macOS 14+ 通知中心与桌面小组件库；通过原子同步的 `widget-snapshot.json` 实时桥接状态，并以 `clash-macaron://widget/...` 静默 URL 指令（不抢占前台焦点）驱动电源开关、系统代理/TUN 切换、出站模式、策略组节点快切与一键测速；支持通过仓库可选密钥 `APPLE_SIGNING_IDENTITY` 自动签名嵌入 `ClashMacaronWidget.appex`。

## 核心特性

### 视觉与交互体验

- **护眼柔和马卡龙双主题（Vanilla Oat Patisserie & Midnight Cocoa）**：遵循 60-30-10 护眼色彩比例，浅色采用燕麦奶霜画布（`#F7F3EC`）与奶泡卡片（`#FCF9F4`，零纯白眩光），深色采用午夜可可（`#1F1C22`）防光晕底色与柔和发光柔彩（全色系 WCAG AA），搭配可手动 `×` 关闭且悬停暂停延迟收起的内联提示卡、波浪分隔与精致纯矢量图标。
- **无边框原生窗体与友好启动体验**：默认启动直接展示主 GUI 窗口，也可在设置页开启「静默启动」（或传入 `--minimized`）以静默驻留系统托盘；默认隐藏系统原生标题栏，支持 8 方向边缘缩放、顶栏/侧栏拖拽、双击最大化、Windows 11 圆角及自定义最小化/最大化/关闭至托盘控件（设置页可随时切回原生标题栏）。
- **紧凑马卡龙悬浮胶囊（`196 × 48 px`）与侧栏实时流量图**：单进程内绘制，无需外部监控进程；悬浮胶囊左侧徽标随实时吞吐柔和旋转（静止 0Hz 零重绘），中段展示上下行速率，右侧双行徽标清晰呈现代理接管状态（`系统代理` / `TUN` / `双开` / `未代理` / `已停止`）与出站模式（`规则` / `全局` / `直连`）；主窗口侧栏左下角同步内嵌实时双曲线迷你流量图。
- **全局命令面板（`Ctrl+K` / `Cmd+K`）**：键盘直达节点切换、出站模式、系统代理/TUN、内核检查、应用更新与目录打开。

### 代理、分流与网络诊断

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-topology-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-topology-light.png">
    <img width="94%" src="./images/preview-desktop-topology-light.png" alt="Clash Macaron — 5 阶 GPU 贝塞尔实时路由拓扑真实预览">
  </picture>
</p>

- **默认折叠策略组与流式测速**：代理节点页默认仅展开首个可见策略组；整组测速与网站连通测试采用并发流式推送，节点完成即实时显示延迟与进度计数。
- **5 阶 GPU 贝塞尔实时路由拓扑**：可视化呈现 `策略组 → 代理节点 → 命中规则 → 来源客户端 → 端口` 完整流向，支持悬停链路追踪、缩放平移与按层折叠。
- **路由推演与 DNS 解析**：内置 Mihomo 规则推演引擎，完整支持 `DOMAIN` / `DOMAIN-SUFFIX` / `DOMAIN-KEYWORD` / `DOMAIN-WILDCARD` / `DOMAIN-REGEX` / `IP-CIDR` / `GeoIP`（纯 Rust MaxMind MMDB & MetaDB 解析）/ `RuleSet` / `AND`·`OR`·`NOT` 复合规则，自动折叠去重 DNS 记录。
- **Smart Core 与完整覆写能力**：内置 Mihomo Stable / Alpha / Smart（LightGBM）三内核支持、远程/本地订阅、YAML 覆写编辑器、单订阅规则增删与 GeoData 一键更新。

### 内核升级、应用自更新与极致省内存

- **状态驱动内核管理与版本升级**：采用统一状态驱动的 Mihomo 守护生命周期管理，启停、内核热切换与端口恢复更稳健；支持在线检查 Stable / Alpha / Smart 最新版本、一键升级当前运行内核，以及拉取 `MetaCubeX/mihomo` 历史标签手动下载、`-v` 冒烟验证并原子切换 `mihomo-specific`（失败自动回滚）。
- **本仓库自动 / 手动更新**：支持启动静默检查或手动拉取 `nix18/clash-macaron` 最新 `latest-rust.yml`（保留清单元数据文件名以无缝承接旧版自更新），支持本地代理与 GitHub 镜像回退，强制执行**本地计算 == 清单 == `.sha256` 三方校验**；Windows 安装版支持 NSIS 静默升级并自动重启。
- **全平台原生托盘、macOS Dock 唤醒、开机自启与极省休眠内存**：Windows 端采用按需创建、即刻销毁的原生 Win32 `HMENU` 菜单（彻底规避 16-bit 菜单 ID 溢出与常驻内存占用）；macOS 端采用 `36×36` Retina `iconTemplate.png` 透明模板托盘图标（自动适配深浅菜单栏与刘海屏空间）并原生挂钩 `applicationShouldHandleReopen:hasVisibleWindows:`（关窗后点击 Dock 大图标即刻唤醒前台）；支持 Windows（任务计划程序 + 注册表回退）/ macOS（`LaunchAgents`）/ Linux（XDG `autostart`）跨平台开机自启；关闭主窗口后自动暂停重型 WS/RSS 采样并执行延迟工作集裁剪，常驻内存回落至约 `4–6 MB`。

## 下载与多平台产物矩阵

请前往 [Releases](https://github.com/nix18/clash-macaron/releases/latest) 下载对应平台安装包（全部附带 `.sha256` 校验文件与 `latest-rust.yml` 清单）：

| 平台        | 架构                                    | 发行形态                                                                                                      |
| ----------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| **Windows** | `x64` / `arm64` / `ia32`                | NSIS 安装包 (`clash-macaron-windows-*-setup.exe`)、便携压缩包 (`clash-macaron-windows-*-portable.7z`)         |
| **macOS**   | `arm64` (Apple Silicon) / `x64` (Intel) | 磁盘镜像 (`clash-macaron-macos-*.dmg`，含 `Clash Macaron.app`)、应用归档 (`clash-macaron-macos-*.app.tar.gz`) |
| **Linux**   | `amd64` / `arm64`                       | `clash-macaron-linux-*.deb`、`.rpm`、`.pkg.tar.zst`、`.tar.gz`                                                |

> Windows 安装版默认安装到 `Program Files\Clash Macaron`（macOS 为 `/Applications/Clash Macaron.app`，Linux 为 `/opt/clash-macaron`），不覆盖原版 Clash Party Electron 安装目录，并 100% 共享 `%APPDATA%\mihomo-party` / `~/Library/Application Support/mihomo-party` / `~/.config/mihomo-party` 用户数据目录。

## 从源码构建

```bash
# 1. 准备当前平台的 Mihomo 内核与 Geo 资源
node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64

# 2. 运行全工作区测试与 Release 构建
cd rust-gui
cargo test --workspace --locked
cargo build --release --locked -p cp-app
```

更多架构说明、CLI 参数与上游同步流程请参阅 [rust-gui/README.md](./rust-gui/README.md)。

## 致谢与许可

- 上游项目：[mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party)
- 代理内核：[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)
- 开源协议：[GPL-3.0-only](./LICENSE)

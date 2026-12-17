# Clash Macaron (Rust 原生马卡龙美学重构版)

> **基于 [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) 的极致轻量、毫秒级冷启动、100% 无损兼容 Clash Party 配置目录与 YAML 格式的纯 Rust 原生 Mihomo / Smart Core 桌面客户端**  
> **Ultra-lightweight, sub-100ms cold-boot, pure Rust native Mihomo / Smart Core desktop GUI client with soft Macaron aesthetics and 100% lossless Clash Party (`mihomo-party`) config compatibility.**

---

## 1. 重构背景与性能对比 / Motivation & Performance Comparison

原版 Clash Party 基于 Electron（Chromium + Node.js）构建，在提供丰富特性的同时不可避免地带来百兆级安装包体积与多进程常驻内存开销。`rust-gui/` 采用纯 Rust 原生技术栈（`eframe` / `egui` + `glow` + `tokio` + `tray-icon`）对桌面端进行完整重构，在保持上游配置目录与 Smart Core 核心能力完全兼容的前提下，将系统资源占用降低一个数量级。

Upstream Clash Party is built on Electron (Chromium + Node.js), which carries a large runtime footprint and multi-process RAM overhead for an always-on proxy client. The `rust-gui/` workspace re-architects the desktop client in pure Rust (`eframe` / `egui` + `glow` + `tokio` + `tray-icon`), delivering native responsiveness and an order-of-magnitude reduction in memory and disk footprint while remaining 100% compatible with upstream configurations and Smart Core workflows.

| 指标 / Metric                    | 原版 Electron / Upstream Electron        | Clash Macaron (Rust 原生版)                                                                                                               |
| -------------------------------- | ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| GUI 二进制体积 / GUI Binary Size | ~160–220 MB (Chromium + Node runtime)    | **~6–10 MB** (单文件原生可执行程序 / Single native binary)                                                                                |
| 前台活跃内存 / Active GUI RAM    | ~250–450 MB (多进程 / Multi-process)     | **~18–32 MB** (单进程即时渲染 / Single-process `egui`)                                                                                    |
| 托盘后台驻留内存 / Tray Idle RAM | ~120–200 MB                              | **~4–6 MB** (支持关闭休眠延迟裁剪与后台采集节流 / `releaseWindowOnClose`)                                                                 |
| 冷启动耗时 / Cold Startup Time   | ~1,200–2,800 ms                          | **< 80 ms** (原生直启 / Instant native boot)                                                                                              |
| 悬浮流量监控 / Floating Monitor  | 需额外派生 `TrafficMonitor.exe` 子进程   | **零额外进程** (内置悬浮流量胶囊 / In-process capsule)                                                                                    |
| 常驻进程拓扑 / Process Topology  | 4–6 个 Electron 渲染/GPU/辅助进程 + 内核 | **1 个原生 GUI 进程 + 1 个 Mihomo 内核进程**                                                                                              |
| 流水线产物矩阵 / Release Matrix  | Win/macOS/Linux 多架构包                 | **全平台多架构 18 包** (Win `x64/arm64/ia32`、macOS `arm64/x64` `.dmg/.app.tar.gz`、Linux `amd64/arm64` `.deb/.rpm/.pkg.tar.zst/.tar.gz`) |

---

## 2. 四层 Crate 架构说明 / Four-Crate Workspace Architecture

`rust-gui/` 采用职责清晰、单向依赖的四层 Cargo Workspace 架构，确保数据契约、异步网络/内核编排与 60 FPS 即时模式 UI 完全解耦：

The `rust-gui/` Cargo workspace is organized into four strictly layered crates so that data schemas, async core I/O, and 60 FPS immediate-mode rendering remain cleanly decoupled:

```text
rust-gui/
├── Cargo.toml                  # Workspace 统一依赖与 LTO/Strip Release 编译优化配置
├── installer/
│   └── clash-party-rust.nsi    # Windows Unicode NSIS 四段式版本安装包脚本
├── macos-widget/               # macOS 14+ 原生 SwiftUI WidgetKit + AppIntents 扩展工程与签名脚本
└── crates/
    ├── cp-types/               # [Layer 1] 纯数据模型、无损 YAML Schema、四段版本号、UI 快照与命令契约
    ├── cp-core/                # [Layer 2] Tokio 异步运行时、Mihomo 守护进程、IPC/WS 流、Widget 快照桥接与 Smart Core 合成
    ├── cp-ui/                  # [Layer 3] egui/eframe 60 FPS 原生界面、Ctrl+K 命令面板、悬浮胶囊、桌面小组件与系统托盘
    └── cp-app/                 # [Layer 4] 可执行程序入口、build.rs Windows PE 资源注入、CLI 诊断与生命周期桥接
```

- **`cp-types`（领域模型与契约层 / Domain Models & Contracts）**
  - 定义与上游 `config.yaml`、`mihomo.yaml`、`profile.yaml`、`override.yaml` 一一对应的无损结构体（`AppConfig`、`ControledMihomoConfig`、`ProfileConfig`、`OverrideConfig`）。
  - 提供四段式版本类型 `FourPartVersion`（`X.Y.Z.N`），统一处理展示版本号（`2.0.5.7`）、Cargo SemVer（`2.0.5+7`）、Git Tag（`v2.0.5.7`）、订阅兼容 `User-Agent` 基线版本（`2.0.5`）及 Windows PE 64 位整数版本号打包。
  - 定义无锁/读写锁共享快照 `UiSnapshot` 与异步指令集 `CoreCommand`，彻底消除 UI 线程阻塞。
- **`cp-core`（异步运行时与内核控制层 / Async Runtime & Core Engine）**
  - 负责数据目录定位（标准安装目录与 `PORTABLE` 便携模式）、窗口状态持久化及运行时配置合成（`check_and_compile_runtime_config`）。
  - 采用状态驱动内核生命周期管理 `mihomo` / `mihomo-alpha` / `mihomo-smart` / `mihomo-specific` Sidecar 进程，自动协商 Named Pipe / Unix Domain Socket / Loopback HTTP IPC 端点，并通过 WebSocket 实时消费流量（`/traffic`）、内存（`/memory`）、连接（`/connections`）与日志（`/logs`），在托盘休眠时自动暂停重型流以维持极低内存占用。
  - 内置远程订阅下载、`subscription-userinfo` 流量头解析、Smart Core（LightGBM 权重模型）覆写注入、流式并发延迟测速（`JoinSet` + 40ms 微批）、纯 Rust MaxMind MMDB/MetaDB `GeoIP` 与 `RuleSet` 路由推演、`updater`（Mihomo 内核在线升级/历史标签安装 & `nix18/clash-macaron` `latest-rust.yml` 三方 SHA-256 自更新）及 `sysproxy` 系统代理控制。
- **`cp-ui`（即时模式原生界面与托盘层 / Immediate-Mode Native UI & System Tray）**
  - 基于 `eframe` (`glow`) 渲染 Vanilla Oat Patisserie（浅色燕麦奶霜）与 Midnight Cocoa（深色午夜可可）护眼马卡龙无边框桌面界面，涵盖 **代理（Proxies）**、**订阅（Profiles）**、**覆写与资源（Overrides）**、**连接（Connections）**、**规则（Rules）**、**网络与测试（Network）**、**流量与日志（Traffic & Logs）**、**设置（Settings）** 八大视图，侧栏左下角实时绘制双曲线迷你流量图，默认启动展示 GUI 并可在设置中按需开启静默启动。
  - Windows 端集成原生按需 Win32 `HMENU`（`CreatePopupMenu` + `TPM_RETURNCMD` + `DestroyMenu`）托盘右键菜单与 `196×48` 代理状态马卡龙悬浮胶囊，macOS/Linux 保持跨平台托盘与悬浮窗体验。
- **`cp-app`（应用入口与平台集成层 / Binary Entrypoint & Platform Integration）**
  - `build.rs` 在编译期读取根目录 `rust-version.json`，注入 `CP_DISPLAY_VERSION`、`CP_UPSTREAM_VERSION`、`CP_RELEASE_REPO`，并在 Windows 目标平台通过 `winresource` 将图标 `build/icon.ico` 与四段式 `FILEVERSION` / `PRODUCTVERSION` 写入 PE 资源表。
  - `main.rs` 提供 CLI 快速检查指令、多线程 `tokio` 运行时启动、`Arc<Mutex<Option<egui::Context>>>` 跨线程按需重绘唤醒及优雅退出清理。

---

## 3. 与原版 Clash Party 配置无缝切换 / Lossless Upstream Config Interoperability

Clash Macaron 与上游 Electron 版 Clash Party 默认共享同一 `mihomo-party` 用户数据目录，实现 **零迁移成本、双向无缝切换**：

Clash Macaron shares the exact same `mihomo-party` data directory and YAML schemas as upstream Clash Party, enabling **zero-migration, bi-directional switching**:

- **数据目录规则 / Data Directory Resolution**
  - **Windows 安装版**: `%APPDATA%\mihomo-party`（与原版 NSIS 安装版 100% 一致；NSIS 安装器不会写入 `PORTABLE` 标记文件）。
  - **macOS**: `~/Library/Application Support/mihomo-party`
  - **Linux**: `$XDG_CONFIG_HOME/mihomo-party`（默认 `~/.config/mihomo-party`）
  - **便携模式 / Portable Mode**: 当可执行文件同级目录存在 `PORTABLE` 文件，或启动时传入 `--portable` 参数时，自动切换为 `<exe_dir>/data`。
- **无损 YAML 往返序列化 / Lossless YAML Round-Trip**
  - 所有配置结构体均通过 `#[serde(flatten)] pub extra: BTreeMap<String, serde_yaml_ng::Value>` 完整保留上游 Electron 特有字段（例如 `mcpEnabled`、`customTrayIcon`、`networkInfoCardOrder`、Sub-Store 扩展项等）。
  - 在 Rust 版中修改端口、切换节点、更新订阅或调整 Smart Core 参数后切回原版客户端，所有既有配置与未知扩展字段均不会丢失。

---

## 4. 原生 UX 特性 / Native UX Highlights

- **`Ctrl+K` 全局命令面板 (`Ctrl+K` Command Palette)**
  - 在任意页面按下 `Ctrl+K`（macOS 支持 `Cmd+K`）即可呼出瞬时模糊搜索面板，键盘直达节点切换、出站模式切换（规则 / 全局 / 直连）、系统代理与 TUN 开关、内核变体切换（`mihomo` / `mihomo-alpha` / `mihomo-smart`）、订阅全量更新与打开数据目录。
- **流式并发测速与默认折叠策略组 (Streaming Delay Testing & Default-Collapsed Groups)**
  - 基于 `JoinSet` + 异步信号量流式测速，节点完成即逐条实时刷新延迟与进度计数；默认仅展开首个可见策略组，支持一键优选组内最低延迟可用节点、展示 Smart Core 节点权重与清理 Smart 缓存。
- **状态驱动内核管理与默认 GUI 启动 (State-Driven Core Management & GUI-First Startup)**
  - 内核守护采用状态驱动编排，启停与内核热切换稳定可控；应用双击默认直接展示主界面，可在设置页开启「静默启动」或传入 `--minimized` 静默驻留系统托盘。
- **零进程 `196×48` 代理状态悬浮胶囊与侧栏实时流量图 (Zero-Extra-Process Macaron Capsule & Sidebar Sparkline)**
  - 无需额外拉起外部 `TrafficMonitor.exe` 进程，直接在单进程内绘制 `196×48` Vanilla Oat / Midnight Cocoa 悬浮胶囊（流量驱动旋转吉祥物、实时上下行速率、右侧代理接管状态与出站模式双行徽标、静止 0Hz 零重绘），主窗口侧栏左下角同步呈现实时双曲线流量图。
- **双轨 macOS 桌面小组件：Shadowrocket × 马卡龙风格 (Dual-Track macOS Desktop Widgets)**
  - ![macOS Desktop Widgets Preview](../images/macaron-desktop-widget-preview.svg)
  - **Track 1（零证书壁纸层小组件）**：内置 Small (`170×170`) / Medium (`364×170`) / Large (`364×364`) 三种规格，macOS 下自动锚定在壁纸图标层上方且位于普通窗口下方，支持自由拖拽、位置锁定与置顶切换，关闭主窗口后保持 `1 Hz` 独立低耗保活，并支持 Windows/Linux 复用。
  - **Track 2（原生 SwiftUI `WidgetKit` + `AppIntents` 扩展）**：完整工程位于 [`rust-gui/macos-widget/`](./macos-widget/README.md)，通过 `widget-snapshot.json` 实时桥接与 `clash-macaron://widget/...` 静默快捷指令实现不抢焦点的原生交互；CI 每次 macOS 发版均自动运行 `build-widget-extension.sh --typecheck-only`，并在配置 `APPLE_SIGNING_IDENTITY` 后自动签名嵌入 `ClashMacaronWidget.appex`。
- **延迟休眠工作集裁剪 (`releaseWindowOnClose`)**
  - 关闭主窗口退入系统托盘时自动暂停重型连接/日志采集并在 `+450ms` / `+2000ms` 执行代次保护的延迟工作集裁剪，托盘常驻内存稳定回落至约 `4–6 MB`，点击托盘图标或悬浮窗即可瞬时唤醒。

---

## 5. 本地编译与打包命令 / Local Build, CLI & Packaging

### 前置条件 / Prerequisites

- **Rust Toolchain**: Rust `1.80+` (`stable`, `edition = "2021"`)
- **Linux 系统依赖 (Ubuntu/Debian)**: `pkg-config libgtk-3-dev libayatana-appindicator3-dev libxdo-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev libgl1-mesa-dev`
- **Sidecar 与 Geo 资源准备**: 可在仓库根目录运行零 Electron 依赖的 `node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64`（或 `--platform linux --arch x64`）自动下载最新 `mihomo` / `mihomo-alpha` / `mihomo-smart` 与 GeoIP/GeoSite 数据到 `resources/sidecar` 与 `resources/files`（运行时自动同步 Geo 数据并探测可执行目录及祖先目录的 `resources/` 或 `extra/`）。

### 编译与测试 / Build & Test

```bash
# 进入 Rust 工作区 / Enter Rust workspace
cd rust-gui

# 运行全工作区单元测试 / Run workspace unit tests
cargo test --workspace

# 编译经 LTO 与符号裁剪优化的 Release 二进制 / Build optimized release binary
cargo build --release -p cp-app
```

编译产物位于 `rust-gui/target/release/clash-macaron`（Windows 为 `clash-macaron.exe`）。

### CLI 参数与自动化冒烟验证 / CLI Flags & Smoke Testing

```bash
# 查看四段式版本号与上游基线版本 / Print 4-part display version & upstream base
./target/release/clash-macaron --version

# 查看命令行帮助 / Show CLI help
./target/release/clash-macaron --help

# 校验本地数据目录配置并测试合成运行时 YAML（CI 冒烟测试推荐）/ Validate & compile runtime config
./target/release/clash-macaron --check-config

# 强制便携模式或静默最小化到托盘启动 / Launch in portable or silent tray mode
./target/release/clash-macaron --portable --minimized
```

### 构建 Windows NSIS 安装包 / Build Windows NSIS Setup Installer

将 `clash-macaron.exe`、`resources/sidecar/*` 与 `resources/files/*` 归集到分发暂存目录（如 `rust-gui/dist-stage`）后，使用 Unicode NSIS (`makensis` v3.x) 构建安装包：

```powershell
makensis /NOCD `
  /DVERSION=2.0.5.7 `
  /DARCH=x64 `
  /DDIST_DIR="C:\path\to\dist-stage" `
  /DOUT_FILE="C:\path\to\clash-macaron-windows-2.0.5.7-x64-setup.exe" `
  rust-gui/installer/clash-party-rust.nsi
```

---

## 6. 从官方 `smart_core` 同步与 `.1 / .2` 版本迭代指南 / Upstream `smart_core` Sync & Four-Part Versioning Guide

### 四段式版本号规范 / Four-Part Versioning Scheme (`X.Y.Z.N`)

仓库根目录的 `rust-version.json` 是所有版本元数据的唯一事实源（Single Source of Truth）：

`rust-version.json` at the repository root serves as the single source of truth for version metadata:

```json
{
  "upstreamBase": "2.0.5",
  "forkPatch": 7,
  "releaseVersion": "2.0.5.7",
  "cargoVersion": "2.0.5+7",
  "releaseRepo": "nix18/clash-macaron",
  "lastSyncedUpstreamCommit": "89740f42"
}
```

- **同基线 Rust 迭代（`.1` → `.2` → `.3`）**：当上游 `upstreamBase` 仍为 `2.0.5`，仅修复或增强 Clash Macaron 功能时，将 `forkPatch` 递增（如 `7`），同步更新 `releaseVersion` 为 `"2.0.5.7"`、`cargoVersion`（及 `rust-gui/Cargo.toml` 中的 `[workspace.package].version`）为 `"2.0.5+7"`。
- **上游版本升级（`2.0.5.N` → `2.0.6.1`）**：当上游 `mihomo-party-org/clash-party`（`smart_core` 分支）发布新版本（如 `2.0.6`）时，`upstreamBase` 更新为 `"2.0.6"`，`forkPatch` 重置为 `1`，对应 `releaseVersion = "2.0.6.1"`、`cargoVersion = "2.0.6+1"`。
- **兼容性保障**：订阅拉取请求中的 `User-Agent` 始终保留上游三段式 `CP_UPSTREAM_VERSION` 主前缀（`mihomo.party/v2.0.5 (clash.meta; clash-macaron/2.0.5.7)`），确保订阅网关兼容性不受四段版本号影响；而 Windows `.exe` 属性、NSIS 注册表卸载项（默认安装至 `C:\Program Files\Clash Macaron` 以避免覆盖原版客户端，数据目录共享 `%APPDATA%\mihomo-party`）、macOS `Clash Macaron.app` 与 GitHub Release Tag（`v2.0.5.7`）均清晰展示四段版本号。

### 从上游 `smart_core` 自动同步新特性步骤 / Automated Upstream `smart_core` Sync Workflow

1. **预览上游差异与 Schema 变更报告 / Dry-run upstream diff & schema report**
   ```bash
   node scripts/sync-upstream.mjs --dry-run
   ```
   该脚本自动拉取上游 `smart_core` 分支，输出自 `lastSyncedUpstreamCommit` 以来的核心提交分类报告，并对 `src/shared/types.d.ts`（`IAppConfig` / `IMihomoConfig`）进行静态字段对比，提示是否需要在 `cp-types` / `cp-core` 中适配新字段。
2. **合入上游分支并自动推进版本锁 / Merge upstream & update version lock**
   ```bash
   git merge origin/smart_core
   node scripts/sync-upstream.mjs --update-lock
   ```
   `--update-lock` 会校验上游提交已合入当前 `HEAD`，若上游 `package.json` 升版（如 `2.0.6`）则自动重置为 `2.0.6.1`（`2.0.6+1`），若未升版则自动递增为 `2.0.5.2`（`2.0.5+2`），并同步刷新 `rust-version.json`、`rust-gui/Cargo.toml` 与 `rust-gui/Cargo.lock`。
3. **仅在同基线上迭代 Rust 版本（`.1` → `.2`） / Bump Rust patch on same upstream base**
   ```bash
   node scripts/rust-version.mjs --bump
   node scripts/rust-version.mjs --check
   ```
4. **本地验证与四段版本标签推送 / Verify & push 4-part release tag**
   ```bash
   pnpm run review
   cargo test --manifest-path rust-gui/Cargo.toml --workspace --locked
   cargo build --manifest-path rust-gui/Cargo.toml --release --locked -p cp-app

   # 打上四段式版本 Tag 触发 release-rust.yml 多平台构建与 GitHub Release 发布（不会触发原版 build.yml）
   git tag -a v2.0.5.7 -m "Release Clash Macaron v2.0.5.7"
   git push fork rust-native --tags
   ```

<div align="center">
  <img height="76" src="./images/clash-macaron-icon.png" alt="Clash Macaron">
  <h1>Clash Macaron</h1>
  <p>基于 <a href="https://github.com/mihomo-party-org/clash-party">clash-party</a> 的纯 Rust 原生 <a href="https://github.com/MetaCubeX/mihomo">Mihomo</a> / <a href="https://github.com/nix18/clash-rs">Clash RS</a> / Smart Core 桌面客户端</p>
  <p>
    <strong>简体中文</strong> ·
    <a href="./README_EN.md">English</a> ·
    <a href="./rust-gui/README.md">架构与同步说明</a>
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
    <img width="94%" src="./images/preview-desktop-light.png" alt="Clash Macaron 界面预览">
  </picture>
</p>

## 简介

Clash Macaron 是 [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) 的 Rust 原生桌面重制版（默认分支 `rust-native`），使用 `eframe` / `egui` (`glow`) 和 `tokio` 构建，不依赖 Electron / Chromium / Node.js，启动更快、后台内存占用更低。

- **配置与原版互通**：默认读写原版 `mihomo-party` 数据目录（Windows `%APPDATA%\mihomo-party`、macOS `~/Library/Application Support/mihomo-party`、Linux `~/.config/mihomo-party`），通过 `#[serde(flatten)]` 保留未知 YAML 字段，可随时切回原版 Clash Party。
- **版本号规则**：采用四段式版本号 `上游版本.N`（如 `v2.0.6.2`），跟随上游 `smart_core` 更新，同时保持原生端独立迭代。
- **移动端配套**：Android 端见 [Clash Macaron Android](https://github.com/nix18/clash-macaron-android)，使用相同的配置格式。
- **协议支持**：支持 `clash://`、`mihomo://` 与 `clash-macaron://` 订阅导入协议。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-pill-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-pill-light.png">
    <img width="88%" src="./images/preview-desktop-pill-light.png" alt="悬浮流量胶囊预览">
  </picture>
</p>

## 桌面小组件

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-widgets-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-widgets-light.png">
    <img width="92%" src="./images/preview-desktop-widgets-light.png" alt="桌面小组件预览（Small / Medium / Large）">
  </picture>
</p>

自 `v2.0.5.7` 起提供 `Small (170×170)`、`Medium (364×170)`、`Large (364×364)` 三种尺寸的桌面小组件，包含两种实现方式：

- **内置桌面层小组件**：直接编译在 Rust 主程序内，无需 Apple 开发者证书即可在 macOS、Windows、Linux 上使用。macOS 下默认停靠在桌面壁纸上方、普通窗口下方，支持拖拽、位置锁定及置顶切换；关闭主窗口后仍以 `1 Hz` 独立更新流量并操作代理开关、出站模式与节点切换。
- **macOS 原生 WidgetKit 扩展（[`rust-gui/macos-widget/`](./rust-gui/macos-widget/README.md)）**：基于 SwiftUI `WidgetKit` + `AppIntents`（仅依赖系统框架，适配 macOS 14+），通过 `widget-snapshot.json` 同步状态，并以静默 `clash-macaron://widget/...` 链接触发操作而不抢占焦点。配置 `APPLE_SIGNING_IDENTITY` 后可在构建时自动签名嵌入 `ClashMacaronWidget.appex`。

## 主要功能

### 界面与交互

- **浅色 / 深色双主题**：支持跟随系统或手动切换浅色与深色模式，提供中英双语界面。
- **无边框窗体与托盘启动**：默认启动直接打开主窗口，也可在设置中启用静默启动（或传入 `--minimized`）；支持 8 方向缩放、顶栏拖拽、双击最大化，并可在设置中切回系统原生标题栏。
- **进程内悬浮流量窗（`196×48`）与侧栏流量图**：无需独立监控子进程，直接显示实时上下行速率、代理接管状态（系统代理 / TUN / 双开 / 未代理 / 已停止）与出站模式；无流量时停止动画重绘。
- **命令面板（`Ctrl+K` / `Cmd+K`）**：支持模糊搜索并快速切换节点、出站模式、系统代理/TUN、内核更新、应用更新及常用目录。

### 代理、分流与诊断

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-topology-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-topology-light.png">
    <img width="94%" src="./images/preview-desktop-topology-light.png" alt="实时路由拓扑预览">
  </picture>
</p>

- **策略组、当前节点定位与流式测速**：代理页默认仅展开首个策略组，各策略组标题栏提供「定位当前节点」按钮以展开并滚动至当前选中节点；组内测速与网站连通测试采用并发流式回传，完成一个即更新一个。
- **5 阶实时路由拓扑**：展示 `策略组 → 代理节点 → 命中规则 → 来源客户端 → 端口` 的连接流向，支持链路高亮、平移缩放与按层折叠。
- **路由推演与 DNS 查询**：内置规则匹配引擎，支持 `DOMAIN`、`DOMAIN-SUFFIX`、`DOMAIN-KEYWORD`、`DOMAIN-WILDCARD`、`DOMAIN-REGEX`、`IP-CIDR`、`GeoIP`（MaxMind MMDB / MetaDB）、`RuleSet` 及 `AND`/`OR`/`NOT` 逻辑规则。
- **多内核与覆写**：支持 Mihomo Stable / Clash RS / Alpha / Smart（LightGBM）切换、远程/本地订阅、YAML 覆写编辑器、单订阅规则增删与 GeoData 更新。发行包默认内置来自 [nix18/clash-rs](https://github.com/nix18/clash-rs) 的 Clash RS 内核（支持自定义路径 DoH、`hosts` 域名 CNAME 映射、零端口兼容、Windows 纯 IPv4 网卡 TUN UDP 修复、macOS `phys_footprint` 内存统计与低内存缓冲优化），可在设置中随时切换回官方上游 [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs)。

### 更新、托盘与内存占用

- **内核版本管理**：采用 4 通道统一视图（`Clash RS` / `Mihomo 稳定版` / `Mihomo Alpha` / `Mihomo Smart`，默认使用 `Clash RS` 并将 `Clash RS` 置于首位，保留已有配置中的显式 `core: mihomo` 选择），支持按当前通道独立检查版本（零跨 tab 状态残留）、应用升级后首次启动自动选用更新的内置 `sidecar` 内核（保持所选内核类型不变，不覆盖已锁定历史版本）；支持 Mihomo 在线升级与 `MetaCubeX/mihomo` 历史版本安装，以及 Clash RS 在 `nix18/clash-rs`（默认，含自定义路径 DoH、零端口兼容、Windows 纯 IPv4 网卡 TUN/IPv6 修复、`/providers/proxies` 共享句柄去重、Windows 私有提交内存统计与 TUN 启动期网络监听首次校验）与官方 `oxi-proxy/clash-rs` 双源间切换并拉取安装任意历史版本（优先直连校验 `SHA256SUMS` 与 GitHub API 资产摘要 + `-v` 冒烟校验），所有内核切换与更新失败均自动回滚。
- **应用自更新**：从 `nix18/clash-macaron` 拉取 `latest-rust.yml`，支持启动检查与定时检查（默认每小时一次，可切换 6 小时 / 每天 / 每周 / 永不检查）、侧栏 Logo 旁纯矢量检查更新按钮与更新日志弹窗（严格自适应窗口宽度并支持分离为独立可调整大小窗口，提供立即更新 / 跳过 / 忽略该版本）；下载支持本地代理与镜像回退，执行本地哈希、清单与 `.sha256` 三方校验，Windows 安装版支持 NSIS 静默升级重启。
- **macOS 更新弹窗尺寸修复（`v2.0.6.8`）**：修复从托盘/后台休眠唤醒时，主窗口仍处于 64×64 收缩状态的首帧导致更新弹窗卡片宽度被 `egui::Area` 上一帧尺寸锁死、内部组件挤压的问题——在可用区域不足 320×240（如收缩恢复帧或恢复超时后的过小窗口）时暂缓更新弹窗排版，等待窗口恢复事件，并让弹窗卡片及嵌入式兜底布局每帧显式按目标宽度分配（从紧凑帧自动回弹到完整宽度，独立更新窗口与按钮交互保持不变）。
- **开机托盘自愈、关闭主窗口防误退、节点持久化加固与 `v0.14.1.11` 集成（`v2.0.6.19`）**：修复 Windows 开机自启或资源管理器忙碌时 `Shell_NotifyIconW(NIM_ADD)` 首次失败导致 `tray_available` 永久锁死 `false`、点击主窗口关闭按钮（X）直接退出整个软件的问题——Windows 托盘线程新增启动快速重试、UIPI `TaskbarCreated` 广播放行与有界指数退避补挂机制，并将 `tray_available` 升级为动态共享状态；同时在 `update()` 所有休眠/唤醒早退分支之前无条件优先拦截 `close_requested()` 发送 `ViewportCommand::CancelClose`，消除最小化/隐藏窗口收到 `WM_CLOSE` 时误退出的漏洞。修复 `clash-rs` 10 秒延迟刷盘与 Windows 进程终止导致切换节点重启回退的问题——托管内核每次启动、全量重载（含 TUN 切换与在线升级）与延迟刷新后均以客户端原子落盘的 `selected-nodes.json` 权威回放差异策略组，且仅补种缺失组、不覆写未加载完的 Provider 选点，同时为异步测速选点增加 `profile_key` 与代次防竞态；内置默认内核同步升级至 `nix18/clash-rs v0.14.1.11`（含 `v0.14.1.10` Windows 15.6ms QUIC BBRv3 Pacer 修复 + `v0.14.1.11` AnyTLS 僵尸池化会话心跳无感自愈、慢源站保活、切网自动清空连接池、出站 TCP `20s/5s/4` + `35s` 黑洞超时、`DirectConnector` RFC 8305 流式双栈 DNS 与按节点隔离 TLS 1.3 PSK 缓存）。
- **自动清理历史更新包、QUIC BBRv3 拥塞预设与 `v0.14.1.9` 集成（`v2.0.6.18`）**：新增 `<data_dir>/updates/` 历史安装包自动清理——应用启动时自动清除已安装或更旧版本的 `clash-macaron-*` 与遗留 `clash-party-rust-*` 安装包（含 `.sha256` 与残留 `.part`，Windows 下对刚退出的 NSIS 安装程序文件锁做 9.5 秒退避重试，保留高于当前版本的未安装包与用户无关文件，严格拒绝符号链接/NTFS Junction），新包三重 SHA-256 校验落盘后亦即时裁剪旧缓存并通过进程内互斥锁保护并发下载中的 `.part` 文件；默认内置 `nix18/clash-rs v0.14.1.9`（同步上游 `master` 至 `5ff9d038`，TUIC v5 与 Hysteria2 回退全面升级至标准 BBRv3，新增 `bbr3-adaptive` AutoRTT12 + 自适应乱序阈值、`bbr3-low-latency` 与 `bbr3-high-hop` 预设），并在 Clash RS 设置面板提供 4 档 QUIC BBRv3 拥塞预设一键切换与热重载生效（`标准均衡` 零侵入兼容官方内核）。
- **默认内核切换为 Clash RS、上游同步与 `v0.14.1.8` 集成（`v2.0.6.17`）**：将默认内核切换为 `Clash RS` 并在内核设置 4 通道中调至第 1 顺位（已有 `config.yaml` 中显式配置的 `core: mihomo` 保持兼容不变）；同步合并上游 `origin/smart_core` 至 `179eed9c`（14 个提交，涵盖 MCP 面板/校验、便携 PowerShell 与开机防双开、`profile.yaml` 空项过滤、自定义请求头元数据探测、Mihomo 固定节点测速保留等），在 Rust GUI 的 `ProfileConfig` 中同步兼容旧版 `profile.yaml` 含 `null` 条目；默认内置 `nix18/clash-rs v0.14.1.8`（同步上游 `master` 至 `ada20659` + Rust `1.101.0`，含 `LazyReadAhead` `poll_write_vectored` 上行恢复、ShadowTLS 禁用 resumption 隔离、GeoSite 零分配线缆校验、Windows 双栈/ShadowQUIC 绑定加固及 TUN 纯 IPv4 降级完善），并在编译期自动注入 `experimental.tun-tcp-buffer-size: 65536`（保留用户覆写）以对齐上游 `#2004` 配置项。
- **Windows 内核更新文件占用重试（`v2.0.6.16`）**：修复 Windows 应用内更新内核时偶发“文件被占用”失败并遗留 `cores\*.tmp.exe` 的问题——内核提交、回滚与失败清理对共享冲突（错误码 5/32/33）做有界指数退避重试（最长约 8.3 秒），启动时自动清理遗留的 `*.tmp` / `*.tmp.exe` 暂存内核，未备份旧内核时不再误报“已回滚旧版本”，并在启动时把中断提交遗留的 `.bak` 恢复为正式内核。
- **TUN IPv6 接管自动修复（`v2.0.6.15`）**：内置 `nix18/clash-rs v0.14.1.6`（包含 `v0.14.1.5` 全栈性能与内存优化及此前全部修复）。当 TUN 已配置 IPv6 网关但解析出的出口网卡无可用 IPv6 地址（如 Windows 仅启用 IPv4 的以太网）时，自动移除 TUN 的 IPv6 接管配置（`gateway-v6`、IPv6 路由、IPv6 DNS 劫持目标以及 TUN DNS/保留 IP），保留 IPv4 TUN、DNS 与路由不变；Chrome 等应用经 TUN 直连国内 IPv6 站点时不再出现 TUN 本地接受连接后出站失败导致的 `ERR_CONNECTION_CLOSED`，而是快速回退 IPv4。
- **Windows 纯 IPv4 网卡 IPv6 绑定修复（`v2.0.6.14`）**：内置 `nix18/clash-rs v0.14.1.4`，在 Windows 自动检测到无 IPv6 地址的纯 IPv4 网卡时提前返回 `AddrNotAvailable` 而不再调用 `IPV6_UNICAST_IF`，消除直连 IPv6 目标时 Winsock `WSAEINVAL (10022)` 误报的 `bind socket to interface failed` 日志，并让 Happy Eyeballs 正常回退 IPv4。
- **macOS 桌面小组件连接数实时更新（`v2.0.6.13`）**：修复主窗口隐藏至后台时小组件连接数需要打开主界面才更新的问题——后台休眠期间 `/connections` 实时流会暂停，现桌面小组件可见时保持连接流活跃（关闭小组件后仍随休眠暂停），Medium/Large 底部连接数实时刷新。
- **macOS 桌面小组件连接数修复（`v2.0.6.12`）**：修复 macOS 桌面小组件底部一直显示“0 连接”的问题——小组件渲染用 compact 快照遗漏了 `connections` 列表，导致连接计数始终为 0；现保留共享连接快照并补充单元测试。
- **macOS 桌面小组件视觉对齐与 TUN 状态修复（`v2.0.6.11`）**：修复 macOS 桌面小组件点击 TUN 后显示状态不变（实际已开关）的问题——小组件渲染快照遗漏 `metrics` 导致 `effective_tun_active()` 在 macOS 恒判为待授权；同时将 Windows 版桌面小组件的卡片光晕与描边、马卡龙吉祥物、状态胶囊、电源按钮、快捷开关、平滑流量图、节点列表、底部信息与图标控件完整移植到 macOS 原生 CoreGraphics 渲染，统一 Small / Medium / Large 三尺寸视觉与交互区域。
- **授权前节点与小组件主题修复（`v2.0.6.10`）**：修复 macOS 更新重启后未授权管理员权限时，Clash RS 使用独立缓存文件 `work/clash-rs-cache.db` 而 GUI 仅检查 `work/cache.db`，误判内核可读取缓存并跳过 `selected-nodes.json` 回放、导致节点选择恢复默认值的问题——现按内核类型检查对应缓存路径并在缓存不可用时回放已保存选择；同时修复 Windows 桌面小组件在开机静默启动/主窗口隐藏时，首帧系统主题尚未初始化被误判为深色并缓存的问题——启动阶段回退读取 Windows 个性化主题注册表，首帧后持续同步缓存，点击显示主界面后不再出现主题反转。
- **上游同步（`v2.0.6.9`）**：同步合并上游 `origin/smart_core` 至 `3bb71524`（10 个提交：SELinux helper 二进制 `bin_t` xattr 标签与 FD 原子替换、Linux 通配绑定 UDP socket 进程归属解析、PAC 本地端口全禁用时回退 `DIRECT`、单协议/缺失代理端口清理、补齐 pt-BR 语言、traffic 数据库 worker 退出与核心计数器重置时保留未落盘用量、悬浮窗恢复失败保留 `disableTray`、切换背景避免主题闪烁等），并更新 `rust-version.json` 的 `lastSyncedUpstreamCommit`。
- **托盘、后台休眠与开机网络就绪**：Windows 使用按需创建/销毁的原生 Win32 `HMENU` 托盘菜单；macOS 提供适配深浅菜单栏的 `iconTemplate.png`、支持点击 Dock 图标唤醒主窗口，并在开机自启启用 TUN 时通过纯 `sysctl(PF_ROUTE)` 检测物理默认路由就绪（离线开机后首次联网自动单次重载恢复 TUN，无需重复输入密码）；支持跨平台开机自启（Windows 任务计划程序 / 注册表、macOS `LaunchAgents`、Linux XDG `autostart`）。刷新内核状态时对无外部 `proxy-providers` 的订阅直接跳过 `/providers/proxies`（有外部集合时最多合并请求 1 次并采用流式零分配反序列化），并为 Clash RS 注入紧凑的桌面端缓冲默认值（`32 KiB` TCP 转发池化缓冲 / `64 KiB` AnyTLS / `64 KiB` TUN 缓冲）；关闭主窗口至托盘后暂停重型采集并裁剪工作集，后台驻留内存约 `4–6 MB`。
- **GUI 内存与休眠优化（`v2.0.6.7`）**：Windows 下启用 `releaseWindowOnClose` 时，最小化主窗口与关闭到托盘一致进入完整休眠（替换为内置轻量字体以释放 CJK 字形图集（16–64 MiB）、清空视图缓存与 YAML 草稿预览，并经隐藏 `WM_PAINT` 脉冲完成延迟工作集裁剪，恢复后自动重新挂载系统字体）；工作集裁剪前通过 `HeapCompact` 合并 NT 堆空闲块归还提交页；对实时日志/连接/流量/内存流重绘通知做 200ms 尾部合并（突发最多 5 Hz），降低空闲 CPU 与每帧堆抖动。内置 `nix18/clash-rs v0.14.1.4` 内核（lazy 测速下一轮自本轮完成起算，活跃定时器在 `touch` 过期时提前唤醒；Windows 纯 IPv4 网卡 IPv6 绑定修复）。

## 下载

前往 [Releases](https://github.com/nix18/clash-macaron/releases/latest) 下载对应平台包（附 `.sha256` 校验文件与 `latest-rust.yml`）：

| 平台        | 架构                                    | 格式                                                                                                          |
| ----------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------- |
| **Windows** | `x64` / `arm64` / `ia32`                | NSIS 安装包 (`clash-macaron-windows-*-setup.exe`)、便携包 (`clash-macaron-windows-*-portable.7z`)             |
| **macOS**   | `arm64` (Apple Silicon) / `x64` (Intel) | 磁盘镜像 (`clash-macaron-macos-*.dmg`，含 `Clash Macaron.app`)、应用归档 (`clash-macaron-macos-*.app.tar.gz`) |
| **Linux**   | `amd64` / `arm64`                       | `clash-macaron-linux-*.deb`、`.rpm`、`.pkg.tar.zst`、`.tar.gz`                                                |

> 默认安装路径为 `Program Files\Clash Macaron`（macOS `/Applications/Clash Macaron.app`，Linux `/opt/clash-macaron`），不会覆盖原版 Electron 版 Clash Party，两者共享同一配置目录。

## 从源码构建

```bash
# 1. 下载对应平台的 Mihomo 内核与 Geo 资源
node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64

# 2. 运行测试并编译 Release
cd rust-gui
cargo test --workspace --locked
cargo build --release --locked -p cp-app
```

架构细节、CLI 参数与上游同步步骤见 [rust-gui/README.md](./rust-gui/README.md)。

## 致谢与协议

- 上游项目：[mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party)
- 代理内核：[MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)、[nix18/clash-rs](https://github.com/nix18/clash-rs)（基于 [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs)）
- 许可协议：[GPL-3.0-only](./LICENSE)

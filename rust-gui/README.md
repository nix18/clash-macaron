# Clash Macaron (Rust Native Architecture & Sync Guide)

> 基于 [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) 的 Rust 原生桌面实现（`eframe` / `egui` + `glow` + `tokio`），兼容原版 `mihomo-party` 配置目录与 YAML 格式。  
> Pure Rust native desktop implementation (`eframe` / `egui` + `glow` + `tokio`) built on [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party), compatible with upstream `mihomo-party` config directories and YAML schemas.

---

## 1. 资源占用对比 / Resource Comparison

`rust-gui/` 移除 Electron（Chromium + Node.js）依赖，直接通过 Rust 原生渲染与异步运行时管理 Mihomo 内核。

`rust-gui/` removes the Electron (Chromium + Node.js) runtime and drives Mihomo directly with native rendering and an async Rust runtime.

| 指标 / Metric                    | 原版 Electron / Upstream Electron     | Clash Macaron (Rust Native)                                                                                                     |
| -------------------------------- | ------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| GUI 二进制体积 / GUI Binary Size | ~160–220 MB (Chromium + Node runtime) | ~6–10 MB (单文件原生二进制 / Single native binary)                                                                              |
| 前台活跃内存 / Active GUI RAM    | ~250–450 MB (多进程 / Multi-process)  | ~18–32 MB (单进程 `egui`)                                                                                                       |
| 托盘后台驻留内存 / Tray Idle RAM | ~120–200 MB                           | ~4–6 MB (`releaseWindowOnClose` 延迟裁剪)                                                                                       |
| 冷启动耗时 / Cold Startup Time   | ~1,200–2,800 ms                       | < 80 ms                                                                                                                         |
| 悬浮流量窗 / Floating Monitor    | 需外部 `TrafficMonitor.exe` 子进程    | 单进程内置 (`196×48`)                                                                                                           |
| 常驻进程数 / Process Topology    | 4–6 个 Electron 进程 + 内核           | 1 个 GUI 进程 + 1 个 Mihomo 内核进程                                                                                            |
| 发行包矩阵 / Release Matrix      | Win/macOS/Linux 多架构包              | 全平台 18 包 (Win `x64/arm64/ia32`、macOS `arm64/x64` `.dmg/.app.tar.gz`、Linux `amd64/arm64` `.deb/.rpm/.pkg.tar.zst/.tar.gz`) |

---

## 2. Crate 结构 / Workspace Layout

```text
rust-gui/
├── Cargo.toml                  # Workspace 依赖与 Release LTO/Strip 配置
├── installer/
│   └── clash-party-rust.nsi    # Windows Unicode NSIS 四段式版本安装脚本
├── macos-widget/               # macOS 14+ 原生 SwiftUI WidgetKit + AppIntents 扩展
└── crates/
    ├── cp-types/               # [Layer 1] 数据模型、无损 YAML Schema、四段版本号、快照与命令定义
    ├── cp-core/                # [Layer 2] Tokio 运行时、Mihomo 进程管理、IPC/WS 流、Widget 快照桥接、Smart Core 合成
    ├── cp-ui/                  # [Layer 3] egui/eframe 界面、命令面板、悬浮胶囊、桌面小组件与系统托盘
    └── cp-app/                 # [Layer 4] 程序入口、Windows PE 资源注入、CLI 参数与生命周期管理
```

- **`cp-types`**：定义与上游 `config.yaml`、`mihomo.yaml`、`profile.yaml`、`override.yaml` 对应的无损结构体，以及四段版本类型 `FourPartVersion`（展示 `2.0.6.2`、Cargo SemVer `2.0.6+2`、Git Tag `v2.0.6.2`、订阅兼容前缀 `2.0.6`、Windows PE 64 位整数版本号）和 `UiSnapshot` / `CoreCommand`。
- **`cp-core`**：负责数据目录解析（标准目录 / `PORTABLE` 便携模式）、运行时配置编译（`check_and_compile_runtime_config`）、多内核 Sidecar 守护管理（`mihomo` / `clash-rs` / `mihomo-alpha` / `mihomo-smart` / `mihomo-specific`）、Named Pipe / Unix Socket / HTTP IPC 与 WebSocket 流量/内存/连接/日志消费、并发流式测速、纯 Rust MaxMind MMDB/MetaDB 路由推演、内核与应用自更新，以及系统代理控制。
- **`cp-ui`**：基于 `eframe` (`glow`) 渲染浅色/深色双主题界面，包含代理、订阅、覆写与资源、连接、规则、网络诊断、流量与日志、设置 8 个页面；Windows 使用按需创建的原生 Win32 `HMENU` 托盘菜单与进程内 `196×48` 悬浮窗。
- **`cp-app`**：`build.rs` 读取根目录 `rust-version.json` 注入版本变量，并在 Windows 目标写入 `build/icon.ico` 及四段式 `FILEVERSION` / `PRODUCTVERSION`；`main.rs` 负责 CLI 子命令、Tokio 运行时与窗体事件循环桥接。

---

## 3. 配置互通 / Upstream Config Compatibility

Clash Macaron 与上游 Electron 版 Clash Party 共用 `mihomo-party` 数据目录：

- **Windows 安装版**：`%APPDATA%\mihomo-party`
- **macOS**：`~/Library/Application Support/mihomo-party`
- **Linux**：`$XDG_CONFIG_HOME/mihomo-party`（默认 `~/.config/mihomo-party`）
- **便携模式**：同级目录存在 `PORTABLE` 文件或传入 `--portable` 时使用 `<exe_dir>/data`

所有配置结构体通过 `#[serde(flatten)] pub extra: BTreeMap<String, serde_yaml_ng::Value>` 保留上游独有字段（如 `mcpEnabled`、`customTrayIcon`、`networkInfoCardOrder` 等），两版之间可直接切换。

---

## 4. 关键实现说明 / Implementation Notes

- **`Ctrl+K` / `Cmd+K` 命令面板**：支持模糊搜索节点、切换出站模式、开关系统代理与 TUN、切换内核及打开目录。
- **流式测速、默认折叠与当前节点定位**：基于 `JoinSet` + 信号量并发测速，每完成一个节点即刷新结果；代理页默认仅展开首个策略组，各策略组标题栏提供「定位当前节点」按钮以展开对应分组并滚动居中至当前选中节点。
- **悬浮流量窗与侧栏图表**：单进程绘制 `196×48` 悬浮胶囊与侧栏实时流量曲线，无流量时 0 Hz 静止。
- **双轨桌面小组件**：
  - ![Desktop Widgets Preview](../images/preview-desktop-widgets-light.png)
  - **Track 1（内置桌面层小组件）**：支持 Small (`170×170`) / Medium (`364×170`) / Large (`364×364`)，macOS 下停靠于壁纸层上方、普通窗口下方，支持 Windows / Linux 复用，关闭主窗口后保持 `1 Hz` 更新。
  - **Track 2（SwiftUI `WidgetKit` + `AppIntents` 扩展）**：源码位于 [`rust-gui/macos-widget/`](./macos-widget/README.md)，通过 `widget-snapshot.json` 与静默 `clash-macaron://widget/...` 链接通信；CI 每次 macOS 发布均运行 `--typecheck-only`，配置 `APPLE_SIGNING_IDENTITY` 后自动签名嵌入 `.appex`。
- **后台工作集裁剪（`releaseWindowOnClose`）**：主窗口隐藏至托盘后暂停重型采集，并在 `+450ms` / `+2000ms` 执行延迟工作集裁剪，托盘常驻约 `4–6 MB`。Windows 下启用该开关时，最小化主窗口同样进入完整休眠（卸载 CJK 字体图集（16–64 MiB）与视图缓存、`HeapCompact` 合并 NT 堆空闲页并裁剪工作集，恢复后自动重挂系统字体）；最小化实测私有工作集约 `73.8 MB → 9.2 MB`、工作集约 `101.2 MB → 13.6 MB`、提交内存约 `107.2 MB → 94.1 MB`。
- **实时流重绘合并（`v2.0.6.7`）**：`cp-core` 新增 `NotifyCoalescer`，对 `/logs`、`/connections`、`/traffic`、`/memory` 触发的重绘通知限制为最多 `5 Hz`（`200ms`）并保证尾部补发最终状态，避免核心 INFO 日志密集时每帧重复布局与堆分配。
- **macOS 更新弹窗尺寸修复（`v2.0.6.8`）**：修复 macOS 从托盘/后台休眠唤醒首帧仍处于 64×64 收缩窗口时，更新弹窗卡片宽度被 `egui::Area` 上一帧尺寸锁死、内部组件挤压的问题；可用区域不足 320×240（含恢复超时后的过小窗口）时暂缓弹窗排版并等待窗口恢复事件，同时弹窗卡片与嵌入式兜底路径每帧显式按目标宽度分配布局，并新增「根面板 64×64 跳过 + 紧凑帧后自动回弹」的回归测试。
- **开机托盘自愈、关闭主窗口防误退、节点持久化加固与 `v0.14.1.11` 集成（`v2.0.6.19`）**：Windows 托盘线程新增启动重试、提权 UIPI `TaskbarCreated` 放行与有界指数退避补挂，配合动态 `tray_available: Arc<AtomicBool>` 与 `update()` 顶部早退前无条件 `CancelClose` 拦截，彻底消除开机/隐藏状态点 X 误退出软件的问题；托管内核启动、全量重载（TUN/在线升级）与延迟刷新始终以原子 `selected-nodes.json` 权威回放差异策略组，仅补种缺失组并为异步自动选点增加代次防竞态；内置默认内核升级至 `nix18/clash-rs v0.14.1.11`（含 Windows 15.6ms QUIC Pacer 修复及 AnyTLS/TCP/DNS/TLS 弱网切网全套优化）。
- **自动清理历史更新包、QUIC BBRv3 拥塞预设与 `v0.14.1.9` 集成（`v2.0.6.18`）**：应用启动与新包校验完成后自动清理 `<data_dir>/updates/` 下已安装及更旧的 `clash-macaron-*` / `clash-party-rust-*` 安装包与残留 `.part` 文件（Windows 锁退避重试 9.5s、macOS APFS/Windows 大小写安全、拒绝符号链接/NTFS Junction、保留新于当前版本的未安装包与并发下载锁）；内置 `nix18/clash-rs v0.14.1.9`（TUIC 与 Hysteria2 回退升级 BBRv3，支持 `bbr3-adaptive` / `bbr3-low-latency` / `bbr3-high-hop` 与 `experimental.quic-congestion-controller`），在设置页 Clash RS 面板提供 4 档 QUIC BBRv3 预设一键切换并支持运行中热重载。
- **默认内核切换为 Clash RS、上游同步与 `v0.14.1.8` 集成（`v2.0.6.17`）**：将默认内核切换为 `Clash RS` 并在设置页 4 通道中调至第 1 顺位（已有配置中的显式 `core: mihomo` 保持兼容）；合并上游 `origin/smart_core` 至 `179eed9c`（14 个提交）并在 Rust `ProfileConfig` 中过滤旧版 `profile.yaml` 遗留的 `null` 条目；默认内置 `nix18/clash-rs v0.14.1.8`（同步上游 `master` `ada20659` + Rust `1.101.0`，含 `LazyReadAhead` 向量写入透传、ShadowTLS 会话隔离、GeoSite 零分配线缆校验、Windows 双栈/ShadowQUIC 绑定加固与 TUN 纯 IPv4 降级完善），并为 Clash RS 自动注入 `experimental.tun-tcp-buffer-size: 65536`（对齐上游 `#2004` 且保留用户覆写）。
- **Windows 内核更新文件占用重试（`v2.0.6.16`）**：修复 Windows 应用内更新内核时偶发“文件被占用”失败并遗留 `cores\*.tmp.exe` 的问题——内核提交、回滚与失败清理对共享冲突（错误码 5/32/33）做有界指数退避重试（最长约 8.3 秒），启动时自动清理遗留的 `*.tmp` / `*.tmp.exe` 暂存内核，未备份旧内核时不再误报“已回滚旧版本”，并在启动时把中断提交遗留的 `.bak` 恢复为正式内核。
- **TUN IPv6 接管自动修复（`v2.0.6.15`）**：内置 `nix18/clash-rs v0.14.1.6`（包含 `v0.14.1.5` 全栈性能与内存优化及此前全部修复）。当 TUN 已配置 IPv6 网关但解析出的出口网卡无可用 IPv6 地址时，自动移除 TUN 的 IPv6 接管配置（`gateway-v6`、IPv6 路由、IPv6 DNS 劫持目标以及 TUN DNS/保留 IP），保留 IPv4 TUN、DNS 与路由不变；应用经 TUN 直连 IPv6 站点时快速回退 IPv4，不再出现 `ERR_CONNECTION_CLOSED`。
- **Windows 纯 IPv4 网卡 IPv6 绑定修复（`v2.0.6.14`）**：内置 `nix18/clash-rs v0.14.1.4`，在 Windows 自动检测到无 IPv6 地址的纯 IPv4 网卡时提前返回 `AddrNotAvailable` 而不再调用 `IPV6_UNICAST_IF`，消除直连 IPv6 目标时 Winsock `WSAEINVAL (10022)` 误报的 `bind socket to interface failed` 日志，并让 Happy Eyeballs 正常回退 IPv4。
- **macOS 桌面小组件连接数实时更新（`v2.0.6.13`）**：修复主窗口隐藏至后台时小组件连接数需要打开主界面才更新的问题——后台休眠期间 `/connections` 实时流会暂停，现桌面小组件可见时保持连接流活跃（关闭小组件后仍随休眠暂停），Medium/Large 底部连接数实时刷新。
- **macOS 桌面小组件连接数修复（`v2.0.6.12`）**：修复 macOS 桌面小组件底部一直显示“0 连接”的问题——小组件渲染用 compact 快照遗漏了 `connections` 列表，导致连接计数始终为 0；现保留共享连接快照并补充单元测试。
- **macOS 桌面小组件视觉对齐与 TUN 状态修复（`v2.0.6.11`）**：修复 macOS 桌面小组件点击 TUN 后显示状态不变（实际已开关）的问题——小组件渲染快照遗漏 `metrics` 导致 `effective_tun_active()` 在 macOS 恒判为待授权；同时将 Windows 版桌面小组件的卡片光晕与描边、马卡龙吉祥物、状态胶囊、电源按钮、快捷开关、平滑流量图、节点列表、底部信息与图标控件完整移植到 macOS 原生 CoreGraphics 渲染，统一 Small / Medium / Large 三尺寸视觉与交互区域。
- **授权前节点与小组件主题修复（`v2.0.6.10`）**：修复 macOS 更新重启后未授权管理员权限时，Clash RS 使用独立缓存文件 `work/clash-rs-cache.db` 而 GUI 仅检查 `work/cache.db`，误判内核可读取缓存并跳过 `selected-nodes.json` 回放、导致节点选择恢复默认值的问题——现按内核类型检查对应缓存路径并在缓存不可用时回放已保存选择；同时修复 Windows 桌面小组件在开机静默启动/主窗口隐藏时，首帧系统主题尚未初始化被误判为深色并缓存的问题——启动阶段回退读取 Windows 个性化主题注册表，首帧后持续同步缓存，点击显示主界面后不再出现主题反转。
- **上游同步（`v2.0.6.9`）**：合并上游 `origin/smart_core` 至 `3bb71524`（10 个提交，涵盖 Electron 主进程/渲染层、helper 与语言包：SELinux `bin_t` 标签、Linux 通配 UDP 进程归属、PAC `DIRECT` 回退、单协议代理端口、pt-BR 语言、traffic DB/用量修复等），`rust-version.json` 的 `lastSyncedUpstreamCommit` 同步更新，与 macOS 更新弹窗修复一并发布。
- **定时检查更新与更新日志弹窗（`v2.0.5.15`）**：支持启动检查与后台定时检查（默认 1 小时，可选 6 小时 / 1 天 / 1 周 / 永不），主窗口弹出 GitHub Release 更新日志（支持立即更新、跳过本周期与持久化忽略该版本），并在侧栏 Logo 右侧提供低打扰纯矢量检查更新按钮。
- **Clash RS 内核与特权加固（`v2.0.5.16`–`v2.0.5.22`）**：
  - 自 `v2.0.5.17` 起发行包内置最新 Clash RS（经 `SHA256SUMS` 校验后随 `sidecar/` 打包并签名），自 `v2.0.5.20` 起默认指向衍生仓库 [`nix18/clash-rs`](https://github.com/nix18/clash-rs)（默认分支 `clash-macaron`，四段版本号 `v0.13.0.1`+，合并上游 PR #1908 / #1909 / #1910 / #1911），同时在设置页提供 `Fork (nix18)` / `官方 (oxi-proxy)` 发布源切换（持久化至 `config.yaml` 的 `clashRsSource`），并优化 Clash RS 界面与置灰提示文案。
  - **Clash RS `hosts:` 域名映射与内存占用优化（`v2.0.5.21`–`v2.0.5.22`）**：内置 `nix18/clash-rs` `v0.13.0.3`，完整支持 `hosts:` 域名→域名（CNAME）映射解析（含 EDNS/ECS 与 `checking_disabled` 透传、陈旧反向查找缓存清理、`HTTPS`/`SVCB` 服务记录抑制、`ipv6: false` 下屏蔽映射 `AAAA` 以及非缓存查询统一，修复中转/专线节点回落公网 IP 导致测速高延迟与 `UnrecognisedName` 失败），macOS `/memory` 改为 `ri_phys_footprint` 对齐活动监视器并每 30 秒通过 `malloc_zone_pressure_relief` 归还空闲堆页、共享 `GLOBAL_PKI_VERIFIER`；客户端启动 `clash-rs` 时自动注入 `CLASH_RS_NETSTACK_TCP_BUFFER_BYTES=65536`（内核限制 `16 KiB`–`256 KiB`）与默认 `experimental.anytls-duplex-buffer-size: 65536` / `anytls-relay-buffer-size: 16384`（保留用户显式覆写），显著降低桌面端 TUN + AnyTLS 每连接内存占用。
  - **更新弹窗防溢出与独立窗口（`v2.0.5.17`）**：严格约束更新说明条目与横幅换行，避免横向超出主窗口边界，并支持点击标题栏按钮分离为可调整大小的独立系统窗口（主窗口隐藏至托盘时仍保持活跃渲染）。
  - **Clash RS 切换权限预检与 TUN 待授权提醒（`v2.0.5.18`）**：切换/安装 `clash-rs` 且开启 TUN 时主动请求内核授权，取消时安全保持原内核运行；未授权启动时仅在运行时配置中临时关闭 `tun.enable` 避免崩溃；当 macOS/Windows 配置开启 TUN 但内核待授权时，在主界面顶栏、托盘图标/提示/右键菜单与设置页明确提示「待授权 / 未启动」并提供一键授权入口。
  - **Clash RS macOS IPC 权限修复与 macOS 更新包自动打开（`v2.0.5.19`）**：对齐 `0700` Unix Socket 目录属组为当前用户 `egid` 并仅对 `setuid` 的 `clash-rs` 子进程设置 `umask(0o007)`，解决 `clash-rs` 绑定 Socket 未 `chmod` 导致非 root 界面 `EACCES` 与 10 秒超时回滚问题；补充自定义路径 DoH 兼容提醒（`v2.0.5.20` 起仅对不支持自定义路径 DoH 的旧版/官方构建触发）与超时诊断；macOS 更新包通过三方 SHA-256 与非符号链接目录边界校验后自动通过 `/usr/bin/open` 打开 `.dmg`/`.pkg` 安装包，更新弹窗就绪态可直接点击「打开安装包」。
  - 直连 GitHub 解析最新标签（兼容正式版 `v*` 与 nightly `latest` 标签）并固定拉取 `SHA256SUMS`，内存校验通过后经 `create_new` + `O_NOFOLLOW` 写入临时文件并执行 `-v` 冒烟校验；升级/重装绕过 `POST /upgrade` 统一走校验路径并支持失败回滚。
  - 编译期自动注入 `CLASH_RS_COMPATIBILITY_MODE=1`，移除不支持字段（`tcp-concurrent`、`find-process-mode`、`sniffer`、`dns.use-system-hosts`、`dns.direct-nameserver`），清理零值/空值顶层端口及非 `utun`（macOS）/ `auto-redirect`（Linux）TUN 参数，默认 `mmdb: country.mmdb`，强制 `mcp.enable: false`，无条件规范化 `bind-address`（去方括号、小写 `localhost`、`allow-lan: false` 时回落 `127.0.0.1`），管理模式下端口/TUN 走 `PUT /configs` 全量重载并拦截外部附着 Clash RS 覆写；对非回环 `external-controller` 缺少 `secret` 或 CORS 配置发出启动提示。
  - UI（设置页、规则、代理、连接、命令面板、托盘、顶栏）自动置灰/隐藏不支持项，接管 DNS 时实时拦截 `quic://` 与 `system` 地址并统一 `core_op_busy` 互斥；macOS 显式传入应用图标避免 `eframe 0.31` 覆盖 Dock 图标；特权操作限定应用受控目录（排除 `cwd` 祖先目录与 `PATH`），macOS `setuid` 授权通过清环境 `/usr/bin/perl`（`O_NOFOLLOW | O_NONBLOCK`、`st_nlink == 1`、流式 SHA-256、`fchown`/`fchmod`），Linux `setcap` 与 Windows 防火墙拒绝符号链接并校验受控目录边界及绝对路径。
- **内核更新预检、macOS 授权前节点/配置保留与 OS 进程私有内存对齐（`v2.0.6.1`）**：同步上游 `origin/smart_core` 至 `v2.0.6`；升级 Mihomo（Stable/Alpha/Smart/历史版）与 Clash RS（Fork/官方源）前先校验当前本地版本或 SHA-256，已是最新时直接提示并跳过无谓下载/重启；编译运行时配置默认写入 `profile.store-selected: true`，预防 macOS `setuid root` 内核留存 `root:0600` `work/cache.db` 并维护用户可读写 `selected-nodes.json` 与授权后自动重载修复后的配置文件，确保 macOS 授权前即保留既有节点选择与用户设置；内核内存采样升级为读取托管内核 OS 私有工作集（Windows `K32QueryWorkingSet` 非共享页对齐任务管理器主内存列、macOS `proc_pid_rusage`、Linux `/proc/<pid>/status`），并防止 `/memory` WebSocket 回写闪烁。
- **根治后台休眠 CPU 空转（`v2.0.6.2`）**：修复 Windows 静默启动/最小化/关闭至托盘后 `eframe` 在隐藏 `HWND` 上因 `DeviceEvent::MouseMotion`（初始 `focused_viewport`）或隐藏前遗留的 `1000ms` 定时重绘进入 `ControlFlow::Poll` 持续占满单核（20 核下约 5%）的问题——通过 `EventLoopBuilderExtWindows::with_msg_hook` 过滤隐藏态全局 `WM_INPUT`、将滞后 `Winit::WakeupMsg` 自动配对合并 `WM_PAINT` 并在隐藏/最小化时立即折叠延迟重绘；同步修复 Linux Wayland 隐藏态 `request_repaint_after` 空转风险、全平台静默启动 `.with_active(false)` 避免抢焦，以及 Windows 悬浮胶囊动画零 `UiSnapshot` 深拷贝与 15 FPS 对齐。

---

## 5. 本地构建与 CLI / Local Build & CLI

### 前置条件 / Prerequisites

- **Rust**：`1.80+` (`stable`, `edition = "2021"`)
- **Linux 依赖 (Ubuntu/Debian)**：`pkg-config libgtk-3-dev libayatana-appindicator3-dev libxdo-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev libegl1-mesa-dev libgl1-mesa-dev`
- **Sidecar 与 Geo 资源**：仓库根目录运行 `node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64`（按需替换平台/架构）下载内核与 Geo 数据库到 `resources/sidecar` 和 `resources/files`。

### 编译与测试 / Build & Test

```bash
cd rust-gui
cargo test --workspace
cargo build --release -p cp-app
```

输出二进制为 `rust-gui/target/release/clash-macaron`（Windows 为 `clash-macaron.exe`）。

### 常用 CLI 参数 / CLI Flags

```bash
./target/release/clash-macaron --version
./target/release/clash-macaron --help
./target/release/clash-macaron --check-config
./target/release/clash-macaron --portable --minimized
```

### 构建 Windows NSIS 安装包 / Build Windows NSIS Installer

将 `clash-macaron.exe`、`resources/sidecar/*`、`resources/files/*` 整理至暂存目录后运行 Unicode NSIS (`makensis` v3.x)：

```powershell
makensis /NOCD `
  /DVERSION=2.0.6.2 `
  /DARCH=x64 `
  /DDIST_DIR="C:\path\to\dist-stage" `
  /DOUT_FILE="C:\path\to\clash-macaron-windows-2.0.6.2-x64-setup.exe" `
  rust-gui/installer/clash-party-rust.nsi
```

---

## 6. 上游 `smart_core` 同步与版本管理 / Upstream Sync & Versioning

仓库根目录的 `rust-version.json` 记录当前版本元数据：

```json
{
  "upstreamBase": "2.0.6",
  "forkPatch": 2,
  "releaseVersion": "2.0.6.2",
  "cargoVersion": "2.0.6+2",
  "releaseRepo": "nix18/clash-macaron",
  "lastSyncedUpstreamCommit": "bffdfbc0"
}
```

- **同基线迭代**：上游版本未变时递增 `forkPatch`（如 `2.0.6.2` / `2.0.6+2`）。
- **上游升版**：上游升至新基线时更新 `upstreamBase` 并将 `forkPatch` 重置为 `1`（如 `2.0.6.1` / `2.0.6+1`）。
- **订阅 UA 兼容**：请求头保留上游三段版本前缀 `mihomo.party/v2.0.6 (clash.meta; clash-macaron/2.0.6.2)`。

### 同步流程 / Sync Workflow

1. 预览上游提交差异与字段变更：
   ```bash
   node scripts/sync-upstream.mjs --dry-run
   ```
2. 合并上游并更新版本锁：
   ```bash
   git merge origin/smart_core
   node scripts/sync-upstream.mjs --update-lock
   ```
3. 同基线递增版本号：
   ```bash
   node scripts/rust-version.mjs --bump
   node scripts/rust-version.mjs --check
   ```
4. 本地验证并打标签触发发布流水线：
   ```bash
   pnpm run review
   cargo test --manifest-path rust-gui/Cargo.toml --workspace --locked
   cargo build --manifest-path rust-gui/Cargo.toml --release --locked -p cp-app
   # 如 tag 正文包含 `### Release Notes (English)` 等 Markdown 标题，务必使用 `--cleanup=verbatim` 防止 Git 过滤 `#` 开头行
   git tag -a --cleanup=verbatim v2.0.6.2 -F release-notes.txt
   git push origin rust-native v2.0.6.2
   ```

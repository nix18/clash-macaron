<div align="center">
  <img height="76" src="./images/clash-macaron-icon.png" alt="Clash Macaron">
  <h1>Clash Macaron</h1>
  <p>A pure Rust native desktop client for <a href="https://github.com/MetaCubeX/mihomo">Mihomo</a>, <a href="https://github.com/nix18/clash-rs">Clash RS</a>, and Smart Core, rebuilt from <a href="https://github.com/mihomo-party-org/clash-party">clash-party</a></p>
  <p>
    <a href="./README.md">简体中文</a> ·
    <strong>English</strong> ·
    <a href="./rust-gui/README.md">Architecture &amp; Sync Guide</a>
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
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-en-light.png">
    <img width="94%" src="./images/preview-desktop-en-light.png" alt="Clash Macaron UI Preview">
  </picture>
</p>

## Overview

Clash Macaron is a Rust native desktop rewrite of [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) (default branch `rust-native`), built with `eframe` / `egui` (`glow`) and `tokio`. Dropping Electron, Chromium, and Node.js cuts startup latency and background memory usage while keeping config compatibility with the upstream client.

- **Clash Party config compatibility**: Uses the standard `mihomo-party` data directory (`%APPDATA%\mihomo-party` on Windows, `~/Library/Application Support/mihomo-party` on macOS, `~/.config/mihomo-party` on Linux), preserves unknown upstream YAML fields via `#[serde(flatten)]`, and registers `clash://`, `mihomo://`, and `clash-macaron://` URI handlers.
- **Versioning**: Uses four-part versions `UPSTREAM.N` (e.g. `v2.0.6.2`) to track upstream `smart_core` releases alongside independent Rust-side updates.
- **Android companion**: See [Clash Macaron Android](https://github.com/nix18/clash-macaron-android) for the Android client sharing the same YAML config format.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-pill-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-pill-en-light.png">
    <img width="88%" src="./images/preview-desktop-pill-en-light.png" alt="Floating Traffic Capsule Preview">
  </picture>
</p>

## Desktop Widgets

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-widgets-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-widgets-en-light.png">
    <img width="92%" src="./images/preview-desktop-widgets-en-light.png" alt="Desktop Widgets Preview (Small, Medium, Large)">
  </picture>
</p>

Available since `v2.0.5.7` in `Small (170×170)`, `Medium (364×170)`, and `Large (364×364)` sizes, using two tracks:

- **Built-in Desktop Widget**: Compiled into the Rust binary and ready on macOS, Windows, and Linux without an Apple Developer certificate. On macOS it anchors above desktop icons and beneath regular windows, with drag positioning, lock, Always-on-Top toggle, and independent `1 Hz` updates even when the main window is closed to tray.
- **Native macOS WidgetKit Extension ([`rust-gui/macos-widget/`](./rust-gui/macos-widget/README.md))**: Built with SwiftUI `WidgetKit` and `AppIntents` using only Apple system frameworks (macOS 14+). Reads `widget-snapshot.json` and dispatches silent `clash-macaron://widget/...` commands without stealing focus. Automatically signed and embedded as `ClashMacaronWidget.appex` in CI when `APPLE_SIGNING_IDENTITY` is set.

## Features

### Interface & Controls

- **Light & Dark Themes**: Supports system-following or manual Light/Dark switching, with English and Simplified Chinese localization.
- **Frameless Window & Startup Options**: Opens the main window on launch by default, with optional Silent Start (`--minimized`) to boot into the tray. Supports 8-way edge resizing, topbar dragging, double-click maximize, and toggling back to native OS titlebars.
- **In-Process Floating Traffic Pill (`196×48`) & Sidebar Chart**: Drawn in-process with no external helper binary, showing live up/down speed, proxy status (`SYS` / `TUN` / `DUAL` / `IDLE` / `OFF`), and outbound mode (`Rule` / `Global` / `Direct`). Idles at 0 Hz when there is no traffic.
- **Command Palette (`Ctrl+K` / `Cmd+K`)**: Keyboard fuzzy search for switching proxies, outbound modes, System Proxy/TUN, updates, and data directories.

### Proxies, Routing & Diagnostics

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-topology-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-topology-en-light.png">
    <img width="94%" src="./images/preview-desktop-topology-en-light.png" alt="Live Routing Topology Preview">
  </picture>
</p>

- **Collapsed Groups, Node Locate & Streaming Latency Tests**: Opens with only the first visible group expanded, with a per-group "Locate Current Node" header button that expands and scrolls to the selected node; group delay tests and site connectivity probes stream results as each node completes.
- **5-Tier Live Routing Topology**: Visualizes `Group → Proxy → Rule → Client → Port` chains with hover lineage highlighting, pan/zoom, and tier collapse controls.
- **Route Match Preview & DNS Lookup**: Evaluates `Domain`, `DomainSuffix`, `DomainKeyword`, `DomainWildcard`, `DomainRegex`, `IPCIDR`, `GeoIP` (MaxMind MMDB & MetaDB), `RuleSet`, and `AND`/`OR`/`NOT` rules with deduplicated DNS records.
- **Core Variants & Overrides**: Supports Mihomo Stable / Clash RS / Alpha / Smart (LightGBM), remote/local profiles, YAML overrides, per-profile custom rules, and GeoData updates. Release packages bundle Clash RS from [nix18/clash-rs](https://github.com/nix18/clash-rs) by default (with custom DoH paths, `hosts:` domain CNAME mapping, zero-port fixes, Windows IPv4-only NIC TUN UDP fixes, macOS `phys_footprint` accounting, and tuned low-memory TUN/AnyTLS buffers), and let you switch back to official [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs) releases anytime in Settings.

### Updaters, System Tray & Memory Usage

- **Core Kernel Manager**: Unified 4-channel view (`Clash RS` / `Mihomo Stable` / `Mihomo Alpha` / `Mihomo Smart`, defaulting to `Clash RS` in first position while preserving explicit `core: mihomo` in existing configs) with per-channel version checks (zero cross-tab badge/banner leakage) and automatic newer bundled `sidecar` selection on first launch after an app update (preserving the chosen core variant and any pinned historical version). Supports online `/upgrade` and historical `MetaCubeX/mihomo` tags, plus Clash RS switching between `nix18/clash-rs` (default, with custom DoH path, zero-port, Windows IPv4-only TUN UDP/IPv6 fixes, `/providers/proxies` snapshot deduplication, Windows private commit memory accounting, and startup TUN network-watch verification patches) and official `oxi-proxy/clash-rs` with full historical release picker for both repositories (direct GitHub `SHA256SUMS` / release asset digest verification + `-v` smoke test and automatic rollback on failure).
- **App Self-Updater**: Checks `latest-rust.yml` from `nix18/clash-macaron` on startup and on a configurable schedule (hourly by default, or every 6h / daily / weekly / never), with a subtle sidebar update button beside the logo and a release notes dialog (strictly wrapped to window bounds with pop-out independent window support, offering **Update Now** / **Skip** / **Ignore Version**). Supports proxy/mirror fallback and triple hash verification (local digest, manifest, and `.sha256`); Windows installer builds support silent NSIS upgrade and relaunch.
- **macOS Update Dialog Sizing Fix (`v2.0.6.8`)**: Fixes the compressed update modal when waking from the macOS tray/background hibernation: the root frame could briefly render while the main window was still shrunk to 64x64, locking the egui `Area` card width to the collapsed first-frame size. The modal now defers layout whenever the usable area is below 320x240 (including the shrink-restore frame and an undersized window after restore timeout) until a window resize event arrives, and explicitly allocates the target card width on every frame for both the embedded modal and embedded fallback so it expands back to full width from a compact frame, while keeping the detached update window and existing controls unchanged.
- **Boot Tray Self-Healing, Close-to-Tray Guard, Authoritative Node Persistence & `v0.14.1.11` Integration (`v2.0.6.19`)**: Fixes clicking the main window close (`X`) button exiting the entire app after Windows boot or busy-Explorer launches: `win32_tray_runner` now performs fast startup retries, allows Explorer's `TaskbarCreated` broadcast through UIPI when elevated (`ChangeWindowMessageFilterEx`), retries attachment with bounded exponential backoff while sharing a live `AtomicBool` availability flag (degrading cleanly on genuinely taskbar-less shells and recovering on `TaskbarCreated`), and `ClashPartyNativeApp::update()` now intercepts `close_requested()` with `ViewportCommand::CancelClose` before any hibernation or wake early-return branch. Fixes switched proxy nodes reverting after restart/reload (due to Clash RS's 10s deferred cache flush + Windows process termination + stale `clash-rs-cache.db` suppressing replay): managed startups, full reloads (TUN toggles / upgrades), and `DelayedInitialRefresh` now always replay mismatched `Selector` groups from atomic `selected-nodes.json`, seed only absent groups (preserving unhydrated provider targets), capture converged external dashboard switches, and guard async `AutoSelectFastest` writes with `(profile_key, selection_generation)`. Bundles `nix18/clash-rs v0.14.1.11` by default (including the `v0.14.1.10` Windows 15.6ms QUIC BBRv3 pacer fix and `v0.14.1.11` AnyTLS aged-session heartbeat recovery, slow-origin survival, network-switch pool invalidation, tightened `20s/5s/4` + `35s` outbound TCP timeouts, RFC 8305 streaming dual-stack `DirectConnector` DNS, and per-node isolated TLS 1.3 PSK resumption caches).
- **Automatic Historical Update Cleanup, QUIC BBRv3 Presets & `v0.14.1.9` Integration (`v2.0.6.18`)**: Automatically cleans up superseded and already-installed `clash-macaron-*` / legacy `clash-party-rust-*` packages (plus `.sha256` sidecars and abandoned `.part` staging files) inside `<data_dir>/updates/` on startup (with bounded 9.5s Windows sharing-violation retries, strict symlink/NTFS-junction refusal, and preservation of newer uninstalled packages and unrelated user files) as well as immediately after verified update downloads (with mutex-guarded protection for active `.part` downloads); bundles `nix18/clash-rs v0.14.1.9` (synced to upstream `master` `5ff9d038`, upgrading both TUIC v5 and Hysteria2 non-Brutal fallback to BBRv3 with `bbr3-adaptive` AutoRTT12 + adaptive reordering threshold, `bbr3-low-latency`, and `bbr3-high-hop` presets) and adds a 4-mode QUIC BBRv3 preset selector with live hot-reload in the Clash RS Settings panel (keeping `Standard` zero-overhead and 100% compatible with official builds).
- **Default Clash RS Core, Upstream Sync & `v0.14.1.8` Integration (`v2.0.6.17`)**: Makes `Clash RS` the default core and moves it to first position in the 4-channel Core Manager (existing configs with explicit `core: mihomo` remain unchanged); merges upstream `origin/smart_core` through `179eed9c` (14 commits covering MCP UI/validation, portable PowerShell & logon duplicate-instance prevention, empty `profile.yaml` entries, custom import metadata headers, and Mihomo fixed-selection delay tests), ports null-entry tolerance to Rust `ProfileConfig.items`, bundles `nix18/clash-rs v0.14.1.8` (synced to upstream `master` `ada20659` + Rust `1.101.0`, including `LazyReadAhead` `poll_write_vectored` upload restoration, isolated resumption-disabled ShadowTLS config, zero-allocation GeoSite wire validation, Windows dual-stack/ShadowQUIC bind hardening, and TUN IPv4-only auto-disable edge fixes), and adds automatic `experimental.tun-tcp-buffer-size: 65536` injection (preserving user overrides) matching upstream `#2004`.
- **Windows Core Update File-Lock Retry (`v2.0.6.16`)**: Fixes intermittent "file in use" failures when updating the core in-app on Windows (which also left `cores\*.tmp.exe` behind). Core commit, rollback, and failure cleanup now retry transient sharing violations (error codes 5/32/33) with bounded exponential backoff (about 8.3s max), startup cleanup removes orphaned `*.tmp` / `*.tmp.exe` staged cores, failures without a previous core no longer claim a rollback happened, and an interrupted commit leaves its `.bak` restored as the live core on next startup.
- **TUN IPv6 Takeover Auto-Fix (`v2.0.6.15`)**: Bundles `nix18/clash-rs v0.14.1.6` (including the `v0.14.1.5` full-stack performance and memory optimization pack and all previous fixes). When TUN is enabled with an IPv6 gateway but the resolved outbound interface has no usable IPv6 address (for example, a Windows Ethernet adapter with IPv6 disabled), TUN IPv6 capture is removed automatically (`gateway-v6`, IPv6 routes, IPv6 DNS hijack targets, and TUN DNS/reserved IPs) while IPv4 TUN, DNS, and routing remain unchanged; direct domestic IPv6 sites in Chrome no longer fail with `ERR_CONNECTION_CLOSED` after TUN locally accepts the connection, and fall back to IPv4 quickly.
- **Windows IPv4-only Interface IPv6 Bind Fix (`v2.0.6.14`)**: Bundles `nix18/clash-rs v0.14.1.4`; on Windows, interfaces without an IPv6 address now return `AddrNotAvailable` before calling `IPV6_UNICAST_IF`, eliminating misleading Winsock `WSAEINVAL (10022)` `bind socket to interface failed` logs for IPv6 destinations and letting Happy Eyeballs fall back to IPv4 cleanly.
- **macOS Desktop Widget Live Connection Count (`v2.0.6.13`)**: Fixes the widget connection count only updating after opening the main window: the `/connections` realtime stream was paused while the UI hibernated; it now stays active while the desktop widget is visible (and still pauses when the widget is hidden), keeping the Medium/Large footer connection count live.
- **macOS Desktop Widget Connection Count Fix (`v2.0.6.12`)**: Fixes the macOS desktop widget footer always showing `0 connections`: the compact render snapshot omitted the `connections` list, so the count stayed at zero; the shared connection snapshot is now preserved and covered by a unit test.
- **macOS Desktop Widget Visual Parity & TUN State Fix (`v2.0.6.11`)**: Fixes the macOS desktop widget TUN chip not reflecting the actual toggled state: the compact render snapshot dropped `metrics`, so `effective_tun_active()` always looked pending-authorization on macOS. Also ports the Windows widget visuals to macOS native CoreGraphics rendering, including the glowing card shell, macaron mascot badge, status dot pills, power button, quick-toggle chips, smoothed traffic sparkline, node switcher list, footer info and icon controls across all three sizes.
- **Pre-Auth Selection & Desktop Widget Theme Fixes (`v2.0.6.10`)**: Fixes macOS node selections resetting to defaults after an update/restart before admin authorization: Clash RS stores its profile cache in `work/clash-rs-cache.db` while the GUI only checked `work/cache.db`, wrongly skipping `selected-nodes.json` replay and leaving selections at defaults; cache checks now follow the selected core variant and replay saved selections when that cache is unavailable. Also fixes the Windows desktop widget occasionally starting in dark mode after boot/silent startup: the pre-first-frame system theme was unknown and treated as dark, then cached while the main window stayed hidden; startup now falls back to the Windows personalization registry and keeps the theme cache updated after the first frame, so showing the main window no longer flips the theme.
- **Upstream Sync (`v2.0.6.9`)**: Merged upstream `origin/smart_core` through `3bb71524` (10 commits: SELinux helper binary `bin_t` xattr labeling with FD-based atomic replacement, Linux wildcard-binding UDP socket owner resolution, PAC `DIRECT` fallback when all local proxy ports are disabled, single-protocol/missing proxy port cleanup, pt-BR locale, traffic database worker-exit handling and preserving unflushed usage on core counter reset, keeping `disableTray` when restoring the tray after a floating-window failure, and avoiding theme flash on background color changes) and updated `lastSyncedUpstreamCommit` in `rust-version.json`.
- **Native Tray, Idle Trimming & Boot Network Readiness**: Windows builds create and destroy native Win32 `HMENU` popup menus on demand; macOS ships a Retina `iconTemplate.png`, hooks Dock reopen (`applicationShouldHandleReopen:hasVisibleWindows:`), and verifies physical default-route readiness via zero-subprocess `sysctl(PF_ROUTE)` on login auto-start with one-shot automatic TUN reload once networking comes up; includes Launch at Login (Windows Task Scheduler / Registry, macOS `LaunchAgents`, Linux XDG `autostart`). Core view refreshes skip `/providers/proxies` entirely when the compiled profile has no external `proxy-providers` (and otherwise fetch it at most once with streaming deserialization), inject compact desktop Clash RS buffers (`32 KiB` pooled TCP relay / `64 KiB` AnyTLS / `64 KiB` TUN), and pause heavy polling when hidden to keep idle RAM around `4–6 MB`.
- **GUI Memory & Hibernation Optimizations (`v2.0.6.7`)**: On Windows with `releaseWindowOnClose` enabled, minimizing the main window now enters the same full hibernation as close-to-tray (swaps to the tiny built-in font to free the CJK glyph atlas (16–64 MiB), clears view caches and YAML preview drafts, and runs delayed working-set trims via hidden `WM_PAINT` pulses, restoring system fonts automatically on restore). Working-set trims now call `HeapCompact` first to merge free NT heap blocks and return committed pages; realtime log/connection/traffic/memory repaint notifications are coalesced to at most 5 Hz with a trailing notify, cutting idle CPU and per-frame heap churn. Bundles `nix18/clash-rs v0.14.1.4` (lazy health-check passes schedule the next check from completion time, wake an active timer at `touch` expiry, and skip IPv6 interface binding on Windows IPv4-only NICs).

## Downloads

Prebuilt packages (with `.sha256` checksums and `latest-rust.yml`) are available on [GitHub Releases](https://github.com/nix18/clash-macaron/releases/latest):

| Platform    | Architectures                          | Formats                                                                                                                    |
| ----------- | -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| **Windows** | `x64`, `arm64`, `ia32`                 | NSIS Installer (`clash-macaron-windows-*-setup.exe`), Portable 7z (`clash-macaron-windows-*-portable.7z`)                  |
| **macOS**   | `arm64` (Apple Silicon), `x64` (Intel) | Disk Image (`clash-macaron-macos-*.dmg`, containing `Clash Macaron.app`), App Archive (`clash-macaron-macos-*.app.tar.gz`) |
| **Linux**   | `amd64`, `arm64`                       | `clash-macaron-linux-*.deb`, `.rpm`, `.pkg.tar.zst`, `.tar.gz`                                                             |

> Default install paths are `Program Files\Clash Macaron` (Windows), `/Applications/Clash Macaron.app` (macOS), and `/opt/clash-macaron` (Linux), keeping existing Electron Clash Party installations untouched while sharing the same config directory.

## Building From Source

```bash
# 1. Fetch Mihomo sidecar binaries & Geo databases
node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64

# 2. Run tests and build release binary
cd rust-gui
cargo test --workspace --locked
cargo build --release --locked -p cp-app
```

See [rust-gui/README.md](./rust-gui/README.md) for crate layout, CLI options, and upstream sync workflow.

## Credits & License

- Upstream project: [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party)
- Proxy cores: [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo), [nix18/clash-rs](https://github.com/nix18/clash-rs) (forked from [oxi-proxy/clash-rs](https://github.com/oxi-proxy/clash-rs))
- License: [GPL-3.0-only](./LICENSE)

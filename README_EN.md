<div align="center">
  <img height="52" src="./images/icon-white.png#gh-dark-mode-only" alt="Clash Party">
  <img height="52" src="./images/icon-black.png#gh-light-mode-only" alt="Clash Party">
  <h1>Clash Party · Rust Native</h1>
  <p>A lightweight, native Rust desktop GUI for <a href="https://github.com/MetaCubeX/mihomo">Mihomo</a> &amp; Smart Core</p>
  <p>
    <a href="./README.md">简体中文</a> ·
    <strong>English</strong> ·
    <a href="./rust-gui/README.md">Architecture &amp; Sync Guide</a>
  </p>
  <p>
    <a href="https://github.com/nix18/clash-party/releases/latest">
      <img src="https://img.shields.io/github/v/release/nix18/clash-party?label=Release&color=4A4560" alt="Latest Release">
    </a>
    <a href="https://github.com/nix18/clash-party/actions/workflows/ci-rust.yml">
      <img src="https://img.shields.io/github/actions/workflow/status/nix18/clash-party/ci-rust.yml?branch=rust-native&label=CI%20Rust&color=238566" alt="CI Rust">
    </a>
    <a href="./LICENSE">
      <img src="https://img.shields.io/github/license/nix18/clash-party?color=2F6FA8" alt="GPL-3.0">
    </a>
  </p>
</div>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/macaron-hero-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="./images/macaron-hero-light.svg">
    <img width="94%" src="./images/macaron-hero-light.svg" alt="Clash Party Rust Native — Vanilla Oat Patisserie & Midnight Cocoa Preview">
  </picture>
</p>

## Overview

Clash Party Rust Native is a pure Rust desktop re-architecture of [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) built with `eframe` / `egui` (`glow`) and `tokio`. By removing Chromium and Node.js completely, it delivers instant native startup, ultra-low background RAM usage, and full lossless compatibility with upstream configurations.

- **Four-Part Versioning**: Tracks upstream releases as `UPSTREAM.N` (for example `v2.0.5.6`), enabling clean upstream `smart_core` merges alongside rapid Rust-native iterations.
- **Zero-Migration Config Interop**: Reads and writes the standard `%APPDATA%\mihomo-party` (Windows), `~/Library/Application Support/mihomo-party` (macOS), and `~/.config/mihomo-party` (Linux) directories while preserving unknown upstream YAML keys losslessly via `#[serde(flatten)]`.

<p align="center">
  <img width="88%" src="./images/macaron-pill-preview.svg" alt="Macaron Floating Capsule & Resource Footprint">
</p>

## Highlights

### Visual Craft & Interaction

- **Eye-Friendly Soft Macaron Themes (Vanilla Oat Patisserie & Midnight Cocoa)**: Built on the 60-30-10 soft pastel rule with warm oat-cream (`#F7F3EC`) and milk-foam (`#FCF9F4`, zero pure-white glare) surfaces in Light mode, anti-halation Midnight Cocoa (`#1F1C22`) with desaturated glowing accents in Dark mode (WCAG AA throughout), plus dismissible (`×`) hover-paused auto-closing inline notice banners, wavy dividers, and crisp vector icons.
- **Frameless Native Window Chrome**: Hides the native OS titlebar by default with 8-way edge resizing, draggable topbar/sidebar, double-click maximize, Windows 11 rounded corners, and custom Minimize/Maximize/Close-to-Tray controls (native OS decorations remain toggleable in Settings).
- **Compact Macaron Floating Capsule (`196 × 48 px`) & Sidebar Traffic Sparkline**: Rendered in-process with zero external helper binaries; features a traffic-reactive rotating mascot medallion (strictly 0 Hz at rest), live speeds, and a crisp two-row proxy status badge (`SYS` / `TUN` / `DUAL` / `IDLE` / `OFF` + `Rule` / `Global` / `Direct`), paired with a live dual-series mini traffic chart in the bottom-left sidebar.
- **Global Command Palette (`Ctrl+K` / `Cmd+K`)**: Instant keyboard access to proxies, outbound modes, System Proxy/TUN toggles, core version checks, app updates, and directory shortcuts.

### Proxies, Routing & Diagnostics

- **Default-Collapsed Proxy Groups & Streaming Latency**: Starts cleanly with only the first visible group expanded; batch proxy tests and website probes stream results in real time as each target completes.
- **5-Tier GPU Bezier Routing Topology**: Real-time visualization of `Group → Proxy → Rule → Client → Port` chains with hover lineage highlighting, smooth panning, and tier collapse controls.
- **Accurate Route Match Preview & DNS Resolution**: Evaluates Mihomo rules including `Domain`, `DomainSuffix`, `DomainKeyword`, `DomainWildcard`, `DomainRegex`, `IPCIDR`, `GeoIP` (pure-Rust MaxMind MMDB & MetaCubeX MetaDB reader), `RuleSet`, and composite `AND`/`OR`/`NOT` logic with deduplicated collapsible DNS chips.
- **Smart Core & Full Override Suite**: First-class Mihomo Stable / Alpha / Smart (LightGBM) switching, remote & local profiles, YAML overrides, per-profile custom rules, and GeoData updates.

### Updaters, Native Tray & Memory Efficiency

- **Mihomo Kernel Upgrade & Tag Selector**: Check Stable / Alpha / Smart versions, run online `/upgrade` on the active core, or fetch `MetaCubeX/mihomo` tags to download, smoke-test (`-v`), and atomically switch `mihomo-specific` with automatic `.bak` rollback.
- **Built-in App Self-Updater (`nix18/clash-party`)**: Automatic or manual checks against `latest-rust.yml` with local proxy and GitHub mirror fallback, mandatory **triple SHA-256 verification** (`computed == manifest == .sha256`), and silent Windows NSIS upgrade + relaunch (`/S --updated --force-run`).
- **Cross-Platform Native Tray, macOS Dock Reopen, Launch at Login & Hibernation Trim**: Eliminates persistent `muda` menus on Windows in favor of on-demand Win32 `CreatePopupMenu` + `TPM_RETURNCMD` + `DestroyMenu` (zero 16-bit ID overflow, zero idle menu memory); ships a crisp `36×36` Retina `iconTemplate.png` status bar icon and native `applicationShouldHandleReopen:hasVisibleWindows:` Dock-reopen hook on macOS; includes cross-platform Launch at Login (Windows Task Scheduler + HKCU fallback, macOS `LaunchAgents`, Linux XDG `autostart`); and pairs hibernation WS/RSS throttling with delayed post-hide working-set trimming (~`4–6 MB` idle in tray).

## Downloads & Platform Matrix

Prebuilt packages (all accompanied by `.sha256` checksums and `latest-rust.yml`) are published on [GitHub Releases](https://github.com/nix18/clash-party/releases/latest):

| Platform    | Architectures                          | Formats                                                       |
| ----------- | -------------------------------------- | ------------------------------------------------------------- |
| **Windows** | `x64`, `arm64`, `ia32`                 | NSIS Installer (`-setup.exe`), Portable Zip (`-portable.zip`) |
| **macOS**   | `arm64` (Apple Silicon), `x64` (Intel) | `.dmg`, `.app.tar.gz`                                         |
| **Linux**   | `amd64`, `arm64`                       | `.deb`, `.rpm`, `.pkg.tar.zst`, `.tar.gz`                     |

## Building From Source

```bash
# 1. Fetch Mihomo sidecar binaries & Geo databases for your platform
node scripts/prepare-rust-sidecar.mjs --platform win32 --arch x64

# 2. Run workspace tests and build optimized release binary
cd rust-gui
cargo test --workspace --locked
cargo build --release --locked -p cp-app
```

See [rust-gui/README.md](./rust-gui/README.md) for crate architecture, CLI flags, and upstream synchronization instructions.

## Credits & License

- Upstream project: [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party)
- Proxy core: [MetaCubeX/mihomo](https://github.com/MetaCubeX/mihomo)
- License: [GPL-3.0-only](./LICENSE)

<div align="center">
  <img height="76" src="./images/clash-macaron-icon.png" alt="Clash Macaron">
  <h1>Clash Macaron</h1>
  <p>A pure Rust native desktop client for <a href="https://github.com/MetaCubeX/mihomo">Mihomo</a> &amp; Smart Core with soft Macaron aesthetics — rebuilt from <a href="https://github.com/mihomo-party-org/clash-party">mihomo-party-org/clash-party</a></p>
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
    <img width="94%" src="./images/preview-desktop-en-light.png" alt="Clash Macaron — Real Vanilla Oat Patisserie & Midnight Cocoa UI Preview">
  </picture>
</p>

## Overview

**Clash Macaron** is a pure Rust native desktop rebuild of [mihomo-party-org/clash-party](https://github.com/mihomo-party-org/clash-party) with eye-friendly soft Macaron aesthetics, built on `eframe` / `egui` (`glow`) and `tokio`. By removing Chromium and Node.js completely, it delivers instant native startup, ultra-low background RAM usage, and **100% lossless compatibility with Clash Party configuration directories and YAML formats**.

- **Four-Part Versioning**: Tracks upstream releases as `UPSTREAM.N` (currently `v2.0.5.10`), enabling clean upstream `smart_core` merges alongside rapid Rust-native iterations.
- **Unified Cross-Platform Ecosystem**: Shares a unified brand icon, Soft Macaron 60-30-10 design language, and lossless YAML compatibility with [Clash Macaron Android](https://github.com/nix18/clash-macaron-android).
- **100% Lossless Clash Party Config Interop**: Reads and writes the standard `%APPDATA%\mihomo-party` (Windows), `~/Library/Application Support/mihomo-party` (macOS), and `~/.config/mihomo-party` (Linux) directories while preserving all unknown upstream YAML keys losslessly via `#[serde(flatten)]` and registering `clash://`, `mihomo://`, and `clash-macaron://` URI handlers.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-pill-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-pill-en-light.png">
    <img width="88%" src="./images/preview-desktop-pill-en-light.png" alt="Clash Macaron Floating Capsule Real UI Preview">
  </picture>
</p>

## Desktop Widgets (Shadowrocket × Macaron Style)

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-widgets-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-widgets-en-light.png">
    <img width="92%" src="./images/preview-desktop-widgets-en-light.png" alt="Clash Macaron — Real Shadowrocket × Macaron Desktop Widgets (Small, Medium, Large)">
  </picture>
</p>

Starting with `v2.0.5.7`, Clash Macaron ships a **dual-track desktop widget architecture** combining Shadowrocket-inspired tactile proxy controls with Vanilla Oat Light & Midnight Cocoa Dark aesthetics across `Small (170×170)`, `Medium (364×170)`, and `Large (364×364)` layouts:

- **Track 1 — Zero-Certificate Desktop Wallpaper-Layer Macaron Widget**: Built directly into the pure Rust binary and ready out of the box with zero Apple Developer certificate requirements (also reusable on Windows & Linux). On macOS, it anchors cleanly **above desktop wallpaper icons and beneath normal windows**, supporting free drag positioning, position lock, and instant **Desktop Layer / Always-on-Top** switching while staying alive independently at `1 Hz` even after closing the main GUI window to the tray.
- **Track 2 — Native Apple SwiftUI `WidgetKit` + `AppIntents` Extension ([`rust-gui/macos-widget/`](./rust-gui/macos-widget/README.md))**: Zero external Swift Package dependencies targeting macOS 14+ Notification Center & Desktop Widget Gallery, synchronized atomically via `widget-snapshot.json` and dispatching silent, non-focus-stealing `clash-macaron://widget/...` commands for proxy toggles, System Proxy/TUN chips, outbound mode switching, quick node selection, and one-tap group latency probes (automatically signed and embedded as `ClashMacaronWidget.appex` in CI whenever `APPLE_SIGNING_IDENTITY` is configured).

## Highlights

### Visual Craft & Interaction

- **Eye-Friendly Soft Macaron Themes (Vanilla Oat Patisserie & Midnight Cocoa)**: Built on the 60-30-10 soft pastel rule with warm oat-cream (`#F7F3EC`) and milk-foam (`#FCF9F4`, zero pure-white glare) surfaces in Light mode, anti-halation Midnight Cocoa (`#1F1C22`) with desaturated glowing accents in Dark mode (WCAG AA throughout), plus dismissible (`×`) hover-paused auto-closing inline notice banners, wavy dividers, and crisp vector icons.
- **Frameless Native Window Chrome & GUI-First Startup**: Opens the main GUI window directly on launch by default, while supporting configurable Silent Start in Settings (or `--minimized`) to boot straight to the system tray; hides native OS titlebars by default with 8-way edge resizing, draggable topbar/sidebar, double-click maximize, Windows 11 rounded corners, and custom Minimize/Maximize/Close-to-Tray controls (native OS decorations remain toggleable in Settings).
- **Compact Macaron Floating Capsule (`196 × 48 px`) & Bottom-Left Sidebar Traffic Sparkline**: Rendered in-process with zero external helper binaries; features a traffic-reactive rotating mascot medallion (strictly 0 Hz at rest), live speeds, and a crisp two-row proxy status badge (`SYS` / `TUN` / `DUAL` / `IDLE` / `OFF` + `Rule` / `Global` / `Direct`), paired with a live dual-series mini traffic chart embedded in the bottom-left sidebar.
- **Global Command Palette (`Ctrl+K` / `Cmd+K`)**: Instant keyboard access to proxies, outbound modes, System Proxy/TUN toggles, core version checks, app updates, and directory shortcuts.

### Proxies, Routing & Diagnostics

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./images/preview-desktop-topology-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="./images/preview-desktop-topology-en-light.png">
    <img width="94%" src="./images/preview-desktop-topology-en-light.png" alt="Clash Macaron — Real 5-Tier GPU Bezier Routing Topology Preview">
  </picture>
</p>

- **Default-Collapsed Proxy Groups & Streaming Latency**: Starts cleanly with only the first visible group expanded; batch proxy tests and website probes stream results in real time as each target completes.
- **5-Tier GPU Bezier Routing Topology**: Real-time visualization of `Group → Proxy → Rule → Client → Port` chains with hover lineage highlighting, smooth panning, and tier collapse controls.
- **Accurate Route Match Preview & DNS Resolution**: Evaluates Mihomo rules including `Domain`, `DomainSuffix`, `DomainKeyword`, `DomainWildcard`, `DomainRegex`, `IPCIDR`, `GeoIP` (pure-Rust MaxMind MMDB & MetaCubeX MetaDB reader), `RuleSet`, and composite `AND`/`OR`/`NOT` logic with deduplicated collapsible DNS chips.
- **Smart Core & Full Override Suite**: First-class Mihomo Stable / Alpha / Smart (LightGBM) switching, remote & local profiles, YAML overrides, per-profile custom rules, and GeoData updates.

### Updaters, Native Tray & Memory Efficiency

- **State-Driven Core Management & Mihomo Kernel Updater**: Coordinates Mihomo daemon startup, hot core switching, and recovery through a unified state-driven lifecycle; checks Stable / Alpha / Smart versions, runs online `/upgrade` on the active core, or fetches `MetaCubeX/mihomo` tags to download, smoke-test (`-v`), and atomically switch `mihomo-specific` with automatic `.bak` rollback.
- **Built-in App Self-Updater (`nix18/clash-macaron`)**: Automatic or manual checks against `latest-rust.yml` (preserving the manifest filename for seamless upgrades from earlier builds) with local proxy and GitHub mirror fallback, mandatory **triple SHA-256 verification** (`computed == manifest == .sha256`), and silent Windows NSIS upgrade + relaunch (`/S --updated --force-run`).
- **Cross-Platform Native Tray, macOS Dock Reopen, Launch at Login & Hibernation Trim**: Eliminates persistent `muda` menus on Windows in favor of on-demand Win32 `CreatePopupMenu` + `TPM_RETURNCMD` + `DestroyMenu` (zero 16-bit ID overflow, zero idle menu memory); ships a crisp `36×36` Retina `iconTemplate.png` status bar icon and native `applicationShouldHandleReopen:hasVisibleWindows:` Dock-reopen hook on macOS; includes cross-platform Launch at Login (Windows Task Scheduler + HKCU fallback, macOS `LaunchAgents`, Linux XDG `autostart`); and pairs hibernation WS/RSS throttling with delayed post-hide working-set trimming (~`4–6 MB` idle in tray).

## Downloads & Platform Matrix

Prebuilt packages (all accompanied by `.sha256` checksums and `latest-rust.yml`) are published on [GitHub Releases](https://github.com/nix18/clash-macaron/releases/latest):

| Platform    | Architectures                          | Formats                                                                                                                    |
| ----------- | -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| **Windows** | `x64`, `arm64`, `ia32`                 | NSIS Installer (`clash-macaron-windows-*-setup.exe`), Portable 7z (`clash-macaron-windows-*-portable.7z`)                  |
| **macOS**   | `arm64` (Apple Silicon), `x64` (Intel) | Disk Image (`clash-macaron-macos-*.dmg`, containing `Clash Macaron.app`), App Archive (`clash-macaron-macos-*.app.tar.gz`) |
| **Linux**   | `amd64`, `arm64`                       | `clash-macaron-linux-*.deb`, `.rpm`, `.pkg.tar.zst`, `.tar.gz`                                                             |

> The Windows installer defaults to `Program Files\Clash Macaron` (macOS: `/Applications/Clash Macaron.app`, Linux: `/opt/clash-macaron`), keeping upstream Electron Clash Party installations untouched while sharing `%APPDATA%\mihomo-party` / `~/Library/Application Support/mihomo-party` / `~/.config/mihomo-party` seamlessly.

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

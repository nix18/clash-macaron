# Clash Macaron — macOS Desktop Widget & Native WidgetKit Extension

> Shadowrocket-inspired Macaron desktop widget architecture for **Clash Macaron (`v2.0.5.7+`)** — combining a **zero-certificate, out-of-the-box macOS desktop wallpaper-layer widget (Track 1)** with a **native Apple SwiftUI `WidgetKit` + `AppIntents` extension (Track 2)** for signed Apple Developer builds.

---

## Dual-Track Architecture

### Track 1 — Zero-Certificate Desktop Wallpaper-Layer Widget (Enabled by Default)

- **Built directly into the pure Rust `clash-macaron` binary** — works immediately on macOS (Apple Silicon & Intel), Windows, and Linux without an Apple Developer certificate or provisioning profile.
- On macOS, anchors cleanly to the **desktop wallpaper icon layer** (above desktop icons, below normal application windows) with one-click toggle between **Desktop Layer** and **Always-on-Top**, free drag positioning, position lock, and **Small / Medium / Large** Shadowrocket × Macaron presets.
- Stays alive at a gentle 1 Hz telemetry cadence even after closing the main GUI window to the menu bar tray.

### Track 2 — Native Apple SwiftUI `WidgetKit` + `AppIntents` Extension (`rust-gui/macos-widget/`)

- Appears natively inside **macOS Notification Center & Desktop Widget Gallery** (macOS 14 Sonoma+) with interactive `AppIntents` buttons that **never steal window focus** (`NSWorkspace.OpenConfiguration` with `activates = false`, `hides = true`).
- Zero third-party Swift Package dependencies — built solely on Apple system frameworks (`Foundation`, `SwiftUI`, `WidgetKit`, `AppIntents`, `AppKit`).
- Supports `.systemSmall`, `.systemMedium`, and `.systemLarge` sizes with automatic Vanilla Oat Patisserie (Light) & Midnight Cocoa (Dark) theme adaptation and Chinese/English copy driven by `widget-snapshot.json`.

---

## Data & Command Bridge

1. **Snapshot Push (`Rust -> WidgetKit`)**:
   - `cp-core` atomically writes `widget-snapshot.json` (camelCase JSON schema matching `Sources/WidgetSnapshot.swift`) into:
     1. App Group container: `~/Library/Group Containers/<APP_GROUP_ID>/widget-snapshot.json` (default `group.org.nix18.clash-macaron`)
     2. Non-sandbox fallback: `~/Library/Application Support/mihomo-party/widget-snapshot.json`
2. **Silent Command Dispatch (`WidgetKit AppIntents -> Rust`)**:
   - Registered under `CFBundleURLSchemes` (`clash-macaron://`) in `Clash Macaron.app/Contents/Info.plist`:
     - `clash-macaron://widget/toggle-primary` — Toggle primary proxy guard
     - `clash-macaron://widget/toggle-sysproxy` — Toggle macOS System Proxy
     - `clash-macaron://widget/toggle-tun` — Toggle TUN interface
     - `clash-macaron://widget/mode?value=<rule|global|direct>` — Switch outbound mode
     - `clash-macaron://widget/select?group=<enc>&proxy=<enc>` — Switch proxy node
     - `clash-macaron://widget/test-delay?group=<enc>` — Trigger streaming group latency probe
     - `clash-macaron://widget/open` — Bring main window to foreground

---

## CI Secrets & Local Build Commands

### Zero-Certificate Typecheck (Runs Automatically in CI on Every Release)

Verify all SwiftUI / WidgetKit / AppIntents sources against the macOS 14+ SDK without any signing certificate:

```bash
bash rust-gui/macos-widget/build-widget-extension.sh --typecheck-only --arch arm64
bash rust-gui/macos-widget/build-widget-extension.sh --typecheck-only --arch x86_64
```

### Signed Release Build (Embedding `ClashMacaronWidget.appex`)

To enable native Notification Center / Desktop Widget Gallery registration in GitHub Actions (`.github/workflows/release-rust.yml`), configure the optional repository secrets:

| Secret Name              | Required | Description                                                                                                                                                                                                            |
| :----------------------- | :------: | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `APPLE_SIGNING_IDENTITY` | Optional | Developer ID Application or Apple Development signing identity (e.g. `Developer ID Application: Your Name (TEAMID)`). When omitted, CI skips `.appex` embedding and uses ad-hoc signing so public builds remain green. |
| `APPLE_APP_GROUP`        | Optional | Shared App Group identifier matching your Apple Developer provisioning setup (defaults to `group.org.nix18.clash-macaron`).                                                                                            |

Local signed build against an assembled `Clash Macaron.app`:

```bash
bash rust-gui/macos-widget/build-widget-extension.sh \
  --app-dir "dist/stage-macos-arm64/Clash Macaron.app" \
  --arch arm64 \
  --version "2.0.5.7" \
  --signing-identity "Developer ID Application: Your Name (TEAMID)" \
  --app-group "group.org.nix18.clash-macaron"
```

---

## Directory Layout

```text
rust-gui/macos-widget/
├── Sources/
│   ├── WidgetSnapshot.swift          # Exact camelCase Codable schema + App Group / fallback loader
│   ├── MacaronWidgetTheme.swift      # Vanilla Oat Light & Midnight Cocoa Dark adaptive palette
│   ├── WidgetIntents.swift           # macOS 14+ AppIntents -> clash-macaron://widget/... silent dispatcher
│   └── ClashMacaronWidget.swift      # @main WidgetBundle + Small / Medium / Large SwiftUI views
├── Info.plist                        # com.apple.widgetkit-extension bundle template
├── ClashMacaronWidget.entitlements   # App Sandbox + App Group container entitlement
├── ClashMacaronApp.entitlements      # Host app App Group entitlement (non-sandboxed for Mihomo/TUN)
├── build-widget-extension.sh         # Zero-cert --typecheck-only & full signed .appex assembler
└── README.md                         # Architecture & signing guide
```

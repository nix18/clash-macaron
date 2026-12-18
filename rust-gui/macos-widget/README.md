# Clash Macaron — macOS Desktop Widget & WidgetKit Extension

Desktop widget implementation for Clash Macaron (`v2.0.5.7+`), supporting both a built-in wallpaper-layer widget (no certificate required) and a native SwiftUI `WidgetKit` + `AppIntents` extension for signed macOS builds.

---

## Dual-Track Design

### Track 1 — Built-in Desktop Wallpaper-Layer Widget (Default)

- Compiled directly into the Rust `clash-macaron` binary; works on macOS (Apple Silicon & Intel), Windows, and Linux without an Apple Developer certificate.
- Anchors above desktop wallpaper icons and beneath normal windows on macOS, with drag positioning, position lock, Always-on-Top toggle, and `Small` / `Medium` / `Large` sizes.
- Runs at 1 Hz independently even after the main GUI window is closed to the menu bar tray.

### Track 2 — Native SwiftUI `WidgetKit` + `AppIntents` Extension (`rust-gui/macos-widget/`)

- Registers with macOS 14+ Notification Center and Desktop Widget Gallery. Interactive `AppIntents` buttons dispatch commands without stealing window focus (`NSWorkspace.OpenConfiguration` with `activates = false`, `hides = true`).
- Uses only Apple system frameworks (`Foundation`, `SwiftUI`, `WidgetKit`, `AppIntents`, `AppKit`) with no third-party Swift packages.
- Supports `.systemSmall`, `.systemMedium`, and `.systemLarge` sizes with automatic Light/Dark theme and Chinese/English copy read from `widget-snapshot.json`.

---

## Data & Command Bridge

1. **Snapshot Push (`Rust -> WidgetKit`)**:
   - `cp-core` atomically writes `widget-snapshot.json` (camelCase JSON matching `Sources/WidgetSnapshot.swift`) to:
     1. App Group container: `~/Library/Group Containers/<APP_GROUP_ID>/widget-snapshot.json` (default `group.org.nix18.clash-macaron`)
     2. Non-sandbox fallback: `~/Library/Application Support/mihomo-party/widget-snapshot.json`
2. **Command Dispatch (`WidgetKit AppIntents -> Rust`)**:
   - Registered under `CFBundleURLSchemes` (`clash-macaron://`) in `Clash Macaron.app/Contents/Info.plist`:
     - `clash-macaron://widget/toggle-primary` — Toggle primary proxy guard
     - `clash-macaron://widget/toggle-sysproxy` — Toggle macOS System Proxy
     - `clash-macaron://widget/toggle-tun` — Toggle TUN interface
     - `clash-macaron://widget/mode?value=<rule|global|direct>` — Switch outbound mode
     - `clash-macaron://widget/select?group=<enc>&proxy=<enc>` — Switch proxy node
     - `clash-macaron://widget/test-delay?group=<enc>` — Trigger group latency probe
     - `clash-macaron://widget/open` — Bring main window to foreground

---

## Build & Signing

### Typecheck Without Signing (Runs in CI on Every Release)

```bash
bash rust-gui/macos-widget/build-widget-extension.sh --typecheck-only --arch arm64
bash rust-gui/macos-widget/build-widget-extension.sh --typecheck-only --arch x86_64
```

### Signed Release Build (Embedding `ClashMacaronWidget.appex`)

Optional repository secrets for `.github/workflows/release-rust.yml`:

| Secret Name              | Required | Description                                                                                                                                  |
| :----------------------- | :------: | :------------------------------------------------------------------------------------------------------------------------------------------- |
| `APPLE_SIGNING_IDENTITY` | Optional | Developer ID Application or Apple Development identity. When unset, CI skips `.appex` embedding and uses ad-hoc signing for the main `.app`. |
| `APPLE_APP_GROUP`        | Optional | Shared App Group identifier matching your provisioning profile (defaults to `group.org.nix18.clash-macaron`).                                |

Local signed build against an assembled `Clash Macaron.app`:

```bash
bash rust-gui/macos-widget/build-widget-extension.sh \
  --app-dir "dist/stage-macos-arm64/Clash Macaron.app" \
  --arch arm64 \
  --version "2.0.5.10" \
  --signing-identity "Developer ID Application: Your Name (TEAMID)" \
  --app-group "group.org.nix18.clash-macaron"
```

---

## Directory Layout

```text
rust-gui/macos-widget/
├── Sources/
│   ├── WidgetSnapshot.swift          # camelCase Codable schema + App Group / fallback loader
│   ├── MacaronWidgetTheme.swift      # Light & Dark adaptive palette
│   ├── WidgetIntents.swift           # macOS 14+ AppIntents -> clash-macaron://widget/... dispatcher
│   └── ClashMacaronWidget.swift      # @main WidgetBundle + Small / Medium / Large SwiftUI views
├── Info.plist                        # com.apple.widgetkit-extension bundle template
├── ClashMacaronWidget.entitlements   # App Sandbox + App Group container entitlement
├── ClashMacaronApp.entitlements      # Host app App Group entitlement (non-sandboxed for Mihomo/TUN)
├── build-widget-extension.sh         # --typecheck-only & signed .appex build script
└── README.md                         # Build and signing reference
```

import SwiftUI

/// Latency classification tier aligned with `cp-ui/src/theme.rs`.
enum WidgetLatencyTier: Sendable {
    /// `< 120 ms` — Matcha Mint
    case fast
    /// `120..<300 ms` — Warm Peach
    case medium
    /// `>= 300 ms` — Soft Berry
    case slow
    /// Untested or timed out
    case unavailable
}

/// Eye-friendly Macaron semantic palette matching Clash Macaron's
/// Vanilla Oat Patisserie (Light) and Midnight Cocoa (Dark) themes.
struct MacaronWidgetPalette: Sendable {
    let isDark: Bool

    // Surfaces
    let canvas: Color
    let card: Color
    let cardElevated: Color
    let border: Color
    let borderSubtle: Color

    // Brand & Semantic Accents
    let lavender: Color
    let lavenderWash: Color
    let matcha: Color
    let matchaWash: Color
    let peach: Color
    let peachInk: Color
    let peachWash: Color
    let berry: Color
    let berryWash: Color
    let sky: Color
    let skyWash: Color

    // Typography
    let ink: Color
    let inkSecondary: Color
    let inkMuted: Color
    let primaryButtonForeground: Color

    /// Vanilla Oat Patisserie Light (`#FAF6F0`, `#FFFDF9`, `#8E7CC3`, `#4A9E7D`, `#E8927C`, `#D46A7E`, `#3D3648`).
    static let vanillaOatLight = MacaronWidgetPalette(
        isDark: false,
        canvas: Color(macaronHex: 0xFAF6F0),
        card: Color(macaronHex: 0xFFFDF9),
        cardElevated: Color(macaronHex: 0xF3ECE3),
        border: Color(macaronHex: 0xE2D8CC),
        borderSubtle: Color(macaronHex: 0xEDE5DA),
        lavender: Color(macaronHex: 0x8E7CC3),
        lavenderWash: Color(macaronHex: 0xF1ECF9),
        matcha: Color(macaronHex: 0x4A9E7D),
        matchaWash: Color(macaronHex: 0xE8F5EF),
        peach: Color(macaronHex: 0xE8927C),
        peachInk: Color(macaronHex: 0xA85742),
        peachWash: Color(macaronHex: 0xFBF0EC),
        berry: Color(macaronHex: 0xD46A7E),
        berryWash: Color(macaronHex: 0xFAECEF),
        sky: Color(macaronHex: 0x4D80B3),
        skyWash: Color(macaronHex: 0xEDF4FA),
        ink: Color(macaronHex: 0x3D3648),
        inkSecondary: Color(macaronHex: 0x6A6075),
        inkMuted: Color(macaronHex: 0x90869B),
        primaryButtonForeground: Color(macaronHex: 0xFFFDF9)
    )

    /// Midnight Cocoa Dark (`#1D1924`, `#262131`, `#B6A6E8`, `#6BC7A4`, `#F2A894`, `#EC8A9C`, `#F4EEF8`).
    static let midnightCocoaDark = MacaronWidgetPalette(
        isDark: true,
        canvas: Color(macaronHex: 0x1D1924),
        card: Color(macaronHex: 0x262131),
        cardElevated: Color(macaronHex: 0x312B40),
        border: Color(macaronHex: 0x433B54),
        borderSubtle: Color(macaronHex: 0x332D42),
        lavender: Color(macaronHex: 0xB6A6E8),
        lavenderWash: Color(macaronHex: 0x322B47),
        matcha: Color(macaronHex: 0x6BC7A4),
        matchaWash: Color(macaronHex: 0x213630),
        peach: Color(macaronHex: 0xF2A894),
        peachInk: Color(macaronHex: 0xF2A894),
        peachWash: Color(macaronHex: 0x3B2925),
        berry: Color(macaronHex: 0xEC8A9C),
        berryWash: Color(macaronHex: 0x3B242B),
        sky: Color(macaronHex: 0x9BC5EC),
        skyWash: Color(macaronHex: 0x23303E),
        ink: Color(macaronHex: 0xF4EEF8),
        inkSecondary: Color(macaronHex: 0xC6BDD3),
        inkMuted: Color(macaronHex: 0x938AA1),
        primaryButtonForeground: Color(macaronHex: 0x1D1924)
    )

    /// Resolves the active palette from SwiftUI's `colorScheme` and `snapshot.theme`.
    static func resolve(colorScheme: ColorScheme, snapshotTheme: String) -> MacaronWidgetPalette {
        switch snapshotTheme.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "dark":
            return .midnightCocoaDark
        case "light":
            return .vanillaOatLight
        default:
            return colorScheme == .dark ? .midnightCocoaDark : .vanillaOatLight
        }
    }

    static func classifyDelay(alive: Bool, delayMs: Int?) -> WidgetLatencyTier {
        guard alive, let ms = delayMs, ms > 0 else {
            return .unavailable
        }
        if ms < 120 {
            return .fast
        }
        if ms < 300 {
            return .medium
        }
        return .slow
    }

    func delayColors(alive: Bool, delayMs: Int?) -> (foreground: Color, background: Color) {
        switch Self.classifyDelay(alive: alive, delayMs: delayMs) {
        case .fast:
            return (matcha, matchaWash)
        case .medium:
            return (peachInk, peachWash)
        case .slow:
            return (berry, berryWash)
        case .unavailable:
            if alive {
                return (inkMuted, cardElevated)
            }
            return (berry, berryWash)
        }
    }

    func modeAccent(_ mode: String) -> Color {
        switch mode.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "global":
            return sky
        case "direct":
            return matcha
        default:
            return lavender
        }
    }

    func protectionBadgeColors(for snapshot: WidgetSnapshot) -> (foreground: Color, background: Color, dot: Color) {
        if !snapshot.coreRunning {
            return (berry, berryWash, berry)
        }
        if snapshot.sysProxyEnabled && snapshot.tunEnabled {
            return (lavender, lavenderWash, lavender)
        }
        if snapshot.tunEnabled {
            return (matcha, matchaWash, matcha)
        }
        if snapshot.sysProxyEnabled {
            return (sky, skyWash, sky)
        }
        return (inkSecondary, cardElevated, inkMuted)
    }
}

extension Color {
    /// Initializes an sRGB SwiftUI `Color` from a 24-bit hex literal (`0xRRGGBB`).
    init(macaronHex hex: UInt32, alpha: Double = 1.0) {
        let red = Double((hex >> 16) & 0xFF) / 255.0
        let green = Double((hex >> 8) & 0xFF) / 255.0
        let blue = Double(hex & 0xFF) / 255.0
        self.init(.sRGB, red: red, green: green, blue: blue, opacity: alpha)
    }
}

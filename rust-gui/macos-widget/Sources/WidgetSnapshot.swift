import Foundation

/// Single proxy node item exposed in `widget-snapshot.json` for quick switching from the desktop widget.
/// Field names strictly match Rust `cp-core/src/widget_bridge.rs` (`#[serde(rename_all = "camelCase")]`).
struct WidgetQuickNode: Codable, Hashable, Identifiable, Sendable {
    var id: String { name }
    let name: String
    let proxyType: String
    let delayMs: Int?
    let alive: Bool
    let selected: Bool
}

/// Live telemetry & proxy state snapshot written atomically by Clash Macaron (`cp-core/src/widget_bridge.rs`).
struct WidgetSnapshot: Codable, Hashable, Sendable {
    let schemaVersion: Int
    let updatedAtMs: Int64
    let appVersion: String
    let coreRunning: Bool
    let proxyActive: Bool
    let sysProxyEnabled: Bool
    let tunEnabled: Bool
    let mode: String
    let theme: String
    let language: String
    let activeGroup: String?
    let activeGroupSelectable: Bool
    let activeProxy: String?
    let activeDelayMs: Int?
    let uploadSpeedBps: UInt64
    let downloadSpeedBps: UInt64
    let uploadHistoryBps: [UInt64]
    let downloadHistoryBps: [UInt64]
    let activeConnections: Int
    let exitIp: String?
    let exitCountry: String?
    let quickNodes: [WidgetQuickNode]
}

extension WidgetSnapshot {
    /// Whether the snapshot requests Simplified/Traditional Chinese copy.
    var isChinese: Bool {
        language.trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
            .hasPrefix("zh")
    }

    /// Canonical lowercase outbound mode (`rule`, `global`, `direct`).
    var normalizedMode: String {
        switch mode.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "global":
            return "global"
        case "direct":
            return "direct"
        default:
            return "rule"
        }
    }

    /// Localized display label for an outbound mode value.
    func localizedModeLabel(_ modeValue: String) -> String {
        let canonical = modeValue.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if isChinese {
            switch canonical {
            case "global":
                return "全局"
            case "direct":
                return "直连"
            default:
                return "规则"
            }
        } else {
            switch canonical {
            case "global":
                return "Global"
            case "direct":
                return "Direct"
            default:
                return "Rule"
            }
        }
    }

    /// Short protection-state capsule text aligned with the floating pill & desktop widget.
    var protectionBadgeText: String {
        if !coreRunning {
            return isChinese ? "内核已停" : "Stopped"
        }
        if sysProxyEnabled && tunEnabled {
            return isChinese ? "双开保护" : "Dual Guard"
        }
        if tunEnabled {
            return isChinese ? "TUN 保护" : "TUN Guard"
        }
        if sysProxyEnabled {
            return isChinese ? "系统代理" : "SysProxy"
        }
        return isChinese ? "待机直连" : "Standby"
    }

    /// Active node name or localized fallback.
    var displayActiveProxy: String {
        if let proxy = activeProxy, !proxy.isEmpty {
            return proxy
        }
        return isChinese ? "未选择节点" : "No Node"
    }

    /// Active policy group name or localized fallback.
    var displayActiveGroup: String {
        if let group = activeGroup, !group.isEmpty {
            return group
        }
        return isChinese ? "代理策略组" : "Proxy Group"
    }

    /// Formatted exit metadata line (`JP · 103.21.244.18`).
    var displayExitSummary: String {
        let country = exitCountry?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let ip = exitIp?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !country.isEmpty && !ip.isEmpty {
            return "\(country) · \(ip)"
        }
        if !ip.isEmpty {
            return ip
        }
        if !country.isEmpty {
            return country
        }
        return isChinese ? "出口检测中" : "Detecting Exit"
    }

    /// Graceful preview & fallback snapshot used in Widget Gallery and before first app write.
    static var placeholder: WidgetSnapshot {
        let prefersChinese = Locale.preferredLanguages.first?.lowercased().hasPrefix("zh") ?? false
        return WidgetSnapshot(
            schemaVersion: 1,
            updatedAtMs: Int64(Date().timeIntervalSince1970 * 1000),
            appVersion: "2.0.5.11",
            coreRunning: true,
            proxyActive: true,
            sysProxyEnabled: true,
            tunEnabled: false,
            mode: "rule",
            theme: "system",
            language: prefersChinese ? "zh-CN" : "en-US",
            activeGroup: "Proxy Select",
            activeGroupSelectable: true,
            activeProxy: "Tokyo Edge · 01",
            activeDelayMs: 42,
            uploadSpeedBps: 634_880,
            downloadSpeedBps: 5_033_164,
            uploadHistoryBps: [
                180_000, 240_000, 310_000, 290_000, 420_000, 510_000,
                460_000, 390_000, 520_000, 610_000, 580_000, 634_880
            ],
            downloadHistoryBps: [
                1_400_000, 2_100_000, 1_900_000, 3_400_000, 4_200_000, 3_800_000,
                4_900_000, 5_600_000, 4_700_000, 5_200_000, 4_850_000, 5_033_164
            ],
            activeConnections: 18,
            exitIp: "103.21.244.18",
            exitCountry: "JP",
            quickNodes: [
                WidgetQuickNode(name: "Tokyo Edge · 01", proxyType: "VLESS", delayMs: 42, alive: true, selected: true),
                WidgetQuickNode(name: "Singapore Direct · 02", proxyType: "Trojan", delayMs: 68, alive: true, selected: false),
                WidgetQuickNode(name: "Osaka Relay · 03", proxyType: "Hysteria2", delayMs: 94, alive: true, selected: false),
                WidgetQuickNode(name: "Silicon Valley · 04", proxyType: "AnyTLS", delayMs: 162, alive: true, selected: false),
                WidgetQuickNode(name: "Frankfurt EU · 05", proxyType: "SS", delayMs: 215, alive: true, selected: false)
            ]
        )
    }
}

/// Loads `widget-snapshot.json` from the shared App Group container with non-sandbox fallback.
enum WidgetSnapshotLoader {
    static let defaultAppGroupId = "group.org.nix18.clash-macaron"
    static let snapshotFileName = "widget-snapshot.json"

    /// Resolves the configured App Group ID from `Info.plist` (`ClashMacaronAppGroup`).
    static var appGroupId: String {
        if let raw = Bundle.main.object(forInfoDictionaryKey: "ClashMacaronAppGroup") as? String {
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty && !trimmed.contains("$(") {
                return trimmed
            }
        }
        return defaultAppGroupId
    }

    /// Ordered snapshot file locations:
    /// 1. Signed App Group container (`group.org.nix18.clash-macaron/widget-snapshot.json`)
    /// 2. Standard Clash Party / Clash Macaron macOS data directory (`~/Library/Application Support/mihomo-party/widget-snapshot.json`)
    static func candidateSnapshotURLs() -> [URL] {
        var urls: [URL] = []
        let fm = FileManager.default

        if let groupURL = fm.containerURL(forSecurityApplicationGroupIdentifier: appGroupId) {
            urls.append(groupURL.appendingPathComponent(snapshotFileName))
        }

        let appSupportFallback = fm.homeDirectoryForCurrentUser
            .appendingPathComponent("Library", isDirectory: true)
            .appendingPathComponent("Application Support", isDirectory: true)
            .appendingPathComponent("mihomo-party", isDirectory: true)
            .appendingPathComponent(snapshotFileName)
        urls.append(appSupportFallback)

        return urls
    }

    /// Loads the latest valid `WidgetSnapshot`, falling back gracefully to `.placeholder`.
    static func load() -> WidgetSnapshot {
        let decoder = JSONDecoder()
        for url in candidateSnapshotURLs() {
            guard let data = try? Data(contentsOf: url), !data.isEmpty else {
                continue
            }
            if let decoded = try? decoder.decode(WidgetSnapshot.self, from: data) {
                return decoded
            }
        }
        return .placeholder
    }

    /// Formats bytes-per-second into compact human-readable throughput (`B/s`, `KB/s`, `MB/s`, `GB/s`).
    static func formatSpeed(_ bps: UInt64) -> String {
        let kb: Double = 1_024.0
        let mb: Double = 1_048_576.0
        let gb: Double = 1_073_741_824.0
        let value = Double(bps)

        if value < kb {
            return "\(bps) B/s"
        }
        if value < mb {
            let scaled = value / kb
            return scaled >= 100.0
                ? String(format: "%.0f KB/s", scaled)
                : String(format: "%.1f KB/s", scaled)
        }
        if value < gb {
            let scaled = value / mb
            return scaled >= 100.0
                ? String(format: "%.0f MB/s", scaled)
                : String(format: "%.1f MB/s", scaled)
        }
        let scaled = value / gb
        return String(format: "%.2f GB/s", scaled)
    }

    /// Formats latency in milliseconds or localized offline/untested label.
    static func formatDelay(_ ms: Int?, alive: Bool, isChinese: Bool) -> String {
        if !alive {
            return isChinese ? "超时" : "Timeout"
        }
        guard let delay = ms, delay > 0 else {
            return "--"
        }
        return "\(delay) ms"
    }
}

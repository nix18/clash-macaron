import AppIntents
import AppKit
import Foundation
import WidgetKit

/// Constructs `clash-macaron://widget/...` silent command URLs handled by Clash Macaron.
enum WidgetBridgeURL {
    static let scheme = "clash-macaron"
    static let host = "widget"

    private static let queryValueAllowed: CharacterSet = {
        var set = CharacterSet.urlQueryAllowed
        set.remove(charactersIn: "&=+#;")
        return set
    }()

    static var openApp: URL? {
        makeURL(action: "open")
    }

    static func makeURL(action: String, queryItems: [URLQueryItem] = []) -> URL? {
        var components = URLComponents()
        components.scheme = scheme
        components.host = host
        components.path = "/\(action)"
        if !queryItems.isEmpty {
            components.percentEncodedQuery = queryItems.map { item in
                let name = item.name.addingPercentEncoding(withAllowedCharacters: queryValueAllowed) ?? item.name
                let rawValue = item.value ?? ""
                let value = rawValue.addingPercentEncoding(withAllowedCharacters: queryValueAllowed) ?? rawValue
                return "\(name)=\(value)"
            }.joined(separator: "&")
        }
        return components.url
    }
}

/// Dispatches widget intents silently to the host app without stealing focus and refreshes timelines.
enum WidgetIntentDispatcher {
    @MainActor
    static func performAction(_ action: String, queryItems: [URLQueryItem] = []) async {
        guard let url = WidgetBridgeURL.makeURL(action: action, queryItems: queryItems) else {
            return
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = false
        configuration.hides = true
        _ = try? await NSWorkspace.shared.open(url, configuration: configuration)
        try? await Task.sleep(nanoseconds: 250_000_000)
        WidgetCenter.shared.reloadAllTimelines()
    }
}

/// Toggles the primary proxy guard (`clash-macaron://widget/toggle-primary`).
@available(macOS 14.0, *)
struct TogglePrimaryProxyIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle Primary Proxy"
    static var openAppWhenRun: Bool { false }

    init() {}

    func perform() async throws -> some IntentResult {
        await WidgetIntentDispatcher.performAction("toggle-primary")
        return .result()
    }
}

/// Toggles macOS System Proxy (`clash-macaron://widget/toggle-sysproxy`).
@available(macOS 14.0, *)
struct ToggleSysProxyIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle System Proxy"
    static var openAppWhenRun: Bool { false }

    init() {}

    func perform() async throws -> some IntentResult {
        await WidgetIntentDispatcher.performAction("toggle-sysproxy")
        return .result()
    }
}

/// Toggles TUN virtual interface (`clash-macaron://widget/toggle-tun`).
@available(macOS 14.0, *)
struct ToggleTunIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle TUN Mode"
    static var openAppWhenRun: Bool { false }

    init() {}

    func perform() async throws -> some IntentResult {
        await WidgetIntentDispatcher.performAction("toggle-tun")
        return .result()
    }
}

/// Switches outbound routing mode (`clash-macaron://widget/mode?value=<mode>`).
@available(macOS 14.0, *)
struct SetOutboundModeIntent: AppIntent {
    static let title: LocalizedStringResource = "Set Outbound Mode"
    static var openAppWhenRun: Bool { false }

    @Parameter(title: "Mode")
    var mode: String

    init() {}

    init(mode: String) {
        self.mode = mode
    }

    func perform() async throws -> some IntentResult {
        let normalized = mode.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let value = normalized.isEmpty ? "rule" : normalized
        await WidgetIntentDispatcher.performAction(
            "mode",
            queryItems: [URLQueryItem(name: "value", value: value)]
        )
        return .result()
    }
}

/// Selects a proxy node inside a policy group (`clash-macaron://widget/select?group=<enc>&proxy=<enc>`).
@available(macOS 14.0, *)
struct SelectProxyNodeIntent: AppIntent {
    static let title: LocalizedStringResource = "Select Proxy Node"
    static var openAppWhenRun: Bool { false }

    @Parameter(title: "Group")
    var group: String

    @Parameter(title: "Proxy")
    var proxy: String

    init() {}

    init(group: String, proxy: String) {
        self.group = group
        self.proxy = proxy
    }

    func perform() async throws -> some IntentResult {
        await WidgetIntentDispatcher.performAction(
            "select",
            queryItems: [
                URLQueryItem(name: "group", value: group),
                URLQueryItem(name: "proxy", value: proxy)
            ]
        )
        return .result()
    }
}

/// Triggers streaming latency test for a policy group (`clash-macaron://widget/test-delay?group=<enc>`).
@available(macOS 14.0, *)
struct TestGroupDelayIntent: AppIntent {
    static let title: LocalizedStringResource = "Test Group Delay"
    static var openAppWhenRun: Bool { false }

    @Parameter(title: "Group")
    var group: String

    init() {}

    init(group: String) {
        self.group = group
    }

    func perform() async throws -> some IntentResult {
        await WidgetIntentDispatcher.performAction(
            "test-delay",
            queryItems: [URLQueryItem(name: "group", value: group)]
        )
        return .result()
    }
}

import AppIntents
import SwiftUI
import WidgetKit

// MARK: - Widget Extension Entrypoint

@available(macOS 14.0, *)
@main
struct ClashMacaronWidgetBundle: WidgetBundle {
    var body: some Widget {
        ClashMacaronStatusWidget()
    }
}

// MARK: - Timeline Model & Provider

struct ClashMacaronEntry: TimelineEntry, Sendable {
    let date: Date
    let snapshot: WidgetSnapshot
}

struct ClashMacaronTimelineProvider: TimelineProvider {
    func placeholder(in context: Context) -> ClashMacaronEntry {
        ClashMacaronEntry(date: Date(), snapshot: .placeholder)
    }

    func getSnapshot(in context: Context, completion: @escaping (ClashMacaronEntry) -> Void) {
        let snapshot = context.isPreview ? .placeholder : WidgetSnapshotLoader.load()
        completion(ClashMacaronEntry(date: Date(), snapshot: snapshot))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<ClashMacaronEntry>) -> Void) {
        let now = Date()
        let snapshot = WidgetSnapshotLoader.load()
        let entry = ClashMacaronEntry(date: now, snapshot: snapshot)
        let nextRefresh = Calendar.current.date(byAdding: .minute, value: 1, to: now)
            ?? now.addingTimeInterval(60)
        let timeline = Timeline(entries: [entry], policy: .after(nextRefresh))
        completion(timeline)
    }
}

// MARK: - Widget Configuration

@available(macOS 14.0, *)
struct ClashMacaronStatusWidget: Widget {
    let kind: String = "org.nix18.clash-macaron.status-widget"

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: kind, provider: ClashMacaronTimelineProvider()) { entry in
            ClashMacaronWidgetEntryView(entry: entry)
        }
        .configurationDisplayName("Clash Macaron")
        .description("Shadowrocket-inspired Macaron desktop widget for instant proxy toggles, outbound modes, live traffic sparkline, and quick node switching.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
        .contentMarginsDisabled()
    }
}

// MARK: - Root Adaptive Entry View

@available(macOS 14.0, *)
struct ClashMacaronWidgetEntryView: View {
    let entry: ClashMacaronEntry

    @Environment(\.widgetFamily) private var family
    @Environment(\.colorScheme) private var colorScheme

    private var palette: MacaronWidgetPalette {
        MacaronWidgetPalette.resolve(colorScheme: colorScheme, snapshotTheme: entry.snapshot.theme)
    }

    var body: some View {
        Group {
            switch family {
            case .systemSmall:
                SmallWidgetView(snapshot: entry.snapshot, palette: palette)
                    .widgetURL(WidgetBridgeURL.openApp)
            case .systemMedium:
                MediumWidgetView(snapshot: entry.snapshot, palette: palette)
                    .widgetURL(WidgetBridgeURL.openApp)
            case .systemLarge:
                LargeWidgetView(snapshot: entry.snapshot, palette: palette)
                    .widgetURL(WidgetBridgeURL.openApp)
            default:
                MediumWidgetView(snapshot: entry.snapshot, palette: palette)
                    .widgetURL(WidgetBridgeURL.openApp)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .containerBackground(for: .widget) {
            ZStack {
                palette.canvas
                LinearGradient(
                    colors: [
                        palette.lavenderWash.opacity(palette.isDark ? 0.35 : 0.55),
                        palette.canvas.opacity(0.0),
                        palette.matchaWash.opacity(palette.isDark ? 0.25 : 0.45)
                    ],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            }
        }
    }
}

// MARK: - Small Widget (170x170)

@available(macOS 14.0, *)
private struct SmallWidgetView: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 6) {
                StatusCapsuleBadge(snapshot: snapshot, palette: palette, compact: true)
                Spacer(minLength: 2)
                Text(snapshot.localizedModeLabel(snapshot.normalizedMode))
                    .font(.system(size: 10, weight: .bold, design: .rounded))
                    .foregroundStyle(palette.modeAccent(snapshot.normalizedMode))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2.5)
                    .background(palette.card, in: Capsule())
                    .overlay(Capsule().strokeBorder(palette.borderSubtle, lineWidth: 0.8))
            }

            Spacer(minLength: 2)

            MacaronPowerToggle(
                isOn: snapshot.proxyActive && snapshot.coreRunning,
                coreRunning: snapshot.coreRunning,
                palette: palette,
                large: true
            )

            Spacer(minLength: 2)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 4) {
                    Text(snapshot.displayActiveProxy)
                        .font(.system(size: 11.5, weight: .semibold, design: .rounded))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)
                        .truncationMode(.tail)
                    Spacer(minLength: 2)
                    if let delay = snapshot.activeDelayMs, delay > 0 {
                        let delayStyle = palette.delayColors(alive: snapshot.coreRunning, delayMs: delay)
                        Text("\(delay)ms")
                            .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                            .foregroundStyle(delayStyle.foreground)
                            .monospacedDigit()
                    }
                }

                HStack(spacing: 8) {
                    SpeedInlineLabel(
                        symbol: "arrow.down",
                        value: WidgetSnapshotLoader.formatSpeed(snapshot.downloadSpeedBps),
                        color: palette.matcha
                    )
                    Spacer(minLength: 2)
                    SpeedInlineLabel(
                        symbol: "arrow.up",
                        value: WidgetSnapshotLoader.formatSpeed(snapshot.uploadSpeedBps),
                        color: palette.lavender
                    )
                }
            }
        }
        .padding(12)
    }
}

// MARK: - Medium Widget (364x170)

@available(macOS 14.0, *)
private struct MediumWidgetView: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette

    var body: some View {
        MediumDashboardBody(snapshot: snapshot, palette: palette)
            .padding(12)
    }
}

@available(macOS 14.0, *)
private struct MediumDashboardBody: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette

    var body: some View {
        HStack(spacing: 10) {
            // Left control column: Guard switch + mode switcher + active node
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    MacaronPowerToggle(
                        isOn: snapshot.proxyActive && snapshot.coreRunning,
                        coreRunning: snapshot.coreRunning,
                        palette: palette,
                        large: false
                    )
                    VStack(alignment: .leading, spacing: 3) {
                        StatusCapsuleBadge(snapshot: snapshot, palette: palette, compact: true)
                        Text("Clash Macaron")
                            .font(.system(size: 11, weight: .bold, design: .rounded))
                            .foregroundStyle(palette.ink)
                            .lineLimit(1)
                    }
                }

                ModeSegmentedControl(snapshot: snapshot, palette: palette)

                // Active node card with one-tap latency probe
                HStack(spacing: 6) {
                    VStack(alignment: .leading, spacing: 1.5) {
                        Text(snapshot.displayActiveGroup)
                            .font(.system(size: 9, weight: .semibold, design: .rounded))
                            .foregroundStyle(palette.inkMuted)
                            .lineLimit(1)
                        Text(snapshot.displayActiveProxy)
                            .font(.system(size: 11.5, weight: .bold, design: .rounded))
                            .foregroundStyle(palette.ink)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                    Spacer(minLength: 2)

                    let delayStyle = palette.delayColors(
                        alive: snapshot.coreRunning,
                        delayMs: snapshot.activeDelayMs
                    )
                    if let group = snapshot.activeGroup, !group.isEmpty {
                        Button(intent: TestGroupDelayIntent(group: group)) {
                            HStack(spacing: 3) {
                                Image(systemName: "bolt.fill")
                                    .font(.system(size: 8.5, weight: .bold))
                                Text(WidgetSnapshotLoader.formatDelay(
                                    snapshot.activeDelayMs,
                                    alive: snapshot.coreRunning,
                                    isChinese: snapshot.isChinese
                                ))
                                .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                                .monospacedDigit()
                            }
                            .foregroundStyle(delayStyle.foreground)
                            .padding(.horizontal, 6.5)
                            .padding(.vertical, 4)
                            .background(delayStyle.background, in: Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .background(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(palette.card)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .strokeBorder(palette.borderSubtle, lineWidth: 0.9)
                )
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            // Right telemetry column: SysProxy/TUN chips + live dual sparkline + speeds
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 6) {
                    ToggleChipButton(
                        title: snapshot.isChinese ? "系统代理" : "SysProxy",
                        systemImage: "globe",
                        isActive: snapshot.sysProxyEnabled,
                        activeColor: palette.sky,
                        activeWash: palette.skyWash,
                        palette: palette,
                        intent: ToggleSysProxyIntent()
                    )
                    ToggleChipButton(
                        title: "TUN",
                        systemImage: "shield.fill",
                        isActive: snapshot.tunEnabled,
                        activeColor: palette.matcha,
                        activeWash: palette.matchaWash,
                        palette: palette,
                        intent: ToggleTunIntent()
                    )
                }

                VStack(alignment: .leading, spacing: 5) {
                    MacaronSparklineView(
                        uploadHistory: snapshot.uploadHistoryBps,
                        downloadHistory: snapshot.downloadHistoryBps,
                        palette: palette
                    )
                    .frame(maxWidth: .infinity, maxHeight: .infinity)

                    HStack(spacing: 6) {
                        SpeedInlineLabel(
                            symbol: "arrow.down",
                            value: WidgetSnapshotLoader.formatSpeed(snapshot.downloadSpeedBps),
                            color: palette.matcha
                        )
                        Spacer(minLength: 2)
                        SpeedInlineLabel(
                            symbol: "arrow.up",
                            value: WidgetSnapshotLoader.formatSpeed(snapshot.uploadSpeedBps),
                            color: palette.lavender
                        )
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .fill(palette.card)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .strokeBorder(palette.borderSubtle, lineWidth: 0.9)
                )
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

// MARK: - Large Widget (364x364)

@available(macOS 14.0, *)
private struct LargeWidgetView: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette

    private var visibleNodes: [WidgetQuickNode] {
        let maxRows = 4
        let nodes = snapshot.quickNodes
        guard nodes.count > maxRows else {
            return nodes
        }
        var subset = Array(nodes.prefix(maxRows))
        if !subset.contains(where: { $0.selected }),
           let selectedNode = nodes.first(where: { $0.selected }) {
            subset[maxRows - 1] = selectedNode
        }
        return subset
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            MediumDashboardBody(snapshot: snapshot, palette: palette)
                .frame(height: 138)

            // Middle section: Quick node selector list
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    Text(snapshot.displayActiveGroup)
                        .font(.system(size: 11.5, weight: .bold, design: .rounded))
                        .foregroundStyle(palette.ink)
                        .lineLimit(1)

                    Text("\(snapshot.quickNodes.count)")
                        .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                        .foregroundStyle(palette.lavender)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(palette.lavenderWash, in: Capsule())

                    Spacer()

                    if let group = snapshot.activeGroup, !group.isEmpty {
                        Button(intent: TestGroupDelayIntent(group: group)) {
                            HStack(spacing: 3.5) {
                                Image(systemName: "arrow.clockwise")
                                    .font(.system(size: 9, weight: .bold))
                                Text(snapshot.isChinese ? "一键测速" : "Test Delay")
                                    .font(.system(size: 10, weight: .bold, design: .rounded))
                            }
                            .foregroundStyle(palette.lavender)
                            .padding(.horizontal, 8)
                            .padding(.vertical, 3.5)
                            .background(palette.lavenderWash, in: Capsule())
                        }
                        .buttonStyle(.plain)
                    }
                }

                if visibleNodes.isEmpty {
                    HStack {
                        Spacer()
                        Text(snapshot.isChinese ? "暂无可快速切换的策略节点" : "No quick-switch nodes available")
                            .font(.system(size: 11, weight: .medium, design: .rounded))
                            .foregroundStyle(palette.inkMuted)
                        Spacer()
                    }
                    .frame(maxHeight: .infinity)
                } else {
                    VStack(spacing: 5) {
                        ForEach(visibleNodes) { node in
                            QuickNodeRowView(
                                group: snapshot.activeGroup ?? "",
                                selectable: snapshot.activeGroupSelectable,
                                node: node,
                                isChinese: snapshot.isChinese,
                                palette: palette
                            )
                        }
                    }
                }
            }
            .padding(9)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(palette.card)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(palette.borderSubtle, lineWidth: 0.9)
            )

            // Bottom telemetry footer + open app deep link
            HStack(spacing: 8) {
                HStack(spacing: 4) {
                    Image(systemName: "network")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(palette.sky)
                    Text(snapshot.displayExitSummary)
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(palette.inkSecondary)
                        .lineLimit(1)
                }

                Spacer(minLength: 4)

                HStack(spacing: 3) {
                    Circle()
                        .fill(palette.matcha)
                        .frame(width: 5.5, height: 5.5)
                    Text(snapshot.isChinese ? "\(snapshot.activeConnections) 连接" : "\(snapshot.activeConnections) conn")
                        .font(.system(size: 10, weight: .semibold, design: .monospaced))
                        .foregroundStyle(palette.inkSecondary)
                        .monospacedDigit()
                }

                if let openURL = WidgetBridgeURL.openApp {
                    Link(destination: openURL) {
                        HStack(spacing: 3) {
                            Text(snapshot.isChinese ? "打开主程序" : "Open App")
                                .font(.system(size: 10, weight: .bold, design: .rounded))
                            Image(systemName: "arrow.up.right.square")
                                .font(.system(size: 9.5, weight: .bold))
                        }
                        .foregroundStyle(palette.primaryButtonForeground)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(palette.lavender, in: Capsule())
                    }
                }
            }
        }
        .padding(12)
    }
}

// MARK: - Reusable Macaron Components

@available(macOS 14.0, *)
private struct MacaronPowerToggle: View {
    let isOn: Bool
    let coreRunning: Bool
    let palette: MacaronWidgetPalette
    let large: Bool

    private var trackWidth: CGFloat { large ? 82 : 58 }
    private var trackHeight: CGFloat { large ? 42 : 32 }
    private var knobSize: CGFloat { large ? 34 : 24 }

    private var trackColor: Color {
        if !coreRunning {
            return palette.berryWash
        }
        return isOn ? palette.matcha : palette.cardElevated
    }

    private var strokeColor: Color {
        if !coreRunning {
            return palette.berry.opacity(0.6)
        }
        return isOn ? palette.matcha : palette.border
    }

    var body: some View {
        Button(intent: TogglePrimaryProxyIntent()) {
            ZStack(alignment: isOn ? .trailing : .leading) {
                Capsule()
                    .fill(trackColor)
                    .overlay(
                        Capsule()
                            .strokeBorder(strokeColor, lineWidth: 1.2)
                    )

                Circle()
                    .fill(palette.card)
                    .frame(width: knobSize, height: knobSize)
                    .overlay(
                        Image(systemName: "power")
                            .font(.system(size: large ? 15 : 11, weight: .bold))
                            .foregroundStyle(
                                !coreRunning ? palette.berry : (isOn ? palette.matcha : palette.inkMuted)
                            )
                    )
                    .shadow(color: Color.black.opacity(palette.isDark ? 0.28 : 0.10), radius: 3, x: 0, y: 1.5)
                    .padding(4)
            }
            .frame(width: trackWidth, height: trackHeight)
        }
        .buttonStyle(.plain)
    }
}

private struct StatusCapsuleBadge: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette
    let compact: Bool

    var body: some View {
        let style = palette.protectionBadgeColors(for: snapshot)
        HStack(spacing: 4.5) {
            Circle()
                .fill(style.dot)
                .frame(width: 6, height: 6)
            Text(snapshot.protectionBadgeText)
                .font(.system(size: compact ? 9.5 : 10.5, weight: .bold, design: .rounded))
                .foregroundStyle(style.foreground)
                .lineLimit(1)
        }
        .padding(.horizontal, compact ? 7 : 8)
        .padding(.vertical, 3)
        .background(style.background, in: Capsule())
    }
}

@available(macOS 14.0, *)
private struct ModeSegmentedControl: View {
    let snapshot: WidgetSnapshot
    let palette: MacaronWidgetPalette

    private let modes: [String] = ["rule", "global", "direct"]

    var body: some View {
        HStack(spacing: 3) {
            ForEach(modes, id: \.self) { modeKey in
                let isSelected = snapshot.normalizedMode == modeKey
                Button(intent: SetOutboundModeIntent(mode: modeKey)) {
                    Text(snapshot.localizedModeLabel(modeKey))
                        .font(.system(size: 10, weight: .bold, design: .rounded))
                        .foregroundStyle(isSelected ? palette.primaryButtonForeground : palette.inkSecondary)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 5)
                        .background(
                            RoundedRectangle(cornerRadius: 8, style: .continuous)
                                .fill(isSelected ? palette.modeAccent(modeKey) : Color.clear)
                        )
                }
                .buttonStyle(.plain)
            }
        }
        .padding(3)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(palette.cardElevated)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .strokeBorder(palette.borderSubtle, lineWidth: 0.8)
        )
    }
}

@available(macOS 14.0, *)
private struct ToggleChipButton<Intent: AppIntent>: View {
    let title: String
    let systemImage: String
    let isActive: Bool
    let activeColor: Color
    let activeWash: Color
    let palette: MacaronWidgetPalette
    let intent: Intent

    var body: some View {
        Button(intent: intent) {
            HStack(spacing: 4) {
                Image(systemName: systemImage)
                    .font(.system(size: 9.5, weight: .bold))
                Text(title)
                    .font(.system(size: 10, weight: .bold, design: .rounded))
                    .lineLimit(1)
            }
            .foregroundStyle(isActive ? activeColor : palette.inkMuted)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 6)
            .padding(.vertical, 5.5)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(isActive ? activeWash : palette.cardElevated)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(isActive ? activeColor.opacity(0.45) : palette.borderSubtle, lineWidth: 0.9)
            )
        }
        .buttonStyle(.plain)
    }
}

private struct SpeedInlineLabel: View {
    let symbol: String
    let value: String
    let color: Color

    var body: some View {
        HStack(spacing: 2.5) {
            Image(systemName: symbol)
                .font(.system(size: 8.5, weight: .bold))
                .foregroundStyle(color)
            Text(value)
                .font(.system(size: 10, weight: .bold, design: .monospaced))
                .foregroundStyle(color)
                .monospacedDigit()
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
    }
}

@available(macOS 14.0, *)
private struct QuickNodeRowView: View {
    let group: String
    let selectable: Bool
    let node: WidgetQuickNode
    let isChinese: Bool
    let palette: MacaronWidgetPalette

    var body: some View {
        let delayStyle = palette.delayColors(alive: node.alive, delayMs: node.delayMs)
        let rowContent = HStack(spacing: 7) {
            Image(systemName: node.selected ? "checkmark.circle.fill" : "circle")
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(node.selected ? palette.matcha : palette.inkMuted)

            VStack(alignment: .leading, spacing: 0.5) {
                Text(node.name)
                    .font(.system(size: 11, weight: node.selected ? .bold : .semibold, design: .rounded))
                    .foregroundStyle(palette.ink)
                    .lineLimit(1)
                    .truncationMode(.tail)
            }

            Spacer(minLength: 4)

            if !node.proxyType.isEmpty {
                Text(node.proxyType)
                    .font(.system(size: 8.5, weight: .semibold, design: .monospaced))
                    .foregroundStyle(palette.inkMuted)
                    .lineLimit(1)
            }

            Text(WidgetSnapshotLoader.formatDelay(node.delayMs, alive: node.alive, isChinese: isChinese))
                .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                .foregroundStyle(delayStyle.foreground)
                .monospacedDigit()
                .padding(.horizontal, 6)
                .padding(.vertical, 2.5)
                .background(delayStyle.background, in: Capsule())
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 5.5)
        .background(
            RoundedRectangle(cornerRadius: 8.5, style: .continuous)
                .fill(node.selected ? palette.matchaWash : palette.canvas.opacity(0.65))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8.5, style: .continuous)
                .strokeBorder(node.selected ? palette.matcha.opacity(0.45) : palette.borderSubtle, lineWidth: 0.85)
        )

        if selectable && !group.isEmpty {
            Button(intent: SelectProxyNodeIntent(group: group, proxy: node.name)) {
                rowContent
            }
            .buttonStyle(.plain)
        } else {
            rowContent
        }
    }
}

private struct MacaronSparklineView: View {
    let uploadHistory: [UInt64]
    let downloadHistory: [UInt64]
    let palette: MacaronWidgetPalette

    var body: some View {
        GeometryReader { proxy in
            let size = proxy.size
            let peak = max(uploadHistory.max() ?? 0, downloadHistory.max() ?? 0, 1_024)

            ZStack {
                Path { path in
                    let midY = size.height * 0.5
                    path.move(to: CGPoint(x: 0, y: midY))
                    path.addLine(to: CGPoint(x: size.width, y: midY))
                }
                .stroke(palette.borderSubtle, style: StrokeStyle(lineWidth: 0.75, dash: [3, 3]))

                areaPath(values: downloadHistory, peak: peak, in: size)
                    .fill(
                        LinearGradient(
                            colors: [
                                palette.matcha.opacity(palette.isDark ? 0.30 : 0.24),
                                palette.matcha.opacity(0.02)
                            ],
                            startPoint: .top,
                            endPoint: .bottom
                        )
                    )

                linePath(values: downloadHistory, peak: peak, in: size)
                    .stroke(
                        palette.matcha,
                        style: StrokeStyle(lineWidth: 1.8, lineCap: .round, lineJoin: .round)
                    )

                linePath(values: uploadHistory, peak: peak, in: size)
                    .stroke(
                        palette.lavender,
                        style: StrokeStyle(lineWidth: 1.35, lineCap: .round, lineJoin: .round)
                    )
            }
        }
    }

    private func points(for values: [UInt64], peak: UInt64, in size: CGSize) -> [CGPoint] {
        guard !values.isEmpty, size.width > 1, size.height > 1 else {
            return []
        }
        let insetY: CGFloat = 2.0
        let usableHeight = max(size.height - insetY * 2.0, 1.0)
        let peakDouble = Double(max(peak, 1))

        if values.count == 1 {
            let ratio = min(max(Double(values[0]) / peakDouble, 0.0), 1.0)
            let y = insetY + usableHeight * (1.0 - CGFloat(ratio))
            return [CGPoint(x: 0, y: y), CGPoint(x: size.width, y: y)]
        }

        let stepX = size.width / CGFloat(values.count - 1)
        return values.enumerated().map { index, value in
            let ratio = min(max(Double(value) / peakDouble, 0.0), 1.0)
            let x = CGFloat(index) * stepX
            let y = insetY + usableHeight * (1.0 - CGFloat(ratio))
            return CGPoint(x: x, y: y)
        }
    }

    private func linePath(values: [UInt64], peak: UInt64, in size: CGSize) -> Path {
        let pts = points(for: values, peak: peak, in: size)
        guard let first = pts.first else {
            return Path()
        }
        return Path { path in
            path.move(to: first)
            if pts.count == 2 {
                path.addLine(to: pts[1])
                return
            }
            for idx in 1..<pts.count {
                let prev = pts[idx - 1]
                let curr = pts[idx]
                let mid = CGPoint(x: (prev.x + curr.x) * 0.5, y: (prev.y + curr.y) * 0.5)
                if idx == 1 {
                    path.addLine(to: mid)
                } else {
                    path.addQuadCurve(to: mid, control: prev)
                }
            }
            if let last = pts.last {
                path.addLine(to: last)
            }
        }
    }

    private func areaPath(values: [UInt64], peak: UInt64, in size: CGSize) -> Path {
        let pts = points(for: values, peak: peak, in: size)
        guard let first = pts.first, let last = pts.last else {
            return Path()
        }
        var path = linePath(values: values, peak: peak, in: size)
        path.addLine(to: CGPoint(x: last.x, y: size.height))
        path.addLine(to: CGPoint(x: first.x, y: size.height))
        path.closeSubpath()
        return path
    }
}

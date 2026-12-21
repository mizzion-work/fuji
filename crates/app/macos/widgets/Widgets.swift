// Fuji's widgets: "Agents" (what needs you, what finished, what works)
// and "System" (CPU, GPU, memory, temperature, disk, network). They read
// widget.json, which Fuji keeps up to date while it runs; Fuji asks
// WidgetKit to reload when an agent's state changes.
//
// Colours: blue and orange with a glyph and a word, never red/green alone.
import SwiftUI
import WidgetKit

struct Entry: TimelineEntry {
    let date: Date
    let data: WidgetData?
}

struct Provider: TimelineProvider {
    func placeholder(in context: Context) -> Entry {
        Entry(date: Date(), data: .sample)
    }

    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        let data = Store.load() ?? (context.isPreview ? .sample : nil)
        completion(Entry(date: Date(), data: data))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        let entry = Entry(date: Date(), data: Store.load())
        // Fuji reloads sooner when agents change.
        completion(Timeline(entries: [entry], policy: .after(Date().addingTimeInterval(15 * 60))))
    }
}

let openFuji = URL(string: "fuji://open")!

func stateColor(_ state: String) -> Color {
    switch state {
    case "needs_you", "changes_requested": return .orange
    case "done", "review", "approved": return .blue
    default: return .secondary
    }
}

// MARK: - Agents

struct AgentsWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "FujiAgents", provider: Provider()) { entry in
            AgentsView(entry: entry)
                .containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName("Fuji Agents")
        .description("Agents that need you, finished or are working, and board cards.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
    }
}

struct AgentsView: View {
    let entry: Entry
    @Environment(\.widgetFamily) var family

    var body: some View {
        if let data = entry.data {
            if data.isStale {
                Notice(title: "Fuji isn't open", text: "Open Fuji to see your agents.")
                    .widgetURL(openFuji)
            } else {
                content(data)
            }
        } else {
            Notice(title: "No agents yet", text: "Open Fuji once to fill this widget.")
                .widgetURL(openFuji)
        }
    }

    @ViewBuilder
    func content(_ data: WidgetData) -> some View {
        switch family {
        case .systemSmall:
            VStack(alignment: .leading, spacing: 6) {
                Header(data: data)
                Spacer(minLength: 0)
                CountRow(glyph: "?", count: data.counts.needsYou, word: "needs you", color: .orange)
                CountRow(glyph: "✓", count: data.counts.done, word: "done", color: .blue)
                CountRow(glyph: "◐", count: data.counts.working, word: "working", color: .secondary)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .widgetURL(data.items.first(where: \.needsYou)?.link ?? data.items.first?.link ?? openFuji)
        case .systemMedium:
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 6) {
                    Header(data: data)
                    Spacer(minLength: 0)
                    CountRow(glyph: "?", count: data.counts.needsYou, word: "needs you", color: .orange)
                    CountRow(glyph: "✓", count: data.counts.done, word: "done", color: .blue)
                    CountRow(glyph: "◐", count: data.counts.working, word: "working", color: .secondary)
                }
                .frame(width: 110, alignment: .leading)
                ItemList(items: Array(data.items.prefix(3)), compact: true)
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        default:
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Header(data: data)
                    Spacer()
                    Text("? \(data.counts.needsYou)  ✓ \(data.counts.done)  ◐ \(data.counts.working)")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                ItemList(items: Array(data.items.prefix(6)), compact: false)
                Spacer(minLength: 0)
                if let s = data.stats {
                    Text("CPU \(Format.percent(s.cpu)) · RAM \(Format.percent(s.memPercent)) · \(Format.temp(s.hottest))")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
    }
}

struct Header: View {
    let data: WidgetData

    var body: some View {
        HStack(spacing: 4) {
            Text("Fuji").font(.headline)
            Text(data.writtenAt, style: .relative)
                .font(.caption2)
                .foregroundStyle(.secondary)
                .lineLimit(1)
        }
    }
}

struct CountRow: View {
    let glyph: String
    let count: Int
    let word: String
    let color: Color

    var body: some View {
        HStack(spacing: 6) {
            Text(glyph).font(.headline).foregroundStyle(count > 0 ? color : .secondary)
            Text("\(count)").font(.headline.monospacedDigit())
            Text(word).font(.caption).foregroundStyle(.secondary).lineLimit(1)
        }
    }
}

struct ItemList: View {
    let items: [Item]
    let compact: Bool

    var body: some View {
        if items.isEmpty {
            Text("Nothing needs you. No agent is working.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .center)
        } else {
            VStack(alignment: .leading, spacing: compact ? 6 : 8) {
                ForEach(items) { item in
                    Link(destination: item.link ?? openFuji) {
                        ItemRow(item: item, compact: compact)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct ItemRow: View {
    let item: Item
    let compact: Bool

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            Text(item.glyph)
                .font(.callout.bold())
                .foregroundStyle(stateColor(item.state))
                .frame(width: 14)
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title.isEmpty ? item.agent : item.title)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                Text(compact ? item.where_ : "\(item.label.dropFirst(2)) · \(item.where_)")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                if !compact && !item.detail.isEmpty {
                    Text(item.detail)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }
        }
    }
}

struct Notice: View {
    let title: String
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Fuji").font(.headline)
            Spacer(minLength: 0)
            Text(title).font(.callout.weight(.medium))
            Text(text).font(.caption).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}

// MARK: - System

struct SystemWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "FujiSystem", provider: Provider()) { entry in
            SystemView(entry: entry)
                .containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName("Fuji System")
        .description("CPU, GPU, memory, temperature, disk and network, from Fuji.")
        .supportedFamilies([.systemSmall, .systemMedium])
    }
}

struct SystemView: View {
    let entry: Entry
    @Environment(\.widgetFamily) var family

    var body: some View {
        Group {
            if let data = entry.data, let s = data.stats, !data.isStale {
                if family == .systemSmall {
                    VStack(alignment: .leading, spacing: 5) {
                        Header(data: data)
                        Spacer(minLength: 0)
                        Meter(label: "CPU", value: Format.percent(s.cpu), fraction: s.cpu / 100)
                        Meter(label: "GPU", value: Format.percent(s.gpu), fraction: s.gpu.map { $0 / 100 })
                        Meter(label: "RAM", value: Format.percent(s.memPercent), fraction: s.memPercent / 100)
                        Meter(label: "Temp", value: Format.temp(s.hottest), fraction: s.hottest.map { $0 / 110 })
                    }
                } else {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack {
                            Header(data: data)
                            Spacer()
                            Text(data.computer).font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        HStack(alignment: .top, spacing: 14) {
                            VStack(alignment: .leading, spacing: 5) {
                                Meter(label: "CPU", value: Format.percent(s.cpu), fraction: s.cpu / 100)
                                Meter(label: "GPU", value: Format.percent(s.gpu), fraction: s.gpu.map { $0 / 100 })
                                Meter(label: "RAM", value: Format.percent(s.memPercent), fraction: s.memPercent / 100)
                            }
                            VStack(alignment: .leading, spacing: 5) {
                                Meter(label: "CPU °", value: Format.temp(s.cpuTemp), fraction: s.cpuTemp.map { $0 / 110 })
                                Meter(label: "GPU °", value: Format.temp(s.gpuTemp), fraction: s.gpuTemp.map { $0 / 110 })
                                Meter(label: "Disk", value: Format.percent(s.diskPercent), fraction: s.diskPercent / 100)
                            }
                        }
                        Text("↓ \(Format.rate(s.netRx))   ↑ \(Format.rate(s.netTx))")
                            .font(.caption2.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }
            } else if entry.data?.isStale == true {
                Notice(title: "Fuji isn't open", text: "The numbers come from Fuji while it runs.")
            } else {
                Notice(title: "No numbers yet", text: "Open Fuji, and turn on Settings ▸ General ▸ Keep widgets up to date.")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .widgetURL(openFuji)
    }
}

struct Meter: View {
    let label: String
    let value: String
    /// nil: this computer doesn't give it.
    let fraction: Double?

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack {
                Text(label).font(.caption2).foregroundStyle(.secondary)
                Spacer(minLength: 4)
                Text(value).font(.caption2.monospacedDigit())
            }
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(.quaternary)
                    if let f = fraction {
                        let c = min(max(f, 0), 1)
                        Capsule()
                            .fill(c >= 0.85 ? Color.orange : Color.blue)
                            .frame(width: max(geo.size.width * c, 2))
                    }
                }
            }
            .frame(height: 3)
        }
    }
}

@main
struct FujiWidgets: WidgetBundle {
    var body: some Widget {
        AgentsWidget()
        SystemWidget()
    }
}

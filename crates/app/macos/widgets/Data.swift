// What Fuji writes to widget.json in the shared app group container
// (crates/app/src/widgets.rs, WidgetData). Keys are snake_case there.
import Foundation

struct WidgetData: Decodable {
    let version: Int
    /// Unix seconds when Fuji wrote it.
    let at: Double
    /// False once Fuji quit.
    let running: Bool
    let computer: String
    let counts: Counts
    let items: [Item]
    let stats: Stats?

    var writtenAt: Date { Date(timeIntervalSince1970: at) }

    /// Fuji quit, or hasn't written for a while (crashed, or the Mac slept).
    var isStale: Bool {
        !running || Date().timeIntervalSince(writtenAt) > 5 * 60
    }
}

struct Counts: Decodable {
    let needsYou: Int
    let done: Int
    let working: Int
    let review: Int
}

struct Item: Decodable, Identifiable {
    let id: String
    let repo: String
    let place: String
    let title: String
    let agent: String
    /// needs_you, done, review, changes_requested, working, approved, idle
    let state: String
    /// "? needs you": a glyph and a word.
    let label: String
    let detail: String
    let updated: Double
    let url: String

    var link: URL? { URL(string: url) }

    var glyph: String { String(label.prefix(1)) }

    var where_: String {
        place.isEmpty || place == repo ? repo : "\(repo) · \(place)"
    }

    var needsYou: Bool { state == "needs_you" }
}

struct Stats: Decodable {
    let cpu: Double
    let cpuCores: Int
    let gpu: Double?
    let memUsed: Double
    let memTotal: Double
    let cpuTemp: Double?
    let gpuTemp: Double?
    let diskUsed: Double
    let diskTotal: Double
    let diskMount: String
    let netRx: Double
    let netTx: Double

    var memPercent: Double { memTotal > 0 ? memUsed / memTotal * 100 : 0 }
    var diskPercent: Double { diskTotal > 0 ? diskUsed / diskTotal * 100 : 0 }
    var hottest: Double? {
        switch (cpuTemp, gpuTemp) {
        case let (a?, b?): return max(a, b)
        case let (a?, nil): return a
        case let (nil, b?): return b
        default: return nil
        }
    }
}

enum Store {
    static let fileName = "widget.json"

    /// Set at build time (tools/build-widgets.sh): <team>.com.mizzion-work.fuji
    static var group: String? {
        Bundle.main.object(forInfoDictionaryKey: "FujiAppGroup") as? String
    }

    static func load() -> WidgetData? {
        guard let group,
              let dir = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group),
              let data = try? Data(contentsOf: dir.appendingPathComponent(fileName))
        else { return nil }
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(WidgetData.self, from: data)
    }
}

enum Format {
    static func percent(_ v: Double?) -> String {
        guard let v else { return "—" }
        return "\(Int(min(max(v, 0), 100).rounded()))%"
    }

    static func temp(_ v: Double?) -> String {
        guard let v else { return "—" }
        return "\(Int(v.rounded()))°C"
    }

    /// Powers of 1024, like Fuji's status bar.
    static func bytes(_ b: Double) -> String {
        let units = ["B", "KB", "MB", "GB", "TB"]
        var v = b
        var u = 0
        while v >= 1024 && u < units.count - 1 {
            v /= 1024
            u += 1
        }
        if u == 0 { return "\(Int(b)) B" }
        return v >= 100 ? String(format: "%.0f %@", v, units[u]) : String(format: "%.1f %@", v, units[u])
    }

    static func rate(_ b: Double) -> String { bytes(b) + "/s" }
}

extension WidgetData {
    /// The widget gallery's preview.
    static let sample = WidgetData(
        version: 1,
        at: Date().timeIntervalSince1970,
        running: true,
        computer: "Mac",
        counts: Counts(needsYou: 1, done: 1, working: 2, review: 0),
        items: [
            Item(id: "1", repo: "fuji", place: "agent/widgets", title: "macOS widgets", agent: "Claude Code",
                 state: "needs_you", label: "? needs you", detail: "Allow Bash (swiftc)?", updated: 0,
                 url: "fuji://open"),
            Item(id: "2", repo: "fuji", place: "agent/stats", title: "System stats", agent: "Codex",
                 state: "done", label: "✓ done", detail: "Added the status bar item", updated: 0,
                 url: "fuji://open"),
            Item(id: "3", repo: "site", place: "agent/hero", title: "Hero contrast", agent: "Claude Code",
                 state: "working", label: "◐ working", detail: "", updated: 0, url: "fuji://open"),
        ],
        stats: Stats(cpu: 23, cpuCores: 8, gpu: 7, memUsed: 9.5 * 1_073_741_824, memTotal: 16 * 1_073_741_824,
                     cpuTemp: 48, gpuTemp: 41, diskUsed: 300 * 1_073_741_824, diskTotal: 500 * 1_073_741_824,
                     diskMount: "/", netRx: 1_200_000, netTx: 40_000)
    )
}

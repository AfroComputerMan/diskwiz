import SwiftUI

extension Timeline.Kind {
    var symbol: String {
        switch self {
        case .start: "play.fill"
        case .end: "stop.fill"
        case .boot: "power"
        case .permission: "hand.raised.fill"
        case .microphone: "mic.fill"
        case .alert: "exclamationmark.triangle.fill"
        case .clean: "trash.fill"
        case .other: "circle.fill"
        }
    }
    var color: Color { self == .alert ? .warn : [.permission, .microphone].contains(self) ? .action : .used2 }
}

extension Timeline.Happening {
    var words: String {
        switch kind {
        case .start: "\(name) started"
        case .end: "\(name) ended"
        case .microphone: "\(name) \(detail == nil ? "started using" : "used") the microphone"
        case .permission: NSWorkspace.shared.urlForApplication(withBundleIdentifier: name)?.deletingPathExtension().lastPathComponent ?? name
        case .clean: "Cleaned \(name)"
        default: name
        }
    }
}

enum Shown: String, CaseIterable, Identifiable {
    case all = "Everything", apps = "Apps", access = "Permissions and microphone", alerts = "Alerts and cleaning"
    var id: Self { self }
    func has(_ k: Timeline.Kind) -> Bool {
        switch self {
        case .all: true
        case .apps: [.start, .end, .boot].contains(k)
        case .access: [.permission, .microphone].contains(k)
        case .alerts: [.alert, .clean].contains(k)
        }
    }
}

extension Store {
    func loadTimeline() async {
        let until = timelineUntil.map { ["--until", String(Int($0))] } ?? []
        guard let t: Timeline = try? await Engine.ask(["timeline", "--hours", String(timelineHours)] + until) else { return }
        timeline = t
    }

    func moveTimeline(by seconds: Double) {
        guard let t = timeline else { return }
        let now = Date().timeIntervalSince1970
        let to = max((timelineUntil ?? t.to) + seconds, (t.first ?? now) + 600)
        timelineUntil = seconds > 0 && to > now - 60 ? nil : min(to, now)
        guard moving == nil else { return }
        moving = Task {
            var asked: Double?
            repeat {
                asked = timelineUntil
                await loadTimeline()
            } while asked != timelineUntil
            moving = nil
        }
    }
}

struct TimelineView: View {
    @Environment(Store.self) private var store
    @Local private var cursor: Double?
    @Local private var chosen: Int?
    @AppStorage("timelineShown") private var shown = Shown.all

    private struct Lane {
        let title: String
        let values: [Double?]
        let height: CGFloat
        var low = 0.0
        let words: (Double) -> String
    }
    private let names: CGFloat = 176
    private let events: CGFloat = 22
    private let app: CGFloat = 20
    private let gap: CGFloat = 10

    var body: some View {
        if let t = store.timeline {
            VStack(alignment: .leading, spacing: 14) {
                controls(t)
                if t.first == nil {
                    Empty(symbol: "chart.xyaxis.line", color: .quiet, title: "The timeline starts now", text: "DiskWiz notes one short line a minute while it runs, and keeps two weeks.") {}
                } else {
                    HStack(alignment: .top, spacing: 24) {
                        ScrollView { picture(t).padding(.bottom, 20) }.scrollIndicators(.never)
                        happenings(t).frame(width: 250)
                    }
                }
            }
            .padding(EdgeInsets(top: 12, leading: 28, bottom: 0, trailing: 20))
            .task {
                while (try? await Task.sleep(for: .seconds(60))) != nil {
                    if store.timelineUntil == nil, Delegate.windowShows { await store.loadTimeline() }
                }
            }
        } else {
            Waiting(text: "Reading the timeline")
        }
    }

    private func controls(_ t: Timeline) -> some View {
        @Bindable var store = store
        let length = t.to - t.from
        return HStack(spacing: 8) {
            Picker("Range", selection: $store.timelineHours) {
                Text("1 hour").tag(1); Text("6 hours").tag(6); Text("Day").tag(24); Text("Week").tag(168)
            }
            .pickerStyle(.segmented).labelsHidden().fixedSize()
            .onChange(of: store.timelineHours) { Task { await store.loadTimeline() } }
            Button("Earlier", systemImage: "chevron.left") { store.moveTimeline(by: -length / 2) }.labelStyle(.iconOnly).disabled((t.first ?? .infinity) >= t.from)
            Button("Later", systemImage: "chevron.right") { store.moveTimeline(by: length / 2) }.labelStyle(.iconOnly).disabled(store.timelineUntil == nil)
            if store.timelineUntil != nil { Button("Now") { store.moveTimeline(by: .infinity) } }
            Text(span(t)).foregroundStyle(.quiet).number().padding(.leading, 6)
            Spacer()
            Picker("Show", selection: $shown) { ForEach(Shown.allCases) { Text($0.rawValue).tag($0) } }.labelsHidden().fixedSize()
        }
    }

    private func span(_ t: Timeline) -> String {
        let (a, b) = (Date(timeIntervalSince1970: t.from), Date(timeIntervalSince1970: t.to))
        return Calendar.current.isDate(a, inSameDayAs: b) ? "\(when(a)) to \(clock(b))" : "\(when(a)) to \(when(b))"
    }

    private func lanes(_ t: Timeline) -> [Lane] {
        let percent = { (v: Double) in "\(Int(v.rounded()))%" }
        let heat = { (v: Double) in "\(Int(v.rounded()))\u{a0}°C" }
        return [Lane(title: "CPU", values: t.cpu, height: 44, words: percent), Lane(title: "GPU", values: t.gpu, height: 32, words: percent),
                Lane(title: "Memory", values: t.mem, height: 44, words: percent)]
            + [("Chip", t.chip), ("SSD", t.ssd), ("Battery", t.battery)].filter { $0.1.contains { $0 != nil } }
                .map { Lane(title: "\($0.0) temperature", values: $0.1, height: 28, low: 20, words: heat) }
    }

    private func picture(_ t: Timeline) -> some View {
        let lanes = lanes(t)
        let at = cursor.map { min(t.cpu.count - 1, max(0, Int(($0 - t.from) / t.step))) }
        let last = t.cpu.lastIndex { $0 != nil } ?? 0
        let height = lanes.map { $0.height + gap }.reduce(0, +) + events + CGFloat(t.apps.count) * app + 20
        return HStack(alignment: .top, spacing: 12) {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(lanes, id: \.title) { l in label(l.title, l.values[at ?? last].map(l.words)).frame(height: l.height).padding(.bottom, gap) }
                Text(at == nil ? "" : clock(Date(timeIntervalSince1970: t.from + Double(at!) * t.step), store.timelineHours > 24 ? "EEE HH:mm" : "HH:mm")).font(.strong).frame(height: events)
                ForEach(t.apps, id: \.name) { a in label(a.name, a.cpu[at ?? last].map { String(format: "%.1f%%", $0) }).frame(height: app) }
            }
            .frame(width: names)
            GeometryReader { box in
                Canvas { c, size in draw(c, size, t, lanes) }
                    .onContinuousHover { phase in
                        if case .active(let p) = phase { cursor = t.from + (t.to - t.from) * p.x / box.size.width } else { cursor = nil }
                    }
                    .onTapGesture { p in
                        let at = t.from + (t.to - t.from) * p.x / box.size.width
                        chosen = t.events.indices.filter { shown.has(t.events[$0].kind) }.min { abs(t.events[$0].t - at) < abs(t.events[$1].t - at) }
                    }
                    .background(Wheel { store.moveTimeline(by: -$0 / box.size.width * (t.to - t.from)) })
            }
            .frame(height: height)
        }
        .accessibilityElement()
        .accessibilityLabel("CPU, GPU, memory, temperatures and the busiest apps from \(span(t))")
    }

    private func label(_ name: String, _ value: String?) -> some View {
        HStack(spacing: 6) {
            Text(name).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
            Text(value ?? "").foregroundStyle(.quiet).number()
        }
        .font(.small)
        .help(name)
    }

    private func draw(_ c: GraphicsContext, _ size: CGSize, _ t: Timeline, _ lanes: [Lane]) {
        let x = { (time: Double) -> CGFloat in (time - t.from) / (t.to - t.from) * size.width }
        let wide = size.width / CGFloat(max(1, t.cpu.count))
        let edge = { (n: Int) in (CGFloat(n) * wide * 2).rounded() / 2 }
        ticks(c, size, t, x)
        var y: CGFloat = 0
        for l in lanes {
            let up = { (v: Double) in y + l.height - 1 - (l.height - 2) * min(1, max(0, (v - l.low) / (100 - l.low))) }
            c.fill(Path(CGRect(x: 0, y: y + l.height - 1, width: size.width, height: 1)), with: .color(.track))
            for run in l.values.indices.split(whereSeparator: { l.values[$0] == nil }) {
                let points = run.map { CGPoint(x: (CGFloat($0) + 0.5) * wide, y: up(l.values[$0]!)) }
                var line = Path()
                line.addLines(points.count == 1 ? [points[0], CGPoint(x: points[0].x + max(2, wide), y: points[0].y)] : points)
                var area = line
                area.addLine(to: CGPoint(x: line.currentPoint!.x, y: y + l.height))
                area.addLine(to: CGPoint(x: points[0].x, y: y + l.height))
                area.closeSubpath()
                c.fill(area, with: .color(.used1.opacity(0.18)))
                c.stroke(line, with: .color(.used1), style: StrokeStyle(lineWidth: 1.5, lineJoin: .round))
            }
            y += l.height + gap
        }
        for e in t.events where shown.has(e.kind) {
            c.fill(Path(ellipseIn: CGRect(x: x(e.t) - 3, y: y + events / 2 - 3, width: 6, height: 6)), with: .color(e.kind.color))
        }
        y += events
        for a in t.apps {
            for (n, v) in a.cpu.enumerated() where v != nil && a.mb[n] != nil {
                let (a, b) = (edge(n), edge(n + 1))
                let box = CGRect(x: a, y: y + 3, width: b - a, height: app - 6)
                c.fill(Path(box), with: .color(.used1.opacity(0.12 + 0.88 * min(1, sqrt((v ?? 0) / 40)))))
            }
            y += app
        }
        if let cursor { c.fill(Path(CGRect(x: x(cursor) - 0.5, y: 0, width: 1, height: y)), with: .color(.strongLine)) }
    }

    private func ticks(_ c: GraphicsContext, _ size: CGSize, _ t: Timeline, _ x: (Double) -> CGFloat) {
        let every: Double = switch store.timelineHours { case 1: 600; case 6: 3600; case 24: 4 * 3600; default: 86400 }
        let shift = Double(TimeZone.current.secondsFromGMT(for: Date(timeIntervalSince1970: t.from)))
        var at = ((t.from + shift) / every).rounded(.up) * every - shift
        while at < t.to {
            c.fill(Path(CGRect(x: x(at), y: 0, width: 1, height: size.height - 16)), with: .color(.track))
            let text = c.resolve(Text(clock(Date(timeIntervalSince1970: at), every < 86400 ? "HH:mm" : "EEE d")).font(.small).foregroundStyle(.quiet))
            c.draw(text, at: CGPoint(x: min(size.width - text.measure(in: size).width / 2, max(text.measure(in: size).width / 2, x(at))), y: size.height), anchor: .bottom)
            at += every
        }
    }

    private func happenings(_ t: Timeline) -> some View {
        let list = t.events.indices.filter { shown.has(t.events[$0].kind) }
        return ScrollViewReader { reader in ScrollView {
            LazyVStack(alignment: .leading, spacing: 0) {
                if !t.permissions, shown.has(.permission) {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Which app got which permission shows up here once DiskWiz has Full Disk Access.").foregroundStyle(.quiet).fixedSize(horizontal: false, vertical: true)
                        Button("Full Disk Access") { ClosedBox.openSettings() }.controlSize(.small)
                    }
                    .padding(.bottom, 12)
                }
                if list.isEmpty { Text("Nothing happened in this time.").foregroundStyle(.quiet) }
                ForEach(list, id: \.self) { n in
                    let e = t.events[n]
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Image(systemName: e.kind.symbol).font(.system(size: 9)).foregroundStyle(e.kind.color).frame(width: 14).accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(e.words).lineLimit(2)
                            if let detail = e.detail { Text(detail.capitalizedFirst).foregroundStyle(.quiet).lineLimit(2) }
                        }
                        Spacer(minLength: 4)
                        Text(clock(Date(timeIntervalSince1970: e.t), store.timelineHours > 24 ? "EEE HH:mm" : "HH:mm")).foregroundStyle(.quiet).number()
                    }
                    .padding(.vertical, 5).padding(.horizontal, 6)
                    .background(.quaternary.opacity(n == chosen ? 1 : 0), in: .rect(cornerRadius: 6))
                    .contentShape(.rect)
                    .onHover { cursor = $0 ? e.t : nil }
                    .accessibilityElement(children: .combine)
                }
            }
            .font(.small)
            .padding(.trailing, 8).padding(.bottom, 20)
        }
        .onChange(of: chosen) { withAnimation { reader.scrollTo(chosen, anchor: .center) } }
        .onChange(of: t.from) { chosen = nil }
        }
    }
}

private struct Wheel: NSViewRepresentable {
    let move: (Double) -> Void

    final class Pad: NSView {
        var move: (Double) -> Void = { _ in }
        var monitor: Any?
        override func viewDidMoveToWindow() {
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = window == nil ? nil : NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self] e in
                guard let self, e.window == window, abs(e.scrollingDeltaX) > abs(e.scrollingDeltaY), bounds.contains(convert(e.locationInWindow, from: nil)) else { return e }
                move(e.scrollingDeltaX)
                return nil
            }
        }
    }

    func makeNSView(context: Context) -> Pad { Pad() }
    func updateNSView(_ pad: Pad, context: Context) { pad.move = move }
}

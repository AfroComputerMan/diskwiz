import SwiftUI

struct Moment {
    struct App { let title: String; let cpu, gpu, memory: Double; let residentKb: Int }
    static let kept = 300.0
    let at, cpu, gpu, memory: Double
    var apps: [String: App] = [:]

    init(_ s: Event.Sample) { (at, cpu, gpu, memory) = (s.ts, s.cpuPct, s.gpuPct, s.memPct) }

    init(_ h: Hogs) {
        (at, cpu, gpu, memory) = (h.at, h.cpu.busyPct, h.gpu?.busyPct ?? 0, 100 - h.memory.freePct)
        for b in Bundled.all(h.groups) { apps[b.id] = App(title: b.title, cpu: b.cpuPct / Double(h.cpu.cores), gpu: b.gpuPct, memory: Double(b.residentKb) / Double(h.memory.totalKb) * 100, residentKb: b.residentKb) }
    }
}

enum Column: String, CaseIterable, Identifiable {
    case name, cpu, gpu, ram, back
    var id: Self { self }
    var title: String {
        switch self {
        case .name: "App or session"
        case .cpu: "CPU"
        case .gpu: "GPU"
        case .ram: "In RAM"
        case .back: "Gives back"
        }
    }
    var width: CGFloat { [.ram, .back].contains(self) ? 78 : 60 }

    func value(_ b: Bundled) -> Double {
        switch self {
        case .name, .cpu: b.cpuPct
        case .gpu: b.gpuPct
        case .ram: Double(b.residentKb)
        case .back: b.stops ? Double(b.footprintKb) : 0
        }
    }
}

private func percent(_ p: Double) -> String { p >= 0.05 && p < 9.95 ? String(format: "%.1f%%", p) : "\(Int(p.rounded()))%" }

extension Bundled {
    var stops: Bool { groups.contains { [.quit, .terminate].contains($0.stop) } }
}

struct ActivityView: View {
    @Environment(Store.self) private var store
    @AppStorage("activityColumn") private var column = Column.cpu
    @AppStorage("activityBiggestFirst") private var biggestFirst = true
    @Local private var opened: Set<String> = []
    @Local private var all: Set<String> = []
    @Local private var order: [String] = []
    @Local private var over = false
    @Local private var followed: String?
    @Local private var hovered: Double?

    var body: some View {
        if let hogs = store.hogs {
            VStack(alignment: .leading, spacing: 0) {
                charts(hogs).padding(.bottom, 18)
                list(hogs)
            }
            .padding(EdgeInsets(top: 12, leading: 28, bottom: 0, trailing: 20))
            .onChange(of: hogs.at, initial: true) { if !over { arrange(hogs) } }
            .onChange(of: [column.rawValue, "\(biggestFirst)"]) { arrange(hogs) }
            .onAppear { watch() }
            .onDisappear { store.live(false) }
            .onReceive(NotificationCenter.default.publisher(for: NSWindow.didChangeOcclusionStateNotification)) { _ in watch() }
        } else {
            Waiting(text: "Looking at what is running")
        }
    }

    private func watch() {
        store.live(Delegate.windowShows)
    }

    private func arrange(_ hogs: Hogs) {
        let up = Bundled.all(hogs.groups).sorted {
            column == .name ? $0.title.localizedStandardCompare($1.title) == .orderedAscending : (column.value($0), $0.id) < (column.value($1), $1.id)
        }
        order = (biggestFirst ? up.reversed() : up).map(\.id)
    }

    private func charts(_ hogs: Hogs) -> some View {
        let now = store.moments.last?.at ?? hogs.at
        let shown = hovered.flatMap { at in store.moments.min { abs($0.at - at) < abs($1.at - at) } } ?? store.moments.last
        let cores = hogs.cpu.cores
        return HStack(spacing: 12) {
            card(.cpu, "CPU", shown, now, \.cpu, \.cpu, alert: .cpu, note: shown.map { String(format: "%.1f of \(cores) cores", $0.cpu / 100 * Double(cores)) } ?? "") {
                percent($0.cpu)
            }
            card(.gpu, "GPU", shown, now, \.gpu, \.gpu, alert: .other, note: hogs.gpu.map { "\(gb($0.memoryKb)) memory" } ?? "", help: "This Mac has no separate VRAM. The graphics chip takes its memory from the same \(gb(hogs.memory.totalKb, whole: true)).") {
                percent($0.gpu)
            }
            card(.ram, "Memory", shown, now, \.memory, \.memory, alert: .memory,
                 note: hogs.memory.swapUsedKb >= 1 << 20 ? "\(gb(hogs.memory.swapUsedKb)) in swap" : "\(gb(hogs.memory.totalKb, whole: true)) installed") {
                gb($0.residentKb)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    private func card(_ sort: Column, _ title: String, _ shown: Moment?, _ now: Double, _ value: @escaping (Moment) -> Double, _ app: @escaping (Moment.App) -> Double,
                      alert: AlertKind, note: String, help: String = "", words: @escaping (Moment.App) -> String) -> some View {
        let top = shown?.apps.sorted { (app($0.value), $0.key) > (app($1.value), $1.key) }.filter { $0.key != followed }.prefix(followed == nil ? 3 : 2) ?? []
        let mine = followed.flatMap { shown?.apps[$0] }
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Text(title).font(.strong)
                Text(note).font(.small).foregroundStyle(.quiet).lineLimit(1).help(help)
                Spacer(minLength: 4)
                Text(percent(shown.map(value) ?? 0)).font(.title).foregroundStyle(store.has(alert) ? store.tint(alert) : .primary).number()
            }
            Trend(moments: store.moments, now: now, value: value, app: followed.map { id in { $0.apps[id].map(app) } }, hovered: $hovered)
                .frame(height: 64)
            VStack(spacing: 3) {
                if let mine { line(mine.title, words(mine), .action) }
                ForEach(top, id: \.key) { line($0.value.title, words($0.value), nil) }
            }
            .frame(height: 48, alignment: .top)
        }
        .padding(12)
        .background(.side, in: .rect(cornerRadius: 10))
        .overlay { if column == sort { RoundedRectangle(cornerRadius: 10).strokeBorder(.strongLine) } }
        .contentShape(.rect)
        .onTapGesture { (column, biggestFirst) = (sort, true) }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityHint("Sorts the list by \(title)")
    }

    private func line(_ name: String, _ value: String, _ color: Color?) -> some View {
        HStack(spacing: 6) {
            if let color { Capsule().fill(color).frame(width: 10, height: 3) }
            Text(name).lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 4)
            Text(value).number()
        }
        .font(.small).foregroundStyle(.quiet)
    }

    private var header: some View {
        cells { c in
            Button {
                if column == c { biggestFirst.toggle() } else { (column, biggestFirst) = (c, c != .name) }
            } label: {
                HStack(spacing: 3) {
                    Text(c.title)
                    if column == c { Image(systemName: biggestFirst ? "chevron.down" : "chevron.up").font(.system(size: 8, weight: .bold)) }
                }
                .foregroundStyle(column == c ? Color.primary : .quiet)
                .frame(height: 22).contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Sort by \(c.title)")
            .accessibilityAddTraits(column == c ? .isSelected : [])
        } bar: { Color.clear } button: { EmptyView() }
            .font(.small)
    }

    private func cells(@ViewBuilder _ cell: @escaping (Column) -> some View, @ViewBuilder bar: () -> some View, @ViewBuilder button: () -> some View) -> some View {
        HStack(spacing: 0) {
            cell(.name).frame(maxWidth: 380, alignment: .leading).padding(.leading, 8).layoutPriority(1)
            bar().frame(minWidth: 60, maxWidth: .infinity).frame(height: 6).padding(.horizontal, 16)
            ForEach([Column.cpu, .gpu, .ram, .back]) { c in cell(c).number().frame(width: c.width, alignment: .trailing) }
            ZStack { button() }.frame(width: 76, alignment: .trailing).padding(.trailing, 8)
        }
    }

    private func list(_ hogs: Hogs) -> some View {
        let at = Dictionary(uniqueKeysWithValues: order.enumerated().map { ($1, $0) })
        let rows = Bundled.all(hogs.groups).sorted { at[$0.id, default: .max] < at[$1.id, default: .max] }
        let most = rows.map(column.value).max() ?? 1
        return ScrollViewReader { scroll in
            ScrollView {
                LazyVStack(spacing: 0, pinnedViews: .sectionHeaders) {
                    Section {
                        ForEach(rows) { b in
                            row(b, most)
                            if opened.contains(b.id) { inside(b) }
                            Divider()
                        }
                    } header: {
                        VStack(spacing: 0) { header; Divider() }.background(.windowBackground)
                    }
                }
            }
            .onHover { over = $0 }
            .onChange(of: store.hog, initial: true) { _, id in
                guard let id else { return }
                opened.insert(id)
                followed = id
                scroll.scrollTo(id, anchor: .top)
                store.hog = nil
            }
        }
    }

    private func text(_ c: Column, _ cpu: Double, _ gpu: Double, _ ram: Int, _ back: Int?) -> Text {
        switch c {
        case .name: Text("")
        case .cpu: Text(percent(cpu / Double(store.hogs?.cpu.cores ?? 1)))
        case .gpu: Text(percent(gpu))
        case .ram: Text(gb(ram))
        case .back: Text(back.map { gb($0) } ?? "")
        }
    }

    private func row(_ b: Bundled, _ most: Double) -> some View {
        let g = b.groups[0]
        let parts = b.groups.count > 1 || g.parts.count > 1
        return cells { c in
            if c == .name {
                HStack(spacing: 8) {
                    Button { if opened.remove(b.id) == nil { opened.insert(b.id) } } label: {
                        Image(systemName: "chevron.right").font(.system(size: 10, weight: .medium)).foregroundStyle(.quiet)
                            .rotationEffect(.degrees(opened.contains(b.id) ? 90 : 0)).frame(width: 20, height: 24).contentShape(.rect)
                    }
                    .buttonStyle(.plain).opacity(parts ? 1 : 0).disabled(!parts)
                    .accessibilityLabel(opened.contains(b.id) ? "Hide the parts of \(b.title)" : "Show the parts of \(b.title)")
                    HogIcon(group: g).accessibilityHidden(true)
                    Text(b.title).lineLimit(1).truncationMode(.middle)
                }
                .help(b.groups.count > 1 ? "" : g.advice ?? "")
            } else {
                text(c, b.cpuPct, b.gpuPct, b.residentKb, b.stops ? b.footprintKb : nil).foregroundStyle(c == column ? Color.primary : .quiet)
            }
        } bar: {
            GeometryReader { box in Meter(share: column.value(b) / max(most, 1), color: b.id == followed ? .action : .used2, width: box.size.width) }
        } button: {
            if b.groups.count == 1 { stop(g) }
        }
        .frame(height: 36)
        .background(b.id == followed ? Color.chosen : .clear, in: .rect(cornerRadius: 6))
        .contentShape(.rect)
        .onTapGesture { followed = followed == b.id ? nil : b.id }
        .accessibilityAction(named: "Follow in the charts") { followed = followed == b.id ? nil : b.id }
        .id(b.id)
    }

    @ViewBuilder private func inside(_ b: Bundled) -> some View {
        let many = b.groups.count > 1
        let shown = all.contains(b.id) ? .max : 4
        VStack(alignment: .leading, spacing: 0) {
            if many {
                ForEach(b.groups.sorted { value($0) > value($1) }.prefix(shown)) { g in
                    cells { c in
                        if c == .name { Text(g.name.drop { $0 != ":" }.dropFirst(2)).lineLimit(1).truncationMode(.middle).padding(.leading, 56).help(g.name) } else {
                            text(c, g.cpuPct, g.gpuPct, g.residentKb, g.footprintKb)
                        }
                    } bar: {
                        Text(ago(Date(timeIntervalSince1970: g.since))).foregroundStyle(.quiet).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading).help("When it started")
                    } button: { stop(g) }
                        .frame(height: 30)
                }
            } else {
                ForEach(Array(b.groups[0].parts.sorted { value($0) > value($1) }.prefix(shown).enumerated()), id: \.offset) { _, p in
                    cells { c in
                        if c == .name { Text(p.name + (p.procs > 1 ? ", \(p.procs) processes" : "")).lineLimit(1).truncationMode(.middle).padding(.leading, 56) } else {
                            text(c, p.cpuPct, p.gpuPct, p.residentKb, b.stops ? p.footprintKb : nil).foregroundStyle(.quiet)
                        }
                    } bar: { Color.clear } button: { EmptyView() }
                        .frame(height: 24)
                }
            }
            let hidden = (many ? b.groups.count : b.groups[0].parts.count) - 4
            if hidden > 0, !all.contains(b.id) { Button("Show \(hidden) more") { all.insert(b.id) }.buttonStyle(.link).frame(height: 24).padding(.leading, 64) }
        }
        .font(.small)
        .padding(.bottom, 6)
    }

    private func value(_ g: Group) -> Double { inside(g.cpuPct, g.gpuPct, g.residentKb, g.footprintKb) }
    private func value(_ p: Group.Part) -> Double { inside(p.cpuPct, p.gpuPct, p.residentKb, p.footprintKb) }
    private func inside(_ cpu: Double, _ gpu: Double, _ ram: Int, _ back: Int) -> Double {
        switch column {
        case .name, .cpu: cpu
        case .gpu: gpu
        case .ram: Double(ram)
        case .back: Double(back)
        }
    }

    @ViewBuilder private func stop(_ g: Group) -> some View {
        if [.quit, .terminate].contains(g.stop) {
            Button(g.stop == .quit ? "Quit…" : g.kind == .agent ? "End…" : "Stop…") { Task { await store.stop(g.id) } }
                .font(.plain)
                .accessibilityLabel("\(g.stop == .quit ? "Quit" : "Stop") \(g.name)")
        }
    }
}

struct Trend: View {
    let moments: [Moment]
    let now: Double
    let value: (Moment) -> Double
    let app: ((Moment) -> Double?)?
    @Binding var hovered: Double?

    var body: some View {
        GeometryReader { box in
            let x = { (at: Double) in box.size.width * (1 - (now - at) / Moment.kept) }
            Canvas { c, size in
                let y = { (v: Double) in size.height - 1 - (size.height - 2) * min(1, max(0, v / 100)) }
                for v in [0.0, 50, 100] { c.fill(Path(CGRect(x: 0, y: y(v) - 0.5, width: size.width, height: 1)), with: .color(.track)) }
                draw(c, moments.map { CGPoint(x: x($0.at), y: y(value($0))) }, down: y(0), .used1)
                if let app { draw(c, moments.compactMap { m in app(m).map { CGPoint(x: x(m.at), y: y($0)) } }, down: y(0), .action) }
                if let hovered, let m = moments.min(by: { abs($0.at - hovered) < abs($1.at - hovered) }) {
                    c.fill(Path(CGRect(x: x(m.at) - 0.5, y: 0, width: 1, height: size.height)), with: .color(.strongLine))
                    let dot = CGRect(x: x(m.at) - 4, y: y(value(m)) - 4, width: 8, height: 8)
                    c.fill(Path(ellipseIn: dot.insetBy(dx: -2, dy: -2)), with: .color(.side))
                    c.fill(Path(ellipseIn: dot), with: .color(.used1))
                    let time = c.resolve(Text(clock(Date(timeIntervalSince1970: m.at), "HH:mm:ss")).font(.small).foregroundStyle(.quiet))
                    let left = x(m.at) > size.width / 2
                    c.draw(time, at: CGPoint(x: x(m.at) + (left ? -6 : 6), y: 0), anchor: left ? .topTrailing : .topLeading)
                }
            }
            .onContinuousHover { phase in
                if case .active(let p) = phase { hovered = now - Moment.kept * (1 - p.x / box.size.width) } else { hovered = nil }
            }
        }
        .accessibilityHidden(true)
    }

    private func draw(_ c: GraphicsContext, _ points: [CGPoint], down: CGFloat, _ color: Color) {
        guard let first = points.first, let last = points.last else { return }
        var line = Path()
        line.addLines(points)
        var area = line
        area.addLine(to: CGPoint(x: last.x, y: down))
        area.addLine(to: CGPoint(x: first.x, y: down))
        area.closeSubpath()
        c.fill(area, with: .color(color.opacity(0.18)))
        c.stroke(line, with: .color(color), style: StrokeStyle(lineWidth: 2, lineCap: .round, lineJoin: .round))
    }
}

import SwiftUI

enum Tab: String, CaseIterable, Identifiable {
    case overview, clean, explore, activity, timeline, startup, history
    var id: Self { self }
    var title: String { self == .clean ? "Clean up" : rawValue.capitalized }
    var symbol: String {
        switch self {
        case .overview: "internaldrive"
        case .clean: "trash"
        case .explore: "folder"
        case .activity: "waveform.path.ecg"
        case .timeline: "chart.xyaxis.line"
        case .startup: "power"
        case .history: "clock.arrow.circlepath"
        }
    }
}

struct Job: Identifiable {
    let id, title: String
    let kb: Int
    let compress: Bool
    var done: Progress?

    init(_ item: Item, kb: Int) { (id, title, self.kb, compress) = (item.id, item.title, kb, item.action == "compress") }
}

struct Cleaning {
    var jobs: [Job]
    var stopping = false
    var freed: Int { jobs.compactMap { $0.done?.kb }.reduce(0, +) }
    var position: Int { min(jobs.count, jobs.filter { $0.done != nil }.count + 1) }
    var current: Job? { jobs.first { $0.done == nil } }
}

struct Outcome { let jobs: [Job]; let before, now, safeBefore, reviewBefore: Int; let at: Date; var gained: Int { now - before } }

enum Pick: Equatable { case all, only(Set<String>) }

@MainActor @Observable final class Store {
    var status: Status?
    var asking = false
    var hogs: Hogs?
    var scan: Scan?
    var past: [Past]?
    var root: Folder?
    var home: Folder?
    var alerts: [Alert] = []
    var freeKb = 0
    var busyPct = 0.0
    var checked: Date?
    var scanned: Date?
    var scanError: String?
    var scanning = false
    var cleaning: Cleaning?
    var outcome: Outcome?
    var picks: [String: Pick] = [:]
    var opened: Set<String> = []

    var tab = Tab.overview
    var folder: Folder?
    var chosen: String?
    var explained: Explanation?
    var hog: String?

    var moments: [Moment] = []
    var startup: [StartupItem]?
    var switching: String?
    var timeline: Timeline?
    var timelineHours = 6
    var timelineUntil: Double?
    @ObservationIgnored var moving: Task<Void, Never>?
    @ObservationIgnored private lazy var stream = Stream<Hogs>(["hogs", "--live"]) { [weak self] hogs in MainActor.assumeIsolated { self?.saw(hogs) } }

    @ObservationIgnored var alertsChanged: () -> Void = {}
    @ObservationIgnored private var running: Process?

    func hear(_ event: Event) {
        switch event {
        case .sample(let s):
            (freeKb, busyPct) = (s.freeKb, s.cpuPct)
            if Date().timeIntervalSince1970 - (moments.last { !$0.apps.isEmpty }?.at ?? 0) > 10 { add(Moment(s)) }
        case .alert(let a):
            alerts = alerts.filter { $0.id != a.id } + [a]
            Task {
                await loadStatus()
                if a.kind == .cpu || a.kind == .memory { await loadHogs() }
                alertsChanged()
            }
        case .clear(let id):
            alerts.removeAll { $0.id == id }
            alertsChanged()
        case .other: break
        }
    }

    func loadStatus() async {
        guard let s: Status = try? await Engine.ask(["status"]) else { return }
        (status, alerts, freeKb, busyPct, checked) = (s, s.alerts, s.disk.freeKb, s.cpu.busyPct, Date())
    }

    func allow() async {
        asking = true
        do { try await Engine.run(Engine.process(["allow"])) } catch { Dialog.show("DiskWiz could not ask macOS", error.localizedDescription) }
        asking = false
        await refresh()
    }

    func loadHogs() async { if let h: Hogs = try? await Engine.ask(["hogs"]) { saw(h) } }

    func live(_ on: Bool) { on ? stream.start() : stream.stop() }

    private func saw(_ h: Hogs) {
        (hogs, busyPct) = (h, h.cpu.busyPct)
        add(Moment(h))
    }

    private func add(_ m: Moment) {
        moments.removeAll { $0.at >= m.at || $0.at < m.at - Moment.kept }
        moments.append(m)
    }

    func loadScan() async {
        guard !scanning else { return }
        (scanning, scanError) = (true, nil)
        do {
            scan = try await Engine.ask(["scan"], started: { p in Task { @MainActor in self.running = p } })
            (scanned, opened) = (Date(), [])
            picks = Dictionary(uniqueKeysWithValues: items.filter { $0.tier == .safe && $0.tickable }.map { ($0.id, .all) })
        } catch { scanError = error.localizedDescription }
        (scanning, running) = (false, nil)
    }

    func stopScan() { running?.terminate() }

    func loadPast() async { past = try? await Engine.ask(["history"]) }

    func loadMap() async {
        root = try? await Engine.ask(["where", "/"])
        home = try? await Engine.ask(["where", NSHomeDirectory()])
    }

    func go(to path: String, choosing child: String? = nil) async {
        guard let f: Folder = try? await Engine.ask(["where", path]) else { return }
        folder = f
        await choose(child ?? f.children.first { !$0.hidden }?.path)
    }

    func explore(_ path: String) {
        tab = .explore
        Task { await go(to: (path as NSString).deletingLastPathComponent, choosing: path) }
    }

    func choose(_ path: String?) async {
        (chosen, explained) = (path, nil)
        guard let path else { return }
        let e: Explanation? = try? await Engine.ask(["explain", path])
        if chosen == path { explained = e }
    }

    func refresh() async {
        async let status: Void = loadStatus()
        switch tab {
        case .overview:
            async let map: Void = loadMap()
            async let hogs: Void = loadHogs()
            _ = await (map, hogs)
        case .clean: await loadScan()
        case .explore: await go(to: folder?.path ?? NSHomeDirectory(), choosing: chosen)
        case .activity: if hogs == nil { await loadHogs() }
        case .timeline: await loadTimeline()
        case .startup: await loadStartup()
        case .history: await loadPast()
        }
        await status
    }

    var items: [Item] { scan?.items ?? [] }
    var safeKb: Int { max(0, (status?.reclaim.safeKb ?? 0) - (cleaning?.freed ?? 0)) }
    var reviewKb: Int { status?.reclaim.reviewKb ?? 0 }
    var shownFree: Int { freeKb + (cleaning?.freed ?? 0) }
    var busyCores: Int { Int((busyPct / 100 * Double(status?.cpu.cores ?? 0)).rounded()) }
    var worst: Alert? { alerts.min(by: Alert.first) }
    func has(_ kind: AlertKind) -> Bool { alerts.contains { $0.kind == kind } }
    func tint(_ kind: AlertKind) -> Color { alerts.filter { $0.kind == kind }.min(by: Alert.first)?.color ?? .quiet }

    func ticked(_ item: Item) -> [Item.Entry] {
        let free = item.entries.filter { $0.held == nil }
        return switch picks[item.id] {
        case .all: free
        case .only(let paths): free.filter { paths.contains($0.path) }
        case nil: []
        }
    }

    func tickedKb(_ item: Item) -> Int { picks[item.id] == .all ? item.kb : ticked(item).map(\.kb).reduce(0, +) }

    func toggle(_ item: Item) { picks[item.id] = picks[item.id] == .all ? nil : .all }

    func toggle(_ entry: Item.Entry, of item: Item) {
        let paths = Set(ticked(item).map(\.path)).symmetricDifference([entry.path])
        let free = item.entries.filter { $0.held == nil }.count
        picks[item.id] = paths.isEmpty ? nil : paths.count == free ? .all : .only(paths)
    }

    func open(_ item: Item) async {
        if opened.remove(item.id) != nil { return }
        if let total = item.entriesTotal, total > item.entries.count,
           let full: Scan = try? await Engine.ask(["scan", item.id]), let all = full.items.first,
           let n = items.firstIndex(where: { $0.id == item.id }) {
            scan?.items[n] = all
        }
        opened.insert(item.id)
    }

    var picked: [Item] { items.filter { picks[$0.id] != nil } }

    func cleanSafe() async { await cleanAtOnce(["--tier", "safe"]) { $0.tier == .safe } }

    private func cleanAtOnce(_ args: [String], _ wanted: (Item) -> Bool) async {
        if scan == nil { await loadScan() }
        let items = items.filter(wanted)
        let again = items.filter { [.again, .gone].contains(Heap($0)) }.map(\.kb).reduce(0, +)
        if again > 0, !Dialog.clean(items.map(\.kb).reduce(0, +), again: again).confirm() { return }
        await clean([args], items.map { Job($0, kb: $0.kb) })
    }

    func cleanPicked() async {
        let whole = picked.filter { picks[$0.id] == .all }.map(\.id)
        let parts = picked.filter { picks[$0.id] != .all }
        let some = ["--only", parts.map(\.id).joined(separator: ",")] + parts.flatMap(ticked).flatMap { ["--path", $0.path] }
        let runs = (whole.isEmpty ? [] : [["--only", whole.joined(separator: ",")]]) + (parts.isEmpty ? [] : [some])
        await clean(runs, picked.map { Job($0, kb: tickedKb($0)) })
    }

    private func clean(_ runs: [[String]], _ jobs: [Job]) async {
        guard cleaning == nil else { return }
        let (safe, review) = (safeKb, reviewKb)
        var (before, now): (Int?, Int?)
        (cleaning, outcome) = (Cleaning(jobs: jobs.filter { $0.kb > 0 }), nil)
        alertsChanged()
        for args in runs where cleaning?.stopping == false {
            now = nil
            do {
                let answer: Cleaned = try await Engine.ask(["clean"] + args + ["--apply"], started: { p in Task { @MainActor in self.running = p } }, line: { line in
                    guard let done: Progress = try? Engine.decode(line) else { return }
                    Task { @MainActor in self.finished(done) }
                })
                answer.results.forEach(finished)
                before = before ?? answer.freeKb - answer.dfDeltaKb
                now = answer.freeKb
            } catch {
                if cleaning?.stopping == false { Dialog.show("Cleaning stopped", error.localizedDescription) }
                break
            }
        }
        let done = cleaning?.jobs.filter { $0.done != nil } ?? []
        let start = before ?? freeKb
        (cleaning, running) = (nil, nil)
        await loadStatus()
        freeKb = now ?? freeKb
        outcome = Outcome(jobs: done, before: start, now: freeKb, safeBefore: safe, reviewBefore: review, at: Date())
        alertsChanged()
        await loadScan()
    }

    private func finished(_ done: Progress) {
        guard let n = cleaning?.jobs.firstIndex(where: { $0.id == done.id }) else { return }
        cleaning?.jobs[n].done = done
        if cleaning?.stopping == true { running?.terminate() }
    }

    func act(_ action: Alert.Action, on alert: Alert) {
        switch action.kind {
        case .clean:
            let ids = action.ids ?? []
            Task { await cleanAtOnce(["--only", ids.joined(separator: ",")]) { ids.contains($0.id) } }
        case .stop: Task { await stop(action.group ?? "") }
        case .ask:
            Task {
                do { try await Engine.run(Engine.process(["ask", alert.id])) } catch { Dialog.show("Could not open T3 Code", error.localizedDescription) }
            }
        case .open: show(action.view.flatMap(Tab.init) ?? .overview)
        case .other: break
        }
    }

    func stop(_ group: String) async {
        do {
            let plan: Stopped = try await Engine.ask(["stop", group])
            let advice = hogs?.groups.first { $0.id == group }?.advice
            guard Dialog.stop(plan, advice: advice).confirm() else { return }
            let _: Stopped = try await Engine.ask(["stop", group, "--apply"])
            try await Task.sleep(for: .seconds(1))
            await loadHogs()
            await loadStatus()
        } catch { Dialog.show("Nothing was stopped", error.localizedDescription) }
    }

    func delete(_ entry: Item.Entry, of item: Item) async {
        guard Dialog.delete(entry, of: item).confirm() else { return }
        await clean([["--only", item.id, "--path", entry.path]], [Job(item, kb: entry.kb)])
        await go(to: folder?.path ?? NSHomeDirectory())
    }

    @ObservationIgnored var show: (Tab) -> Void = { _ in }
}

extension Alert {
    var cleans: Bool { actions.contains { $0.kind == .clean } }

    static func first(_ a: Alert, _ b: Alert) -> Bool {
        (a.severity == .critical ? 1 : 0, a.raised) > (b.severity == .critical ? 1 : 0, b.raised)
    }

    var color: Color { severity == .critical ? .critical : .warn }
    var symbol: String {
        switch kind {
        case .disk: "internaldrive.fill"
        case .memory: "memorychip"
        case .cpu: "cpu"
        case .growth: "folder"
        case .other: "exclamationmark.triangle"
        }
    }
    var main: Action? { actions.first { [.clean, .stop, .open].contains($0.kind) } }
    var ask: Action? { actions.first { $0.kind == .ask } }
    var group: String? { actions.first { $0.kind == .stop }?.group }
    var view: Tab { actions.first { $0.kind == .open }?.view.flatMap(Tab.init) ?? .overview }
}

extension Alert.Action {
    var title: String { kind == .stop ? label + "…" : label }
}

extension Item {
    var tickable: Bool { actionable && [.safe, .review].contains(tier) }
}

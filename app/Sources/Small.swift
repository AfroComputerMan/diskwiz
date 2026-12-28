import SwiftUI

struct AlertView: View {
    let alert: Alert
    let act: (Alert.Action?) -> Void
    @Environment(Store.self) private var store

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: alert.symbol).font(.system(size: 17)).foregroundStyle(alert.color).frame(width: 24, height: 20).accessibilityHidden(true)
                Button { store.show(alert.view); act(nil) } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(alert.title).font(.strong)
                        Text(alert.body).font(.plain).foregroundStyle(.quiet).fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityHint("Shows the details")
                Button { act(nil) } label: {
                    Image(systemName: "xmark").font(.system(size: 9, weight: .medium)).foregroundStyle(.quiet).frame(width: 24, height: 24).background(.ghost, in: .circle)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Close")
            }
            drawing
            foot.frame(height: 30)
        }
        .padding(14)
        .frame(width: 360)
    }

    @ViewBuilder private var drawing: some View {
        if let status = store.status {
            VStack(spacing: 8) {
                switch alert.kind {
                case .disk:
                    EdgeBar(free: store.shownFree, safe: store.safeKb, review: store.reviewKb, height: 14)
                    Marks(marks: [.init(x: 0, text: "\(gb(store.reviewKb)) more to review"),
                                  .init(x: EdgeMap(free: store.shownFree, safe: store.safeKb, review: store.reviewKb, width: 332).tickX, text: "Warns below 15\u{a0}GB")])
                case .memory:
                    MemoryBar(memory: status.memory, hot: true, height: 14)
                    captions("\(gb(status.memory.totalKb, whole: true)) installed", "\(gb(status.memory.swapUsedKb, whole: true)) on disk")
                case .cpu:
                    if let hog = store.hogs?.groups.first(where: { $0.id == alert.group }) {
                        Cores(busy: Int((hog.cpuPct / 100).rounded()), cores: status.cpu.cores, color: .warn, height: 14)
                        captions("\(hog.name) alone", "\(status.cpu.cores) cores")
                    }
                default: EmptyView()
                }
            }
        }
    }

    private func captions(_ left: String, _ right: String) -> some View {
        HStack { Text(left); Spacer(); Text(right) }.font(.small).foregroundStyle(.quiet)
    }

    @ViewBuilder private var foot: some View {
        if alert.cleans, let c = store.cleaning {
            HStack(spacing: 8) {
                ProgressView(value: Double(c.freed), total: Double(max(1, c.jobs.map(\.kb).reduce(0, +)))).tint(.action)
                Text("\(c.position) of \(c.jobs.count)").font(.plain).foregroundStyle(.quiet).number()
            }
        } else if alert.cleans, let o = store.outcome, o.at.timeIntervalSince1970 > alert.raised {
            Label("\(gb(max(0, o.gained))) freed", systemImage: "checkmark.circle.fill").font(.strong).foregroundStyle(.go).frame(maxWidth: .infinity, alignment: .trailing)
        } else {
            HStack(spacing: 8) {
                Spacer()
                if let ask = alert.ask { Button(ask.title) { act(ask) }.controlSize(.large) }
                if let main = alert.main { Button(main.title) { act(main) }.main() }
            }
            .lineLimit(1)
        }
    }
}

struct Vitals: View {
    let title, value: String
    let color: Color

    var body: some View {
        HStack {
            Text(title).font(.strong)
            Spacer()
            Text(value).font(.plain).foregroundStyle(color).number()
        }
        .accessibilityElement(children: .combine)
    }

    static func memory(_ m: Memory, color: Color) -> Vitals {
        let bar = MemoryBar(memory: m, hot: false, height: 0)
        let swapped = m.swapUsedKb >= 1 << 20
        return Vitals(title: "Memory", value: swapped ? "\(gb(m.swapUsedKb, whole: true)) swapped to disk" : "\(gb(bar.used, whole: true).dropLast(3)) of \(gb(m.totalKb, whole: true)) in use", color: color)
    }
}

struct HogIcon: View {
    let group: Group

    var body: some View {
        if group.kind == .app, let icon = group.pids.lazy.compactMap({ NSRunningApplication(processIdentifier: $0)?.icon }).first {
            Image(nsImage: icon).resizable().frame(width: 20, height: 20)
        } else {
            Image(systemName: symbol).font(.system(size: 10)).foregroundStyle(.onUsed).frame(width: 20, height: 20)
                .background([.agent, .server].contains(group.kind) ? .used1 : .used2, in: .rect(cornerRadius: 5))
        }
    }

    private var symbol: String {
        switch group.kind {
        case .app: "macwindow"
        case .agent: "terminal"
        case .server: "server.rack"
        case .system: "gearshape"
        case .other: "app.dashed"
        }
    }
}

struct HogRow: View {
    let hog: Bundled
    @Environment(Store.self) private var store

    var body: some View {
        Button { store.hog = hog.id; store.show(.activity) } label: {
            HStack(spacing: 8) {
                HogIcon(group: hog.groups[0]).accessibilityHidden(true)
                Text(hog.title).font(.plain).lineLimit(1).truncationMode(.middle)
                Spacer()
                Text(gb(hog.footprintKb)).font(.plain).foregroundStyle(.quiet).number()
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityHint("Shows it in Activity")
    }
}

struct Bundled: Identifiable {
    let id: String
    let groups: [Group]
    var title: String { groups.count == 1 ? groups[0].name : "\(groups.count) \(id) sessions" }
    var footprintKb: Int { groups.map(\.footprintKb).reduce(0, +) }
    var residentKb: Int { groups.map(\.residentKb).reduce(0, +) }
    var cpuPct: Double { groups.map(\.cpuPct).reduce(0, +) }
    var gpuPct: Double { groups.map(\.gpuPct).reduce(0, +) }

    static func all(_ groups: [Group]) -> [Bundled] {
        Dictionary(grouping: groups) { g in g.kind == .agent ? String(g.name.split(separator: ":")[0]) : g.id }
            .map { Bundled(id: $0.key, groups: $0.value) }
            .sorted { ($0.footprintKb, $0.id) > ($1.footprintKb, $1.id) }
    }
}

struct PopoverView: View {
    @Environment(Store.self) private var store
    @Local private var login = LoginItem.isOn

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            head
            if store.cleaning == nil, let alert = store.worst { issue(alert) }
            if let status = store.status { vitals(status) } else { ProgressView().controlSize(.small).frame(maxWidth: .infinity).padding(40) }
            if let c = store.cleaning { cleaning(c) } else { cleanButton }
            if store.cleaning == nil, let hogs = store.hogs {
                Divider()
                VStack(alignment: .leading, spacing: 10) {
                    Text("Using the most memory").font(.small).foregroundStyle(.quiet)
                    ForEach(Bundled.all(hogs.groups).filter { $0.groups[0].kind != .system }.prefix(3)) { HogRow(hog: $0) }
                }
                .padding(.top, -8)
            }
            Divider()
            HStack {
                Button("Open diskwiz") { store.show(store.tab) }
                Spacer()
                if let checked = store.checked { Text("Checked \(ago(checked))").font(.small).foregroundStyle(.quiet) }
            }
            .padding(.top, -6)
        }
        .padding(16)
        .frame(width: 340)
    }

    private var head: some View {
        HStack(spacing: 8) {
            if let c = store.cleaning {
                Image(systemName: "arrow.triangle.2.circlepath").foregroundStyle(.quiet)
                Text("Cleaning, \(c.position) of \(c.jobs.count)")
            } else if let alert = store.worst {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(alert.color)
                Text(alert.title)
            } else {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(.go)
                Text(store.outcome.map { "\(gb(max(0, $0.gained))) freed" } ?? "All fine")
            }
            Spacer()
            Menu {
                Toggle("Open at Login", isOn: $login)
                Button("Check Now") { Task { await store.loadStatus(); await store.loadHogs() } }
                Divider()
                Button("Quit diskwiz") { NSApp.terminate(nil) }
            } label: {
                Image(systemName: "ellipsis.circle").font(.system(size: 15)).foregroundStyle(.quiet)
            }
            .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
            .accessibilityLabel("More")
            .onChange(of: login) {
                if login != LoginItem.isOn { LoginItem.isOn = login }
                login = LoginItem.isOn
            }
        }
        .font(.title)
    }

    private func issue(_ alert: Alert) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: alert.symbol).font(.system(size: 14)).foregroundStyle(alert.color).frame(width: 20).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 8) {
                Text(alert.body).font(.plain).fixedSize(horizontal: false, vertical: true)
                HStack(spacing: 8) {
                    if let main = alert.main { Button(main.title) { store.act(main, on: alert) }.buttonStyle(.borderedProminent).tint(.action) }
                    if let ask = alert.ask { Button(ask.title) { store.act(ask, on: alert) } }
                }
                .lineLimit(1)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(alert.severity == .critical ? .criticalBox : .warnBox, in: .rect(cornerRadius: 10))
    }

    @ViewBuilder private func vitals(_ status: Status) -> some View {
        let (free, safe, review) = (store.shownFree, store.safeKb, store.reviewKb)
        VStack(spacing: 9) {
            Vitals(title: "Disk", value: "\(gb(free, whole: store.cleaning == nil)) free of \(gb(status.disk.totalKb, whole: true))", color: store.tint(.disk))
            EdgeBar(free: free, safe: safe, review: review, height: 16)
            Marks(marks: [.init(x: 0, text: safe + review > 0 ? "\(gb(safe + review)) can go" : "Nothing can go"),
                          .init(x: EdgeMap(free: free, safe: safe, review: review, width: 308).tickX, text: "Warns below 15\u{a0}GB")])
        }
        VStack(spacing: 6) {
            Vitals.memory(status.memory, color: store.tint(.memory))
            MemoryBar(memory: status.memory, hot: store.has(.memory), height: 10)
        }
        VStack(spacing: 6) {
            Vitals(title: "CPU", value: "\(store.busyCores) of \(status.cpu.cores) cores busy", color: store.tint(.cpu))
            Cores(busy: store.busyCores, cores: status.cpu.cores, height: 10)
        }
    }

    @ViewBuilder private var cleanButton: some View {
        let safe = store.safeKb
        let button = Button { Task { await store.cleanSafe() } } label: {
            Text(safe > 0 ? "Clean \(gb(safe))" : "Nothing to clean").frame(maxWidth: .infinity)
        }
        .disabled(safe == 0)
        if store.worst == nil, safe > 0 { button.buttonStyle(.borderedProminent).tint(.action).controlSize(.large) } else { button.controlSize(.large) }
    }

    @ViewBuilder private func cleaning(_ c: Cleaning) -> some View {
        Divider()
        VStack(spacing: 14) {
            let first = max(0, c.position - 2)
            ForEach(c.jobs.dropFirst(first).prefix(4)) { job in
                HStack(spacing: 8) {
                    let now = job.id == c.current?.id
                    JobIcon(job: job, now: now)
                    Text(job.title).lineLimit(1).truncationMode(.middle).foregroundStyle(job.done != nil || now ? Color.primary : .quiet)
                    Spacer()
                    Text(job.done.map { "\(gb($0.kb)) freed" } ?? gb(job.kb) + (now ? ", \(job.compress ? "compressing" : "deleting")" : "")).foregroundStyle(.quiet).number()
                }
                .font(.plain)
                .accessibilityElement(children: .combine)
            }
            StopAfterThis().frame(maxWidth: .infinity)
        }
    }
}

struct JobIcon: View {
    let job: Job
    let now: Bool

    var body: some View {
        Image(systemName: job.done == nil ? "arrow.triangle.2.circlepath" : job.done?.kb == 0 ? "exclamationmark.circle.fill" : "checkmark.circle.fill")
            .foregroundStyle(job.done == nil ? .quiet : job.done?.kb == 0 ? .warn : .go)
            .opacity(job.done == nil && !now ? 0 : 1)
            .frame(width: 18)
            .accessibilityHidden(true)
    }
}

struct StopAfterThis: View {
    @Environment(Store.self) private var store

    var body: some View {
        let stopping = store.cleaning?.stopping == true
        Button { store.cleaning?.stopping = true } label: {
            Text(stopping ? "Stopping after this one" : "Stop after this one").frame(maxWidth: .infinity)
        }
        .controlSize(.large)
        .disabled(stopping)
    }
}

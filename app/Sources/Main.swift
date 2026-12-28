import SwiftUI

struct MainView: View {
    @Environment(Store.self) private var store

    var body: some View {
        NavigationSplitView {
            List(Tab.allCases, selection: Binding { store.tab } set: { store.tab = $0 ?? store.tab }) { tab in
                Label {
                    HStack {
                        Text(tab.title)
                        Spacer()
                        badge(tab)
                    }
                } icon: { Image(systemName: tab.symbol) }
            }
            .listItemTint(.monochrome)
            .toolbar(removing: .sidebarToggle)
            .navigationSplitViewColumnWidth(min: 192, ideal: 192, max: 192)
        } detail: {
            view
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .navigationTitle(store.tab.title)
                .navigationSubtitle(subtitle)
                .toolbar {
                    if store.tab == .activity {
                        ToolbarItem { Text("Live, every 2 seconds").font(.small).foregroundStyle(.quiet) }.sharedBackgroundVisibility(.hidden)
                    } else if store.tab == .clean, store.scanning, store.scan == nil {
                        ToolbarItem { Button("Stop") { store.stopScan() } }
                    } else {
                        if let checked = store.checked {
                            ToolbarItem { Text("Checked \(ago(checked))").font(.small).foregroundStyle(.quiet) }.sharedBackgroundVisibility(.hidden)
                        }
                        ToolbarItem {
                            Button("Check again", systemImage: "arrow.clockwise") { Task { await store.refresh() } }.help("Check again")
                        }
                    }
                }
        }
        .font(.plain)
        .task(id: store.tab) { await store.refresh() }
    }

    @ViewBuilder private var view: some View {
        switch store.tab {
        case .overview: OverviewView()
        case .clean: CleanView()
        case .explore: ExploreView()
        case .activity: ActivityView()
        case .timeline: TimelineView()
        case .startup: StartupView()
        case .history: HistoryView()
        }
    }

    @ViewBuilder private func badge(_ tab: Tab) -> some View {
        if let alert = store.alerts.filter({ $0.view == tab }).min(by: Alert.first) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(alert.color).accessibilityLabel(alert.title)
        } else if tab == .clean, store.safeKb > 0 {
            Text(gb(store.safeKb)).font(.small).foregroundStyle(.quiet).number()
        }
    }

    private var subtitle: String {
        let can = store.safeKb + store.reviewKb
        return switch store.tab {
        case .overview: ""
        case .clean where store.outcome != nil: "Finished at \(clock(store.outcome!.at))"
        case .clean where store.scanError != nil: store.scanned.map { "Last list is from \(clock($0))" } ?? ""
        case .clean where store.scan == nil: "First look at this disk"
        case .clean: can > 0 ? "\(gb(can)) can go, \(gb(store.items.map(\.heldKb).reduce(0, +))) is kept" : "Nothing can go right now"
        case .explore: "Biggest first. An outlined folder is hidden in Finder."
        case .activity: "Click a column to sort by it, or a row to follow that app"
        case .timeline: "Scroll sideways to go back in time"
        case .startup: "A change counts from your next login"
        case .history: "Last 30 days"
        }
    }
}

struct OverviewView: View {
    @Environment(Store.self) private var store

    var body: some View {
        if let status = store.status {
            ScrollView {
                VStack(alignment: .leading, spacing: 28) {
                    HStack(alignment: .top) {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("\(gb(store.shownFree, whole: true)) free of \(gb(status.disk.totalKb, whole: true))").font(.large)
                            sentence
                        }
                        Spacer()
                        clean
                    }
                    disk(status)
                    if !store.alerts.isEmpty {
                        VStack(spacing: 8) { ForEach(store.alerts.sorted(by: Alert.first), id: \.id) { IssueBox(alert: $0) } }
                    }
                    if let closed = status.closed { ClosedBox(closed: closed) }
                    HStack(alignment: .top, spacing: 40) {
                        grew(status).frame(maxWidth: .infinity)
                        memory(status).frame(width: 308)
                    }
                }
                .padding(EdgeInsets(top: 16, leading: 28, bottom: 28, trailing: 20))
            }
        } else {
            Waiting(text: "Reading the disk. The first look takes about a minute.")
        }
    }

    @ViewBuilder private var sentence: some View {
        let can = store.safeKb + store.reviewKb
        HStack(spacing: 4) {
            if let c = store.cleaning {
                Text("Cleaning \(c.current?.title ?? ""), \(c.position) of \(c.jobs.count).")
            } else if let o = store.outcome {
                Text("\(gb(max(0, o.gained))) more free space.")
                Button("Show the result") { store.tab = .clean }.buttonStyle(.link)
            } else {
                Text(can > 0 ? "\(gb(can)) can go. \(gb(store.safeKb)) of it you will not miss." : "Nothing can go right now.")
            }
        }
        .foregroundStyle(.quiet)
    }

    @ViewBuilder private var clean: some View {
        if store.cleaning != nil {
            StopAfterThis().fixedSize()
        } else {
            let safe = store.safeKb
            Button(safe > 0 ? "Clean \(gb(safe))" : "Nothing to clean") { Task { await store.cleanSafe() } }.main().disabled(safe == 0)
        }
    }

    private func disk(_ status: Status) -> some View {
        let (free, safe, review) = (store.shownFree, store.safeKb, store.reviewKb)
        return GeometryReader { box in
            let e = EdgeMap(free: free, safe: safe, review: review, width: box.size.width)
            VStack(alignment: .leading, spacing: 0) {
                DiskBar(blocks: Block.all(status, root: store.root, home: store.home, free: free, safe: safe, review: review), total: status.disk.totalKb)
                Path { p in
                    let from = box.size.width * (1 - e.span / Double(status.disk.totalKb))
                    p.addLines([CGPoint(x: from, y: 0), CGPoint(x: box.size.width, y: 0), CGPoint(x: box.size.width, y: 18), CGPoint(x: 0, y: 18)])
                }
                .fill(.open).frame(height: 18).padding(.bottom, 3)
                EdgeBar(free: free, safe: safe, review: review, height: 28)
                    .overlay(alignment: .leading) {
                        ZStack(alignment: .leading) {
                            inside(gb(review), from: e.reviewX, to: e.safeX, .plain)
                            inside("\(gb(free, whole: true)) free", from: e.freeX, to: box.size.width, .strong)
                        }
                    }
                Marks(marks: (review > 0 ? [.init(x: e.reviewX, text: "To review first")] : [])
                    + (safe > 0 ? [.init(x: e.safeX, text: "Safe, \(gb(safe))", color: .go)] : [])
                    + [.init(x: e.tickX, text: "Warns below 15\u{a0}GB")])
                    .padding(.top, 7)
            }
        }
        .frame(height: 44 + 18 + 3 + 28 + 21)
    }

    private func inside(_ text: String, from: CGFloat, to: CGFloat, _ font: Font) -> some View {
        ViewThatFits(in: .horizontal) {
            Text(text).font(font).number().padding(.horizontal, 9)
            Color.clear
        }
        .frame(width: max(0, to - from), height: 28, alignment: .leading)
        .offset(x: from)
        .accessibilityHidden(true)
    }

    private func grew(_ status: Status) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            let day = status.grew.first.map { Date(timeIntervalSince1970: $0.since) }
            Text(day.map { -$0.timeIntervalSinceNow > 2 * 86400 ? "Grew since \(clock($0, "EEE d MMM"))" : "Grew since yesterday" } ?? "Grew since yesterday")
                .font(.strong).padding(.bottom, 6)
            if status.grew.isEmpty { Text("No folder grew by much.").foregroundStyle(.quiet).padding(.top, 6) }
            ForEach(status.grew, id: \.path) { g in
                Button { store.explore(g.path) } label: {
                    HStack(spacing: 16) {
                        Text(tilde(g.path)).lineLimit(1).truncationMode(.middle)
                        Spacer()
                        Meter(share: Double(g.kb) / Double(max(1, status.grew[0].kb)), width: 72)
                        Text("+\(gb(g.kb))").foregroundStyle(.quiet).number().frame(width: 56, alignment: .trailing)
                    }
                    .frame(height: 28)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityHint("Opens it in Explore")
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func memory(_ status: Status) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Vitals.memory(status.memory, color: store.tint(.memory))
            MemoryBar(memory: status.memory, hot: store.has(.memory), height: 10).padding(.bottom, 8)
            if let hogs = store.hogs {
                VStack(spacing: 8) { ForEach(Bundled.all(hogs.groups).filter { $0.groups[0].kind != .system }.prefix(4)) { HogRow(hog: $0) } }
            }
        }
    }
}

struct Waiting: View {
    let text: String

    var body: some View {
        VStack(spacing: 12) {
            ProgressView()
            Text(text).foregroundStyle(.quiet)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

struct IssueBox: View {
    let alert: Alert
    @Environment(Store.self) private var store

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: alert.symbol).font(.system(size: 16)).foregroundStyle(alert.color).frame(width: 24).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(alert.title).font(.strong)
                Text(alert.body).fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            if let ask = alert.ask { Button(ask.title) { store.act(ask, on: alert) } }
            if let main = alert.main { Button(main.title) { store.act(main, on: alert) } }
        }
        .padding(12)
        .background(alert.severity == .critical ? .criticalBox : .warnBox, in: .rect(cornerRadius: 10))
    }
}

struct ClosedBox: View {
    let closed: String
    @Environment(Store.self) private var store

    static func openSettings() {
        NSWorkspace.shared.activateFileViewerSelecting([Bundle.main.bundleURL])
        NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")!)
    }

    var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "lock.fill").font(.system(size: 16)).foregroundStyle(.quiet).frame(width: 24).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Some folders are closed to DiskWiz").font(.strong)
                Text("Nothing in \(closed) is measured or cleaned. macOS asks you about each folder, or an admin can open all of them with Full Disk Access.").fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            Button("Full Disk Access") { Self.openSettings() }
            Button(store.asking ? "Waiting for macOS" : "Ask me") { Task { await store.allow() } }.disabled(store.asking)
        }
        .padding(12)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 10))
    }
}

struct Block: Identifiable {
    enum Look { case hidden, used(Color), review, safe, free }
    let id: String
    let kb: Int
    let look: Look
    var path: String?

    static func all(_ s: Status, root: Folder?, home: Folder?, free: Int, safe: Int, review: Int) -> [Block] {
        let top = root?.children ?? []
        let apart = ["Users", "Applications", "Volumes"]
        let inHome = (home?.children ?? []).sorted { $0.kb > $1.kb }.prefix(3)
        var used = [Block(id: "macOS", kb: top.filter { !apart.contains($0.name) }.map(\.kb).reduce(0, +), look: .used(.used3), path: "/")]
        used += top.filter { $0.name == "Applications" }.map { Block(id: $0.name, kb: $0.kb, look: .used(.used2), path: $0.path) }
        used += zip(inHome, [Color.used1, .used2, .used3]).map { Block(id: $0.name, kb: $0.kb, look: .used($1), path: $0.path) }
        let rest = s.disk.totalKb - free - safe - review - s.disk.hiddenKb - used.map(\.kb).reduce(0, +)
        return ([Block(id: "Hidden", kb: s.disk.hiddenKb, look: .hidden)] + used
            + [Block(id: "Other", kb: rest, look: .used(.used2), path: home?.path), Block(id: "To review", kb: review, look: .review),
               Block(id: "Safe to clean", kb: safe, look: .safe), Block(id: "Free", kb: free, look: .free)]).filter { $0.kb > 0 }
    }
}

struct DiskBar: View {
    let blocks: [Block]
    let total: Int
    @Environment(Store.self) private var store

    var body: some View {
        GeometryReader { box in
            let scale = (box.size.width - 2 * CGFloat(blocks.count - 1)) / CGFloat(max(total, blocks.map(\.kb).reduce(0, +)))
            HStack(spacing: 2) {
                ForEach(blocks) { b in
                    Button { open(b) } label: { drawn(b).frame(width: max(2, CGFloat(b.kb) * scale), height: 44).contentShape(.rect) }
                        .buttonStyle(.plain)
                        .help("\(b.id), \(gb(b.kb))" + (b.id == "Hidden" ? ". macOS does not let diskwiz look inside." : ""))
                        .accessibilityLabel("\(b.id), \(gb(b.kb))")
                }
            }
            .clipShape(.rect(cornerRadius: 6))
        }
        .frame(height: 44)
    }

    @ViewBuilder private func drawn(_ b: Block) -> some View {
        switch b.look {
        case .hidden: Hatch().overlay(alignment: .leading) { label(b, .primary, back: .track) }
        case .used(let color): Rectangle().fill(color).overlay(alignment: .leading) { label(b, .onUsed) }
        case .review: Rectangle().fill(.review).strokeBorder(.safe)
        case .safe: Rectangle().fill(.safe)
        case .free:
            UnevenRoundedRectangle(bottomTrailingRadius: 6, topTrailingRadius: 6).fill(.open).strokeBorder(.strongLine)
                .overlay(alignment: .leading) { label(b, .primary) }
        }
    }

    private func label(_ b: Block, _ color: Color, back: Color = .clear) -> some View {
        ViewThatFits(in: .horizontal) {
            VStack(alignment: .leading, spacing: 1) {
                Text(b.id).fontWeight(.semibold)
                Text(gb(b.kb, whole: b.id == "Free"))
            }
            .font(.small).monospacedDigit().lineLimit(1).fixedSize().foregroundStyle(color)
            .padding(4).background(back).padding(.leading, 4)
            Color.clear
        }
    }

    private func open(_ b: Block) {
        guard let path = b.path else { return store.tab = b.id == "Free" || b.id == "Hidden" ? store.tab : .clean }
        store.tab = .explore
        Task { await store.go(to: path) }
    }
}

struct HistoryView: View {
    @Environment(Store.self) private var store

    var body: some View {
        let past = (store.past ?? []).filter { $0.ts > Date().timeIntervalSince1970 - 30 * 86400 }
        if store.past == nil {
            Waiting(text: "Reading what was cleaned")
        } else if past.isEmpty {
            Empty(symbol: "clock.arrow.circlepath", color: .quiet, title: "Nothing was cleaned yet", text: "After a clean you can see here what was freed and how much of it came back.") {
                Button("Go to Clean up") { store.tab = .clean }.controlSize(.large)
            }
        } else {
            VStack(alignment: .leading, spacing: 4) {
                Text("\(gb(past.map(\.kb).reduce(0, +))) cleaned, \(gb(past.map(\.cameBackKb).reduce(0, +))) came back").font(.large)
                Text("What comes back quickly is not worth cleaning again and again.").foregroundStyle(.quiet)
                HStack(spacing: 0) {
                    Text("When").frame(width: 128, alignment: .leading)
                    Text("What").frame(maxWidth: .infinity, alignment: .leading)
                    Text("Freed").frame(width: 70, alignment: .trailing)
                    Text("Came back since").frame(width: 204, alignment: .leading).padding(.leading, 32)
                }
                .font(.small).foregroundStyle(.quiet).padding(.horizontal, 8).padding(.top, 24)
                Divider()
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(past.enumerated()), id: \.offset) { row($1); Divider() }
                    }
                }
            }
            .padding(EdgeInsets(top: 16, leading: 28, bottom: 0, trailing: 20))
        }
    }

    private func row(_ p: Past) -> some View {
        HStack(spacing: 0) {
            Text(when(Date(timeIntervalSince1970: p.ts))).foregroundStyle(.quiet).number().frame(width: 128, alignment: .leading)
            Text(p.title).lineLimit(1).truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
            Text(gb(p.kb)).number().frame(width: 70, alignment: .trailing)
            HStack(spacing: 10) {
                Meter(share: Double(p.cameBackKb) / Double(max(1, p.kb)), color: .strongLine, width: 120)
                Text(p.cameBackKb > 0 ? gb(p.cameBackKb) : "Nothing yet").foregroundStyle(.quiet).number()
            }
            .frame(width: 204, alignment: .leading).padding(.leading, 32)
        }
        .padding(.horizontal, 8)
        .frame(height: 34)
        .accessibilityElement(children: .combine)
    }
}

struct Empty<Buttons: View>: View {
    let symbol: String
    let color: Color
    let title, text: String
    @ViewBuilder let buttons: Buttons

    var body: some View {
        VStack(spacing: 6) {
            Image(systemName: symbol).font(.system(size: 32)).foregroundStyle(color).padding(.bottom, 14).accessibilityHidden(true)
            Text(title).font(.title)
            Text(text).foregroundStyle(.quiet).multilineTextAlignment(.center).lineSpacing(3).frame(maxWidth: 420)
            HStack(spacing: 8) { buttons }.padding(.top, 14)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

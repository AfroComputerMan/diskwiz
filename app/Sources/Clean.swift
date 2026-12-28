import SwiftUI

extension Cost {
    var symbol: String {
        switch self {
        case .none: "checkmark.circle"
        case .automatic: "arrow.triangle.2.circlepath"
        case .download: "arrow.down.circle"
        case .compile: "hammer"
        case .lost, .other: "xmark.bin"
        }
    }
    var color: Color {
        switch self {
        case .none, .automatic: .go
        case .download, .compile: .warn
        case .lost, .other: .critical
        }
    }
}

enum Heap: CaseIterable {
    case nothing, itself, again, gone, yours

    init(_ item: Item) {
        self = switch item.cost {
        case _ where [.manual, .other].contains(item.tier): .yours
        case .none: .nothing
        case .automatic: .itself
        case .download, .compile: .again
        case .lost, .other: .gone
        }
    }

    var title: String {
        switch self {
        case .nothing: "Nothing lost"
        case .itself: "Comes back by itself"
        case .again: "Downloaded or built again"
        case .gone: "Gone for good"
        case .yours: "Only you can decide"
        }
    }
    var text: String {
        switch self {
        case .nothing: "Installers and archives that already did their job"
        case .itself: "The app fills it again while you use it"
        case .again: "The next install or build takes longer"
        case .gone: "Nothing brings these back. Look before you tick."
        case .yours: "diskwiz never deletes these. It shows where they are."
        }
    }
    private var cost: Cost? { [.nothing: Cost.none, .itself: .automatic, .again: .download, .gone: .lost][self] }
    var symbol: String { cost?.symbol ?? "person.crop.circle" }
    var color: Color { cost?.color ?? .quiet }
}

struct CleanView: View {
    @Environment(Store.self) private var store
    @Environment(\.accessibilityReduceMotion) private var still
    @Local private var preview = false
    @Local private var showOld = false
    @Local private var row: String?

    var body: some View {
        let can = store.items.contains { $0.tickable }
        if let error = store.scanError, !showOld {
            failed(error)
        } else if let outcome = store.outcome {
            OutcomeView(outcome: outcome)
        } else if store.scan == nil {
            first
        } else if !can, store.cleaning == nil, !showOld {
            empty
        } else {
            VStack(spacing: 0) {
                list
                Divider()
                foot
            }
            .sheet(isPresented: $preview) { PreviewSheet() }
        }
    }

    private var list: some View {
        ScrollViewReader { scroll in
            List(selection: $row) {
                Color.clear.frame(height: 4).listRowSeparator(.hidden).selectionDisabled()
                ForEach(Heap.allCases, id: \.self) { heap in
                    let items = store.items.filter { Heap($0) == heap && $0.kb + $0.heldKb > 0 }
                    if !items.isEmpty {
                        Head(heap: heap, kb: items.map(\.kb).reduce(0, +))
                        ForEach(items) { item in
                            ItemRow(item: item, chosen: row == item.id).tag(item.id)
                            if store.opened.contains(item.id) {
                                ForEach(item.entries, id: \.path) { entry in
                                    let id = item.id + "\n" + entry.path
                                    EntryRow(entry: entry, item: item, chosen: row == id).tag(id)
                                }
                            }
                        }
                        Color.clear.frame(height: 8).listRowSeparator(.hidden).selectionDisabled()
                    }
                }
            }
            .plainRows()
            .disabled(store.cleaning != nil)
            .onKeyPress(.space) { tick(); return .handled }
            .onKeyPress(.rightArrow) { fold(open: true); return .handled }
            .onKeyPress(.leftArrow) { fold(open: false); return .handled }
            .onChange(of: store.scan == nil ? nil : store.opened.first, initial: true) { _, id in if let id, row == nil { scroll.scrollTo(id, anchor: .center) } }
        }
    }

    private var chosen: (Item, Item.Entry?)? {
        let parts = row?.split(separator: "\n", maxSplits: 1).map(String.init) ?? []
        guard let item = store.items.first(where: { $0.id == parts.first }) else { return nil }
        return (item, parts.count > 1 ? item.entries.first { $0.path == parts[1] } : nil)
    }

    private func tick() {
        guard let (item, entry) = chosen, item.tickable else { return }
        if let entry { if entry.held == nil { store.toggle(entry, of: item) } } else { store.toggle(item) }
    }

    private func fold(open: Bool) {
        guard let (item, _) = chosen, store.opened.contains(item.id) != open else { return }
        Task { await store.open(item) }
        row = item.id
    }

    @ViewBuilder private var foot: some View {
        let kb = store.picked.map(store.tickedKb).reduce(0, +)
        HStack {
            if let c = store.cleaning {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Cleaning \(c.current?.title ?? ""), \(c.position) of \(c.jobs.count)").font(.strong)
                    ProgressView(value: Double(c.freed), total: Double(max(1, c.jobs.map(\.kb).reduce(0, +)))).tint(.action).frame(maxWidth: 320)
                }
                Spacer()
                StopAfterThis().fixedSize()
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(gb(kb)) ticked").font(.strong)
                    Text(note).font(.small).foregroundStyle(.quiet)
                }
                .accessibilityElement(children: .combine)
                Spacer()
                Button("\(store.verb) \(gb(kb))…") { preview = true }.main(store.costly ? .delete : .action).disabled(kb == 0)
            }
        }
        .padding(EdgeInsets(top: 0, leading: 28, bottom: 0, trailing: 20))
        .frame(height: 55)
    }

    private var note: String {
        let heaps = store.picked.map { Heap($0) }
        let how = heaps.contains(.gone) ? "Some of it is gone for good." : heaps.contains(.again) ? "Some of it has to be downloaded or built again." : "None of them has to be downloaded again."
        return heaps.isEmpty ? "Tick what may go." : "\(count(heaps.count, "item", "items")). \(how)"
    }

    private var first: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text("Reading folders").font(.strong)
                Spacer()
                if let dirs = store.status?.index.dirs { Text("\(dirs.formatted(.number.locale(Locale(identifier: "en_GB")))) so far").foregroundStyle(.quiet).number() }
            }
            if !still { ProgressView().progressViewStyle(.linear).accessibilityLabel("Reading folders") }
            Text("The first look takes about a minute. After that diskwiz only reads what changed.").foregroundStyle(.quiet)
            ForEach([Heap.nothing, .itself, .again], id: \.self) { heap in
                Head(heap: heap, kb: nil).padding(.top, 20)
                ForEach(0..<2) { n in
                    HStack(spacing: 20) {
                        RoundedRectangle(cornerRadius: 3).frame(width: 14, height: 14)
                        RoundedRectangle(cornerRadius: 3).frame(width: n == 0 ? 160 : 120, height: 10)
                        Spacer()
                        RoundedRectangle(cornerRadius: 3).frame(width: 44, height: 10)
                    }
                    .foregroundStyle(.ghost).frame(height: 28).accessibilityHidden(true)
                }
            }
            Spacer()
        }
        .padding(EdgeInsets(top: 20, leading: 28, bottom: 0, trailing: 20))
    }

    private var empty: some View {
        let held = store.items.filter { $0.heldKb > 0 }
        let why = held.count == 1 ? held[0].entries.first { $0.held != nil }?.held : nil
        let kept = held.isEmpty ? "" : "\n\(gb(held.map(\.heldKb).reduce(0, +))) is kept" + (why.map { ": \($0)." } ?? " because it is in use or too new.")
        return Empty(symbol: "checkmark.circle", color: .go, title: "Nothing to clean", text: "\(gb(store.freeKb, whole: true)) is free. diskwiz looks again every 10 minutes.\(kept)") {
            if !held.isEmpty { Button("Show what is kept") { showOld = true }.controlSize(.large) }
            Button("Explore the disk") { store.tab = .explore }.controlSize(.large)
        }
    }

    private func failed(_ error: String) -> some View {
        let old = store.scan == nil ? nil : store.scanned.map { clock($0) }
        return Empty(symbol: "exclamationmark.triangle", color: .warn, title: "The scan did not finish",
                     text: "\(error.replacingOccurrences(of: "diskwiz: ", with: "").capitalizedFirst).\nNothing was deleted." + (old.map { " The list from \($0) is still here." } ?? "")) {
            Button("Copy details") {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(error, forType: .string)
            }.controlSize(.large)
            if let old { Button("Show the \(old) list") { showOld = true }.controlSize(.large) }
            Button("Try again") { showOld = false; Task { await store.loadScan() } }.main()
        }
    }
}

extension String {
    var capitalizedFirst: String { prefix(1).uppercased() + dropFirst() }
}

extension View {
    func plainRows() -> some View {
        listStyle(.plain).environment(\.defaultMinListRowHeight, 1).scrollContentBackground(.hidden)
    }

    func flatRow(_ height: CGFloat, leading: CGFloat = 18, trailing: CGFloat = 10, chosen: Bool = false) -> some View {
        frame(height: height).listRowInsets(EdgeInsets(top: 0, leading: leading, bottom: 0, trailing: trailing)).listRowSeparator(.hidden)
            .listRowBackground(chosen ? Rectangle().fill(.background).overlay {
                RoundedRectangle(cornerRadius: 6).fill(.chosen).padding(.leading, max(10, leading + 4)).padding(.trailing, max(10, trailing + 4))
            } : nil)
    }
}

extension Store {
    var costly: Bool { picked.contains { $0.tier != .safe && [.again, .gone].contains(Heap($0)) } }
    var verb: String { costly ? "Delete" : "Clean" }
}

private struct Head: View {
    let heap: Heap
    let kb: Int?

    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: heap.symbol).foregroundStyle(heap.color).frame(width: 18)
            Text(heap.title).font(.strong)
            Text(kb == nil ? "Still looking" : heap.text).font(.small).foregroundStyle(.quiet)
            Spacer()
            if let kb { Text(gb(kb)).font(.strong).number() }
        }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isHeader)
        .flatRow(28)
        .selectionDisabled()
    }
}

private struct Tick: View {
    let on: Bool?
    let state: State
    let name: String
    let act: () -> Void
    enum State { case free, kept, yours }

    var body: some View {
        switch state {
        case .free:
            Toggle(sources: [Binding { on != false } set: { _ in act() }, Binding { on == true } set: { _ in act() }], isOn: \.self) { EmptyView() }
                .toggleStyle(.checkbox).labelsHidden().frame(width: 18).accessibilityLabel(name)
        case .kept: Image(systemName: "lock.fill").font(.small).foregroundStyle(.quiet).frame(width: 18).accessibilityLabel("Kept")
        case .yours:
            Button(action: act) { Image(systemName: "magnifyingglass").font(.small).foregroundStyle(.quiet) }
                .buttonStyle(.plain).frame(width: 18).help("Show in Explore").accessibilityLabel("Show \(name) in Explore")
        }
    }
}

private struct ItemRow: View {
    let item: Item
    let chosen: Bool
    @Environment(Store.self) private var store

    var body: some View {
        let yours = Heap(item) == .yours
        let kept = !item.tickable && !yours
        HStack(spacing: 0) {
            Tick(on: store.picks[item.id].map { $0 == .all ? true : nil } ?? false, state: yours ? .yours : kept ? .kept : .free, name: item.title) {
                if yours { item.entries.first.map { store.explore($0.path) } } else { store.toggle(item) }
            }
            Button { Task { await store.open(item) } } label: {
                Image(systemName: "chevron.right").font(.system(size: 10, weight: .medium)).foregroundStyle(.quiet)
                    .rotationEffect(.degrees(store.opened.contains(item.id) ? 90 : 0)).frame(width: 24, height: 24).contentShape(.rect)
            }
            .buttonStyle(.plain)
            .accessibilityLabel(store.opened.contains(item.id) ? "Hide the folders of \(item.title)" : "Show the folders of \(item.title)")
            Text(item.title).lineLimit(1).truncationMode(.middle).foregroundStyle(kept ? .quiet : Color.primary).frame(width: 248, alignment: .leading)
            Text(note(kept)).foregroundStyle(.quiet).lineLimit(1).padding(.leading, 8).help(item.lost)
            Spacer(minLength: 12)
            Text(gb(kept ? item.heldKb : item.kb)).foregroundStyle(kept ? .quiet : Color.primary).number()
        }
        .flatRow(28, chosen: chosen)
    }

    private func note(_ kept: Bool) -> String {
        if kept { return item.entries.first { $0.held != nil }.map { "Kept: \($0.held!)" } ?? "Kept" }
        return item.lost
    }
}

private struct EntryRow: View {
    let entry: Item.Entry
    let item: Item
    let chosen: Bool
    @Environment(Store.self) private var store

    var body: some View {
        HStack(spacing: 8) {
            Tick(on: store.ticked(item).contains { $0.path == entry.path }, state: entry.held != nil || !item.tickable ? .kept : .free, name: entry.label) { store.toggle(entry, of: item) }
                .opacity(Heap(item) == .yours ? 0 : 1)
            Text(entry.label).lineLimit(1).truncationMode(.middle).foregroundStyle(entry.held == nil ? Color.primary : .quiet).frame(width: 238, alignment: .leading).help(entry.path)
            Text(entry.held.map { "Kept: \($0)" } ?? entry.idleDays.map { $0 == 0 ? "Used today" : "Idle for \(count($0, "day", "days"))" } ?? "").foregroundStyle(.quiet).lineLimit(1).padding(.leading, 2)
            Spacer(minLength: 12)
            Text(gb(entry.kb)).foregroundStyle(entry.held == nil ? Color.primary : .quiet).number()
        }
        .font(.small)
        .padding(.leading, 24)
        .flatRow(24, chosen: chosen)
        .contextMenu { Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: entry.path)]) } }
    }
}

struct PreviewSheet: View {
    @Environment(Store.self) private var store
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let kb = store.picked.map(store.tickedKb).reduce(0, +)
        VStack(alignment: .leading, spacing: 0) {
            Text("\(store.verb) \(gb(kb))?").font(.title)
            Text("Each folder is checked again right before it goes. What is in use is kept.").foregroundStyle(.quiet).padding(.top, 4)
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(store.picked) { item in
                        if item.id != store.picked.first?.id { Divider() }
                        row(item)
                    }
                }
            }
            .frame(height: min(338, CGFloat(store.picked.count) * 45))
            .padding(.top, 18)
            HStack {
                Text("\(count(store.picked.count, "item", "items")). Free space after").foregroundStyle(.quiet)
                Spacer()
                Text("about \(gb(store.freeKb + kb))").font(.strong).number()
            }
            .padding(.vertical, 18)
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).controlSize(.large)
                Button("\(store.verb) \(gb(kb))") { dismiss(); Task { await store.cleanPicked() } }
                    .main(store.costly ? .delete : .action).keyboardShortcut(store.costly ? nil : .defaultAction)
            }
        }
        .padding(24)
        .frame(width: 520)
    }

    private func row(_ item: Item) -> some View {
        let entries = store.ticked(item)
        return HStack(spacing: 8) {
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title).lineLimit(1).truncationMode(.middle)
                Text((entries.first?.label ?? "") + (entries.count > 1 ? " and \(max(entries.count, item.entriesTotal ?? 0) - 1) more" : ""))
                    .font(.small).foregroundStyle(.quiet).lineLimit(1).truncationMode(.middle)
            }
            .frame(width: 206, alignment: .leading)
            Image(systemName: item.cost.symbol).foregroundStyle(item.cost.color).frame(width: 18)
            Text(Heap(item).title).foregroundStyle(.quiet).lineLimit(1)
            Spacer(minLength: 0)
            Text(gb(store.tickedKb(item))).number()
        }
        .frame(height: 44)
        .accessibilityElement(children: .combine)
    }
}

struct OutcomeView: View {
    let outcome: Outcome
    @Environment(Store.self) private var store

    var body: some View {
        let estimate = outcome.jobs.map(\.kb).reduce(0, +)
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    Text(outcome.gained >= 1024 ? "\(gb(outcome.gained)) more free space" : "No more free space than before").font(.large)
                    Text("Measured on the disk: \(gb(outcome.before)) free before, \(gb(outcome.now)) now. The estimate was \(gb(estimate)).").foregroundStyle(.quiet)
                    VStack(spacing: 12) {
                        bar("Before", outcome.before, outcome.safeBefore, outcome.reviewBefore, .quiet)
                        bar("Now", outcome.now, store.safeKb, store.reviewKb, .primary)
                    }
                    .padding(.top, 28)
                    HStack(spacing: 6) {
                        key(.review, .safe); Text("To review").padding(.trailing, 6)
                        key(.safe, .safe); Text("Safe to clean").padding(.trailing, 6)
                        key(.open, .strongLine); Text("Free. The tick marks 15\u{a0}GB, where diskwiz warns.")
                    }
                    .font(.small).foregroundStyle(.quiet).padding(.leading, 56).padding(.vertical, 6)
                    VStack(spacing: 0) {
                        Divider()
                        ForEach(outcome.jobs) { job in
                            row(job)
                            Divider()
                        }
                    }
                    .padding(.top, 16)
                    if store.reviewKb > 0 {
                        Text("\(gb(store.reviewKb)) more can go. Most of it has to be downloaded or built again.").padding(.top, 24)
                        HStack(spacing: 8) {
                            Button("Review \(gb(store.reviewKb))") { store.outcome = nil }
                            Button("Show in History") { store.outcome = nil; store.tab = .history }
                        }
                        .padding(.top, 6)
                    }
                }
                .padding(EdgeInsets(top: 24, leading: 28, bottom: 20, trailing: 20))
            }
            Divider()
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Saved in History").font(.strong)
                    Text("There you can see later what came back.").font(.small).foregroundStyle(.quiet)
                }
                Spacer()
                Button("Done") { store.outcome = nil }.main().keyboardShortcut(.defaultAction)
            }
            .padding(EdgeInsets(top: 0, leading: 28, bottom: 0, trailing: 20))
            .frame(height: 55)
        }
    }

    private func bar(_ name: String, _ free: Int, _ safe: Int, _ review: Int, _ color: Color) -> some View {
        HStack(spacing: 0) {
            Text(name).font(.small.weight(name == "Now" ? .semibold : .regular)).foregroundStyle(color).frame(width: 56, alignment: .leading)
            EdgeBar(free: free, safe: safe, review: review, height: 16)
        }
    }

    private func key(_ fill: Color, _ edge: Color) -> some View {
        RoundedRectangle(cornerRadius: 2).fill(fill).strokeBorder(edge).frame(width: 8, height: 8).accessibilityHidden(true)
    }

    private func row(_ job: Job) -> some View {
        let (error, kept) = (job.done?.error, job.done?.kept ?? [])
        return HStack(spacing: 8) {
            JobIcon(job: job, now: false)
            Text(job.title).lineLimit(1).frame(width: 200, alignment: .leading)
            Text(error?.capitalizedFirst ?? job.done?.stayed ?? (job.compress ? "Stored smaller" : "Deleted")).foregroundStyle(.quiet).lineLimit(1)
                .truncationMode(error == nil ? .middle : .tail).help(((error.map { [$0] } ?? []) + kept).joined(separator: "\n"))
            Spacer(minLength: 12)
            Text(gb(job.done?.kb ?? 0)).number()
        }
        .frame(height: 32)
        .accessibilityElement(children: .combine)
    }
}

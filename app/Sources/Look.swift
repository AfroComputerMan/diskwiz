import SwiftUI

struct ExploreView: View {
    @Environment(Store.self) private var store

    var body: some View {
        if let folder = store.folder {
            HStack(alignment: .top, spacing: 20) {
                VStack(spacing: 0) {
                    crumbs(folder)
                    Divider()
                    list(folder)
                }
                inspector.frame(width: 236).padding(.trailing, 20).padding(.top, 8)
            }
            .padding(.leading, 28)
        } else {
            Waiting(text: "Reading folders")
        }
    }

    private func crumbs(_ folder: Folder) -> some View {
        let parts = (folder.path as NSString).pathComponents
        return HStack(spacing: 6) {
            ForEach(parts.indices, id: \.self) { n in
                let name = n == 0 ? "Macintosh HD" : parts[n]
                if n > 0 { Image(systemName: "chevron.right").font(.system(size: 9, weight: .medium)).foregroundStyle(.quiet).accessibilityHidden(true) }
                if n == parts.count - 1 { Text(name).font(.strong).lineLimit(1).truncationMode(.middle) } else {
                    Button(name) { Task { await store.go(to: NSString.path(withComponents: Array(parts[...n])), choosing: NSString.path(withComponents: Array(parts[...(n + 1)]))) } }
                        .buttonStyle(.link).lineLimit(1)
                }
            }
            Spacer()
            Text(gb(folder.kb)).font(.strong).number()
        }
        .padding(.horizontal, 8)
        .frame(height: 40)
    }

    private func list(_ folder: Folder) -> some View {
        let shown = folder.children.filter { $0.kb >= 1024 || $0.hidden }
        return List(selection: Binding { store.chosen } set: { path in Task { await store.choose(path) } }) {
            ForEach(shown, id: \.path) { child in
                row(child, of: folder.children.first?.kb ?? 1).tag(child.path)
            }
            if shown.count < folder.children.count {
                Text("\(count(folder.children.count - shown.count, "more item is", "more items are")) smaller than 1\u{a0}MB").font(.small).foregroundStyle(.quiet).padding(.leading, 8).flatRow(30, leading: 0, trailing: 0).selectionDisabled()
            }
        }
        .plainRows().padding(.horizontal, -10)
        .contextMenu(forSelectionType: String.self) { paths in
            if let path = paths.first { Button("Show in Finder") { reveal(path) } }
        } primaryAction: { enter($0.first) }
        .onKeyPress(.rightArrow) { enter(store.chosen); return .handled }
        .onKeyPress(.leftArrow) {
            Task { await store.go(to: (folder.path as NSString).deletingLastPathComponent, choosing: folder.path) }
            return .handled
        }
    }

    private func enter(_ path: String?) {
        guard let child = store.folder?.children.first(where: { $0.path == path }), child.dir, !child.hidden else { return }
        Task { await store.go(to: child.path) }
    }

    private func row(_ c: Folder.Child, of biggest: Int) -> some View {
        HStack(spacing: 0) {
            Image(systemName: c.hidden ? "lock.fill" : !c.dir ? "doc.fill" : c.name.hasPrefix(".") ? "folder" : "folder.fill").foregroundStyle(.used2).frame(width: 22)
            Text(c.name).lineLimit(1).truncationMode(.middle).foregroundStyle(c.hidden ? .quiet : Color.primary).padding(.leading, 8)
            Spacer(minLength: 8)
            if c.hidden {
                Text("macOS does not let diskwiz look inside").font(.small).foregroundStyle(.quiet).padding(.trailing, 20)
            } else {
                Meter(share: Double(c.kb) / Double(max(1, biggest)), width: 120)
                Text(gb(c.kb)).number().frame(width: 72, alignment: .trailing)
                Image(systemName: "chevron.right").font(.system(size: 10, weight: .medium)).foregroundStyle(.quiet).opacity(c.dir ? 1 : 0).frame(width: 20, alignment: .trailing)
            }
        }
        .padding(.horizontal, 8)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
        .flatRow(32, leading: 0, trailing: 0, chosen: c.path == store.chosen)
    }

    private func reveal(_ path: String) { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)]) }

    @ViewBuilder private var inspector: some View {
        if let path = store.chosen {
            VStack(alignment: .leading, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text((path as NSString).lastPathComponent).font(.title).lineLimit(2)
                    Text(tilde(path)).font(.small).foregroundStyle(.quiet).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
                }
                if let e = store.explained { verdict(e) } else { ProgressView().controlSize(.small) }
                Divider()
                VStack(spacing: 8) {
                    if let e = store.explained { mainButton(e) }
                    Button { reveal(path) } label: { Text("Show in Finder").frame(maxWidth: .infinity) }.controlSize(.large)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.side, in: .rect(cornerRadius: 15))
        }
    }

    @ViewBuilder private func verdict(_ e: Explanation) -> some View {
        let can = [.yes, .partly].contains(e.canDelete)
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Image(systemName: can ? (e.cost ?? .other).symbol : "hand.raised").foregroundStyle(can ? (e.cost ?? .other).color : .quiet)
                Text(e.canDelete == .yes ? "This can go" : can ? "Part of it can go" : "Keep this").font(.strong)
            }
            Text(e.why.capitalizedFirst + (e.why.hasSuffix(".") ? "" : ".")).foregroundStyle(.quiet).fixedSize(horizontal: false, vertical: true)
        }
        Divider()
        if can {
            fact("What is lost", e.lost)
            fact("What brings it back", e.rebuiltBy)
        }
        fact("In use by", e.inUseBy.map { $0.isEmpty ? "Nothing right now" : $0.joined(separator: ", ") })
    }

    @ViewBuilder private func fact(_ name: String, _ value: String?) -> some View {
        if let value, !value.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
                Text(name).font(.small).foregroundStyle(.quiet)
                Text(value).fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .combine)
        }
    }

    @ViewBuilder private func mainButton(_ e: Explanation) -> some View {
        let item = store.items.first { $0.id == e.item && $0.tickable }
        if e.canDelete == .yes, let item, let entry = item.entries.first(where: { $0.path == e.path && $0.held == nil }) {
            Button { Task { await store.delete(entry, of: item) } } label: { Text("Delete \(gb(entry.kb))…").frame(maxWidth: .infinity) }.main(.delete)
        } else if let id = e.item, [.yes, .partly].contains(e.canDelete) {
            Button { store.showInClean(id) } label: { Text("Show in Clean up").frame(maxWidth: .infinity) }.main()
        }
    }
}

extension Store {
    func showInClean(_ id: String) {
        (outcome, tab) = (nil, .clean)
        Task {
            await loadScan()
            if let item = items.first(where: { $0.id == id }) { await open(item) }
        }
    }
}

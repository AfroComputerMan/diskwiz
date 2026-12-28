import SwiftUI

extension Store {
    private var knowsApps: Bool { UserDefaults.standard.bool(forKey: "startupApps") }

    func loadStartup() async {
        do { startup = try await Engine.ask(["startup"] + (knowsApps ? ["--apps"] : [])) } catch {
            UserDefaults.standard.set(false, forKey: "startupApps")
            Dialog.show("The login apps could not be read", error.localizedDescription)
            startup = try? await Engine.ask(["startup"])
        }
    }

    func turn(_ item: StartupItem, on: Bool) async {
        guard switching == nil else { return }
        switching = item.id
        do { startup = try await Engine.ask(["startup", on ? "on" : "off", item.id] + (knowsApps ? ["--apps"] : [])) } catch {
            Dialog.show("\(item.name) was not changed", error.localizedDescription)
        }
        switching = nil
    }
}

struct StartupView: View {
    @Environment(Store.self) private var store
    @AppStorage("startupApps") private var knowsApps = false

    var body: some View {
        if let items = store.startup {
            ScrollView {
                VStack(alignment: .leading, spacing: 24) {
                    if !knowsApps { ask }
                    let own = items.filter { $0.switch != .never }
                    section("When you log in", own.filter(\.atLogin))
                    section("At set times, or when something needs it", own.filter { !$0.atLogin })
                    section("Managed by your company", items.filter { $0.switch == .never })
                }
                .padding(EdgeInsets(top: 16, leading: 28, bottom: 28, trailing: 20))
            }
        } else {
            Waiting(text: "Looking at what starts with your Mac")
        }
    }

    private var ask: some View {
        HStack(spacing: 12) {
            Image(systemName: "macwindow.badge.plus").font(.system(size: 16)).foregroundStyle(.quiet).frame(width: 24).accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text("Apps that open at login are missing here").font(.strong)
                Text("macOS keeps that list. It asks you once whether DiskWiz may read and change it.").fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            Button("Add them") { knowsApps = true; Task { await store.loadStartup() } }
        }
        .padding(12)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 10))
    }

    @ViewBuilder private func section(_ title: String, _ items: [StartupItem]) -> some View {
        if !items.isEmpty { VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 0) {
                Text(title).font(.strong).frame(maxWidth: .infinity, alignment: .leading)
                Text("Memory").font(.small).foregroundStyle(.quiet).frame(width: 84, alignment: .trailing)
                Color.clear.frame(width: 72, height: 1)
            }
            .padding(.horizontal, 8).padding(.bottom, 6)
            Divider()
            ForEach(items) { row($0); Divider() }
        } }
    }

    private func row(_ i: StartupItem) -> some View {
        HStack(spacing: 0) {
            HStack(spacing: 10) {
                icon(i).frame(width: 20, height: 20).accessibilityHidden(true)
                Text(i.name).lineLimit(1).truncationMode(.middle)
            }
            .opacity(i.on ? 1 : 0.5)
            .frame(maxWidth: .infinity, alignment: .leading)
            Text(i.when).foregroundStyle(.quiet).lineLimit(1).frame(width: 220, alignment: .leading)
            Text(i.running ? gb(i.memoryKb) : "").foregroundStyle(.quiet).number().frame(width: 84, alignment: .trailing)
            ZStack(alignment: .trailing) {
                if i.switch == .never {
                    Image(systemName: "lock.fill").foregroundStyle(.quiet).help("Your company manages this one").accessibilityLabel("Managed by your company")
                } else if store.switching == i.id {
                    ProgressView().controlSize(.small)
                } else {
                    Toggle(i.name, isOn: Binding { i.on } set: { on in Task { await store.turn(i, on: on) } })
                        .toggleStyle(.switch).controlSize(.mini).labelsHidden()
                        .help(i.switch == .admin ? "macOS asks for an admin password" : "")
                }
            }
            .frame(width: 72, alignment: .trailing)
        }
        .padding(.horizontal, 8)
        .frame(height: 36)
        .contentShape(.rect)
        .help(i.id.drop { $0 != ":" }.dropFirst())
        .contextMenu { Button("Show in Finder") { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: i.app ?? i.program)]) } }
    }

    @ViewBuilder private func icon(_ i: StartupItem) -> some View {
        if let app = i.app, FileManager.default.fileExists(atPath: app) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: app)).resizable()
        } else {
            Image(systemName: "gearshape").font(.system(size: 10)).foregroundStyle(.onUsed).frame(width: 20, height: 20).background(.used2, in: .rect(cornerRadius: 5))
        }
    }
}

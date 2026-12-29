import SwiftUI

@main enum Main {
    @MainActor static func main() {
        if CommandLine.arguments.contains("--version") { return print(Updater.version) }
        let app = NSApplication.shared
        let delegate = Delegate()
        app.delegate = delegate
        withExtendedLifetime(delegate) { app.run() }
    }
}

@MainActor final class Delegate: NSObject, NSApplicationDelegate, NSPopoverDelegate, NSWindowDelegate {
    private let store = Store()
    private lazy var watch = Stream<Event>(["watch", "--record"]) { [store] event in MainActor.assumeIsolated { store.hear(event) } }
    private lazy var popup = Popup(store)
    private var item: NSStatusItem?
    private var popover: NSPopover?
    private var window: NSWindow?
    private let updates = NSBackgroundActivityScheduler(identifier: "com.afrocomputerman.diskwiz.updates")

    func applicationDidFinishLaunching(_: Notification) {
        if let n = CommandLine.arguments.firstIndex(of: "--snapshot"), CommandLine.arguments.count > n + 1 {
            Task { await Snapshot.run(into: URL(fileURLWithPath: CommandLine.arguments[n + 1])) }
            return
        }
        NSApp.mainMenu = menu()
        item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        item?.button?.target = self
        item?.button?.action = #selector(togglePopover)
        store.show = { [weak self] in self?.openWindow($0) }
        store.alertsChanged = { [weak self] in self?.alertsChanged() }
        alertsChanged()
        watch.start()
        if Updater.source != nil {
            (updates.repeats, updates.interval) = (true, 6 * 3600)
            updates.schedule { [weak self] done in
                Task { @MainActor in
                    await self?.updateUnseen()
                    done(.finished)
                }
            }
        }
        Task {
            await store.loadStatus()
            alertsChanged()
        }
    }

    func applicationShouldHandleReopen(_: NSApplication, hasVisibleWindows: Bool) -> Bool {
        openWindow(store.tab)
        return true
    }

    private func updateUnseen() async {
        let quiet = { self.window == nil && self.popover == nil && self.store.cleaning == nil && !self.store.scanning }
        guard quiet(), let source = Updater.source, let release = try? await Updater.latest(of: source) else { return }
        if Updater.newer(release.version, than: Updater.version) { try? await install(release, if: quiet) }
    }

    @objc private func checkForUpdates() {
        guard let source = Updater.source else { return }
        Task {
            do {
                let release = try await Updater.latest(of: source)
                guard Updater.newer(release.version, than: Updater.version) else {
                    return Dialog.show("DiskWiz is up to date", "You have version \(Updater.version).")
                }
                if Dialog.update(release.version).confirm() { try await install(release) { self.store.cleaning == nil } }
            } catch {
                Dialog.show("DiskWiz could not update", "\(error.localizedDescription) You can also download it from github.com/\(source)/releases.")
            }
        }
    }

    private func install(_ release: Release, if free: () -> Bool) async throws {
        let new = try await Updater.fetch(release)
        do {
            guard free() else { throw EngineError("A clean is running. Try again when it is done.") }
            try Updater.replace(Bundle.main.bundleURL, with: new)
        } catch {
            try? FileManager.default.removeItem(at: new.deletingLastPathComponent())
            throw error
        }
        _ = try Updater.relaunch(Bundle.main.bundleURL, after: getpid(), orBackTo: new)
        NSApp.terminate(nil)
    }

    private func alertsChanged() {
        item?.button?.image = Glyph.image(warning: !store.alerts.isEmpty)
        item?.button?.setAccessibilityLabel(store.worst.map { "diskwiz, \($0.title)" } ?? "diskwiz")
        popup.update()
    }

    @objc private func togglePopover() {
        if let popover { return popover.close() }
        guard let button = item?.button else { return }
        let p = Self.makePopover(store)
        p.delegate = self
        p.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        NSApp.activate()
        p.contentViewController?.view.window?.makeKey()
        popover = p
        Task {
            async let hogs: Void = store.loadHogs()
            await store.loadStatus()
            await hogs
        }
    }

    func popoverDidClose(_: Notification) {
        popover?.contentViewController = nil
        popover = nil
        if window == nil { store.outcome = nil }
    }

    func openWindow(_ tab: Tab) {
        popover?.close()
        store.tab = tab
        if window == nil {
            window = Self.makeWindow(MainView().environment(store))
            window?.delegate = self
            window?.center()
            window?.setFrameAutosaveName("main")
        }
        NSApp.setActivationPolicy(.regular)
        NSApp.activate()
        window?.makeKeyAndOrderFront(nil)
    }

    static func makePopover(_ store: Store) -> NSPopover {
        let content = NSHostingController(rootView: PopoverView().environment(store))
        content.sizingOptions = .preferredContentSize
        let p = NSPopover()
        p.behavior = .transient
        p.contentViewController = content
        return p
    }

    static func makeWindow(_ view: some View) -> NSWindow {
        let content = NSHostingController(rootView: view)
        content.sceneBridgingOptions = .all
        let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 980, height: 640),
                         styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.titlebarSeparatorStyle = .none
        w.contentViewController = content
        w.setContentSize(NSSize(width: 980, height: 640))
        w.contentMinSize = NSSize(width: 860, height: 560)
        return w
    }

    static var windowShows: Bool {
        NSApp.windows.contains { $0.styleMask.contains(.resizable) && $0.isVisible && $0.occlusionState.contains(.visible) }
    }

    func windowWillClose(_: Notification) {
        window?.contentViewController = nil
        window = nil
        store.live(false)
        (store.folder, store.explained, store.past, store.root, store.home, store.outcome) = (nil, nil, nil, nil, nil, nil)
        (store.timeline, store.timelineUntil, store.startup) = (nil, nil, nil)
        NSApp.setActivationPolicy(.accessory)
    }

    private func menu() -> NSMenu {
        let bar = NSMenu()
        func add(_ title: String, _ items: [NSMenuItem]) {
            let top = NSMenuItem()
            top.submenu = NSMenu(title: title)
            top.submenu?.items = items
            bar.addItem(top)
        }
        func own(_ title: String, _ action: Selector, _ key: String, tag: Int = 0) -> NSMenuItem {
            let i = NSMenuItem(title: title, action: action, keyEquivalent: key)
            (i.target, i.tag) = (self, tag)
            return i
        }
        let views = Tab.allCases.enumerated().map { own($1.title, #selector(switchTab), "\($0 + 1)", tag: $0) }
        add("diskwiz", (Updater.source == nil ? [] : [own("Check for Updates…", #selector(checkForUpdates), "")]) + [
                        own("Open at Login", #selector(toggleLogin), ""), .separator(),
                        NSMenuItem(title: "Quit diskwiz", action: #selector(NSApplication.terminate), keyEquivalent: "q")])
        add("Edit", [NSMenuItem(title: "Copy", action: #selector(NSText.copy(_:)), keyEquivalent: "c"),
                     NSMenuItem(title: "Select All", action: #selector(NSText.selectAll), keyEquivalent: "a")])
        add("View", views + [.separator(), own("Check Again", #selector(checkAgain), "r")])
        add("Window", [NSMenuItem(title: "Minimize", action: #selector(NSWindow.performMiniaturize), keyEquivalent: "m"),
                       NSMenuItem(title: "Close", action: #selector(NSWindow.performClose), keyEquivalent: "w")])
        return bar
    }

    @objc private func switchTab(_ sender: NSMenuItem) { openWindow(Tab.allCases[sender.tag]) }
    @objc private func checkAgain() { Task { await store.refresh() } }
    @objc private func toggleLogin() { LoginItem.isOn.toggle() }

    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        if item.action == #selector(toggleLogin) { item.state = LoginItem.isOn ? .on : .off }
        return true
    }
}

enum LoginItem {
    private static let name = "com.afrocomputerman.diskwiz"
    private static let file = URL.libraryDirectory.appending(path: "LaunchAgents/\(name).plist")

    @MainActor static var isOn: Bool {
        get { FileManager.default.fileExists(atPath: file.path) }
        set {
            let app = Bundle.main.bundlePath
            do {
                guard newValue else { return try FileManager.default.removeItem(at: file) }
                if app.hasPrefix("/Volumes/") || app.contains("/AppTranslocation/") {
                    throw EngineError("Copy diskwiz to the Applications folder in your home folder first, then open it from there.")
                }
                let job: [String: Any] = ["Label": name, "ProgramArguments": ["/usr/bin/open", app], "RunAtLoad": true]
                try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
                try PropertyListSerialization.data(fromPropertyList: job, format: .xml, options: 0).write(to: file, options: .atomic)
            } catch { Dialog.show("Could not change Open at Login", error.localizedDescription) }
        }
    }
}

@MainActor enum Dialog {
    static func show(_ title: String, _ text: String) {
        let a = NSAlert()
        (a.messageText, a.informativeText) = (title, text)
        _ = a.confirm()
    }

    private static func ask(_ title: String, _ text: String, _ symbol: String, _ color: NSColor, _ button: String) -> NSAlert {
        let a = NSAlert()
        (a.messageText, a.informativeText) = (title, text)
        a.icon = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 40, weight: .regular).applying(.init(paletteColors: [color])))
        a.addButton(withTitle: button)
        a.addButton(withTitle: "Cancel")
        return a
    }

    static func stop(_ plan: Stopped, advice: String?) -> NSAlert {
        let verb = plan.stop == .quit ? "Quit" : "Stop"
        let how = plan.stop == .quit ? "diskwiz asks \(plan.name) to quit and never forces it." : "diskwiz asks its processes to end and never forces them."
        let text = [advice, "This gives back about \(gb(plan.footprintKb)) of memory.", how].compactMap { $0 }.joined(separator: " ")
        return ask("\(verb) \(plan.name)?", text, "exclamationmark.triangle", .pair(0x5C5F67, 0xABAEB6), "\(verb) \(plan.name)")
    }

    static func clean(_ kb: Int, again: Int) -> NSAlert {
        ask("Clean \(gb(kb))?", "\(gb(again)) of it has to be downloaded or built again when you next need it. What is in use is kept.",
            Cost.download.symbol, .pair(0xB35400, 0xFFB454), "Clean \(gb(kb))")
    }

    static func update(_ version: String) -> NSAlert {
        ask("Update to DiskWiz \(version)?", "DiskWiz closes and opens again by itself. Your settings and history stay.",
            "arrow.down.circle", .pair(0x0068D9, 0x6DB5FF), "Update")
    }

    static func delete(_ entry: Item.Entry, of item: Item) -> NSAlert {
        let lost = item.cost == .lost
        let title = "Delete \(gb(entry.kb))" + (lost ? " for good?" : [.download, .compile].contains(item.cost) ? " you have to \(item.cost == .compile ? "build" : "download") again?" : "?")
        let text = "\(entry.label)\n\(item.lost).\nBrings it back: \(item.rebuiltBy).".replacingOccurrences(of: "..", with: ".")
        let a = ask(title, text, item.cost.symbol, lost ? .pair(0xC4261D, 0xFF8078) : .pair(0xB35400, 0xFFB454), "Delete \(gb(entry.kb))")
        (a.buttons[0].hasDestructiveAction, a.buttons[0].keyEquivalent) = (true, "")
        return a
    }
}

extension NSAlert {
    @MainActor func confirm() -> Bool {
        NSApp.activate()
        return runModal() == .alertFirstButtonReturn
    }
}

enum Glyph {
    static func image(warning: Bool) -> NSImage {
        let image = NSImage(size: NSSize(width: 18, height: 18), flipped: true) { _ in
            let p = NSBezierPath()
            p.windingRule = .evenOdd
            func at(_ x: CGFloat, _ y: CGFloat) -> NSPoint { NSPoint(x: x, y: y) }
            func dot(_ x: CGFloat, _ y: CGFloat, _ r: CGFloat) { p.appendOval(in: NSRect(x: x - r, y: y - r, width: 2 * r, height: 2 * r)) }

            p.move(to: at(1, 7.3))
            for (end, a, b) in [
                (at(4.6, 6.8), at(2.2, 6.6), at(3.4, 6.6)), (at(7.8, 1.2), at(5.2, 4.6), at(6.3, 2.4)), (at(12.4, 1.1), at(9, 0.3), at(11, 0.3)),
                (at(12.1, 1.9), at(12.8, 1.4), at(12.6, 1.9)), (at(10.9, 3.5), at(11, 1.9), at(10.7, 2.5)), (at(12.6, 6.5), at(11.2, 4.8), at(11.8, 5.8)),
                (at(17, 6.8), at(14, 6.2), at(15.8, 6.2)), (at(9, 9), at(16, 8.4), at(12.8, 9)), (at(1, 7.3), at(5.2, 9), at(2.2, 8.7)),
            ] { p.curve(to: end, controlPoint1: a, controlPoint2: b) }
            p.close()

            p.appendArc(withCenter: at(9, 10.4), radius: 6.6, startAngle: 188, endAngle: 350, clockwise: true)
            p.curve(to: at(9, 10), controlPoint1: at(13.2, 9.8), controlPoint2: at(11, 10))
            p.curve(to: at(2.46, 9.5), controlPoint1: at(7, 10), controlPoint2: at(4.8, 10))
            p.close()

            if warning {
                p.appendRoundedRect(NSRect(x: 8.1, y: 11, width: 1.8, height: 2.8), xRadius: 0.5, yRadius: 0.5)
                dot(9, 15, 0.95)
            } else {
                dot(6.6, 11.6, 0.75)
                dot(11.4, 11.5, 0.75)
                p.move(to: at(9, 12))
                p.appendArc(withCenter: at(9, 12), radius: 3.9, startAngle: 45, endAngle: 135)
                p.close()
            }
            p.fill()
            return true
        }
        image.isTemplate = true
        return image
    }
}

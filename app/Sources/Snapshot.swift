import SwiftUI

@MainActor enum Snapshot {
    private static var dir = URL(fileURLWithPath: "/")

    static func run(into folder: URL) async {
        guard Engine.program.lastPathComponent == "fake-engine" else { print("--snapshot really cleans, so it only runs in an app built with DISKWIZ_BIN=tests/fake-engine"); exit(1) }
        dir = folder
        let awake = ProcessInfo.processInfo.beginActivity(options: .userInitiated, reason: "drawing")
        defer { ProcessInfo.processInfo.endActivity(awake) }
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        await popoverStaysUnderTheMenuBar()
        for (name, look) in [("light", NSAppearance.Name.aqua), ("dark", .darkAqua)] {
            NSApp.appearance = NSAppearance(named: look)
            await popovers(name)
            await alerts(name)
            await windows(name)
            await dialogs(name)
        }
        for warning in [false, true] { save(Glyph.image(warning: warning), warning ? "glyph-warning" : "glyph-normal") }
        exit(0)
    }

    private static func store(_ scene: String) async -> Store {
        setenv("DW_SCENE", scene, 1)
        let s = Store()
        if scene == "first" { return s }
        await s.loadStatus()
        await s.loadHogs()
        await s.loadScan()
        s.checked = Date(timeIntervalSinceNow: -130)
        return s
    }

    private static func half(_ s: Store) {
        var jobs = s.items.filter { $0.tier == .safe && $0.kb > 0 }.map { Job($0, kb: $0.kb) }
        jobs[0].done = Progress(id: jobs[0].id, kb: jobs[0].kb, error: nil)
        s.cleaning = Cleaning(jobs: jobs)
    }

    private static func popovers(_ look: String) async {
        for scene in ["fine", "memory", "critical", "empty"] { await shoot(PopoverView(), store(scene), "popover-\(scene)-\(look)") }
        let s = await store("fine")
        half(s)
        await shoot(PopoverView(), s, "popover-cleaning-\(look)")
    }

    private static func popoverStaysUnderTheMenuBar() async {
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        defer { NSStatusBar.system.removeStatusItem(item) }
        item.button?.image = Glyph.image(warning: false)
        try? await Task.sleep(for: .seconds(1))
        guard let button = item.button, let bar = button.window else { return }
        for scene in ["first", "fine", "critical"] {
            setenv("DW_SCENE", scene, 1)
            let s = Store()
            if scene != "first" { await s.loadStatus() }
            let p = Delegate.makePopover(s)
            p.behavior = .applicationDefined
            p.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
            for step in ["opened", "filled"] {
                if step == "filled" {
                    setenv("DW_SCENE", "critical", 1)
                    await s.loadStatus()
                    await s.loadHogs()
                }
                try? await Task.sleep(for: .seconds(0.6))
                guard let w = p.contentViewController?.view.window, abs(w.frame.maxY - bar.frame.minY) < 12 else {
                    print("the popover (\(scene), \(step)) is not right under the menu bar at \(bar.frame.minY): \(p.contentViewController?.view.window?.frame ?? .zero)")
                    exit(1)
                }
                if let image = capture(w) { write(NSBitmapImageRep(cgImage: image), "popover-\(scene)-\(step)") }
            }
            p.close()
        }
    }

    private static func alerts(_ look: String) async {
        for scene in ["disk", "critical", "memory", "cpu", "growth"] {
            let s = await store(scene)
            await shoot(AlertView(alert: s.alerts[0]) { _ in }, s, "alert-\(scene)-\(look)")
        }
        let s = await store("disk")
        half(s)
        await shoot(AlertView(alert: s.alerts[0]) { _ in }, s, "alert-cleaning-\(look)")
        s.cleaning = nil
        await s.cleanSafe()
        await shoot(AlertView(alert: s.alerts[0]) { _ in }, s, "alert-cleaned-\(look)")
    }

    private static func shoot(_ view: some View, _ s: Store, _ name: String) async {
        let p = Popup.panel(view.environment(s))
        await shoot(p, name)
    }

    private static func windows(_ look: String) async {
        let s = await store("memory")
        for tab in Tab.allCases {
            s.tab = tab
            if tab == .explore { await s.go(to: NSHomeDirectory(), choosing: NSHomeDirectory() + "/.cache") }
            if tab == .activity {
                await window(s, "window-activity-start-\(look)")
                s.hog = "app-google-chrome"
            }
            await window(s, "window-\(tab.rawValue)-\(look)") {
                guard tab == .clean, let node = s.items.first(where: { $0.id == "deps-idle" }) else { return }
                await s.open(node)
                s.toggle(node.entries[0], of: node)
            }
        }
        s.tab = .clean
        half(s)
        await window(s, "window-cleaning-\(look)")
        s.cleaning = nil
        await shoot(PreviewSheet(), s, "sheet-clean-\(look)")
        s.picks["deps-idle"] = .all
        await shoot(PreviewSheet(), s, "sheet-delete-\(look)")
        await s.cleanSafe()
        setenv("DW_SCENE", "cleaned", 1)
        await s.loadStatus()
        await s.loadScan()
        await window(s, "window-result-\(look)")
        await window(await store("closed"), "window-closed-\(look)")
        let new = await store("first-day")
        new.tab = .timeline
        await window(new, "window-first-day-\(look)")
        for scene in ["empty", "first", "error"] {
            let s = await store(scene == "error" ? "memory" : scene)
            setenv("DW_SCENE", scene, 1)
            s.tab = .clean
            await window(s, "window-\(scene)-\(look)")
        }
    }

    private static func window(_ s: Store, _ name: String, then change: () async -> Void = {}) async {
        let w = Delegate.makeWindow(MainView().environment(s).environment(\.controlActiveState, .key))
        hide(w)
        try? await Task.sleep(for: .seconds(1.2))
        await change()
        s.checked = Date(timeIntervalSinceNow: -130)
        await shoot(w, name)
    }

    private static func dialogs(_ look: String) async {
        let s = await store("memory")
        guard let plan: Stopped = try? await Engine.ask(["stop", "app-orbstack"]), let item = s.items.first(where: { $0.id == "uv-cache" }) else { return }
        for (name, alert) in [("clean", Dialog.clean(7_200_000, again: 2_400_000)), ("quit", Dialog.stop(plan, advice: "Quitting it stops 2 containers.")), ("delete", Dialog.delete(item.entries[0], of: item))] {
            alert.layout()
            guard let view = alert.window.contentView else { continue }
            let w = NSWindow(contentRect: view.frame, styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
            (w.titlebarAppearsTransparent, w.titleVisibility, w.isReleasedWhenClosed) = (true, .hidden, false)
            w.contentView = view
            await shoot(w, "dialog-\(name)-\(look)")
        }
    }

    private static func hide(_ w: NSWindow) {
        w.level = NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.desktopWindow)) - 1)
        w.setFrameOrigin(NSScreen.screens.max { $0.backingScaleFactor < $1.backingScaleFactor }?.frame.origin ?? .zero)
        w.orderFrontRegardless()
    }

    private static func shoot(_ w: NSWindow, _ name: String) async {
        hide(w)
        try? await Task.sleep(for: .seconds(0.6))
        if CGDisplayIsAsleep(CGMainDisplayID()) == 0, let image = capture(w) { write(NSBitmapImageRep(cgImage: image), name) } else { print("could not draw \(name)") }
        w.orderOut(nil)
        w.contentViewController = nil
    }

    private static func capture(_ w: NSWindow) -> CGImage? {
        typealias Call = @convention(c) (CGRect, UInt32, UInt32, UInt32) -> Unmanaged<CGImage>?
        guard let f = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else { return nil }
        return unsafeBitCast(f, to: Call.self)(.null, 8, UInt32(w.windowNumber), 1 | 8)?.takeRetainedValue()
    }

    private static func save(_ image: NSImage, _ name: String) {
        guard let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 144, pixelsHigh: 144, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                                         isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return }
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        image.draw(in: NSRect(x: 0, y: 0, width: 144, height: 144))
        write(rep, name)
    }

    private static func write(_ rep: NSBitmapImageRep, _ name: String) {
        try? rep.representation(using: .png, properties: [:])?.write(to: dir.appending(path: name + ".png"))
    }
}

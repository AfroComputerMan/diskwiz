import SwiftUI

@MainActor final class Popup {
    private let store: Store
    private var panel: NSPanel?
    private var shown: Alert?
    private var seen: Set<String> = []
    private var timer: Timer?
    private var left: TimeInterval = 0
    private var cleaned: Bool?

    init(_ store: Store) { self.store = store }

    func update() {
        if store.cleaning != nil, shown?.cleans == true {
            timer?.invalidate()
            (timer, cleaned) = (nil, false)
        }
        if let cleaned {
            if !cleaned, store.outcome != nil {
                self.cleaned = true
                start(4)
            }
            return
        }
        seen.formIntersection(store.alerts.map(key))
        let next = store.alerts.filter { !seen.contains(key($0)) }.min(by: Alert.first)
        guard next.map(key) != shown.map(key) else { return }
        close()
        if let next { open(next) }
    }

    private func key(_ a: Alert) -> String { a.id + a.severity.rawValue }

    private func act(_ action: Alert.Action?, _ alert: Alert) {
        if let action { store.act(action, on: alert) }
        if action?.kind != .clean, action?.kind != .stop { dismiss() }
    }

    private func open(_ alert: Alert) {
        let view = AlertView(alert: alert) { [weak self] in self?.act($0, alert) }.environment(store)
        let p = Popup.panel(view) { [weak self] inside in self?.hover(inside) }
        let mouse = NSEvent.mouseLocation
        let area = (NSScreen.screens.first { $0.frame.contains(mouse) } ?? NSScreen.main)?.visibleFrame ?? .zero
        let end = NSPoint(x: area.maxX - p.frame.width - 12, y: area.maxY - p.frame.height - 12)
        let still = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        p.setFrameOrigin(NSPoint(x: end.x + (still ? 0 : 12), y: end.y))
        p.alphaValue = 0
        p.orderFrontRegardless()
        NSAnimationContext.runAnimationGroup {
            $0.duration = 0.2
            $0.timingFunction = CAMediaTimingFunction(name: .easeOut)
            p.animator().alphaValue = 1
            p.animator().setFrameOrigin(end)
        }
        (panel, shown) = (p, alert)
        NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested,
                             userInfo: [.announcement: "\(alert.title). \(alert.body)", .priority: NSAccessibilityPriorityLevel.high.rawValue])
        if alert.severity == .critical { NSSound.beep() } else { start(20) }
    }

    private func start(_ seconds: TimeInterval) {
        timer?.invalidate()
        left = seconds
        timer = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in MainActor.assumeIsolated { self?.dismiss() } }
    }

    private func hover(_ inside: Bool) {
        guard let timer else { return }
        if inside, timer.isValid {
            left = max(1, timer.fireDate.timeIntervalSinceNow)
            timer.invalidate()
        } else if !inside, !timer.isValid { start(left) }
    }

    private func dismiss() {
        cleaned = nil
        if let shown { seen.insert(key(shown)) }
        close()
        update()
    }

    private func close() {
        timer?.invalidate()
        panel?.orderOut(nil)
        panel?.contentView = nil
        (timer, panel, shown) = (nil, nil, nil)
    }

    static func panel(_ view: some View, hover: @escaping (Bool) -> Void = { _ in }) -> NSPanel {
        let host = Host(rootView: AnyView(view.environment(\.controlActiveState, .key)))
        host.hover = hover
        host.setFrameSize(host.fittingSize)
        let back = NSVisualEffectView(frame: host.bounds)
        (back.material, back.state, back.blendingMode) = (.popover, .active, .behindWindow)
        back.maskImage = NSImage(size: NSSize(width: 37, height: 37), flipped: false) {
            NSBezierPath(roundedRect: $0, xRadius: 18, yRadius: 18).fill()
            return true
        }
        back.maskImage?.capInsets = NSEdgeInsets(top: 18, left: 18, bottom: 18, right: 18)
        host.autoresizingMask = [.width, .height]
        back.addSubview(host)
        let p = NSPanel(contentRect: host.bounds, styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        p.contentView = back
        (p.level, p.backgroundColor, p.isOpaque, p.hasShadow, p.hidesOnDeactivate, p.isReleasedWhenClosed) = (.statusBar, .clear, false, true, false, false)
        p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        return p
    }
}

private final class Host: NSHostingView<AnyView> {
    var hover: (Bool) -> Void = { _ in }

    override func acceptsFirstMouse(for _: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if !trackingAreas.contains(where: { $0.owner === self && $0.userInfo?["popup"] != nil }) {
            addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self, userInfo: ["popup": true]))
        }
    }

    override func mouseEntered(with e: NSEvent) { super.mouseEntered(with: e); hover(true) }
    override func mouseExited(with e: NSEvent) { super.mouseExited(with: e); hover(false) }
}

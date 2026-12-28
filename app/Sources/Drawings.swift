import SwiftUI

struct EdgeMap {
    static let warnAt = 15 << 20, criticalAt = 6 << 20
    let free, safe, review: Int
    let width: CGFloat

    var span: Double { free + safe + review > 34 << 20 ? Double(free + safe + review) * 1.3 : 40 * 1_048_576 }
    private var scale: CGFloat { width / span }
    var freeX: CGFloat { width - CGFloat(free) * scale }
    var safeX: CGFloat { freeX - (safe > 0 ? max(2, CGFloat(safe) * scale) : 0) }
    var reviewX: CGFloat { safeX - CGFloat(review) * scale }
    var tickX: CGFloat { width - CGFloat(Self.warnAt) * scale }
}

struct EdgeBar: View {
    let free, safe, review: Int
    let height: CGFloat
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.accessibilityReduceMotion) private var still

    var body: some View {
        GeometryReader { box in
            let e = EdgeMap(free: free, safe: safe, review: review, width: box.size.width)
            let line: CGFloat = contrast == .increased ? 2 : 1
            let round = min(6, height / 3)
            let (fill, edge): (Color, Color) = e.free < EdgeMap.criticalAt ? (.criticalBox, .critical) : e.free < EdgeMap.warnAt ? (.warnBox, .warn) : (.open, .strongLine)
            let end = { (from: CGFloat, to: CGFloat) in max(0, to - from - (to < box.size.width ? 1.5 : 0)) }
            ZStack(alignment: .leading) {
                Cuts().fill(.used2, style: FillStyle(eoFill: true))
                    .clipShape(UnevenRoundedRectangle(topLeadingRadius: round, bottomLeadingRadius: round))
                    .frame(width: end(0, e.reviewX))
                Rectangle().fill(.review).strokeBorder(.safe, lineWidth: line).frame(width: end(e.reviewX, e.safeX)).offset(x: e.reviewX)
                Rectangle().fill(.safe).frame(width: end(e.safeX, e.freeX)).offset(x: e.safeX)
                UnevenRoundedRectangle(bottomTrailingRadius: round, topTrailingRadius: round)
                    .fill(fill).strokeBorder(edge, lineWidth: line).frame(width: end(e.freeX, box.size.width)).offset(x: e.freeX)
            }
            .frame(width: box.size.width, height: height, alignment: .leading)
            .overlay(alignment: .leading) {
                Rectangle().fill(.primary).frame(width: 1.5, height: height + 6).padding(.horizontal, 1.25).background(.background).offset(x: e.tickX - 1.25)
            }
            .animation(still ? nil : .easeOut(duration: 0.2), value: free)
        }
        .frame(height: height)
        .accessibilityElement()
        .accessibilityLabel("\(gb(free, whole: true)) free. \(gb(safe)) safe to clean, \(gb(review)) to review. diskwiz warns below 15 GB.")
    }
}

private struct Cuts: Shape {
    func path(in r: CGRect) -> Path {
        var p = Path(r)
        for x in [8.0, 13.0] where r.width > 24 {
            p.addLines([CGPoint(x: x + 5, y: 0), CGPoint(x: x + 7, y: 0), CGPoint(x: x + 2, y: r.height), CGPoint(x: x, y: r.height)])
            p.closeSubpath()
        }
        return p
    }
}

struct Marks: View {
    struct Mark { let x: CGFloat; let text: String; var color = Color.quiet }
    let marks: [Mark]

    var body: some View {
        Canvas { c, size in
            let texts = marks.map { c.resolve(Text($0.text).font(.small).foregroundStyle($0.color)) }
            var free: CGFloat = 0
            for (n, text) in texts.enumerated() {
                let after = texts[(n + 1)...].map { $0.measure(in: size).width + 10 }.reduce(0, +)
                let own = text.measure(in: size).width
                let x = max(free, min(marks[n].x, size.width - after - own))
                c.draw(text, at: CGPoint(x: x, y: 0), anchor: .topLeading)
                free = x + own + 10
            }
        }
        .frame(height: 14)
        .accessibilityHidden(true)
    }
}

struct Hatch: View {
    var body: some View {
        Canvas { c, size in
            c.fill(Path(CGRect(origin: .zero, size: size)), with: .color(.track))
            var p = Path()
            for x in stride(from: 0, to: size.width + size.height, by: 8.5) {
                p.move(to: CGPoint(x: x, y: 0))
                p.addLine(to: CGPoint(x: x - size.height, y: size.height))
            }
            c.stroke(p, with: .color(.hatch), lineWidth: 1.25)
        }
    }
}

struct MemoryBar: View {
    let memory: Memory
    let hot: Bool
    let height: CGFloat
    var used: Int { Int(Double(memory.totalKb) * (1 - memory.freePct / 100)) }
    var apps: Int { max(0, used - memory.compressedKb) }

    var body: some View {
        Canvas { c, size in
            let scale = size.width / CGFloat(memory.totalKb + memory.swapUsedKb)
            let box = CGRect(x: 0, y: 0, width: CGFloat(memory.totalKb) * scale - (memory.swapUsedKb > 0 ? 2 : 0), height: height)
            let shape = Path(roundedRect: box, cornerRadius: 2.5)
            c.fill(shape, with: .color(.open))
            c.stroke(Path(roundedRect: box.insetBy(dx: 0.5, dy: 0.5), cornerRadius: 2.5), with: .color(.strongLine))
            var inside = c
            inside.clip(to: shape)
            inside.fill(Path(CGRect(x: 0, y: 0, width: CGFloat(apps) * scale, height: height)), with: .color(.used1))
            inside.fill(Path(CGRect(x: CGFloat(apps) * scale + 1, y: 0, width: CGFloat(memory.compressedKb) * scale, height: height)), with: .color(.used3))
            if memory.swapUsedKb > 0 {
                let swap = CGRect(x: box.maxX + 2, y: 0, width: size.width - box.maxX - 2, height: height)
                c.fill(Path(roundedRect: swap, cornerRadius: 2.5), with: .color(hot ? .warn : .strongLine))
            }
        }
        .frame(height: height)
        .accessibilityElement()
        .accessibilityLabel("\(gb(used, whole: true)) of \(gb(memory.totalKb, whole: true)) memory in use, \(gb(memory.swapUsedKb, whole: true)) swapped to disk")
    }
}

struct Cores: View {
    let busy, cores: Int
    var color = Color.used1
    let height: CGFloat

    var body: some View {
        HStack(spacing: 2) {
            ForEach(0..<cores, id: \.self) { n in
                let cell = RoundedRectangle(cornerRadius: 2.5)
                if n < busy { cell.fill(color) } else { cell.fill(.open).strokeBorder(.strongLine) }
            }
        }
        .frame(height: height)
        .accessibilityElement()
        .accessibilityLabel("\(busy) of \(cores) cores busy")
    }
}

struct Meter: View {
    let share: Double
    var color = Color.used2
    let width: CGFloat

    var body: some View {
        ZStack(alignment: .leading) {
            Capsule().fill(.track)
            if share > 0 { Capsule().fill(color).frame(width: max(3, width * min(1, share))) }
        }
        .frame(width: width, height: 6)
        .accessibilityHidden(true)
    }
}

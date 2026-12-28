import SwiftUI

typealias Local = SwiftUI.State

extension NSColor {
    static func pair(_ light: Int, _ dark: Int, contrast: NSColor? = nil) -> NSColor {
        let rgb = { (hex: Int) in
            NSColor(srgbRed: CGFloat(hex >> 16) / 255, green: CGFloat(hex >> 8 & 255) / 255, blue: CGFloat(hex & 255) / 255, alpha: 1)
        }
        return NSColor(name: nil) { look in
            let strong: [NSAppearance.Name] = [.accessibilityHighContrastAqua, .accessibilityHighContrastDarkAqua]
            let name = look.bestMatch(from: [.aqua, .darkAqua] + strong) ?? .aqua
            if let contrast, strong.contains(name) { return contrast }
            return rgb([.darkAqua, .accessibilityHighContrastDarkAqua].contains(name) ? dark : light)
        }
    }
}

extension ShapeStyle where Self == Color {
    static var quiet: Color { Color(nsColor: .pair(0x5C5F67, 0xABAEB6, contrast: .labelColor)) }
    static var strongLine: Color { Color(nsColor: .pair(0x898E9A, 0x747A86, contrast: .labelColor)) }
    static var onUsed: Color { Color(nsColor: .pair(0xFFFFFF, 0x14171C)) }
    static var warnBox: Color { Color(nsColor: .pair(0xFFF1DE, 0x3D2E17)) }
    static var criticalBox: Color { Color(nsColor: .pair(0xFCE6E4, 0x43211F)) }
    static var side: Color { Color(nsColor: .pair(0xF1F2F5, 0x292B2E)) }
    static var ghost: Color { Color(nsColor: .pair(0xE6E7EB, 0x3E4145)) }
    static var chosen: Color { Color(nsColor: .pair(0xDCE7F8, 0x2C3E58)) }
    static var safe: Color { Color(nsColor: .pair(0x1B8A58, 0x3DBD82)) }
    static var review: Color { Color(nsColor: .pair(0xBFE3CF, 0x24543E)) }
    static var go: Color { Color(nsColor: .pair(0x146B44, 0x62D29C)) }
    static var warn: Color { Color(nsColor: .pair(0xB35400, 0xFFB454)) }
    static var critical: Color { Color(nsColor: .pair(0xC4261D, 0xFF8078)) }
    static var delete: Color { Color(nsColor: .pair(0xC4261D, 0xC93A31)) }
    static var used1: Color { Color(nsColor: .pair(0x46546D, 0x98A7C4)) }
    static var used2: Color { Color(nsColor: .pair(0x566580, 0x8493B1)) }
    static var used3: Color { Color(nsColor: .pair(0x66748F, 0x7686A4)) }
    static var track: Color { Color(nsColor: .pair(0xDEE1E7, 0x34373D)) }
    static var hatch: Color { Color(nsColor: .pair(0xB4BAC6, 0x50555F)) }
    static var open: Color { Color(nsColor: .pair(0xF0F2F5, 0x2B2D31)) }
    static var action: Color { Color(nsColor: NSColor(name: nil) { look in
        let dark = look.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        return NSColor.controlAccentColor.blended(withFraction: dark ? 0.12 : 0.15, of: .black) ?? .controlAccentColor
    }) }
}

extension Font {
    static let large = Font.system(size: 22, weight: .semibold)
    static let title = Font.system(size: 15, weight: .semibold)
    static let strong = Font.system(size: 13, weight: .semibold)
    static let plain = Font.system(size: 13)
    static let small = Font.system(size: 11)
}

func gb(_ kb: Int, whole: Bool = false) -> String {
    let tenths = Double(kb * 10 / (1 << 20)) / 10
    if abs(kb) < (1 << 20) / 10 { return "\(kb >> 10)\u{a0}MB" }
    return (whole && tenths >= 10 ? String(Int(tenths)) : String(format: "%.1f", tenths)) + "\u{a0}GB"
}

func count(_ n: Int, _ one: String, _ many: String) -> String { "\(n) \(n == 1 ? one : many)" }

func tilde(_ path: String) -> String { (path as NSString).abbreviatingWithTildeInPath }

func ago(_ date: Date) -> String {
    switch Int(-date.timeIntervalSinceNow) {
    case ..<60: "just now"
    case let s where s < 3600: "\(s / 60) min ago"
    case let s where s < 86400: "\(s / 3600) h ago"
    case let s: count(s / 86400, "day ago", "days ago")
    }
}

func clock(_ date: Date, _ format: String = "HH:mm") -> String {
    let f = DateFormatter()
    f.locale = Locale(identifier: "en_GB")
    f.dateFormat = format
    return f.string(from: date)
}

func when(_ date: Date) -> String {
    let day = Calendar.current.isDateInToday(date) ? "'Today'" : Calendar.current.isDateInYesterday(date) ? "'Yesterday'" : "EEE d MMM"
    return clock(date, "\(day), HH:mm")
}

extension View {
    func number() -> some View { monospacedDigit().lineLimit(1).fixedSize() }
}

extension Button {
    func main(_ fill: Color = .action) -> some View { buttonStyle(.borderedProminent).tint(fill).controlSize(.large) }
}

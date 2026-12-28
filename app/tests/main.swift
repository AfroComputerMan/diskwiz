import Foundation

func check(_ ok: Bool, _ what: String) {
    if !ok { print("FAILED: \(what)"); exit(1) }
}

if CommandLine.arguments.last == "--stay" { sleep(20); exit(0) }

let stream = Data("{\"type\":\"clear\",\"id\":\"gr\u{fc}n\"}\n\n{\"type\":\"clear\",\"id\":\"b\"}\n{\"type\":".utf8)
for size in 1...stream.count {
    var lines = Lines()
    let got = stride(from: 0, to: stream.count, by: size).flatMap { lines.add(stream[$0..<min($0 + size, stream.count)]) }
    let ids = got.map { line -> String in
        if case .clear(let id)? = try? Engine.decode(line) as Event { id } else { "?" }
    }
    check(ids == ["gr\u{fc}n", "b"], "lines cut every \(size) bytes gave \(ids)")
    check(lines.add(Data("\"later\"}\n".utf8)).count == 1, "the unfinished line is kept")
}

let odd = #"{"id":"x","title":"X","tier":"brand-new","kb":1,"held_kb":0,"action":"teleport","lost":"","rebuilt_by":"","cost":"brand-new","actionable":true,"entries":[],"extra":{"a":[1]}}"#
let item: Item = try Engine.decode(Data(odd.utf8))
check(item.tier == .other && item.cost == .other, "unknown words become other")
if case .other = try Engine.decode(Data(#"{"type":"brand-new","x":1}"#.utf8)) as Event {} else { check(false, "unknown events are skipped") }

for scene in ["fine", "memory", "disk", "critical", "cpu", "growth", "empty"] {
    setenv("DW_SCENE", scene, 1)
    let status: Status = try await Engine.ask(["status"])
    let scan: Scan = try await Engine.ask(["scan"])
    let hogs: Hogs = try await Engine.ask(["hogs"])
    let starts: [StartupItem] = try await Engine.ask(["startup", "off", "agent:com.ollama"])
    let line: Timeline = try await Engine.ask(["timeline", "--hours", "6"])
    check(starts.first { $0.id == "agent:com.ollama" }?.on == false && starts.contains { $0.switch == .never }, "\(scene): startup")
    check(line.cpu.count == 360 && line.cpu.contains { $0 == nil } && line.apps.allSatisfy { $0.mb.count == 360 } && line.events.contains { $0.kind == .permission }, "\(scene): timeline")
    let past: [Past] = try await Engine.ask(["history"])
    let folder: Folder = try await Engine.ask(["where", NSHomeDirectory()])
    let why: Explanation = try await Engine.ask(["explain", NSHomeDirectory() + "/.cache"])
    let stop: Stopped = try await Engine.ask(["stop", "app-orbstack"])
    check(status.alerts.count == (["fine", "empty"].contains(scene) ? 0 : 1), "\(scene): alerts")
    check(!scan.items.isEmpty && !hogs.groups.isEmpty && !past.isEmpty && !folder.children.isEmpty, "\(scene): lists")
    check(why.canDelete == .partly && stop.stop == .quit, "\(scene): words")
}

setenv("DW_SCENE", "closed", 1)
let closed: Status = try await Engine.ask(["status"])
check(closed.closed == "Desktop, Documents, Downloads, and the data of other apps", "closed folders are named once")

setenv("DW_SCENE", "fine", 1)
let open: Status = try await Engine.ask(["status"])
check(open.closed == nil, "nothing is said when every folder is open")
var told: [String] = []
let done: Cleaned = try await Engine.ask(["clean", "--tier", "safe", "--apply"], line: { line in
    if let p: Progress = try? Engine.decode(line) { told.append(p.id) }
})
check(done.results.map(\.id) == told && told.count == 3, "progress lines match the results")
check(done.results.map(\.stayed) == [nil, "Kept ~/Library/Caches/Homebrew/downloads/ffmpeg: got files recently, and 2 more", nil], "what stayed is told once")
let old: Progress = try Engine.decode(Data(#"{"id":"x","kb":1,"error":null}"#.utf8))
check(old.stayed == nil, "a line without kept still counts")

setenv("DW_SCENE", "error", 1)
do {
    let _: Scan = try await Engine.ask(["scan"])
    check(false, "a failed scan throws")
} catch {
    check(error.localizedDescription.contains("took too long"), "the engine's own words reach the app")
}
setenv("CLAUDECODE", "1", 1)
setenv("PATH", "/planted:/usr/bin", 1)
let clean = Engine.process(["allow"]).environment ?? [:]
check(clean["CLAUDECODE"] == nil && clean["DISKWIZ_APP"] == "1" && clean["HOME"] != nil, "a click in the app never counts as an agent's")
check(clean["PATH"]?.contains("planted") == false, "whoever starts the app does not choose the programs it runs")
check(Updater.newer("1.0.10", than: "1.0.9") && !Updater.newer("1.0.9", than: "1.0.10") && !Updater.newer("1.1", than: "1.1"), "versions count, they are not words")

let bench = FileManager.default.temporaryDirectory.appending(path: "diskwiz-update-\(getpid())")
func bundle(_ name: String, _ version: String, id: String = "test.diskwiz", least: String = "26.0", program: String = "/usr/bin/true") throws -> URL {
    let app = bench.appending(path: "\(name)/DiskWiz.app")
    let macos = app.appending(path: "Contents/MacOS")
    try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
    try FileManager.default.copyItem(atPath: program, toPath: macos.path + "/DiskWiz")
    let info = ["CFBundleIdentifier": id, "CFBundleExecutable": "DiskWiz", "CFBundlePackageType": "APPL", "CFBundleShortVersionString": version, "LSMinimumSystemVersion": least]
    try PropertyListSerialization.data(fromPropertyList: info, format: .xml, options: 0).write(to: app.appending(path: "Contents/Info.plist"))
    let sign = Process()
    sign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
    sign.arguments = ["--force", "-s", "-", app.path]
    sign.standardError = FileHandle.nullDevice
    try sign.run()
    sign.waitUntilExit()
    return app
}
var ours: SecRequirement?
SecRequirementCreateWithString("identifier \"test.diskwiz\"" as CFString, [], &ours)
func fits(_ app: URL) -> Bool { (try? Updater.check(app, meets: ours!, newerThan: "1.0.9")) != nil }
let next = try bundle("next", "1.0.10")
check(fits(next), "a newer version with the right signature is taken")
check(!fits(try bundle("old", "1.0.9")), "the same or an older version is not")
check(!fits(try bundle("other", "2.0", id: "test.other")), "nor what somebody else signed")
check(!fits(try bundle("later", "2.0", least: "99.0")), "nor what this macOS cannot open")
let bent = try bundle("bent", "1.0.10")
try Data("x".utf8).write(to: bent.appending(path: "Contents/MacOS/extra"))
check(!fits(bent), "nor what was changed after signing")
let starts = (try? await Updater.starts(next)) != nil
check(!starts, "a version whose programs do not answer is not installed")
let start = bench.appending(path: "start")
try Data("#!/bin/sh\n\"$2/Contents/MacOS/DiskWiz\" --stay >/dev/null 2>&1 &\n".utf8).write(to: start)
try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: start.path)
for (program, stays) in [(CommandLine.arguments[0], true), ("/usr/bin/true", false)] {
    let new = try bundle("new-\(stays)", "1.0.10", program: program)
    let here = try bundle("here-\(stays)", "1.0.9")
    try Updater.replace(here, with: new)
    check(fits(here), "the new version stands where the old one was")
    let relaunch = try Updater.relaunch(here, after: 0x7fff_fff0, orBackTo: new, open: start.path, within: 8)
    relaunch.waitUntilExit()
    check(fits(here) == stays, "a version that \(stays ? "keeps running stays" : "stops at once makes way for the old one")")
    check(!FileManager.default.fileExists(atPath: new.deletingLastPathComponent().path), "nothing is left behind")
}
try FileManager.default.removeItem(at: bench)
print("ok")

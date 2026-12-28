import Foundation

protocol Word: RawRepresentable, Decodable where RawValue == String {
    static var other: Self { get }
}

extension Word {
    init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .other
    }
}

enum Tier: String, Word { case safe, review, manual, other }
enum Cost: String, Word { case none, automatic, download, compile, lost, other }
enum Severity: String, Word { case warn, critical, other }
enum AlertKind: String, Word { case disk, memory, cpu, growth, other }
enum ActionKind: String, Word { case clean, stop, open, ask, other }
enum GroupKind: String, Word { case app, agent, server, system, other }
enum StopKind: String, Word { case quit, terminate, none, other }
enum Verdict: String, Word { case yes, partly, no, other }

struct Status: Decodable {
    struct Disk: Decodable { let totalKb, freeKb, hiddenKb: Int }
    struct Reclaim: Decodable { let safeKb, reviewKb: Int }
    struct Grew: Decodable { let path: String; let kb: Int; let since: Double }
    struct Index: Decodable { let dirs: Int }
    let disk: Disk
    let memory: Memory
    let cpu: Cpu
    let reclaim: Reclaim
    let grew: [Grew]
    let alerts: [Alert]
    let shut: [String]
    let index: Index

    var closed: String? {
        let names = shut.map { path in
            switch (path as NSString).lastPathComponent {
            case let n where n.hasSuffix("Containers"): "the data of other apps"
            case "Mobile Documents": "iCloud Drive"
            case let n: n
            }
        }
        let once = names.enumerated().filter { names.firstIndex(of: $1) == $0 }.map(\.element)
        return once.isEmpty ? nil : once.formatted(.list(type: .and).locale(Locale(identifier: "en_US")))
    }
}

struct Memory: Decodable { let totalKb: Int; let freePct: Double; let compressedKb, swapUsedKb: Int }
struct Cpu: Decodable { let busyPct: Double; let cores: Int }
struct Gpu: Decodable { let busyPct: Double; let memoryKb, cores: Int }

struct Alert: Decodable {
    struct Action: Decodable { let kind: ActionKind; let label: String; let ids: [String]?; let group, view: String? }
    let id: String
    let kind: AlertKind
    let severity: Severity
    let raised: Double
    let title, body: String
    let actions: [Action]
}

struct Scan: Decodable { var items: [Item] }

struct Item: Decodable, Identifiable {
    struct Entry: Decodable { let path, label: String; let kb: Int; let idleDays: Int?; let held: String? }
    let id, title: String
    let tier: Tier
    let kb, heldKb: Int
    let action, lost, rebuiltBy: String
    let cost: Cost
    let actionable: Bool
    let entries: [Entry]
    let entriesTotal: Int?
}

struct Progress: Decodable {
    let id: String
    let kb: Int
    let error: String?
    var kept: [String]?
    var stayed: String? {
        guard let kept, let first = kept.first else { return nil }
        return "Kept \((first as NSString).abbreviatingWithTildeInPath)" + (kept.count > 1 ? ", and \(kept.count - 1) more" : "")
    }
}
struct Cleaned: Decodable { let dfDeltaKb, freeKb: Int; let results: [Progress] }

struct Folder: Decodable {
    struct Child: Decodable { let name, path: String; let kb: Int; let dir, hidden: Bool }
    let path: String
    let kb: Int
    let children: [Child]
}

struct Explanation: Decodable {
    let path: String
    let canDelete: Verdict
    let why: String
    let item, lost, rebuiltBy: String?
    let cost: Cost?
    let inUseBy: [String]?
}

struct Past: Decodable { let ts: Double; let title: String; let kb, cameBackKb: Int }

struct Hogs: Decodable { let at: Double; let memory: Memory; let cpu: Cpu; let gpu: Gpu?; let groups: [Group] }

struct Group: Decodable, Identifiable {
    struct Part: Decodable { let name: String; let footprintKb, residentKb, procs: Int; let cpuPct, gpuPct: Double }
    let id, name: String
    let kind: GroupKind
    let footprintKb, residentKb: Int
    let cpuPct, gpuPct: Double
    let procs: Int
    let pids: [Int32]
    let since: Double
    let advice: String?
    let stop: StopKind
    let parts: [Part]
}

struct Stopped: Decodable { let name: String; let stop: StopKind; let footprintKb: Int }

enum Event: Decodable {
    struct Sample: Decodable { let ts: Double; let freeKb: Int; let cpuPct, memPct, gpuPct: Double }
    case sample(Sample), alert(Alert), clear(String), other

    private enum Key: CodingKey { case type, alert, id }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Key.self)
        switch try c.decode(String.self, forKey: .type) {
        case "sample": self = .sample(try Sample(from: decoder))
        case "alert": self = .alert(try c.decode(Alert.self, forKey: .alert))
        case "clear": self = .clear(try c.decode(String.self, forKey: .id))
        default: self = .other
        }
    }
}

struct Lines {
    private var rest = Data()

    mutating func add(_ chunk: Data) -> [Data] {
        rest.append(chunk)
        var parts = rest.split(separator: 10, omittingEmptySubsequences: false).map { Data($0) }
        rest = parts.popLast() ?? Data()
        return parts.filter { !$0.isEmpty }
    }
}

struct EngineError: LocalizedError {
    let errorDescription: String?
    init(_ text: String) { errorDescription = text }
}

enum Engine {
    #if DEMO
    static let program = URL(fileURLWithPath: ProcessInfo.processInfo.environment["DISKWIZ_BIN"] ?? "/usr/bin/false")
    static let passed = passedAlways + ["DW_SCENE"]
    #else
    static let program = Bundle.main.bundleURL.appending(path: "Contents/MacOS/diskwiz-engine")
    static let passed = passedAlways
    #endif
    private static let passedAlways = ["USER", "LOGNAME", "TMPDIR", "SHELL", "LANG", "DOCKER_HOST"]

    private static let home = NSHomeDirectoryForUser(NSUserName()) ?? NSHomeDirectory()

    static func decode<T: Decodable>(_ data: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(T.self, from: data)
    }

    static func process(_ args: [String]) -> Process {
        let p = Process()
        p.executableURL = program
        p.arguments = args + ["--json"]
        p.environment = ProcessInfo.processInfo.environment.filter { passed.contains($0.key) }.merging(["DISKWIZ_APP": "1", "HOME": home, "PATH": "/usr/bin:/bin:/usr/sbin:/sbin"]) { $1 }
        p.standardInput = FileHandle.nullDevice
        return p
    }

    static func ask<T: Decodable>(_ args: [String], started: (Process) -> Void = { _ in }, line: @escaping (Data) -> Void = { _ in }) async throws -> T {
        try decode(try await run(process(args), started, line))
    }

    @discardableResult
    static func run(_ p: Process, _ started: (Process) -> Void = { _ in }, _ line: @escaping (Data) -> Void = { _ in }) async throws -> Data {
        let (out, err, open, queue) = (Pipe(), Pipe(), DispatchGroup(), DispatchQueue.global())
        p.standardOutput = out
        p.standardError = err
        open.enter()
        p.terminationHandler = { _ in open.leave() }
        try p.run()
        started(p)
        var (answer, said) = (Data(), Data())
        queue.async(group: open) { answer = out.fileHandleForReading.readDataToEndOfFile() }
        queue.async(group: open) {
            var lines = Lines()
            while case let chunk = err.fileHandleForReading.availableData, !chunk.isEmpty {
                said.append(chunk)
                lines.add(chunk).forEach(line)
            }
        }
        await withCheckedContinuation { done in open.notify(queue: queue) { done.resume() } }
        if p.terminationStatus == 0 || !answer.isEmpty { return answer }
        let text = String(decoding: said, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines)
        throw EngineError(text.isEmpty ? "diskwiz stopped with code \(p.terminationStatus)" : text)
    }
}

final class Stream<Line: Decodable> {
    private var child: Process?
    private var wait = 1.0
    private let args: [String]
    private let tell: (Line) -> Void

    init(_ args: [String], tell: @escaping (Line) -> Void) { (self.args, self.tell) = (args, tell) }

    func stop() {
        let p = child
        child = nil
        if p?.isRunning == true { p?.terminate() }
    }

    func start() {
        guard child == nil else { return }
        let (p, out, began) = (Engine.process(args), Pipe(), Date())
        p.standardInput = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        var lines = Lines()
        out.fileHandleForReading.readabilityHandler = { [tell] pipe in
            let chunk = pipe.availableData
            if chunk.isEmpty { pipe.readabilityHandler = nil }
            for line in lines.add(chunk) {
                guard let told: Line = try? Engine.decode(line) else { continue }
                DispatchQueue.main.async { tell(told) }
            }
        }
        p.terminationHandler = { [weak self] _ in
            DispatchQueue.main.async { self?.again(p, ran: -began.timeIntervalSinceNow) }
        }
        child = p
        do { try p.run() } catch { again(p, ran: 0) }
    }

    private func again(_ ended: Process, ran: TimeInterval) {
        guard child === ended else { return }
        wait = ran > 60 ? 1 : min(wait * 2, 300)
        DispatchQueue.main.asyncAfter(deadline: .now() + wait) { [weak self] in
            guard let self, child === ended else { return }
            child = nil
            start()
        }
    }
}

struct StartupItem: Decodable, Identifiable {
    enum Switch: String, Word { case free, admin, never, other }
    let id, name, when, program: String
    let atLogin, on, running: Bool
    let memoryKb: Int
    let `switch`: Switch
    var app: String? {
        program.range(of: ".app").map { String(program[..<$0.upperBound]) }
    }
}

struct Timeline: Decodable {
    struct App: Decodable { let name: String; let cpu, mb: [Double?] }
    struct Happening: Decodable {
        let t: Double
        let kind: Kind
        let name: String
        let detail: String?
    }
    enum Kind: String, Word {
        case start, end, boot, permission, microphone, alert, clean, other
    }
    let from, step: Double
    let cpu, gpu, mem, chip, ssd, battery: [Double?]
    let apps: [App]
    let events: [Happening]
    let permissions: Bool
    let first: Double?
    var to: Double { from + step * Double(cpu.count) }
}

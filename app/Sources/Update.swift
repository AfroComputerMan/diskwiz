import AppKit
import Security

struct Release: Decodable {
    struct Asset: Decodable { let name: String; let browserDownloadUrl: URL }
    let htmlUrl: URL
    let tagName: String
    let assets: [Asset]
    var version: String { tagName.hasPrefix("v") ? String(tagName.dropFirst()) : tagName }
}

enum Updater {
    static let source = Bundle.main.object(forInfoDictionaryKey: "DiskWizReleases") as? String
    static let version = info(Bundle.main.bundleURL, "CFBundleShortVersionString") ?? "0"

    static func newer(_ a: String, than b: String) -> Bool { a.compare(b, options: .numeric) == .orderedDescending }

    static func latest(of source: String) async throws -> Release {
        let url = URL(string: "https://api.github.com/repos/\(source)/releases/latest")!
        return try Engine.decode(try await get { try await URLSession.shared.data(from: url) })
    }

    static func fetch(_ release: Release) async throws -> URL {
        guard let asset = release.assets.first(where: { $0.name == "DiskWiz.zip" }) else { throw EngineError("The release has no DiskWiz.zip.") }
        let folder = try FileManager.default.url(for: .itemReplacementDirectory, in: .userDomainMask, appropriateFor: Bundle.main.bundleURL, create: true)
        do {
            let zip = folder.appending(path: "DiskWiz.zip")
            try await get { try await URLSession.shared.data(from: asset.browserDownloadUrl) }.write(to: zip)
            let unpack = Process()
            unpack.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
            unpack.arguments = ["-x", "-k", zip.path, folder.path]
            try await Engine.run(unpack)
            let app = folder.appending(path: "DiskWiz.app")
            try check(app, meets: try ownRequirement(), newerThan: version)
            try await starts(app)
            return app
        } catch {
            try? FileManager.default.removeItem(at: folder)
            throw error
        }
    }

    static func check(_ app: URL, meets requirement: SecRequirement, newerThan old: String) throws {
        var code: SecStaticCode?
        try ok(SecStaticCodeCreateWithPath(app as CFURL, [], &code))
        try ok(SecStaticCodeCheckValidity(code!, SecCSFlags(rawValue: kSecCSCheckAllArchitectures | kSecCSCheckNestedCode | kSecCSStrictValidate), requirement))
        guard let new = info(app, "CFBundleShortVersionString"), newer(new, than: old) else { throw EngineError("The download is not newer than this version.") }
        let system = ProcessInfo.processInfo.operatingSystemVersion
        guard let least = info(app, "LSMinimumSystemVersion"), !newer(least, than: "\(system.majorVersion).\(system.minorVersion)") else {
            throw EngineError("Version \(new) needs a newer macOS.")
        }
    }

    static func starts(_ app: URL) async throws {
        for (program, word) in [("DiskWiz", "--version"), ("diskwiz-engine", "help")] {
            let p = Process()
            p.executableURL = app.appending(path: "Contents/MacOS/\(program)")
            p.arguments = [word]
            let said = try await Engine.run(p)
            guard p.terminationStatus == 0, !said.isEmpty else { throw EngineError("The new version does not start on this Mac.") }
        }
    }

    static func replace(_ app: URL, with new: URL) throws {
        let (from, to) = (new.appending(path: "Contents").path, app.appending(path: "Contents").path)
        guard renamex_np(from, to, UInt32(RENAME_SWAP)) == 0 else { throw EngineError("The app could not be replaced: \(String(cString: strerror(errno))).") }
    }

    static func relaunch(_ app: URL, after pid: Int32, orBackTo old: URL, open: String = "/usr/bin/open", within seconds: Int = 30) throws -> Process {
        let steps = """
        PATH=/usr/bin:/bin
        while kill -0 "$0" 2>/dev/null; do sleep 0.2; done
        "$3" -g "$1"
        up=0
        for _ in $(seq "$4"); do
            sleep 1
            if ps -axo comm= | grep -qxF "$1/Contents/MacOS/DiskWiz"; then up=$((up + 1)); else up=0; fi
            [ $up -lt 5 ] || break
        done
        if [ $up -lt 5 ]; then
            mv "$1/Contents" "$2/broken" && { mv "$2/DiskWiz.app/Contents" "$1/Contents" || mv "$2/broken" "$1/Contents"; }
            "$3" -g "$1"
        fi
        [ ! -x "$1/Contents/MacOS/DiskWiz" ] || rm -rf "$2"
        """
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", steps, "\(pid)", app.path, old.deletingLastPathComponent().path, open, "\(seconds)"]
        try p.run()
        return p
    }

    private static func info(_ app: URL, _ key: String) -> String? {
        NSDictionary(contentsOf: app.appending(path: "Contents/Info.plist"))?[key] as? String
    }

    private static func ownRequirement() throws -> SecRequirement {
        var (me, onDisk, requirement): (SecCode?, SecStaticCode?, SecRequirement?)
        try ok(SecCodeCopySelf([], &me))
        try ok(SecCodeCopyStaticCode(me!, [], &onDisk))
        try ok(SecCodeCopyDesignatedRequirement(onDisk!, [], &requirement))
        return requirement!
    }

    private static func ok(_ status: OSStatus) throws {
        guard status == errSecSuccess else { throw EngineError("The signature does not match: \(SecCopyErrorMessageString(status, nil) as String? ?? "\(status)")") }
    }

    private static func get<T>(_ load: () async throws -> (T, URLResponse)) async throws -> T {
        let (what, answer) = try await load()
        let code = (answer as? HTTPURLResponse)?.statusCode ?? 0
        guard code == 200 else { throw EngineError("GitHub answered with code \(code).") }
        return what
    }
}

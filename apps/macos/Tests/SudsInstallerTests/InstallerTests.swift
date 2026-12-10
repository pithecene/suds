// The installer's rules, checked against bundles in a temporary directory. A test Trash
// records each move, so no test reaches the person's own Trash.

import Foundation
import Testing

@testable import SudsInstaller

/// A temporary place with a path that holds spaces, an archive's app, and a test Trash.
final class Place {
    let root: URL
    let trashed: URL
    let directory: URL

    init() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("suds install \(UUID().uuidString)")
        trashed = root.appendingPathComponent("Trash")
        directory = root.appendingPathComponent("Apps with spaces")
        try FileManager.default.createDirectory(at: trashed, withIntermediateDirectories: true)
    }

    deinit {
        try? FileManager.default.removeItem(at: root)
    }

    var installer: Installer {
        let trashed = trashed
        return Installer { item in
            let name = "\(UUID().uuidString)-\(item.lastPathComponent)"
            try FileManager.default.moveItem(at: item, to: trashed.appendingPathComponent(name))
        }
    }

    var target: URL { directory.appendingPathComponent("Suds.app") }

    func trashCount() throws -> Int {
        try FileManager.default.contentsOfDirectory(atPath: trashed.path).count
    }

    /// Whether the run left a staging directory of its own behind.
    func staging() throws -> [String] {
        guard FileManager.default.fileExists(atPath: directory.path) else {
            return []
        }
        return try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasPrefix(".Suds-") }
    }

    /// An ad-hoc signed bundle with this identifier and version.
    func app(_ name: String, identifier: String = Installer.identifier, version: String = "0.1.13", executable: Bool = true)
        throws -> URL
    {
        let app = root.appendingPathComponent(name).appendingPathComponent("Suds.app")
        let macOS = app.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: macOS, withIntermediateDirectories: true)
        let plist: [String: Any] = [
            "CFBundleIdentifier": identifier, "CFBundleShortVersionString": version,
            "CFBundleExecutable": "Suds", "CFBundlePackageType": "APPL",
        ]
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try data.write(to: app.appendingPathComponent("Contents/Info.plist"))
        try FileManager.default.copyItem(atPath: "/usr/bin/true", toPath: macOS.appendingPathComponent("Suds").path)
        let sign = Process()
        sign.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        sign.arguments = ["--force", "--sign", "-", "--identifier", identifier, app.path]
        sign.standardError = FileHandle.nullDevice
        try sign.run()
        sign.waitUntilExit()
        if !executable {
            try FileManager.default.removeItem(at: macOS.appendingPathComponent("Suds"))
        }
        return app
    }
}

@Suite struct InstallerTests {
    @Test func anInstallCopiesASealedAppIntoAPathWithSpaces() throws {
        let place = try Place()
        let message = try place.installer.install(try place.app("archive"), into: place.directory, replacing: false)
        #expect(message.hasPrefix("installed Suds 0.1.13 at "))
        try Installer.check(place.target)
        #expect(try place.staging().isEmpty)
    }

    @Test func aSecondInstallLeavesTheInstalledAppAndNamesItsVersion() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let before = try Installer.identity(of: place.target)
        #expect {
            try place.installer.install(try place.app("new"), into: place.directory, replacing: false)
        } throws: { error in
            "\(error)".contains("holds Suds 0.1.12. Pass --replace")
        }
        #expect(try Installer.identity(of: place.target) == before)
        #expect(try place.staging().isEmpty)
    }

    @Test func aReplacementInstallsTheNewAppAndTrashesTheOldOne() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let message = try place.installer.install(try place.app("new"), into: place.directory, replacing: true)
        #expect(message.hasSuffix("and Suds 0.1.12 went to the Trash"))
        #expect(try Installer.facts(of: place.target).version == "0.1.13")
        #expect(try place.trashCount() == 1)
        #expect(try place.staging().isEmpty)
    }

    @Test func aStagedCopyWithoutItsExecutableReplacesNothing() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        #expect {
            try place.installer.install(try place.app("broken", executable: false), into: place.directory, replacing: true)
        } throws: { error in
            "\(error)".contains("holds no executable")
        }
        #expect(try Installer.facts(of: place.target).version == "0.1.12")
        #expect(try place.trashCount() == 0)
        #expect(try place.staging().isEmpty)
    }

    @Test func anotherApplicationNamedSudsStays() throws {
        let place = try Place()
        let other = try place.app("other", identifier: "com.example.other")
        try FileManager.default.createDirectory(at: place.directory, withIntermediateDirectories: true)
        try FileManager.default.copyItem(at: other, to: place.target)
        #expect(throws: Refusal.self) {
            try place.installer.install(try place.app("new"), into: place.directory, replacing: true)
        }
        #expect(throws: Refusal.self) {
            try place.installer.remove(from: place.directory)
        }
        #expect(try Installer.facts(of: place.target).identifier == "com.example.other")
        #expect(try place.trashCount() == 0)
    }

    @Test func aSymbolicLinkIsNeverFollowed() throws {
        let place = try Place()
        let real = try place.app("real")
        try FileManager.default.createDirectory(at: place.directory, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: place.target, withDestinationURL: real)
        #expect {
            try place.installer.remove(from: place.directory)
        } throws: { error in
            "\(error)".contains("is a symbolic link")
        }
        #expect {
            try place.installer.install(place.target, into: place.root.appendingPathComponent("elsewhere"), replacing: false)
        } throws: { error in
            "\(error)".contains("is a symbolic link")
        }
        #expect(FileManager.default.fileExists(atPath: real.path))
    }

    @Test func aRemovalTrashesTheAppAndAFailedTrashLeavesItInPlace() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("archive"), into: place.directory, replacing: false)
        let refusing = Installer { _ in throw CocoaError(.fileWriteNoPermission) }
        #expect(throws: Refusal.self) {
            try refusing.remove(from: place.directory)
        }
        #expect(FileManager.default.fileExists(atPath: place.target.path))
        let message = try place.installer.remove(from: place.directory)
        #expect(message.hasPrefix("moved Suds 0.1.13 from "))
        #expect(!FileManager.default.fileExists(atPath: place.target.path))
        #expect(try place.trashCount() == 1)
        #expect(try place.staging().isEmpty)
        #expect(throws: Refusal.self) {
            try place.installer.remove(from: place.directory)
        }
    }

    @Test func anUnreadablePlistStatesItsReason() throws {
        let place = try Place()
        let app = try place.app("archive")
        try Data("not a plist".utf8).write(to: app.appendingPathComponent("Contents/Info.plist"))
        #expect {
            try place.installer.install(app, into: place.directory, replacing: false)
        } throws: { error in
            "\(error)".contains("cannot read")
        }
    }
}

@Suite struct ResolutionTests {
    @Test func aDirectoryResolvesThroughTheSystemAlsoBeforeItExists() throws {
        let missing = URL(fileURLWithPath: "/tmp/suds-\(UUID().uuidString)/Apps with spaces")
        #expect(Installer.resolved(missing).path.hasPrefix("/private/tmp/suds-"))
        #expect(Installer.resolved(missing).lastPathComponent == "Apps with spaces")
        #expect(Installer.resolved(URL(fileURLWithPath: "/tmp")).path == "/private/tmp")
    }
}

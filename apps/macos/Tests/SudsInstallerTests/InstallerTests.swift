// The installer's rules, checked against bundles in a temporary directory. A test Trash
// records each move, so no test reaches the person's own Trash.

import Foundation
import Testing

@testable import SudsInstaller

/// A temporary place with a path that holds spaces, an archive's app, and a test Trash.
final class Place {
    let root: URL
    let trashed: URL
    let directory: String

    init() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("suds install \(UUID().uuidString)")
        trashed = root.appendingPathComponent("Trash")
        directory = root.appendingPathComponent("Apps with spaces").path
        try FileManager.default.createDirectory(at: trashed, withIntermediateDirectories: true)
        // Under a umask such as 002 the root would be open to the group, which the installer
        // refuses above its destination.
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: root.path)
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

    var target: String { "\(directory)/Suds.app" }

    func version(at app: String) throws -> String {
        let data = try Data(contentsOf: URL(fileURLWithPath: "\(app)/Contents/Info.plist"))
        let plist = try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any]
        return plist?["CFBundleShortVersionString"] as? String ?? ""
    }

    func inode(of path: String) throws -> Int? {
        try FileManager.default.attributesOfItem(atPath: path)[.systemFileNumber] as? Int
    }

    func trashCount() throws -> Int {
        try FileManager.default.contentsOfDirectory(atPath: trashed.path).count
    }

    /// Expects the installer to refuse `app`, and the directory to hold no app afterwards.
    func expectNoInstall(of app: String, says text: String) {
        #expect {
            try installer.install(app, into: directory, replacing: false)
        } throws: { error in
            refusal(error, says: text)
        }
        #expect(!FileManager.default.fileExists(atPath: target))
    }

    /// Expects a replacement and a removal to refuse, and the installed Suds 0.1.12 to stay.
    func expectInstalledAppStays(says text: String) throws {
        #expect {
            try installer.install(try app("new"), into: directory, replacing: true)
        } throws: { error in
            refusal(error, says: text)
        }
        #expect {
            try installer.remove(from: directory)
        } throws: { error in
            refusal(error, says: text)
        }
        #expect(try version(at: target) == "0.1.12")
        #expect(try trashCount() == 0)
    }

    /// The staging directories that a run left behind.
    func staging() throws -> [String] {
        guard FileManager.default.fileExists(atPath: directory) else {
            return []
        }
        return try FileManager.default.contentsOfDirectory(atPath: directory).filter { $0.hasPrefix(".Suds-") }
    }

    /// An ad-hoc signed bundle with this identifier and version, and one sealed resource.
    func app(_ name: String, identifier: String = Installer.identifier, version: String = "0.1.13", executable: Bool = true)
        throws -> String
    {
        let app = root.appendingPathComponent(name).appendingPathComponent("Suds.app")
        let macOS = app.appendingPathComponent("Contents/MacOS")
        let resources = app.appendingPathComponent("Contents/Resources")
        try FileManager.default.createDirectory(at: macOS, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: resources, withIntermediateDirectories: true)
        let plist: [String: Any] = [
            "CFBundleIdentifier": identifier, "CFBundleShortVersionString": version,
            "CFBundleExecutable": "Suds", "CFBundlePackageType": "APPL",
        ]
        let data = try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
        try data.write(to: app.appendingPathComponent("Contents/Info.plist"))
        try Data("sealed".utf8).write(to: resources.appendingPathComponent("note.txt"))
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
        return app.path
    }
}

/// The mode of a directory that the installer accepts, set where the umask could open it to the group.
var trusted: [FileAttributeKey: Any] { [.posixPermissions: 0o755] }

func refusal(_ error: any Error, says text: String) -> Bool {
    error is Refusal && "\(error)".contains(text)
}

@Suite struct InstallerTests {
    @Test func anInstallCopiesASealedAppIntoAPathWithSpaces() throws {
        let place = try Place()
        let message = try place.installer.install(try place.app("archive"), into: place.directory, replacing: false)
        #expect(message.hasPrefix("installed Suds 0.1.13 at "))
        #expect(message.hasSuffix("/Apps with spaces/Suds.app"))
        let installed = try Directory(opening: place.directory)
        let copy = try #require(try installed.identity(of: "Suds.app"))
        try Installer.check("Suds.app", in: installed, expecting: copy)
        #expect(try place.staging().isEmpty)
    }

    @Test func aSecondInstallLeavesTheInstalledAppAndNamesItsVersion() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let before = try place.inode(of: place.target)
        #expect {
            try place.installer.install(try place.app("new"), into: place.directory, replacing: false)
        } throws: { error in
            refusal(error, says: "holds Suds 0.1.12. Pass --replace")
        }
        #expect(try place.inode(of: place.target) == before)
        #expect(try place.staging().isEmpty)
    }

    @Test func aReplacementInstallsTheNewAppAndTrashesTheOldOne() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let message = try place.installer.install(try place.app("new"), into: place.directory, replacing: true)
        #expect(message.hasSuffix("and Suds 0.1.12 went to the Trash"))
        #expect(try place.version(at: place.target) == "0.1.13")
        #expect(try place.trashCount() == 1)
        #expect(try place.staging().isEmpty)
    }

    @Test func aStagedCopyWithoutItsExecutableReplacesNothing() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        #expect {
            try place.installer.install(try place.app("broken", executable: false), into: place.directory, replacing: true)
        } throws: { error in
            refusal(error, says: "holds no executable")
        }
        #expect(try place.version(at: place.target) == "0.1.12")
        #expect(try place.trashCount() == 0)
        #expect(try place.staging().isEmpty)
    }

    @Test func aCopyThatFailsPartwayLeavesNothingBehind() throws {
        let place = try Place()
        let app = try place.app("unreadable")
        let resource = "\(app)/Contents/Resources/note.txt"
        try FileManager.default.setAttributes([.posixPermissions: 0o000], ofItemAtPath: resource)
        defer {
            try? FileManager.default.setAttributes([.posixPermissions: 0o644], ofItemAtPath: resource)
        }
        #expect {
            try place.installer.install(app, into: place.directory, replacing: false)
        } throws: { error in
            refusal(error, says: "cannot copy")
        }
        #expect(!FileManager.default.fileExists(atPath: place.target))
        #expect(try place.staging().isEmpty)
    }

    @Test func anExecutableThatIsALinkIsNoExecutable() throws {
        let place = try Place()
        let app = try place.app("linked executable")
        let executable = "\(app)/Contents/MacOS/Suds"
        try FileManager.default.removeItem(atPath: executable)
        try FileManager.default.createSymbolicLink(atPath: executable, withDestinationPath: "/usr/bin/true")
        #expect {
            try place.installer.install(app, into: place.directory, replacing: false)
        } throws: { error in
            refusal(error, says: "holds no executable")
        }
        #expect(!FileManager.default.fileExists(atPath: place.target))
        #expect(try place.staging().isEmpty)
    }

    @Test func anExecutableThatOnlyOthersMayRunIsNoExecutable() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let app = try place.app("others only")
        try FileManager.default.setAttributes([.posixPermissions: 0o641], ofItemAtPath: "\(app)/Contents/MacOS/Suds")
        #expect {
            try place.installer.install(app, into: place.directory, replacing: true)
        } throws: { error in
            refusal(error, says: "holds no executable")
        }
        #expect(try place.version(at: place.target) == "0.1.12")
        #expect(try place.trashCount() == 0)
    }

    @Test(arguments: ["Suds\u{0}suffix", "Suds/\u{301}x", ".."])
    func anExecutableNameThatIsNoSingleEntryIsNoExecutable(name: String) throws {
        let place = try Place()
        let app = try place.app("named \(UUID().uuidString)")
        let plistPath = "\(app)/Contents/Info.plist"
        let data = try Data(contentsOf: URL(fileURLWithPath: plistPath))
        var plist = try #require(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
        plist["CFBundleExecutable"] = name
        try PropertyListSerialization.data(fromPropertyList: plist, format: .binary, options: 0).write(to: URL(fileURLWithPath: plistPath))
        place.expectNoInstall(of: app, says: "holds no executable")
    }

    @Test func aDirectoryThatAGroupMayWriteIsRefused() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        try FileManager.default.setAttributes([.posixPermissions: 0o775], ofItemAtPath: place.directory)
        try place.expectInstalledAppStays(says: "open to changes by another account")
        #expect(try place.staging().isEmpty)
    }

    @Test func aDirectoryAboveThatAGroupMayWriteIsRefused() throws {
        let place = try Place()
        let app = try place.app("archive")
        try FileManager.default.setAttributes([.posixPermissions: 0o775], ofItemAtPath: place.root.path)
        place.expectNoInstall(of: app, says: "/\(place.root.lastPathComponent) is open to changes by another account")
        #expect(!FileManager.default.fileExists(atPath: place.directory))
    }

    @Test func anAccessControlEntryThatGrantsChangesIsRefused() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let grant = Process()
        grant.executableURL = URL(fileURLWithPath: "/bin/chmod")
        grant.arguments = ["+a", "group:everyone allow add_file,delete_child", place.directory]
        try grant.run()
        grant.waitUntilExit()
        try #require(grant.terminationStatus == 0)
        try place.expectInstalledAppStays(says: "access control entry")
    }

    @Test func aStagedCopyWithABrokenSealReplacesNothing() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let tampered = try place.app("tampered")
        try Data("changed".utf8).write(to: URL(fileURLWithPath: "\(tampered)/Contents/Resources/note.txt"))
        #expect {
            try place.installer.install(tampered, into: place.directory, replacing: true)
        } throws: { error in
            refusal(error, says: "has no valid seal")
        }
        #expect(try place.version(at: place.target) == "0.1.12")
        #expect(try place.trashCount() == 0)
        #expect(try place.staging().isEmpty)
    }

    @Test func anotherApplicationNamedSudsStays() throws {
        let place = try Place()
        let other = try place.app("other", identifier: "com.example.other")
        try FileManager.default.createDirectory(atPath: place.directory, withIntermediateDirectories: true, attributes: trusted)
        try FileManager.default.copyItem(atPath: other, toPath: place.target)
        #expect(throws: Refusal.self) {
            try place.installer.install(try place.app("new"), into: place.directory, replacing: true)
        }
        #expect(throws: Refusal.self) {
            try place.installer.remove(from: place.directory)
        }
        #expect(FileManager.default.fileExists(atPath: place.target))
        #expect(try place.trashCount() == 0)
    }

    @Test func aBundleWhosePlistLinksElsewhereIsNotSuds() throws {
        let place = try Place()
        let real = try place.app("real")
        let plain = "\(place.target)/Contents"
        try FileManager.default.createDirectory(atPath: plain, withIntermediateDirectories: true, attributes: trusted)
        try Data("unrelated".utf8).write(to: URL(fileURLWithPath: "\(place.target)/notes.txt"))
        try FileManager.default.createSymbolicLink(atPath: "\(plain)/Info.plist", withDestinationPath: "\(real)/Contents/Info.plist")
        #expect {
            try place.installer.remove(from: place.directory)
        } throws: { error in
            refusal(error, says: "cannot read")
        }
        #expect(throws: Refusal.self) {
            try place.installer.install(real, into: place.directory, replacing: true)
        }
        #expect(FileManager.default.fileExists(atPath: "\(place.target)/notes.txt"))
        #expect(try place.trashCount() == 0)
    }

    @Test func aSymbolicLinkIsNeverFollowed() throws {
        let place = try Place()
        let real = try place.app("real")
        try FileManager.default.createDirectory(atPath: place.directory, withIntermediateDirectories: true, attributes: trusted)
        try FileManager.default.createSymbolicLink(atPath: place.target, withDestinationPath: real)
        #expect {
            try place.installer.remove(from: place.directory)
        } throws: { error in
            refusal(error, says: "is a symbolic link")
        }
        #expect {
            try place.installer.install(place.target, into: place.root.appendingPathComponent("elsewhere").path, replacing: false)
        } throws: { error in
            refusal(error, says: "is a symbolic link")
        }
        #expect(FileManager.default.fileExists(atPath: real))
    }

    @Test func aParentStepAfterALinkFollowsTheLinkAsTheSystemDoes() throws {
        let place = try Place()
        let linked = place.root.appendingPathComponent("A/link").path
        let real = place.root.appendingPathComponent("B/C").path
        try FileManager.default.createDirectory(atPath: real, withIntermediateDirectories: true, attributes: trusted)
        try FileManager.default.createDirectory(atPath: (linked as NSString).deletingLastPathComponent, withIntermediateDirectories: true, attributes: trusted)
        try FileManager.default.createSymbolicLink(atPath: linked, withDestinationPath: real)
        try FileManager.default.createDirectory(atPath: place.root.appendingPathComponent("B/dest").path, withIntermediateDirectories: true, attributes: trusted)
        let message = try place.installer.install(try place.app("archive"), into: "\(linked)/../dest", replacing: false)
        #expect(message.hasSuffix("/B/dest/Suds.app"))
        #expect(FileManager.default.fileExists(atPath: place.root.appendingPathComponent("B/dest/Suds.app").path))
        #expect(!FileManager.default.fileExists(atPath: place.root.appendingPathComponent("A/dest").path))
    }

    @Test(arguments: ["new/./Apps", "new/../Apps"])
    func aDotStepPastAMissingDirectoryMovesAsTheSystemDoes(steps: String) throws {
        let place = try Place()
        let named = "\(place.root.path)/\(steps)"
        let message = try place.installer.install(try place.app("archive"), into: named, replacing: false)
        let landed = steps == "new/./Apps" ? "new/Apps" : "Apps"
        #expect(message.hasSuffix("/\(place.root.lastPathComponent)/\(landed)/Suds.app"))
        #expect(FileManager.default.fileExists(atPath: place.root.appendingPathComponent("\(landed)/Suds.app").path))
        // The system resolves the path as named, with each step taken in turn.
        #expect(access("\(named)/Suds.app", F_OK) == 0)
    }

    @Test func aPathThatTheSystemCannotResolveAsAWholeIsRefused() throws {
        let place = try Place()
        try FileManager.default.createSymbolicLink(atPath: place.root.appendingPathComponent("here").path, withDestinationPath: ".")
        let named = "\(place.root.path)/new/../" + String(repeating: "here/", count: 40) + "Apps"
        let app = try place.app("archive")
        #expect {
            try place.installer.install(app, into: named, replacing: false)
        } throws: { error in
            refusal(error, says: "as named")
        }
        #expect(!FileManager.default.fileExists(atPath: place.root.appendingPathComponent("Apps/Suds.app").path))
    }

    @Test func aLinkReachedAfterADotStepPastAMissingDirectoryIsFollowed() throws {
        let place = try Place()
        let real = place.root.appendingPathComponent("Real Apps").path
        try FileManager.default.createDirectory(atPath: real, withIntermediateDirectories: true, attributes: trusted)
        try FileManager.default.createSymbolicLink(atPath: place.root.appendingPathComponent("Apps").path, withDestinationPath: real)
        let named = "\(place.root.path)/new/../Apps"
        let message = try place.installer.install(try place.app("archive"), into: named, replacing: false)
        #expect(message.hasSuffix("/Real Apps/Suds.app"))
        #expect(access("\(named)/Suds.app", F_OK) == 0)
    }

    @Test func aDirectoryThatAnotherRunCreatedFirstIsTakenAndALinkThereIsNot() throws {
        let place = try Place()
        let parent = try Directory(opening: place.root.path)
        try FileManager.default.createDirectory(atPath: place.directory, withIntermediateDirectories: false, attributes: trusted)
        let taken = try Installer.createAndOpen("Apps with spaces", in: parent)
        #expect(try taken.ownIdentity() == (try parent.identity(of: "Apps with spaces")))
        try FileManager.default.createSymbolicLink(
            atPath: place.root.appendingPathComponent("Linked").path, withDestinationPath: place.directory)
        #expect {
            try Installer.createAndOpen("Linked", in: parent)
        } throws: { error in
            refusal(error, says: "cannot open")
        }
    }

    @Test func aNameThatNowReachesAnotherDirectoryIsRefused() throws {
        let place = try Place()
        try FileManager.default.createDirectory(atPath: place.directory, withIntermediateDirectories: false, attributes: trusted)
        let held = try Directory(opening: place.directory)
        try FileManager.default.moveItem(atPath: place.directory, toPath: place.root.appendingPathComponent("Moved").path)
        try FileManager.default.createDirectory(atPath: place.directory, withIntermediateDirectories: false, attributes: trusted)
        #expect {
            try Installer.requireReachable(place.directory, holds: held)
        } throws: { error in
            refusal(error, says: "no longer reaches")
        }
    }

    @Test func aDirectoryRenamedDuringAReplacementIsNamedByItsNewPath() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("old", version: "0.1.12"), into: place.directory, replacing: false)
        let moved = place.root.appendingPathComponent("Moved").path
        let trashed = place.trashed
        // The Trash runs after the new app is in place, so a rename here comes after every lookup.
        let renaming = Installer { item in
            try FileManager.default.moveItem(at: item, to: trashed.appendingPathComponent(UUID().uuidString))
            try FileManager.default.moveItem(atPath: place.directory, toPath: moved)
        }
        let message = try renaming.install(try place.app("new"), into: place.directory, replacing: true)
        #expect(message.hasPrefix("installed Suds 0.1.13 at "))
        #expect(message.contains("/Moved/Suds.app, and Suds 0.1.12 went to the Trash"))
        #expect(try place.version(at: "\(moved)/Suds.app") == "0.1.13")
    }

    @Test(arguments: [("077", 0o700), ("002", 0o755)])
    func eachDirectoryThatTheInstallerCreatesTakesTheUmask(mask: String, mode: Int) throws {
        let place = try Place()
        let app = try place.app("archive")
        let built = Bundle(for: Place.self).bundleURL.deletingLastPathComponent().appendingPathComponent("SudsInstall")
        let intermediate = place.root.appendingPathComponent("new")
        let destination = intermediate.appendingPathComponent("Apps")
        // The umask belongs to the whole process, so the installer runs in a child of its own.
        // The script is fixed, and the mask and the installer's arguments reach it as arguments.
        let run = Process()
        run.executableURL = URL(fileURLWithPath: "/bin/sh")
        run.arguments = ["-c", "umask \"$1\" && shift && exec \"$@\"", "sh", mask, built.path, destination.path, app]
        let errors = Pipe()
        run.standardOutput = FileHandle.nullDevice
        run.standardError = errors
        try run.run()
        run.waitUntilExit()
        let said = String(decoding: errors.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        #expect(run.terminationStatus == 0, "\(said)")
        for directory in [intermediate, destination] {
            let attributes = try FileManager.default.attributesOfItem(atPath: directory.path)
            #expect(attributes[.posixPermissions] as? Int == mode, "\(directory.lastPathComponent)")
        }
    }

    @Test func aRemovalTrashesTheAppAndAFailedTrashLeavesItInPlace() throws {
        let place = try Place()
        _ = try place.installer.install(try place.app("archive"), into: place.directory, replacing: false)
        let refusing = Installer { _ in throw CocoaError(.fileWriteNoPermission) }
        #expect(throws: Refusal.self) {
            try refusing.remove(from: place.directory)
        }
        #expect(FileManager.default.fileExists(atPath: place.target))
        #expect(try place.staging().isEmpty)
        let message = try place.installer.remove(from: place.directory)
        #expect(message.hasPrefix("moved Suds 0.1.13 from "))
        #expect(!FileManager.default.fileExists(atPath: place.target))
        #expect(try place.trashCount() == 1)
        #expect(try place.staging().isEmpty)
        #expect(throws: Refusal.self) {
            try place.installer.remove(from: place.directory)
        }
    }

    @Test func anUnreadablePlistStatesItsReason() throws {
        let place = try Place()
        let app = try place.app("archive")
        try Data("not a plist".utf8).write(to: URL(fileURLWithPath: "\(app)/Contents/Info.plist"))
        #expect {
            try place.installer.install(app, into: place.directory, replacing: false)
        } throws: { error in
            refusal(error, says: "cannot read")
        }
    }

    @Test func anEmptyPathNamesNoDirectory() throws {
        let place = try Place()
        #expect(throws: Refusal.self) {
            try place.installer.install(try place.app("archive"), into: "", replacing: false)
        }
        #expect(throws: Refusal.self) {
            try place.installer.remove(from: "")
        }
    }
}

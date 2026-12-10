// Installs Suds.app into a directory that a person names, or moves it from there to the
// Trash. The installer acts on a bundle of Suds alone, and it changes no setting, journal,
// registry, reading, or schedule.

import Foundation
import Security

/// A refusal, with the reason that the installer states.
public struct Refusal: Error, CustomStringConvertible {
    public let description: String

    init(_ description: String) {
        self.description = description
    }
}

public struct Installer {
    public static let identifier = "sh.pithecene.suds"
    static let bundleName = "Suds.app"

    /// Moves an item to the Trash, where a person can take it back.
    let trash: (URL) throws -> Void

    public init(trash: @escaping (URL) throws -> Void = Installer.systemTrash) {
        self.trash = trash
    }

    /// The system's Trash, which macOS 14 offers through Foundation.
    public static func systemTrash(_ item: URL) throws {
        try FileManager.default.trashItem(at: item, resultingItemURL: nil)
    }

    /// Copies `source` into `directory`. An installed Suds stays unless `replacing` holds, and
    /// then it goes to the Trash. The copy completes and passes its checks under a private
    /// name first, so a failed copy leaves the installed app whole.
    public func install(_ source: URL, into directory: URL, replacing: Bool) throws -> String {
        guard try Self.identity(of: source) != nil else {
            throw Refusal("\(source.path) holds no app. Name the app to install.")
        }
        let new = try Self.facts(of: source)
        guard new.identifier == Self.identifier else {
            throw Refusal("\(source.path) is not Suds. Name the app to install.")
        }
        let place = Self.resolved(directory)
        let target = place.appendingPathComponent(Self.bundleName)
        let existing = try Self.identity(of: target)
        var old: Facts?
        if existing != nil {
            let facts = try Self.facts(of: target)
            guard facts.identifier == Self.identifier else {
                throw Refusal("\(target.path) is not Suds, and the installer leaves it")
            }
            guard replacing else {
                throw Refusal(
                    "\(target.path) holds Suds \(facts.version). Pass --replace to move it to the Trash and install \(new.version)."
                )
            }
            old = facts
        }

        let staging = try Self.makeStaging(in: place, purpose: "install")
        let staged = staging.appendingPathComponent(Self.bundleName)
        // Until the swap, the staged path holds this run's copy alone, which the cleanup
        // may delete. After the swap it holds the replaced app, which only the Trash takes.
        var holdsReplaced = false
        defer {
            Self.cleanUp(staging, deletingCopy: !holdsReplaced)
        }
        do {
            try FileManager.default.copyItem(at: source, to: staged)
        } catch {
            throw Refusal("cannot copy \(source.path) into \(place.path): \(error.localizedDescription)")
        }
        try Self.check(staged)

        guard let existing, let old else {
            try Self.rename(staged, to: target, flags: UInt32(RENAME_EXCL))
            return "installed Suds \(new.version) at \(target.path)"
        }
        try Self.rename(staged, to: target, flags: UInt32(RENAME_SWAP))
        holdsReplaced = true
        if try Self.identity(of: staged) != existing {
            try Self.rename(staged, to: target, flags: UInt32(RENAME_SWAP))
            holdsReplaced = false
            throw Refusal("\(target.path) changed while the installer copied, and it stays")
        }
        do {
            try trash(staged)
        } catch {
            throw Refusal(
                "installed Suds \(new.version) at \(target.path), and Suds \(old.version) stays at \(staged.path): the Trash refused it: \(error.localizedDescription)"
            )
        }
        holdsReplaced = false
        return "installed Suds \(new.version) at \(target.path), and Suds \(old.version) went to the Trash"
    }

    /// Moves the Suds in `directory` to the Trash.
    public func remove(from directory: URL) throws -> String {
        let place = Self.resolved(directory)
        let target = place.appendingPathComponent(Self.bundleName)
        guard let found = try Self.identity(of: target) else {
            throw Refusal("\(place.path) holds no \(Self.bundleName)")
        }
        let facts = try Self.facts(of: target)
        guard facts.identifier == Self.identifier else {
            throw Refusal("\(target.path) is not Suds, and the installer leaves it")
        }
        let staging = try Self.makeStaging(in: place, purpose: "remove")
        let held = staging.appendingPathComponent(Self.bundleName)
        defer {
            Self.cleanUp(staging, deletingCopy: false)
        }
        // The app leaves its place in one step, so the installer trashes the bundle that it
        // checked and no other.
        try Self.rename(target, to: held, flags: UInt32(RENAME_EXCL))
        if try Self.identity(of: held) != found {
            try Self.rename(held, to: target, flags: UInt32(RENAME_EXCL))
            throw Refusal("\(target.path) changed while the installer read it, and it stays")
        }
        do {
            try trash(held)
        } catch {
            try Self.rename(held, to: target, flags: UInt32(RENAME_EXCL))
            throw Refusal("the Trash refused \(target.path), which stays: \(error.localizedDescription)")
        }
        return "moved Suds \(facts.version) from \(target.path) to the Trash"
    }

    struct Facts {
        let identifier: String
        let version: String
        let executable: String
    }

    /// The facts that a bundle's Info.plist states. A plist that cannot be read refuses with
    /// its reason, so an unreadable bundle never passes for another application.
    static func facts(of app: URL) throws -> Facts {
        let plist = app.appendingPathComponent("Contents/Info.plist")
        let dictionary: [String: Any]
        do {
            let data = try Data(contentsOf: plist)
            let object = try PropertyListSerialization.propertyList(from: data, format: nil)
            guard let read = object as? [String: Any] else {
                throw Refusal("\(plist.path) holds no dictionary")
            }
            dictionary = read
        } catch let refusal as Refusal {
            throw refusal
        } catch {
            throw Refusal("cannot read \(plist.path): \(error.localizedDescription)")
        }
        return Facts(
            identifier: dictionary["CFBundleIdentifier"] as? String ?? "",
            version: dictionary["CFBundleShortVersionString"] as? String ?? "",
            executable: dictionary["CFBundleExecutable"] as? String ?? "")
    }

    /// The file's device and inode, or nothing for a path that holds nothing. The installer
    /// follows no symbolic link, so a link refuses.
    struct Identity: Equatable {
        let device: Int
        let inode: Int
    }

    static func identity(of path: URL) throws -> Identity? {
        let attributes: [FileAttributeKey: Any]
        do {
            attributes = try FileManager.default.attributesOfItem(atPath: path.path)
        } catch CocoaError.fileReadNoSuchFile {
            return nil
        } catch {
            throw Refusal("cannot read \(path.path): \(error.localizedDescription)")
        }
        if attributes[.type] as? FileAttributeType == .typeSymbolicLink {
            throw Refusal("\(path.path) is a symbolic link, and the installer follows none")
        }
        guard let device = attributes[.systemNumber] as? Int,
            let inode = attributes[.systemFileNumber] as? Int
        else {
            throw Refusal("\(path.path) states no device and inode")
        }
        return Identity(device: device, inode: inode)
    }

    /// The directory with each symbolic link of its path resolved, which every message names.
    /// The system resolves the part that exists, and the installer creates the rest. Foundation's
    /// own resolution would name `/tmp` for `/private/tmp`, which is the link itself.
    static func resolved(_ directory: URL) -> URL {
        var existing = directory.standardizedFileURL
        var missing: [String] = []
        while !FileManager.default.fileExists(atPath: existing.path) && existing.path != "/" {
            missing.insert(existing.lastPathComponent, at: 0)
            existing.deleteLastPathComponent()
        }
        guard let real = realpath(existing.path, nil) else {
            return directory.standardizedFileURL
        }
        defer {
            free(real)
        }
        var resolved = URL(fileURLWithPath: String(cString: real))
        for component in missing {
            resolved.appendPathComponent(component)
        }
        return resolved
    }

    /// A staged copy is whole: Suds's identifier, an executable at the name that the plist
    /// states, and a seal that covers the bundle.
    static func check(_ app: URL) throws {
        let facts = try facts(of: app)
        guard facts.identifier == identifier else {
            throw Refusal("the copy at \(app.path) is not Suds")
        }
        let executable = app.appendingPathComponent("Contents/MacOS").appendingPathComponent(facts.executable)
        guard !facts.executable.isEmpty, FileManager.default.isExecutableFile(atPath: executable.path) else {
            throw Refusal("the copy at \(app.path) holds no executable at Contents/MacOS/\(facts.executable)")
        }
        var code: SecStaticCode?
        var status = SecStaticCodeCreateWithPath(app as CFURL, [], &code)
        if status == errSecSuccess, let code {
            status = SecStaticCodeCheckValidity(code, SecCSFlags(rawValue: kSecCSStrictValidate), nil)
        }
        guard status == errSecSuccess else {
            let reason = SecCopyErrorMessageString(status, nil) as String? ?? "status \(status)"
            throw Refusal("the copy at \(app.path) has no valid seal: \(reason)")
        }
    }

    /// A directory of this run alone, beside the target, so each rename stays on one volume.
    static func makeStaging(in place: URL, purpose: String) throws -> URL {
        let staging = place.appendingPathComponent(".Suds-\(purpose)-\(UUID().uuidString)")
        do {
            try FileManager.default.createDirectory(at: place, withIntermediateDirectories: true)
            try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: false)
        } catch {
            throw Refusal("cannot prepare \(staging.path): \(error.localizedDescription)")
        }
        return staging
    }

    /// Removes this run's directory. It deletes the staged path only while that path holds
    /// this run's copy, and it reports what it cannot remove.
    static func cleanUp(_ staging: URL, deletingCopy: Bool) {
        let staged = staging.appendingPathComponent(bundleName)
        do {
            if deletingCopy, try identity(of: staged) != nil {
                try FileManager.default.removeItem(at: staged)
            }
        } catch {
            FileHandle.standardError.write(Data("install: cannot remove \(staged.path): \(error)\n".utf8))
        }
        if rmdir(staging.path) != 0 {
            let reason = String(cString: strerror(errno))
            FileHandle.standardError.write(Data("install: \(staging.path) stays: \(reason)\n".utf8))
        }
    }

    static func rename(_ from: URL, to: URL, flags: UInt32) throws {
        if renamex_np(from.path, to.path, flags) != 0 {
            let reason = String(cString: strerror(errno))
            throw Refusal("cannot move \(from.path) to \(to.path): \(reason)")
        }
    }
}

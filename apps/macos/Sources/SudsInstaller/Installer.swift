// Installs Suds.app into a directory that a person names, or moves it from there to the
// Trash. The installer acts on a bundle of Suds alone, and it changes no setting, journal,
// registry, reading, or schedule.

import Darwin
import Foundation
import Security

/// A refusal, with the reason that the installer states.
public struct Refusal: Error, CustomStringConvertible {
    public let description: String

    init(_ description: String) {
        self.description = description
    }
}

/// A file's device and inode, which a rename keeps.
struct Identity: Equatable {
    let device: Int32
    let inode: UInt64
}

/// What a bundle's Info.plist states, with the identity of the bundle that holds that plist.
struct Facts {
    let bundle: Identity
    let identifier: String
    let version: String
    let executable: String
}

/// The reason of the last failed system call.
func lastReason() -> String {
    String(cString: strerror(errno))
}

/// An open directory. Each step of a run names its entries through the descriptor, so a
/// rename of the directory, or a new link in its path, moves no step elsewhere.
final class Directory {
    let descriptor: Int32
    /// The directory's path when the installer opened it, which every message names.
    let path: String

    /// Opens a directory by the path that a person named. The system resolves each link and
    /// each `..` of that path in order, and `path` states the directory that it reached.
    convenience init(opening named: String) throws {
        let opened = open(named, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        guard opened >= 0 else {
            throw Refusal("cannot open the directory \(named): \(lastReason())")
        }
        try self.init(adopting: opened, named: named)
    }

    /// Takes an open directory descriptor, which the directory closes, and states its path.
    init(adopting opened: Int32, named: String) throws {
        var buffer = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard fcntl(opened, F_GETPATH, &buffer) != -1 else {
            let reason = lastReason()
            close(opened)
            throw Refusal("cannot read the path of \(named): \(reason)")
        }
        descriptor = opened
        path = String(cString: buffer)
    }

    /// Creates and opens a directory of this run inside `parent`, following no link.
    init(creating name: String, in parent: Directory) throws {
        guard mkdirat(parent.descriptor, name, 0o700) == 0 else {
            throw Refusal("cannot create \(parent.path)/\(name): \(lastReason())")
        }
        let opened = openat(parent.descriptor, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard opened >= 0 else {
            throw Refusal("cannot open \(parent.path)/\(name): \(lastReason())")
        }
        descriptor = opened
        path = "\(parent.path)/\(name)"
    }

    deinit {
        close(descriptor)
    }

    /// The directory's own identity, which a rename of it keeps.
    func ownIdentity() throws -> Identity {
        var status = stat()
        guard fstat(descriptor, &status) == 0 else {
            throw Refusal("cannot read \(path): \(lastReason())")
        }
        return Identity(device: status.st_dev, inode: status.st_ino)
    }

    /// Refuses a directory whose path another account may change, because that account could
    /// replace or redirect an entry between a check and the step that the check guards.
    /// `trustedPathRule` states what the directory and each one above it must satisfy.
    func requireTrustedPath() throws {
        var current = dup(descriptor)
        guard current >= 0 else {
            throw Refusal("cannot read \(path): \(lastReason())")
        }
        defer {
            close(current)
        }
        var level = 0
        while true {
            var status = stat()
            guard fstat(current, &status) == 0 else {
                throw Refusal("cannot read \(path) or a directory above it: \(lastReason())")
            }
            let shown = level == 0 ? path : "the directory \(level) above \(path)"
            var volume = statfs()
            guard fstatfs(current, &volume) == 0 else {
                throw Refusal("cannot read the volume of \(shown): \(lastReason())")
            }
            guard volume.f_flags & UInt32(MNT_IGNORE_OWNERSHIP) == 0 else {
                throw Refusal("\(shown) lies on a volume that ignores ownership. \(Self.trustedPathRule)")
            }
            let owners: [uid_t] = level == 0 ? [geteuid()] : [geteuid(), 0]
            guard owners.contains(status.st_uid), status.st_mode & (S_IWGRP | S_IWOTH) == 0 else {
                throw Refusal("\(shown) is open to changes by another account. \(Self.trustedPathRule)")
            }
            guard try !Self.accessControlGrantsChanges(current, shown: shown) else {
                throw Refusal("\(shown) holds an access control entry that allows adding, deleting, or renaming entries, or changing its owner or its list. \(Self.trustedPathRule)")
            }
            let parent = openat(current, "..", O_RDONLY | O_DIRECTORY | O_CLOEXEC)
            guard parent >= 0 else {
                throw Refusal("cannot open the directory above \(shown): \(lastReason())")
            }
            var above = stat()
            guard fstat(parent, &above) == 0 else {
                let reason = lastReason()
                close(parent)
                throw Refusal("cannot read the directory above \(shown): \(reason)")
            }
            if above.st_dev == status.st_dev && above.st_ino == status.st_ino {
                close(parent)
                return
            }
            close(current)
            current = parent
            level += 1
        }
    }

    static let trustedPathRule =
        "The installer acts only in a directory that its user owns, under directories of that user or of the system, where no other account may write, such as ~/Applications."

    /// Whether an allowing entry of the directory's access control list lets an account add,
    /// delete, or rename entries, or change the list or the owner.
    static func accessControlGrantsChanges(_ directory: Int32, shown: String) throws -> Bool {
        guard let list = acl_get_fd_np(directory, ACL_TYPE_EXTENDED) else {
            if errno == ENOENT {
                return false
            }
            throw Refusal("cannot read the access control list of \(shown): \(lastReason())")
        }
        defer {
            acl_free(UnsafeMutableRawPointer(list))
        }
        let changes: [acl_perm_t] = [
            ACL_ADD_FILE, ACL_ADD_SUBDIRECTORY, ACL_DELETE_CHILD, ACL_DELETE, ACL_WRITE_SECURITY, ACL_CHANGE_OWNER,
        ]
        var entry: acl_entry_t?
        var which = ACL_FIRST_ENTRY.rawValue
        while acl_get_entry(list, which, &entry) == 0 {
            which = ACL_NEXT_ENTRY.rawValue
            var tag = acl_tag_t(0)
            var permissions: acl_permset_t?
            guard let entry, acl_get_tag_type(entry, &tag) == 0, acl_get_permset(entry, &permissions) == 0, let permissions
            else {
                throw Refusal("cannot read an entry of the access control list of \(shown): \(lastReason())")
            }
            if tag == ACL_EXTENDED_ALLOW, changes.contains(where: { acl_get_perm_np(permissions, $0) == 1 }) {
                return true
            }
        }
        return false
    }

    /// The directory's path as the system states it now, or the path that it had when the
    /// installer opened it where the system states none.
    var currentPath: String {
        var buffer = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard fcntl(descriptor, F_GETPATH, &buffer) != -1 else {
            return "\(path) (its last known path, as the system states no current one: \(lastReason()))"
        }
        return String(cString: buffer)
    }

    /// The entry `name` by the directory's path as the system states it now, or by its last
    /// known path, which the text then names as such.
    func located(_ name: String) -> String {
        var buffer = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard fcntl(descriptor, F_GETPATH, &buffer) != -1 else {
            return "\(path)/\(name) (its last known path, as the system states no current one: \(lastReason()))"
        }
        return "\(String(cString: buffer))/\(name)"
    }

    /// The entry `name` by the directory's path as the system states it now, so a call that
    /// takes a path reaches the directory that the installer opened, even after a rename.
    func url(_ name: String) throws -> URL {
        var buffer = [CChar](repeating: 0, count: Int(MAXPATHLEN))
        guard fcntl(descriptor, F_GETPATH, &buffer) != -1 else {
            throw Refusal("cannot read the path of \(path): \(lastReason())")
        }
        return URL(fileURLWithPath: String(cString: buffer)).appendingPathComponent(name)
    }

    /// Opens the directory at `names` beneath this one, following no link at any step.
    func openDirectory(_ names: [String]) throws -> Int32 {
        var current = dup(descriptor)
        for name in names {
            let next = openat(current, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            let reason = lastReason()
            close(current)
            guard next >= 0 else {
                throw Refusal("cannot read \(path)/\(names.joined(separator: "/")): \(reason)")
            }
            current = next
        }
        return current
    }

    /// Whether the bundle `name` holds a regular file `executable` in Contents/MacOS that the
    /// installing user may execute, with no link followed on the way. The name must be one
    /// entry by its bytes, as the system reads it.
    func holdsExecutable(_ executable: String, in name: String) throws -> Bool {
        let bytes = Array(executable.utf8)
        guard !bytes.isEmpty, !bytes.contains(0x2F), !bytes.contains(0), executable != ".", executable != ".." else {
            return false
        }
        let macOS = try openDirectory([name, "Contents", "MacOS"])
        defer {
            close(macOS)
        }
        let shown = "\(path)/\(name)/Contents/MacOS/\(executable)"
        var status = stat()
        guard fstatat(macOS, executable, &status, AT_SYMLINK_NOFOLLOW) == 0 else {
            if errno == ENOENT {
                return false
            }
            throw Refusal("cannot read \(shown): \(lastReason())")
        }
        guard status.st_mode & S_IFMT == S_IFREG else {
            return false
        }
        guard faccessat(macOS, executable, X_OK, AT_EACCESS) == 0 else {
            if errno == EACCES {
                return false
            }
            throw Refusal("cannot read \(shown): \(lastReason())")
        }
        return true
    }

    /// The entry's identity, or nothing for a name that holds nothing. A link refuses, because
    /// the installer follows none.
    func identity(of name: String) throws -> Identity? {
        var status = stat()
        guard fstatat(descriptor, name, &status, AT_SYMLINK_NOFOLLOW) == 0 else {
            if errno == ENOENT {
                return nil
            }
            throw Refusal("cannot read \(path)/\(name): \(lastReason())")
        }
        if status.st_mode & S_IFMT == S_IFLNK {
            throw Refusal("\(path)/\(name) is a symbolic link, and the installer follows none")
        }
        return Identity(device: status.st_dev, inode: status.st_ino)
    }

    /// The facts of the bundle `name`, read through its own `Contents` and `Info.plist` with no
    /// link followed, so another bundle's metadata never speaks for this one.
    func facts(of name: String) throws -> Facts {
        let shown = "\(path)/\(name)/Contents/Info.plist"
        let bundle = openat(descriptor, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard bundle >= 0 else {
            throw Refusal("cannot read \(shown): \(lastReason())")
        }
        defer {
            close(bundle)
        }
        var status = stat()
        guard fstat(bundle, &status) == 0 else {
            throw Refusal("cannot read \(path)/\(name): \(lastReason())")
        }
        let contents = openat(bundle, "Contents", O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard contents >= 0 else {
            throw Refusal("cannot read \(shown): \(lastReason())")
        }
        defer {
            close(contents)
        }
        let plist = openat(contents, "Info.plist", O_RDONLY | O_NOFOLLOW | O_CLOEXEC)
        guard plist >= 0 else {
            throw Refusal("cannot read \(shown): \(lastReason())")
        }
        let dictionary: [String: Any]
        do {
            let data = try FileHandle(fileDescriptor: plist, closeOnDealloc: true).readToEnd() ?? Data()
            let object = try PropertyListSerialization.propertyList(from: data, format: nil)
            guard let read = object as? [String: Any] else {
                throw Refusal("\(shown) holds no dictionary")
            }
            dictionary = read
        } catch let refusal as Refusal {
            throw refusal
        } catch {
            throw Refusal("cannot read \(shown): \(error.localizedDescription)")
        }
        return Facts(
            bundle: Identity(device: status.st_dev, inode: status.st_ino),
            identifier: dictionary["CFBundleIdentifier"] as? String ?? "",
            version: dictionary["CFBundleShortVersionString"] as? String ?? "",
            executable: dictionary["CFBundleExecutable"] as? String ?? "")
    }

    /// Removes the entry `name` when it is still the directory `own` and empty, and reports
    /// what stays.
    func removeIfEmpty(_ name: String, own: Directory) {
        let found: Identity?
        let expected: Identity
        do {
            found = try identity(of: name)
            expected = try own.ownIdentity()
        } catch {
            FileHandle.standardError.write(Data("install: \(located(name)) stays: \(error)\n".utf8))
            return
        }
        guard found == expected else {
            FileHandle.standardError.write(Data("install: \(located(name)) stays: it is no longer the installer's directory\n".utf8))
            return
        }
        if unlinkat(descriptor, name, AT_REMOVEDIR) != 0 {
            FileHandle.standardError.write(Data("install: \(path)/\(name) stays: \(lastReason())\n".utf8))
        }
    }
}

/// Moves one entry to another in a single step of the file system.
func rename(_ name: String, in from: Directory, to other: String, in to: Directory, flags: UInt32) throws {
    if renameatx_np(from.descriptor, name, to.descriptor, other, flags) != 0 {
        throw Refusal("cannot move \(from.path)/\(name) to \(to.path)/\(other): \(lastReason())")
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

    /// Copies the app at `source` into the directory that `directory` names. An installed Suds
    /// stays unless `replacing` holds, and then it goes to the Trash. The copy completes and
    /// passes its checks under a private name first, so a failed copy changes no installed app.
    public func install(_ source: String, into directory: String, replacing: Bool) throws -> String {
        guard !source.isEmpty, !directory.isEmpty else {
            throw Refusal("name the directory, and the app if one is given, by a path that is not empty")
        }
        let sourceName = (source as NSString).lastPathComponent
        let sourceParent = try Directory(opening: Self.parent(of: source))
        guard let sourceIdentity = try sourceParent.identity(of: sourceName) else {
            throw Refusal("\(sourceParent.path)/\(sourceName) holds no app. Name the app to install.")
        }
        let new = try sourceParent.facts(of: sourceName)
        guard new.bundle == sourceIdentity, new.identifier == Self.identifier else {
            throw Refusal("\(sourceParent.path)/\(sourceName) is not Suds. Name the app to install.")
        }

        let place = try Self.openOrCreate(directory)
        try place.requireTrustedPath()
        let target = "\(place.path)/\(Self.bundleName)"
        let existing = try place.identity(of: Self.bundleName)
        var old: Facts?
        if let existing {
            let facts = try place.facts(of: Self.bundleName)
            guard facts.bundle == existing, facts.identifier == Self.identifier else {
                throw Refusal("\(target) is not Suds, and the installer leaves it")
            }
            guard replacing else {
                throw Refusal(
                    "\(target) holds Suds \(facts.version). Pass --replace to move it to the Trash and install \(new.version)."
                )
            }
            old = facts
        }

        let stagingName = ".Suds-install-\(UUID().uuidString)"
        let staging = try Directory(creating: stagingName, in: place)
        // The staging directory is this run's own, created with no access for others, so the
        // run owns what the copy writes there, a partial copy included. The cleanup deletes
        // that entry until the run hands it on, and never an app that the run displaced.
        var handedOn = false
        defer {
            if !handedOn {
                Self.cleanUp(staging)
            }
            place.removeIfEmpty(stagingName, own: staging)
        }
        let copyFrom = try sourceParent.url(sourceName)
        let copyTo = try staging.url(Self.bundleName)
        do {
            try FileManager.default.copyItem(at: copyFrom, to: copyTo)
        } catch {
            throw Refusal("cannot copy \(sourceParent.path)/\(sourceName) into \(staging.currentPath): \(error.localizedDescription)")
        }
        guard let copied = try staging.identity(of: Self.bundleName) else {
            throw Refusal("the copy did not reach \(staging.currentPath)")
        }
        try Self.check(Self.bundleName, in: staging, expecting: copied)

        guard let existing, let old else {
            try rename(Self.bundleName, in: staging, to: Self.bundleName, in: place, flags: UInt32(RENAME_EXCL))
            handedOn = true
            try Self.confirm(target, holds: copied, in: place)
            return "installed Suds \(new.version) at \(place.located(Self.bundleName))"
        }
        try rename(Self.bundleName, in: staging, to: Self.bundleName, in: place, flags: UInt32(RENAME_SWAP))
        handedOn = true
        try Self.confirm(target, holds: copied, in: place)
        let displaced: Identity?
        do {
            displaced = try staging.identity(of: Self.bundleName)
        } catch {
            throw Refusal(
                "installed Suds \(new.version) at \(place.located(Self.bundleName)). The item that it replaced stays in \(staging.currentPath): \(error)")
        }
        // A swap back could displace an app that another run installed meanwhile, so the
        // installer makes none, and it names where each item stays.
        guard displaced == existing else {
            throw Refusal(
                "installed Suds \(new.version) at \(place.located(Self.bundleName)). The item that it replaced is not the Suds \(old.version) that the installer read, and it stays in \(staging.currentPath)."
            )
        }
        let replaced: URL
        do {
            replaced = try staging.url(Self.bundleName)
        } catch {
            throw Refusal(
                "installed Suds \(new.version) at \(place.located(Self.bundleName)), and Suds \(old.version) stays in \(staging.currentPath): \(error)"
            )
        }
        do {
            try trash(replaced)
        } catch {
            throw Refusal(
                "installed Suds \(new.version) at \(place.located(Self.bundleName)), and Suds \(old.version) stays at \(staging.located(Self.bundleName)): the Trash refused it: \(error.localizedDescription)"
            )
        }
        return "installed Suds \(new.version) at \(place.located(Self.bundleName)), and Suds \(old.version) went to the Trash"
    }

    /// Moves the Suds in the directory that `directory` names to the Trash.
    public func remove(from directory: String) throws -> String {
        guard !directory.isEmpty else {
            throw Refusal("name the directory by a path that is not empty")
        }
        let place = try Directory(opening: directory)
        try place.requireTrustedPath()
        let target = "\(place.path)/\(Self.bundleName)"
        guard let found = try place.identity(of: Self.bundleName) else {
            throw Refusal("\(place.path) holds no \(Self.bundleName)")
        }
        let facts = try place.facts(of: Self.bundleName)
        guard facts.bundle == found, facts.identifier == Self.identifier else {
            throw Refusal("\(target) is not Suds, and the installer leaves it")
        }
        let stagingName = ".Suds-remove-\(UUID().uuidString)"
        let staging = try Directory(creating: stagingName, in: place)
        defer {
            place.removeIfEmpty(stagingName, own: staging)
        }
        // The app leaves its place in one step, so the installer trashes the bundle that it
        // checked and no other.
        try rename(Self.bundleName, in: place, to: Self.bundleName, in: staging, flags: UInt32(RENAME_EXCL))
        let held: Identity?
        do {
            held = try staging.identity(of: Self.bundleName)
        } catch {
            try Self.putBack(staging: staging, place: place, because: "\(error)")
            throw Refusal("cannot read the moved app, which stays at \(place.located(Self.bundleName)): \(error)")
        }
        guard held == found else {
            try Self.putBack(staging: staging, place: place, because: "it changed while the installer read it")
            throw Refusal("\(target) changed while the installer read it, and it stays at \(place.located(Self.bundleName))")
        }
        let moved: URL
        do {
            moved = try staging.url(Self.bundleName)
        } catch {
            try Self.putBack(staging: staging, place: place, because: "\(error)")
            throw Refusal("the app stays at \(place.located(Self.bundleName)): \(error)")
        }
        do {
            try trash(moved)
        } catch {
            try Self.putBack(staging: staging, place: place, because: "the Trash refused it: \(error.localizedDescription)")
            throw Refusal("the Trash refused the app, which stays at \(place.located(Self.bundleName)): \(error.localizedDescription)")
        }
        return "moved Suds \(facts.version) from \(target) to the Trash"
    }

    /// The path that holds the last entry of `path`, which the system then resolves.
    static func parent(of path: String) -> String {
        let parent = (path as NSString).deletingLastPathComponent
        return parent.isEmpty ? "." : parent
    }

    /// Refuses a run whose directory the named path does not reach as a whole. Creation opens
    /// one step at a time, and a path that the system cannot resolve in one lookup, such as
    /// one past its limit of links, would leave an app that the person cannot reach.
    static func requireReachable(_ directory: String, holds place: Directory) throws {
        let whole = open(directory, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        guard whole >= 0 else {
            throw Refusal("cannot open \(directory) as named: \(lastReason())")
        }
        defer {
            close(whole)
        }
        var status = stat()
        guard fstat(whole, &status) == 0 else {
            throw Refusal("cannot read \(directory) as named: \(lastReason())")
        }
        guard Identity(device: status.st_dev, inode: status.st_ino) == (try place.ownIdentity()) else {
            throw Refusal("\(directory) as named no longer reaches \(place.currentPath)")
        }
    }

    /// Opens the named directory, creating it where nothing holds its path. An existing
    /// directory opens in one lookup, and every later step acts in it. A directory that the
    /// installer creates step by step must then be reachable by the named path as a whole.
    static func openOrCreate(_ directory: String) throws -> Directory {
        if let whole = try openWhole(directory) {
            return whole
        }
        let created = try createSteps(directory)
        try requireReachable(directory, holds: created)
        return created
    }

    /// Opens the named directory in one lookup, as the system resolves the person's path.
    /// Nothing at the path gives nil, so the caller can create it; any other failure refuses.
    static func openWhole(_ directory: String) throws -> Directory? {
        let opened = open(directory, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        if opened >= 0 {
            return try Directory(adopting: opened, named: directory)
        }
        let failure = errno
        let reason = lastReason()
        let name = (directory as NSString).lastPathComponent
        guard failure == ENOENT, !name.isEmpty, name != "/" else {
            throw Refusal("cannot open the directory \(directory): \(reason)")
        }
        return nil
    }

    /// Creates the named directory through the directory above it, which the installer opens
    /// and checks first, so a directory that fails the check gains no entry. The umask applies
    /// to each new directory.
    static func createSteps(_ directory: String) throws -> Directory {
        let above = Self.parent(of: directory)
        let name = (directory as NSString).lastPathComponent
        let parent: Directory
        if let opened = try openWhole(above) {
            parent = opened
        } else {
            parent = try createSteps(above)
        }
        // A dot step names no entry to create: it moves from the directory that the steps
        // before it reached, as the system moves when that directory exists.
        if name == "." || name == ".." {
            let stepped = openat(parent.descriptor, name, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
            guard stepped >= 0 else {
                throw Refusal("cannot open \(parent.path)/\(name): \(lastReason())")
            }
            return try Directory(adopting: stepped, named: "\(parent.path)/\(name)")
        }
        // Creating the directories before this one can make the name reachable, as after a
        // dot step, so an entry that exists now opens as the system resolves the person's path.
        let existing = openat(parent.descriptor, name, O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        if existing >= 0 {
            return try Directory(adopting: existing, named: "\(parent.path)/\(name)")
        }
        guard errno == ENOENT else {
            throw Refusal("cannot open \(parent.path)/\(name): \(lastReason())")
        }
        try parent.requireTrustedPath()
        return try createAndOpen(name, in: parent)
    }

    /// Creates `name` in `parent` and opens it. Another run can create the same directory
    /// meanwhile, and the open then accepts it while it is a directory and no link.
    static func createAndOpen(_ name: String, in parent: Directory) throws -> Directory {
        guard mkdirat(parent.descriptor, name, 0o755) == 0 || errno == EEXIST else {
            throw Refusal("cannot create \(parent.path)/\(name): \(lastReason())")
        }
        let created = openat(parent.descriptor, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard created >= 0 else {
            throw Refusal("cannot open \(parent.path)/\(name): \(lastReason())")
        }
        return try Directory(adopting: created, named: "\(parent.path)/\(name)")
    }

    /// A staged copy is whole: Suds's identifier, an executable at the name that the plist
    /// states, and a seal that covers the bundle. The copy is still the one that this run made.
    static func check(_ name: String, in staging: Directory, expecting copy: Identity) throws {
        let shown = "\(staging.located(name))"
        let facts = try staging.facts(of: name)
        guard facts.bundle == copy, facts.identifier == identifier else {
            throw Refusal("the copy at \(shown) is not Suds")
        }
        guard try staging.holdsExecutable(facts.executable, in: name) else {
            throw Refusal("the copy at \(shown) holds no executable at Contents/MacOS/\(facts.executable)")
        }
        var code: SecStaticCode?
        var status = SecStaticCodeCreateWithPath(try staging.url(name) as CFURL, [], &code)
        if status == errSecSuccess, let code {
            // Parallel validation waits on work for other threads. Where every thread of the
            // pool is already waiting that way, as under parallel tests on a small machine, none
            // of that work runs, so the check validates on its own thread.
            let flags = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSSingleThreaded)
            status = SecStaticCodeCheckValidity(code, flags, nil)
        }
        guard status == errSecSuccess else {
            let reason = SecCopyErrorMessageString(status, nil) as String? ?? "status \(status)"
            throw Refusal("the copy at \(shown) has no valid seal: \(reason)")
        }
        guard try staging.identity(of: name) == copy else {
            throw Refusal("the copy at \(shown) changed while the installer checked it")
        }
    }

    /// States the failure when `target` no longer holds this run's copy after the move that
    /// published it.
    static func confirm(_ target: String, holds copy: Identity, in place: Directory) throws {
        let found: Identity?
        do {
            found = try place.identity(of: bundleName)
        } catch {
            throw Refusal("cannot read \(target) after the installer moved its copy there: \(error)")
        }
        guard found == copy else {
            throw Refusal("\(target) changed after the installer moved its copy there, and the installer leaves it")
        }
    }

    /// Returns a removed app to its place, or names where it stays and why it moved back.
    static func putBack(staging: Directory, place: Directory, because reason: String) throws {
        do {
            try rename(bundleName, in: staging, to: bundleName, in: place, flags: UInt32(RENAME_EXCL))
        } catch {
            throw Refusal("\(staging.located(bundleName)) stays where the installer moved it, after \(reason): \(error)")
        }
    }

    /// Deletes what the copy wrote into this run's own staging directory, a partial copy
    /// included, and reports what it cannot.
    static func cleanUp(_ staging: Directory) {
        do {
            guard try staging.identity(of: bundleName) != nil else {
                return
            }
            try FileManager.default.removeItem(at: staging.url(bundleName))
        } catch {
            FileHandle.standardError.write(Data("install: cannot remove \(staging.located(bundleName)): \(error)\n".utf8))
        }
    }
}

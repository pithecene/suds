// The installer of the macOS release archive: it copies the Suds.app beside it into a
// directory that a person names, replaces an installed Suds, or moves one to the Trash.

import Foundation
import SudsInstaller

let usage = """
    usage: install [--replace] <directory> [app]
           install --remove <directory>

    """

func fail(_ message: String, status: Int32) -> Never {
    FileHandle.standardError.write(Data(message.utf8))
    exit(status)
}

var arguments = Array(CommandLine.arguments.dropFirst())
var mode = "install"
if arguments.first == "--replace" || arguments.first == "--remove" {
    mode = arguments.removeFirst()
}
let allowed = mode == "--remove" ? 1...1 : 1...2
guard allowed.contains(arguments.count) else {
    fail(usage, status: 2)
}
let directory = URL(fileURLWithPath: arguments[0])
let installer = Installer()
do {
    if mode == "--remove" {
        print(try installer.remove(from: directory))
    } else {
        // Without an app, the installer takes the one beside it in the release archive.
        let beside = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("Suds.app")
        guard let source = arguments.count == 2 ? URL(fileURLWithPath: arguments[1]) : beside else {
            fail("install: no app beside the installer. Name the app to install.\n", status: 1)
        }
        print(try installer.install(source, into: directory, replacing: mode == "--replace"))
    }
} catch {
    fail("install: \(error)\n", status: 1)
}

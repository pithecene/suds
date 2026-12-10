// swift-tools-version: 6.0
// The macOS window of decision 0005. The targets `SudsBridge` and `SudsBridgeFFI` hold the
// interface that UniFFI generates from the crate `suds-macos`, and the task `macos:generate`
// writes their sources. The task passes the linker the directory of the Rust library.
import PackageDescription

let package = Package(
    name: "Suds",
    // The window observes its state through Observation and reads its keys through
    // `onKeyPress`, and macOS 14 is the first release with both.
    platforms: [.macOS(.v14)],
    targets: [
        .target(name: "SudsBridgeFFI"),
        .target(
            name: "SudsBridge",
            dependencies: ["SudsBridgeFFI"],
            linkerSettings: [.linkedLibrary("suds_macos")]
        ),
        .target(name: "SudsWindow", dependencies: ["SudsBridge"]),
        .executableTarget(name: "Suds", dependencies: ["SudsWindow"]),
        .testTarget(name: "SudsWindowTests", dependencies: ["SudsWindow"]),
        // The installer of the release archive. Foundation gives it the Trash on macOS 14.
        .target(name: "SudsInstaller"),
        .executableTarget(name: "SudsInstall", dependencies: ["SudsInstaller"]),
        // Runs a program under a given umask for the installer's tests; the archive omits it.
        .executableTarget(name: "RunUnderUmask"),
        .testTarget(name: "SudsInstallerTests", dependencies: ["SudsInstaller"]),
    ]
)

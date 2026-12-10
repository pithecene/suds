// A helper of the installer's tests. The umask belongs to a whole process, so a test that runs
// the installer under a umask of its own needs a child with that umask. The helper sets the
// octal umask of its first argument and then replaces itself with the program that the next
// argument names, passing the rest, with no shell between them.

import Darwin

let arguments = CommandLine.arguments
guard arguments.count >= 3, let mask = mode_t(arguments[1], radix: 8) else {
    fputs("usage: RunUnderUmask <octal umask> <program> [argument ...]\n", stderr)
    exit(2)
}
umask(mask)
let program = Array(arguments.dropFirst(2))
var pointers: [UnsafeMutablePointer<CChar>?] = program.map { strdup($0) }
pointers.append(nil)
execv(program[0], pointers)
fputs("RunUnderUmask: cannot run \(program[0]): \(String(cString: strerror(errno)))\n", stderr)
exit(1)

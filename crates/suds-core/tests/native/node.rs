//! A native stand-in for Node in the store tests, which the tests compile once
//! for each run. Like Node, it states its own path when asked
//! `-p process.execPath`. It runs each other command through the shell,
//! since each entry point of the tests is a shell script. Compiled with
//! `--cfg launcher`, it states the shell's path instead, like a launcher that
//! hands its work to another Node. The `--cfg echo` build prints its
//! arguments, like a native program that answers with them.

use std::os::unix::process::CommandExt;
use std::process::Command;

fn main() {
    let arguments: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if cfg!(echo) {
        let words: Vec<String> = arguments
            .iter()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        println!("{}", words.join(" "));
        return;
    }
    let asks_its_path = arguments.len() == 2 && arguments[0] == "-p" && arguments[1] == "process.execPath";
    if asks_its_path {
        if cfg!(launcher) {
            println!("/bin/sh");
        } else {
            let path = std::env::current_exe().expect("the stand-in reads its own path");
            println!("{}", path.display());
        }
        return;
    }
    let error = Command::new("/bin/sh").args(&arguments).exec();
    eprintln!("the stand-in for Node could not start the shell: {error}");
    std::process::exit(127);
}

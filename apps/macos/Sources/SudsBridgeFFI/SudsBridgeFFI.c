// The Swift package manager builds a C target only when it holds a source file. The task
// `macos:generate` writes the header beside this file, and the Rust library defines each
// function that the header declares.
#include "SudsBridgeFFI.h"

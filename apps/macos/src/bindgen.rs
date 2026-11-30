//! The generator of the Swift interface. It reads the built library and writes the Swift
//! source, the C header, and the module map that the Swift window compiles.

fn main() {
    uniffi::uniffi_bindgen_main()
}

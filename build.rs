fn main() {
    // The interpreter recurses on the native stack, and on macOS a window's
    // event loop must run on the main thread, so give the main thread 512 MB.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bins=-Wl,-stack_size,0x20000000");
    }
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // The native devkit can exceed link.exe's 1 MiB default main-thread stack.
        println!("cargo:rustc-link-arg-bin=main=/STACK:8388608");
    }
}

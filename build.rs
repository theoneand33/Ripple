fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // Rune's debug renderer exceeds MSVC's default 1 MiB main-thread stack.
    // Reserve 8 MiB for Ripple. Windows commits the pages as the stack grows.
    if std::env::var("TARGET").is_ok_and(|target| target.ends_with("-windows-msvc")) {
        println!("cargo::rustc-link-arg-bin=ripple=/STACK:8388608");
    }
}

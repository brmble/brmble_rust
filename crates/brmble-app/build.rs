//! Keeps the feature `driver` out of every release build. `src/lib.rs` looks at debug assertions, but
//! somebody can switch those on for a release too. Cargo says `release` here for each profile that
//! builds on it.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let driver = std::env::var_os("CARGO_FEATURE_DRIVER").is_some();
    if driver && std::env::var("PROFILE").as_deref() != Ok("debug") {
        println!(
            "cargo::error=the feature `driver` lets other programs click in the window, so no \
             release build has it"
        );
    }
}

//! Keeps the feature `driver` out of every release build. `src/lib.rs` looks at debug assertions, but
//! somebody can switch those on for a release too. Cargo says `release` here for each profile that
//! builds on it. On Windows it also puts the icon into the program.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let driver = std::env::var_os("CARGO_FEATURE_DRIVER").is_some();
    if driver && std::env::var("PROFILE").as_deref() != Ok("debug") {
        println!(
            "cargo::error=the feature `driver` lets other programs click in the window, so no \
             release build has it"
        );
    }
    #[cfg(windows)]
    icon();
}

/// A program without its icon is no build. `tests/icon.rs` looks whether it is there.
#[cfg(windows)]
fn icon() {
    println!("cargo::rerun-if-changed=assets/brmble.rc");
    println!("cargo::rerun-if-changed=assets/brmble.ico");
    embed_resource::compile("assets/brmble.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}

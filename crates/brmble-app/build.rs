//! Keeps the feature `driver` out of every release build. `src/lib.rs` looks at debug assertions, but
//! somebody can switch those on for a release too. Cargo says `release` here for each profile that
//! builds on it. For Windows it also puts the icon into the program.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let driver = std::env::var_os("CARGO_FEATURE_DRIVER").is_some();
    if driver && std::env::var("PROFILE").as_deref() != Ok("debug") {
        println!(
            "cargo::error=the feature `driver` lets other programs click in the window, so no \
             release build has it"
        );
    }
    // `cfg(windows)` in here is about the computer that builds, and this about the one that it builds for.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        icon();
    }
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

/// Another system needs one more program for this, and nobody builds there for Windows yet.
#[cfg(not(windows))]
fn icon() {
    println!(
        "cargo::error=only a computer with Windows can put the icon into the program, so build it there"
    );
}

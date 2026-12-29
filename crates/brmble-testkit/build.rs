//! Builds the parts of speexdsp for the models of official Mumble.

fn main() {
    println!("cargo::rerun-if-changed=vendor/speexdsp");
    println!("cargo::rerun-if-changed=echo/filter.c");
    println!("cargo::rerun-if-changed=echo/after.c");
    speex()
        .file("vendor/speexdsp/jitter.c")
        .compile("speex_jitter");
    speex()
        .files(["filterbank", "fftwrap", "smallft"].map(|name| format!("vendor/speexdsp/{name}.c")))
        // Both include the unchanged source of Speex.
        .files(["echo/filter.c", "echo/after.c"])
        // It says at each start that its search for speech is a hack.
        .define("DISABLE_WARNINGS", None)
        .define("USE_SMALLFT", None)
        .define("_USE_MATH_DEFINES", None)
        // The tests put minutes of sound through it.
        .opt_level(2)
        .compile("speex_echo");
}

fn speex() -> cc::Build {
    let mut build = cc::Build::new();
    build
        .include("vendor/speexdsp")
        // The settings of Mumble: floating point, and nothing exported.
        .define("FLOATING_POINT", None)
        .define("EXPORT", "")
        .warnings(false);
    build
}

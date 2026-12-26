//! Builds the jitter buffer of speexdsp for the model of official Mumble.

fn main() {
    println!("cargo::rerun-if-changed=vendor/speexdsp");
    cc::Build::new()
        .file("vendor/speexdsp/jitter.c")
        .include("vendor/speexdsp")
        // The settings of Mumble: floating point, and nothing exported.
        .define("FLOATING_POINT", None)
        .define("EXPORT", "")
        .warnings(false)
        .compile("speex_jitter");
}

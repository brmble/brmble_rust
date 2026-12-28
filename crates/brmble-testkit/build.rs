//! Builds the parts of speexdsp for the models of official Mumble.

fn main() {
    println!("cargo::rerun-if-changed=vendor/speexdsp");
    cc::Build::new()
        .files(
            [
                "jitter",
                "preprocess",
                "filterbank",
                "fftwrap",
                "smallft",
                "mdf",
            ]
            .map(|name| format!("vendor/speexdsp/{name}.c")),
        )
        .include("vendor/speexdsp")
        // The settings of Mumble: floating point, its own transform, and nothing exported.
        .define("FLOATING_POINT", None)
        .define("USE_SMALLFT", None)
        .define("EXPORT", "")
        // Windows has `M_PI` only with this.
        .define("_USE_MATH_DEFINES", None)
        .warnings(false)
        .compile("speexdsp");
}

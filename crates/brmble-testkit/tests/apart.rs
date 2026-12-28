//! This crate has code that may not get into the client, such as parts of Speex. So other crates may only use it
//! for their tests.

use std::process::Command;

use serde_json::Value;

const NAME: &str = env!("CARGO_PKG_NAME");

#[test]
fn no_other_crate_needs_this_one_for_more_than_its_tests() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--locked", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo runs");
    assert!(output.status.success(), "{output:?}");
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("cargo writes JSON");
    let packages = metadata["packages"].as_array().expect("there are crates");
    // It is not on crates.io, so only a crate of this workspace can name it.
    let mut for_tests = 0;
    for package in packages {
        let needs = package["dependencies"].as_array().expect("a list");
        for need in needs.iter().filter(|need| need["name"] == NAME) {
            assert_eq!(need["kind"], "dev", "{} needs {NAME}", package["name"]);
            for_tests += 1;
        }
    }
    assert!(
        for_tests > 0,
        "the client uses it in its tests, so this looks at the wrong thing"
    );
}

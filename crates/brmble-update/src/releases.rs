//! Which release is new for us, by the list that GitHub gives to everybody.
//!
//! The list also has the test versions, which the address for "the latest release" leaves out. Nobody
//! signed it, so it only says where to look: only the names of tags count, and no address in it is ever
//! used.

use serde::Deserialize;

use crate::Version;

/// The newest ten. They are not in the order of their versions.
pub const LIST: &str = "https://api.github.com/repos/brmble/brmble_rust/releases?per_page=10";

/// For people, if the program cannot do it by itself.
pub const PAGE: &str = "https://github.com/brmble/brmble_rust/releases";

/// In bytes. Ten releases are about 40 KB.
pub const LARGEST: usize = 1024 * 1024;

const FILES: &str = "https://github.com/brmble/brmble_rust/releases/download";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    /// Only its makers see it.
    draft: bool,
}

/// What came is no list of releases, so nobody knows whether there is a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoList;

/// The highest version in the list, if it is new for us. `failed` is the one that did not start on this
/// PC. Only a higher one is offered after it.
pub fn newest(
    list: &[u8],
    ours: Version,
    failed: Option<Version>,
) -> Result<Option<Version>, NoList> {
    if list.len() > LARGEST {
        return Err(NoList);
    }
    let releases: Vec<Release> = serde_json::from_slice(list).map_err(|_| NoList)?;
    let newest = releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| Version::from_tag(&release.tag_name))
        // Who has a version for everybody does not get one for testers.
        .filter(|version| ours.is_test() || !version.is_test())
        .max()
        .filter(|version| *version > ours && failed.is_none_or(|failed| *version > failed));
    Ok(newest)
}

/// The name of the zip.
pub fn zip_name(version: Version) -> String {
    format!("Brmble-{}.zip", version.tag())
}

pub fn zip_address(version: Version) -> String {
    format!("{FILES}/{}/{}", version.tag(), zip_name(version))
}

/// Where the file of [`signed`](crate::signed) is.
pub fn signed_address(version: Version) -> String {
    let tag = version.tag();
    format!("{FILES}/{tag}/Brmble-{tag}.update")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(text: &str) -> Version {
        Version::read(text).unwrap()
    }

    /// The parts of a real answer that could matter.
    fn list(releases: &[(&str, bool)]) -> Vec<u8> {
        let releases: Vec<_> = releases
            .iter()
            .map(|(tag, draft)| {
                serde_json::json!({
                    "url": "https://elsewhere.example/releases/1",
                    "html_url": "https://elsewhere.example/page",
                    "tag_name": tag,
                    "draft": draft,
                    "prerelease": true,
                    "assets": [{
                        "name": "Brmble.zip",
                        "browser_download_url": "https://elsewhere.example/Brmble.zip",
                    }],
                    "body": "v9.9.9",
                })
            })
            .collect();
        serde_json::to_vec(&releases).unwrap()
    }

    fn found(releases: &[(&str, bool)], ours: &str, failed: Option<&str>) -> Option<String> {
        let version = newest(&list(releases), version(ours), failed.map(version));
        version.unwrap().map(|version| version.to_string())
    }

    #[test]
    fn the_highest_version_counts_and_not_the_first_one() {
        let releases = [
            ("v0.1.0-test.9", false),
            ("v0.1.0-test.15", false),
            ("v0.1.0-test.14", false),
        ];
        let newest = found(&releases, "0.1.0-test.9", None);
        assert_eq!(newest.as_deref(), Some("0.1.0-test.15"));
        assert_eq!(found(&releases, "0.1.0-test.15", None), None);
        assert_eq!(found(&releases, "0.1.0-test.16", None), None);
        assert_eq!(found(&releases, "0.1.0", None), None);
    }

    #[test]
    fn a_draft_or_another_tag_is_no_release_for_us() {
        let releases = [
            ("v0.3.0", true),
            ("0.3.0", false),
            ("v0.3.0-rc.1", false),
            ("v0.3.0-pr.7", false),
            ("nightly", false),
            ("v0.2.0/../../other", false),
        ];
        assert_eq!(found(&releases, "0.1.0", None), None);
        assert_eq!(found(&[], "0.1.0", None), None);
    }

    #[test]
    fn a_version_for_everybody_does_not_become_one_for_testers() {
        let releases = [("v0.3.0-test.1", false), ("v0.2.0", false)];
        assert_eq!(found(&releases, "0.1.0", None).as_deref(), Some("0.2.0"));
        assert_eq!(found(&releases, "0.2.0", None), None);
        let tester = found(&releases, "0.2.0-test.8", None);
        assert_eq!(tester.as_deref(), Some("0.3.0-test.1"));
    }

    #[test]
    fn a_tester_gets_the_version_for_everybody_too() {
        let releases = [("v0.1.0-test.16", false), ("v0.1.0", false)];
        let newest = found(&releases, "0.1.0-test.15", None);
        assert_eq!(newest.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn a_version_that_failed_here_waits_for_a_higher_one() {
        let releases = [("v0.1.0-test.15", false), ("v0.1.0-test.16", false)];
        let ours = "0.1.0-test.14";
        assert_eq!(found(&releases, ours, Some("0.1.0-test.16")), None);
        let next = found(&releases, ours, Some("0.1.0-test.15"));
        assert_eq!(next.as_deref(), Some("0.1.0-test.16"));
    }

    #[test]
    fn something_else_is_no_list() {
        let ours = version("0.1.0");
        for answer in [
            &b""[..],
            b"{}",
            b"null",
            b"<html>",
            br#"{"message": "API rate limit exceeded"}"#,
            br#"[{"tag_name": 7, "draft": false}]"#,
            br#"[{"tag_name": "v0.2.0", "draft": false}"#,
            // Without a word about it, this could be a draft.
            br#"[{"tag_name": "v0.2.0"}]"#,
            br#"[{"tag_name": "v0.2.0", "draft": null}]"#,
            b"\xff\xfe",
        ] {
            assert_eq!(newest(answer, ours, None), Err(NoList));
        }
        let deep = "[".repeat(100_000);
        assert_eq!(newest(deep.as_bytes(), ours, None), Err(NoList));
        assert_eq!(newest(b"[]", ours, None), Ok(None));
    }

    #[test]
    fn a_list_has_a_largest_size() {
        let ours = version("0.1.0");
        let mut list = list(&[("v0.2.0", false)]);
        list.resize(LARGEST, b' ');
        assert_eq!(newest(&list, ours, None), Ok(Some(version("0.2.0"))));
        list.push(b' ');
        assert_eq!(newest(&list, ours, None), Err(NoList));
    }

    #[test]
    fn addresses_come_from_the_version_alone() {
        let version = version("0.1.0-test.15");
        let folder = "https://github.com/brmble/brmble_rust/releases/download/v0.1.0-test.15";
        assert_eq!(
            zip_address(version),
            format!("{folder}/Brmble-v0.1.0-test.15.zip")
        );
        assert_eq!(
            signed_address(version),
            format!("{folder}/Brmble-v0.1.0-test.15.update")
        );
    }
}

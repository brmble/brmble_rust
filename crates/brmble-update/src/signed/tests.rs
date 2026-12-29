use proptest::prelude::*;
use ring::signature::{Ed25519KeyPair, KeyPair as _};

use super::*;

const ZIP: &[u8] = b"not really a zip";

/// Made up here, and of no use for anything else.
fn pair(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

pub(crate) fn key(seed: u8) -> Key {
    pair(seed).public_key().as_ref().try_into().unwrap()
}

fn version(text: &str) -> Version {
    Version::read(text).unwrap()
}

/// Signs whatever it gets, also what is not right.
fn sign(signed: &str) -> Vec<u8> {
    let signature = hex(pair(7).sign(signed.as_bytes()).as_ref());
    format!("{signed}{SIGNATURE}{signature}\n").into_bytes()
}

fn zip_of(version: Version, bytes: &[u8]) -> Zip {
    let hash = ring::digest::digest(&ring::digest::SHA256, bytes);
    Zip {
        version,
        size: bytes.len() as u64,
        sha256: hash.as_ref().try_into().unwrap(),
    }
}

fn zip() -> Zip {
    zip_of(version("0.1.0-test.15"), ZIP)
}

/// The file of a release with this zip, right for `key(7)`.
pub(crate) fn signed_file(version: Version, zip: &[u8]) -> Vec<u8> {
    sign(&zip_of(version, zip).lines())
}

fn read(file: &[u8]) -> Result<Zip, Refusal> {
    let (asked, ours) = (version("0.1.0-test.15"), version("0.1.0-test.14"));
    Zip::of_update(file, &key(7), asked, ours)
}

#[test]
fn a_signed_file_says_which_zip_is_ours() {
    let hash = hex(&zip().sha256);
    let lines = [
        "brmble update 1",
        "version 0.1.0-test.15",
        "file Brmble-v0.1.0-test.15.zip",
        "size 16",
        &format!("sha256 {hash}"),
        "",
    ];
    let file = sign(&lines.join("\n"));
    assert!(file.len() < LARGEST / 2);
    let found = read(&file).unwrap();
    assert_eq!(found, zip());
    assert_eq!(
        (found.version(), found.size()),
        (version("0.1.0-test.15"), 16)
    );
    assert!(found.is(ZIP));
}

/// The workflow signs with OpenSSL, so this file is from there (3.5.4, `pkeyutl -sign -rawin`).
#[test]
fn a_file_that_openssl_signed_counts() {
    let public = "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c";
    let file = "\
brmble update 1
version 0.1.0-test.15
file Brmble-v0.1.0-test.15.zip
size 16
sha256 d5bd64a5c43b6f8cc7f6c7897e954e58b89abfed62e851a47f842de714cca7d0
signature 54a18bfdf81d19bd196f69697c91f536c30cd4b3972301f0bf7303c84729bdefeeba2d74f081812a1796e876e5f7cd5d32ad859a95d29e278e208fd1f3d80808
";
    let key: Key = from_hex(public).unwrap();
    let (asked, ours) = (version("0.1.0-test.15"), version("0.1.0-test.14"));
    let found = Zip::of_update(file.as_bytes(), &key, asked, ours);
    assert_eq!(found, Ok(zip()));
}

#[test]
fn only_the_very_same_bytes_are_the_zip() {
    let zip = zip();
    assert!(!zip.is(b""));
    assert!(!zip.is(&ZIP[1..]));
    assert!(!zip.is(&[ZIP, b"!"].concat()));
    assert!(!zip.is(b"not really a zap"));
    // The size counts as well.
    let other = Zip { size: 15, ..zip };
    assert!(!other.is(ZIP));
}

#[test]
fn every_change_of_a_byte_is_noticed() {
    let file = sign(&zip().lines());
    for at in 0..file.len() {
        for change in [1, 0x20, 0x80] {
            let mut changed = file.clone();
            changed[at] ^= change;
            assert_eq!(read(&changed), Err(Refusal::Signature), "{at} {change}");
        }
        assert_eq!(read(&file[..at]), Err(Refusal::Signature));
        assert_eq!(read(&file[at + 1..]), Err(Refusal::Signature));
    }
}

#[test]
fn a_signature_counts_for_its_key_and_its_lines_only() {
    let file = sign(&zip().lines());
    let (asked, ours) = (version("0.1.0-test.15"), version("0.1.0-test.14"));
    let read = |key| Zip::of_update(&file, &key, asked, ours);
    assert_eq!(read(key(8)), Err(Refusal::Signature));
    assert_eq!(read([0; 32]), Err(Refusal::Signature));
    // The signature of one release under the lines of another one.
    let other = sign(&zip().lines().replace("test.15", "test.16"));
    let last = file.len() - (SIGNATURE.len() + 129);
    let mixed = [&other[..last], &file[last..]].concat();
    let asked = version("0.1.0-test.16");
    let mixed = Zip::of_update(&mixed, &key(7), asked, ours);
    assert_eq!(mixed, Err(Refusal::Signature));
}

/// A signature over some of the lines, for whatever it was made, is none over the file.
#[test]
fn every_line_is_signed() {
    let right = zip().lines();
    for (at, _) in right.match_indices('\n') {
        let (before, after) = right.split_at(at + 1);
        for part in [before, after] {
            let signed = String::from_utf8(sign(part)).unwrap();
            let signature = &signed[part.len()..];
            let expected = part == right;
            let found = read(format!("{right}{signature}").as_bytes());
            assert_eq!(found.is_ok(), expected, "{part:?}");
        }
    }
}

#[test]
fn hex_has_two_small_digits_for_each_byte() {
    assert_eq!(from_hex("00ff1a"), Some([0, 0xff, 0x1a]));
    for text in [
        "", "00ff", "00ff1", "00ff1a0", "00ff1a00", "00FF1A", "0xff1a", "00ff1g",
    ] {
        assert_eq!(from_hex::<3>(text), None, "{text:?}");
    }
}

/// Somebody with the key signed all of these. So it is the form alone that stops them.
#[test]
fn there_is_one_way_to_write_it() {
    let right = zip().lines();
    let hash = hex(&zip().sha256);
    let change = |from: &str, to: &str| {
        assert!(right.contains(from), "{from}");
        right.replacen(from, to, 1)
    };
    let wrong = [
        String::new(),
        "\n".into(),
        right.trim_end().into(),
        format!("{right}\n"),
        format!("\n{right}"),
        format!(" {right}"),
        format!("\u{feff}{right}"),
        right.replace('\n', "\r\n"),
        format!("{right}note hello\n"),
        format!("{right}size 16\n"),
        format!("version 0.1.0-test.16\n{right}"),
        change("size 16\n", "size 16\nsize 17\n"),
        change("brmble update 1\n", ""),
        change("brmble update 1", "brmble update 2"),
        change("brmble update 1", "Brmble update 1"),
        change("size 16\n", ""),
        change("size 16", "size  16"),
        change("size 16", "size 016"),
        change("size 16", "size +16"),
        change("size 16", "size -16"),
        change("size 16", "size 16 "),
        change("size 16", "size 0x10"),
        change("size 16", "size 18446744073709551616"),
        change("size 16", "Size 16"),
        change("version 0.1.0-test.15", "version v0.1.0-test.15"),
        change("version 0.1.0-test.15", "version 0.1.0-test.015"),
        change("version 0.1.0-test.15", "version 0.1.0-test.16"),
        change(
            "file Brmble-v0.1.0-test.15.zip",
            "file Brmble-v0.1.0-test.14.zip",
        ),
        change(
            "file Brmble-v0.1.0-test.15.zip",
            "file ../Brmble-v0.1.0-test.15.zip",
        ),
        change(&hash, &hash.to_uppercase()),
        change(&hash, &hash[1..]),
        change(&hash, &format!("{hash}00")),
        change(&hash, &hash[2..]),
        change(
            "version 0.1.0-test.15\nfile Brmble-v0.1.0-test.15.zip\n",
            "file Brmble-v0.1.0-test.15.zip\nversion 0.1.0-test.15\n",
        ),
    ];
    for text in wrong {
        assert_eq!(read(&sign(&text)), Err(Refusal::Form), "{text:?}");
    }
}

#[test]
fn the_last_line_has_one_form_too() {
    let file = String::from_utf8(sign(&zip().lines())).unwrap();
    let (lines, signature) = file.split_once(SIGNATURE).unwrap();
    let signature = signature.trim_end();
    for last in [
        format!("{SIGNATURE}{}\n", signature.to_uppercase()),
        format!("{SIGNATURE}{signature}"),
        format!("{SIGNATURE}{signature}\r\n"),
        format!("{SIGNATURE}{signature}\n\n"),
        format!("{SIGNATURE}{signature}\nmore\n"),
        format!("{SIGNATURE}{signature}00\n"),
        format!("{SIGNATURE}{signature}\n{SIGNATURE}{signature}\n"),
        format!("signature  {signature}\n"),
        format!("{signature}\n"),
    ] {
        let file = format!("{lines}{last}");
        assert_eq!(read(file.as_bytes()), Err(Refusal::Signature), "{last:?}");
    }
}

#[test]
fn an_old_version_is_never_an_update() {
    let file = sign(&zip().lines());
    let [older, same, newer] = ["0.1.0-test.14", "0.1.0-test.15", "0.1.0-test.16"].map(version);
    let read = |asked, ours| Zip::of_update(&file, &key(7), asked, ours);
    assert!(read(same, older).is_ok());
    assert_eq!(read(same, same), Err(Refusal::NotNewer));
    assert_eq!(read(same, newer), Err(Refusal::NotNewer));
    assert_eq!(read(same, version("0.1.0")), Err(Refusal::NotNewer));
    // Under the tag of a new one. The signed version is the one that counts.
    assert_eq!(read(newer, older), Err(Refusal::OtherVersion));
    assert_eq!(read(older, version("0.0.1")), Err(Refusal::OtherVersion));
    // A release that checks itself.
    assert!(Zip::of_version(&file, &key(7), same).is_ok());
    let other = Zip::of_version(&file, &key(7), newer);
    assert_eq!(other, Err(Refusal::OtherVersion));
}

#[test]
fn a_zip_has_a_largest_size() {
    let file = |size| sign(&Zip { size, ..zip() }.lines());
    assert_eq!(read(&file(LARGEST_ZIP)).unwrap().size(), LARGEST_ZIP);
    assert_eq!(read(&file(LARGEST_ZIP + 1)), Err(Refusal::TooLarge));
    assert_eq!(read(&file(u64::MAX)), Err(Refusal::TooLarge));
}

#[test]
fn a_large_file_is_not_looked_at() {
    let lines = format!("{}{}", zip().lines(), "x".repeat(LARGEST));
    assert_eq!(read(&sign(&lines)), Err(Refusal::Signature));
}

proptest! {
    #[test]
    fn random_bytes_are_refused(file in prop::collection::vec(any::<u8>(), 0..1200)) {
        prop_assert_eq!(read(&file), Err(Refusal::Signature));
    }

    /// Signed nonsense must not end the program either.
    #[test]
    fn signed_nonsense_is_refused(text in "(brmble|version|size|sha256|file| |[0-9a-f.-]{1,9}|\n|\\PC){0,40}") {
        prop_assert_eq!(read(&sign(&text)), Err(Refusal::Form));
    }
}

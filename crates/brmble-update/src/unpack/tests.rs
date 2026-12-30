use std::io::Write;

use proptest::prelude::*;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::*;
use crate::signed::tests::{key, signed_file};

pub(crate) fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, contents) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// With the program, so that only the name itself can be wrong.
fn with(name: &str) -> Result<Vec<File>, Wrong> {
    unpack(&zip_of(&[(PROGRAM, b"program"), (name, b"text")]))
}

fn wrong(found: Result<Vec<File>, Wrong>) -> Option<Wrong> {
    found.err()
}

#[test]
fn a_release_comes_out_as_it_went_in() {
    let files: [(&str, &[u8]); 6] = [
        ("licences/c-code.txt", b"c"),
        ("licences/COPYING", b""),
        (PROGRAM, &[0x5a; 100_000]),
        ("LICENSE", b"licence"),
        ("README.txt", b"read me"),
        ("THIRD-PARTY-NOTICES.md", b"notices"),
    ];
    let found = unpack(&zip_of(&files)).unwrap();
    let found: Vec<_> = found
        .iter()
        .map(|file| (file.name.as_str(), &file.contents[..]))
        .collect();
    assert_eq!(found, files);
}

#[test]
fn a_release_that_no_program_would_take_is_said() {
    let version = |text| Version::read(text).unwrap();
    let ours = version("0.1.0-test.15");
    let zip = zip_of(&[(PROGRAM, b"program")]);
    let file = signed_file(ours, &zip);
    assert_eq!(check_release(&file, &zip, &key(7), ours), Ok(()));
    let other = zip_of(&[(PROGRAM, b"another")]);
    let without = zip_of(&[("LICENSE", b"text")]);
    let without_too = signed_file(ours, &without);
    for (file, zip, key, version, part) in [
        (&file, &zip, key(8), ours, "signature"),
        (&file, &zip, key(7), version("0.1.0-test.16"), "version"),
        (&file, &other, key(7), ours, "another one"),
        (&without_too, &without, key(7), ours, "Brmble.exe"),
    ] {
        let found = check_release(file, zip, &key, version).unwrap_err();
        assert!(found.contains(part), "{found}");
    }
}

#[test]
fn only_names_that_we_know_come_out() {
    for name in [
        "licences/LICENSE-a_b.1.txt",
        "licences/a",
        "licences/console.txt",
        "licences/COM10",
    ] {
        assert!(with(name).is_ok(), "{name}");
    }
    let long = format!("licences/{}", "a".repeat(101));
    for name in [
        "../README.txt",
        "..\\README.txt",
        "/README.txt",
        "C:/README.txt",
        "C:README.txt",
        "README.txt/",
        "./README.txt",
        "readme.txt",
        "README.txt ",
        "README.txt.",
        "README.txt:stream",
        "other.dll",
        "licences",
        "licences/",
        "licences/.",
        "licences/..",
        "licences/../Brmble.exe",
        "licences/.hidden",
        "licences/a.",
        "licences/a b",
        "licences/a/b",
        "licences/a\\b",
        "licences\\a",
        "licences//a",
        "licences/a:b",
        "licences/\u{e9}",
        "licences/a\n",
        "Licences/a",
        "licences/NUL",
        "licences/nul.txt",
        "licences/Con.a.b",
        "licences/aux",
        "licences/prn.md",
        "licences/COM1",
        "licences/lpt9.txt",
        &long,
    ] {
        assert_eq!(wrong(with(name)), Some(Wrong::Name(name.into())));
    }
}

#[test]
fn a_link_is_no_file() {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    zip.start_file(PROGRAM, options).unwrap();
    zip.add_symlink("licences/a", "../../elsewhere", options)
        .unwrap();
    let zip = zip.finish().unwrap().into_inner();
    assert_eq!(wrong(unpack(&zip)), Some(Wrong::Name("licences/a".into())));
}

#[test]
fn a_name_that_is_the_same_for_windows_is_there_once() {
    let zip = zip_of(&[(PROGRAM, b"p"), ("licences/a", b"1"), ("licences/A", b"2")]);
    assert_eq!(wrong(unpack(&zip)), Some(Wrong::Twice));
}

/// No program that makes zips writes one like this, so the second name is changed afterwards.
#[test]
fn the_very_same_name_is_there_once() {
    for (first, second) in [("licences/a", "licences/b"), (PROGRAM, "Brmble.exf")] {
        let mut zip = zip_of(&[("LICENSE", b""), (first, b"1"), (second, b"2")]);
        // Once before its contents, and once in the list at the end.
        let length = second.len();
        let places: Vec<_> = (0..zip.len() - length)
            .filter(|&at| zip[at..at + length] == *second.as_bytes())
            .collect();
        assert_eq!(places.len(), 2);
        for at in places {
            zip[at..at + length].copy_from_slice(first.as_bytes());
        }
        assert_eq!(wrong(unpack(&zip)), Some(Wrong::Twice), "{first}");
    }
}

#[test]
fn without_a_program_it_is_no_release() {
    assert_eq!(
        wrong(unpack(&zip_of(&[("LICENSE", b"")]))),
        Some(Wrong::NoProgram)
    );
    assert_eq!(wrong(unpack(&zip_of(&[]))), Some(Wrong::NoProgram));
    let zip = zip_of(&[("brmble.exe", b"p")]);
    assert_eq!(wrong(unpack(&zip)), Some(Wrong::Name("brmble.exe".into())));
}

#[test]
fn all_files_together_have_a_largest_size() {
    let zip = zip_of(&[(PROGRAM, &[0; 600]), ("LICENSE", &[0; 400])]);
    assert!(unpack_up_to(&zip, 1000).is_ok());
    assert_eq!(wrong(unpack_up_to(&zip, 999)), Some(Wrong::TooLarge));
    assert_eq!(wrong(unpack_up_to(&zip, 599)), Some(Wrong::TooLarge));

    let names: Vec<_> = (1..=MOST_FILES).map(|n| format!("licences/{n}")).collect();
    let mut files: Vec<(&str, &[u8])> = names.iter().map(|name| (&name[..], &b""[..])).collect();
    files[0].0 = PROGRAM;
    assert_eq!(unpack(&zip_of(&files)).unwrap().len(), MOST_FILES);
    files.push(("LICENSE", b""));
    assert_eq!(wrong(unpack(&zip_of(&files))), Some(Wrong::TooMany));
}

/// It says that it is small, and has 100 MB of zeros. Only what comes out counts.
#[test]
fn what_the_zip_says_about_its_size_does_not_count() {
    let zeros = vec![0; 100 * 1000 * 1000];
    let mut zip = zip_of(&[(PROGRAM, &zeros)]);
    assert!(zip.len() < 200_000);
    let size = (zeros.len() as u32).to_le_bytes();
    let places: Vec<_> = (0..zip.len() - 4)
        .filter(|&at| zip[at..at + 4] == size)
        .collect();
    assert!(!places.is_empty());
    for at in places {
        zip[at..at + 4].copy_from_slice(&7u32.to_le_bytes());
    }
    assert!(unpack_up_to(&zip, 1000 * 1000).is_err());
}

#[test]
fn a_changed_zip_is_noticed() {
    let right = zip_of(&[(PROGRAM, b"the program, long enough to change it")]);
    let at = right.windows(4).position(|part| part == b".exe").unwrap() + 10;
    let mut changed = right.clone();
    changed[at] ^= 1;
    assert_eq!(wrong(unpack(&changed)), Some(Wrong::NoZip));
    for end in 0..right.len() {
        assert_eq!(wrong(unpack(&right[..end])), Some(Wrong::NoZip), "{end}");
    }
}

proptest! {
    #[test]
    fn random_bytes_are_no_zip(bytes in prop::collection::vec(any::<u8>(), 0..2000)) {
        prop_assert!(unpack_up_to(&bytes, 10_000).is_err());
    }

    /// A few bytes changed: whatever comes out has one of our names, and is not too much.
    #[test]
    fn a_broken_zip_gives_no_other_name(changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6)) {
        let mut zip = zip_of(&[(PROGRAM, &[1; 500]), ("licences/a", b"text"), ("LICENSE", b"")]);
        for (at, byte) in changes {
            let at = at.index(zip.len());
            zip[at] = byte;
        }
        if let Ok(files) = unpack_up_to(&zip, 1000) {
            prop_assert!(files.iter().all(|file| is_ours(&file.name)));
            prop_assert!(files.iter().map(|file| file.contents.len()).sum::<usize>() <= 1000);
        }
    }
}

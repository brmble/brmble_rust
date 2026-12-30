//! Takes the files out of the zip of a release.
//!
//! The zip is signed, so a bad one needs the key. The limits are there all the same: **only names that we
//! know, and never more than fits.** One wrong name makes the whole zip wrong.

use std::fmt;
use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::Version;
use crate::signed::{self, Key};

/// What the program is called in the zip, and in its folder.
pub const PROGRAM: &str = "Brmble.exe";

const OTHERS: [&str; 3] = ["README.txt", "LICENSE", "THIRD-PARTY-NOTICES.md"];
const LICENCES: &str = "licences/";

const MOST_FILES: usize = 200;
/// Of all files together. A release has 29 MB now.
const LARGEST: usize = 300 * 1024 * 1024;

pub struct File {
    /// One of a few names, or `licences/` and a plain name.
    pub name: String,
    pub contents: Vec<u8>,
}

/// Why a zip is none of ours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrong {
    NoZip,
    Name(String),
    /// Two names that are the same one for Windows.
    Twice,
    TooMany,
    TooLarge,
    NoProgram,
}

impl fmt::Display for Wrong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoZip => f.write_str("it cannot be unpacked"),
            Self::Name(name) => write!(f, "it has a file {name:?}, which does not belong there"),
            Self::Twice => f.write_str("it has two files with the same name"),
            Self::TooMany => f.write_str("it has too many files"),
            Self::TooLarge => f.write_str("its files are too large"),
            Self::NoProgram => write!(f, "it has no {PROGRAM}"),
        }
    }
}

impl std::error::Error for Wrong {}

/// All files of the zip, or none.
pub fn unpack(zip: &[u8]) -> Result<Vec<File>, Wrong> {
    unpack_up_to(zip, LARGEST)
}

fn unpack_up_to(zip: &[u8], largest: usize) -> Result<Vec<File>, Wrong> {
    let mut zip = ZipArchive::new(Cursor::new(zip)).map_err(|_| Wrong::NoZip)?;
    // Of two names that are the very same one, `zip` only gives the last.
    if zip.has_duplicate_names() {
        return Err(Wrong::Twice);
    }
    if zip.len() > MOST_FILES {
        return Err(Wrong::TooMany);
    }
    let mut files: Vec<File> = Vec::new();
    let mut left = largest;
    for n in 0..zip.len() {
        let mut entry = zip.by_index(n).map_err(|_| Wrong::NoZip)?;
        let name = String::from_utf8_lossy(entry.name_raw()).into_owned();
        // A link is no file either.
        if !is_ours(&name) || !entry.is_file() {
            return Err(Wrong::Name(name));
        }
        if files
            .iter()
            .any(|file| file.name.eq_ignore_ascii_case(&name))
        {
            return Err(Wrong::Twice);
        }
        // What the zip says about its sizes does not count. The end is where the check of the bytes is.
        let mut contents = Vec::new();
        let read = (&mut entry)
            .take(left as u64 + 1)
            .read_to_end(&mut contents);
        if contents.len() > left {
            return Err(Wrong::TooLarge);
        }
        read.map_err(|_| Wrong::NoZip)?;
        left -= contents.len();
        files.push(File { name, contents });
    }
    if !files.iter().any(|file| file.name == PROGRAM) {
        return Err(Wrong::NoProgram);
    }
    Ok(files)
}

/// Whether an update to this version would work: the signed file, and everything about the zip. The program in
/// a zip asks this about itself before the release is published.
pub fn check_release(file: &[u8], zip: &[u8], key: &Key, version: Version) -> Result<(), String> {
    let signed = signed::Zip::of_version(file, key, version);
    let signed = signed.map_err(|refusal| refusal.to_string())?;
    if !signed.is(zip) {
        return Err("the zip is another one than the signed one".into());
    }
    unpack(zip).map(drop).map_err(|wrong| wrong.to_string())
}

/// Whether a new version may bring a file with this name.
pub(crate) fn is_ours(name: &str) -> bool {
    name == PROGRAM || OTHERS.contains(&name) || name.strip_prefix(LICENCES).is_some_and(is_plain)
}

/// A name that is a file of its own in every folder, on Windows too.
fn is_plain(name: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b".-_".contains(&byte);
    let start = name.split('.').next().unwrap_or_default();
    (1..=100).contains(&name.len())
        && name.bytes().all(allowed)
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !is_device(start)
}

/// Windows opens a device for these, whatever comes after a dot.
fn is_device(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let numbered = |kind| {
        let number = name.strip_prefix(kind);
        number.is_some_and(|number| matches!(number.as_bytes(), [b'0'..=b'9']))
    };
    ["CON", "PRN", "AUX", "NUL"].contains(&name.as_str()) || numbered("COM") || numbered("LPT")
}

#[cfg(test)]
pub(crate) mod tests;

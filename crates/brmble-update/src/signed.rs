//! The small file of a release that says which zip is ours. Only the workflow for releases can sign it.
//!
//! ```text
//! brmble update 1
//! version 0.1.0-test.15
//! file Brmble-v0.1.0-test.15.zip
//! size 12435083
//! sha256 <64 small hex digits>
//! signature <128 small hex digits>
//! ```
//!
//! The signature is Ed25519, over every byte before its own line. It covers the version, so an old
//! release cannot be offered as a new one. Its first line keeps the key from meaning anything elsewhere.
//!
//! There is **one way to write such a file**: these lines in this order, each with one line feed at its
//! end, and nothing else.

use std::fmt::{self, Write as _};

use ring::signature::{ED25519, UnparsedPublicKey};

use crate::Version;
use crate::releases::zip_name;

/// No file of this kind is larger, so nobody has to read on.
pub const LARGEST: usize = 1024;
/// The largest zip that can be meant, in bytes.
pub const LARGEST_ZIP: u64 = 100 * 1024 * 1024;

const SIGNATURE: &str = "signature ";

/// A public key of Ed25519.
pub type Key = [u8; 32];

/// Reads a key as the script writes it that makes one: 64 small hex digits.
pub fn key(text: &str) -> Option<Key> {
    from_hex(text)
}

/// The zip of a release, as somebody with the secret key described it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zip {
    version: Version,
    size: u64,
    sha256: [u8; 32],
}

/// Why a file does not count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Nobody with the key signed exactly this.
    Signature,
    /// It is signed, and not of the form above.
    Form,
    /// It is about another version than the one that was asked for.
    OtherVersion,
    /// It is about a version that is not higher than ours.
    NotNewer,
    /// The zip would be too large.
    TooLarge,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Signature => "its signature is not right",
            Self::Form => "it is signed, and has another form",
            Self::OtherVersion => "it belongs to another version",
            Self::NotNewer => "its version is not newer",
            Self::TooLarge => "its zip is too large",
        })
    }
}

impl std::error::Error for Refusal {}

impl Zip {
    /// Reads the signed file of a release that would take our place. `asked` is the version of its tag.
    pub fn of_update(
        file: &[u8],
        key: &Key,
        asked: Version,
        ours: Version,
    ) -> Result<Self, Refusal> {
        let zip = Self::of_version(file, key, asked)?;
        if zip.version <= ours {
            return Err(Refusal::NotNewer);
        }
        Ok(zip)
    }

    /// Reads the signed file of this one version. For the check of a release before it is published,
    /// which the release itself does. **An update needs [`of_update`](Self::of_update).**
    pub fn of_version(file: &[u8], key: &Key, asked: Version) -> Result<Self, Refusal> {
        let zip = Self::read(signed_part(file, key).ok_or(Refusal::Signature)?)?;
        if zip.version != asked {
            return Err(Refusal::OtherVersion);
        }
        if zip.size > LARGEST_ZIP {
            return Err(Refusal::TooLarge);
        }
        Ok(zip)
    }

    fn read(signed: &[u8]) -> Result<Self, Refusal> {
        let text = std::str::from_utf8(signed).map_err(|_| Refusal::Form)?;
        let value = |name: &str| {
            let mut lines = text.split('\n');
            lines.find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
        };
        let read = || {
            Some(Self {
                version: Version::read(value("version")?)?,
                size: value("size")?.parse().ok()?,
                sha256: from_hex(value("sha256")?)?,
            })
        };
        // Whatever else is in the file, or is written in another way, is not in ours.
        read()
            .filter(|zip| zip.lines() == text)
            .ok_or(Refusal::Form)
    }

    /// What gets signed.
    fn lines(&self) -> String {
        let Self {
            version,
            size,
            sha256,
        } = self;
        let (name, hash) = (zip_name(*version), hex(sha256));
        format!("brmble update 1\nversion {version}\nfile {name}\nsize {size}\nsha256 {hash}\n")
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// In bytes, at most [`LARGEST_ZIP`].
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Whether these bytes are the zip.
    pub fn is(&self, bytes: &[u8]) -> bool {
        let hash = ring::digest::digest(&ring::digest::SHA256, bytes);
        bytes.len() as u64 == self.size && hash.as_ref() == self.sha256
    }
}

/// The part before the signature, if that is right.
fn signed_part<'a>(file: &'a [u8], key: &Key) -> Option<&'a [u8]> {
    if file.len() > LARGEST {
        return None;
    }
    let last = SIGNATURE.len() + 2 * 64 + 1;
    let (signed, last) = file.split_at_checked(file.len().checked_sub(last)?)?;
    let last = std::str::from_utf8(last).ok()?;
    let signature: [u8; 64] = from_hex(last.strip_prefix(SIGNATURE)?.strip_suffix('\n')?)?;
    let key = UnparsedPublicKey::new(&ED25519, key);
    key.verify(signed, &signature).ok()?;
    Some(signed)
}

/// Small digits only.
fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let digit = |digit: u8| match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != N || !rest.is_empty() {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, [high, low]) in bytes.iter_mut().zip(pairs) {
        *byte = digit(*high)? << 4 | digit(*low)?;
    }
    Some(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

#[cfg(test)]
pub(crate) mod tests;

//! Asks GitHub for the list of releases, the signed file and the zip.
//!
//! **Only `https`, and only the addresses of [`releases`](crate::releases).** GitHub may send us on to
//! another host. Where the bytes come from proves nothing, so any host may do that: the signature is what
//! counts.
//!
//! GitHub sees our network address and which file we want. We say that we are Brmble, and nothing else:
//! no version, no name, nothing of this PC. Nothing is kept between two questions.
//!
//! Windows can ask the issuer of the certificate whether it was withdrawn. That goes over plain `http` on
//! port 80, by Windows itself, and the issuer sees our network address too.

use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use rustls::crypto::CryptoProvider;
use ureq::Agent;
use ureq::config::Config;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::Version;
use crate::releases::{self, LARGEST, LIST, signed_address, zip_address};
use crate::signed::{self, Key, Refusal, Zip};

const REDIRECTS: u32 = 4;

/// How long things may take.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// The list, and the signed file, each from the first byte to the last.
    small: Duration,
    zip: Duration,
    /// Without a single byte.
    silence: Duration,
}

const LIMITS: Limits = Limits {
    small: Duration::from_secs(30),
    zip: Duration::from_secs(20 * 60),
    silence: Duration::from_secs(30),
};

/// Why there is no answer, or none that we can use.
#[derive(Debug)]
pub enum Trouble {
    NoConnection(ureq::Error),
    TooSlow,
    /// A number of HTTP, such as 404.
    Refused(u16),
    TooLarge,
    /// It ended too early.
    Cut,
    NoList,
    NotOurs(Refusal),
    /// The zip is not the one that was signed.
    OtherZip,
    /// The caller did not want it any more.
    Stopped,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoConnection(error) => write!(f, "no connection with GitHub ({error})"),
            Self::TooSlow => f.write_str("GitHub took too long"),
            Self::Refused(status) => write!(f, "GitHub answered with {status}"),
            Self::TooLarge => f.write_str("the answer is too large"),
            Self::Cut => f.write_str("the download ended too early"),
            Self::NoList => f.write_str("the answer is no list of releases"),
            Self::NotOurs(refusal) => write!(f, "the signed file does not count: {refusal}"),
            Self::OtherZip => f.write_str("the download is not the file that was signed"),
            Self::Stopped => f.write_str("it was stopped"),
        }
    }
}

impl std::error::Error for Trouble {}

impl From<ureq::Error> for Trouble {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Timeout(_) => Self::TooSlow,
            ureq::Error::StatusCode(status) => Self::Refused(status),
            error => Self::NoConnection(error),
        }
    }
}

impl From<io::Error> for Trouble {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            return Self::Cut;
        }
        ureq::Error::from(error).into()
    }
}

/// The way to GitHub.
pub struct Web {
    agent: Agent,
    limits: Limits,
}

impl Web {
    /// Trusts the certificates that this PC trusts.
    #[expect(clippy::new_without_default, reason = "it is no value without meaning")]
    pub fn new() -> Self {
        let agent = config(RootCerts::PlatformVerifier, LIMITS).new_agent();
        Self {
            agent,
            limits: LIMITS,
        }
    }

    /// The zip of the newest version, if that is new for us and somebody with the key signed it. See
    /// [`releases::newest`] for `failed`.
    pub fn newest(
        &self,
        key: &Key,
        ours: Version,
        failed: Option<Version>,
    ) -> Result<Option<Zip>, Trouble> {
        let list = self.small(LIST, LARGEST)?;
        let newest = releases::newest(&list, ours, failed).map_err(|_| Trouble::NoList)?;
        let Some(version) = newest else {
            return Ok(None);
        };
        let file = self.small(&signed_address(version), signed::LARGEST)?;
        let zip = Zip::of_update(&file, key, version, ours).map_err(Trouble::NotOurs)?;
        Ok(Some(zip))
    }

    /// Downloads the zip into memory, and gives it only if it is the signed one.
    ///
    /// Asks `go_on` with the number of bytes so far, at the start and after every piece. If that says no,
    /// this ends. While nothing comes in it does not ask, for at most half a minute.
    pub fn download(
        &self,
        zip: &Zip,
        mut go_on: impl FnMut(u64) -> bool,
    ) -> Result<Vec<u8>, Trouble> {
        if !go_on(0) {
            return Err(Trouble::Stopped);
        }
        // At most `LARGEST_ZIP`, see there.
        let size = usize::try_from(zip.size()).map_err(|_| Trouble::TooLarge)?;
        let mut body = self.ask(&zip_address(zip.version()), self.limits.zip)?;
        let mut bytes = Vec::with_capacity(size);
        let mut piece = vec![0; 64 * 1024];
        loop {
            let count = body.read(&mut piece)?;
            if count == 0 {
                break;
            }
            if count > size - bytes.len() {
                return Err(Trouble::TooLarge);
            }
            bytes.extend_from_slice(&piece[..count]);
            if !go_on(bytes.len() as u64) {
                return Err(Trouble::Stopped);
            }
        }
        if bytes.len() < size {
            return Err(Trouble::Cut);
        }
        if !zip.is(&bytes) {
            return Err(Trouble::OtherZip);
        }
        Ok(bytes)
    }

    /// An answer that may not be larger than this.
    fn small(&self, address: &str, largest: usize) -> Result<Vec<u8>, Trouble> {
        let mut bytes = Vec::new();
        self.ask(address, self.limits.small)?
            .take(largest as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > largest {
            return Err(Trouble::TooLarge);
        }
        Ok(bytes)
    }

    /// The body of an answer that sends us on has no largest size, only this limit of time: `ureq` reads it in
    /// small pieces and throws them away.
    fn ask(&self, address: &str, limit: Duration) -> Result<impl Read + use<>, Trouble> {
        let question = self.agent.get(address);
        let question = question.config().timeout_global(Some(limit)).build();
        Ok(question.call()?.into_body().into_reader())
    }
}

/// The one of the connection with a server, see `tls.rs` of `brmble-client`. That it has nothing against
/// the computers of later does not matter here: nothing of this is secret.
#[allow(deprecated)]
fn crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn config(roots: RootCerts, limits: Limits) -> Config {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(crypto_provider()))
        .root_certs(roots)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(REDIRECTS)
        .timeout_per_read(Some(limits.silence))
        .user_agent("Brmble")
        // Nothing on this PC can send our questions elsewhere.
        .proxy(None)
        .build()
}

#[cfg(test)]
mod tests;

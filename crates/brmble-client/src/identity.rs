//! The certificate that tells the server who the user is.

use std::fmt;

use p12_keystore::Pkcs12Archive;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use ring::digest;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::sign::CertifiedKey;
use time::{Duration, OffsetDateTime};
use zeroize::Zeroizing;

use crate::tls::crypto_provider;

const STORED_VERSION: u8 = 1;

/// A client certificate with its private key.
///
/// Mumble has no accounts besides this: with another certificate the user is somebody else.
#[derive(Clone)]
pub struct Identity {
    certificate: CertificateDer<'static>,
    /// PKCS#8 in DER form.
    key: Zeroizing<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    /// Not a PFX file, or a damaged one.
    Unreadable(String),
    WrongPassword,
    /// The file has no private key, or no certificate that belongs to it.
    Incomplete,
    /// The key does not fit the certificate, or TLS cannot use it.
    Unusable(String),
    /// The system could not make a key.
    NotCreated(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(error) => write!(f, "cannot read the certificate file: {error}"),
            Self::WrongPassword => f.write_str("the certificate file has another password"),
            Self::Incomplete => f.write_str("the file has no certificate with a private key"),
            Self::Unusable(error) => write!(f, "cannot use this certificate: {error}"),
            Self::NotCreated(error) => write!(f, "cannot create a certificate: {error}"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl Identity {
    /// Makes a new user, in the way of the existing client (`CertificateService.cs`): ECDSA P-256,
    /// signed by itself, valid for 100 years.
    pub fn create() -> Result<Self, IdentityError> {
        let failed = |error: rcgen::Error| IdentityError::NotCreated(error.to_string());
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(failed)?;
        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, "Brmble User");
        params.not_before = OffsetDateTime::now_utc();
        params.not_after = params.not_before + Duration::days(36_524);
        let certificate = params.self_signed(&key).map_err(failed)?;
        let key = Zeroizing::new(key.serialize_der());
        Self::new(certificate.der().clone(), key)
    }

    /// Reads a PFX (PKCS#12) file, such as the existing client keeps for each profile. Those have no
    /// password; pass an empty one.
    pub fn from_pfx(file: &[u8], password: &str) -> Result<Self, IdentityError> {
        let archive = Pkcs12Archive::from_pkcs12(file, password).map_err(|error| match error {
            p12_keystore::error::Error::MacError(_) => IdentityError::WrongPassword,
            error => IdentityError::Unreadable(error.to_string()),
        })?;
        // A file can also hold certificates of issuers. Mumble only looks at our own.
        let mut problem = IdentityError::Incomplete;
        for bag in &archive.keys {
            for certificate in &archive.certs {
                let certificate = CertificateDer::from(certificate.cert.as_der().to_vec());
                let key = Zeroizing::new(bag.key.as_der().to_vec());
                match Self::new(certificate, key) {
                    Ok(identity) => return Ok(identity),
                    Err(error) => problem = error,
                }
            }
        }
        Err(problem)
    }

    /// For storage: a version, the length of the certificate, the certificate and the key.
    pub(crate) fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let length = u32::try_from(self.certificate.len()).expect("a certificate is small");
        let size = 1 + 4 + self.certificate.len() + self.key.len();
        // With room for everything, so that no copy of the key stays behind when it grows.
        let mut bytes = Zeroizing::new(Vec::with_capacity(size));
        bytes.push(STORED_VERSION);
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes.extend_from_slice(&self.certificate);
        bytes.extend_from_slice(&self.key);
        bytes
    }

    pub(crate) fn from_bytes(bytes: &[u8]) -> Result<Self, IdentityError> {
        let unreadable = || IdentityError::Unreadable("not a stored certificate".into());
        let Some(([STORED_VERSION, length @ ..], rest)) = bytes.split_first_chunk::<5>() else {
            return Err(unreadable());
        };
        let length = u32::from_be_bytes(*length) as usize;
        let (certificate, key) = rest.split_at_checked(length).ok_or_else(unreadable)?;
        let certificate = CertificateDer::from(certificate.to_vec());
        Self::new(certificate, Zeroizing::new(key.to_vec()))
    }

    /// Checks that TLS can use the pair. Better an error now than at the first connection.
    fn new(
        certificate: CertificateDer<'static>,
        key: Zeroizing<Vec<u8>>,
    ) -> Result<Self, IdentityError> {
        let identity = Self { certificate, key };
        CertifiedKey::from_der(
            vec![identity.certificate()],
            identity.private_key(),
            &crypto_provider(),
        )
        .map_err(|error| IdentityError::Unusable(error.to_string()))?;
        Ok(identity)
    }

    pub(crate) fn certificate(&self) -> CertificateDer<'static> {
        self.certificate.clone()
    }

    pub(crate) fn private_key(&self) -> PrivateKeyDer<'static> {
        PrivatePkcs8KeyDer::from(self.key.to_vec()).into()
    }

    /// SHA-1 of the certificate. Mumble and the Brmble server recognise the user by it.
    pub fn hash(&self) -> [u8; 20] {
        let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, &self.certificate);
        hash.as_ref().try_into().expect("SHA-1 has 20 bytes")
    }
}

/// Never shows the key.
impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hash: String = self.hash().iter().map(|b| format!("{b:02x}")).collect();
        f.debug_struct("Identity")
            .field("hash", &hash)
            .finish_non_exhaustive()
    }
}

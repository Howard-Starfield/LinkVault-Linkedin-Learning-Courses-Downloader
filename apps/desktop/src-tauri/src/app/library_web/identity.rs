//! The desktop keeps the server key, never the CA signing key.
use std::{fs, io::Write, net::Ipv4Addr, path::Path, sync::Arc};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{Duration, OffsetDateTime};
use tokio_rustls::{
    rustls::{
        self,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer},
    },
    TlsAcceptor,
};

use super::network::Credential;
use crate::{dpapi, storage};

#[derive(Serialize, Deserialize)]
pub(super) struct Profile {
    pub ip: Ipv4Addr,
    pub expires: i64,
    pub root: Vec<u8>,
    pub(super) cert: Vec<u8>,
    key: Vec<u8>,
    pub devices: Vec<Credential>,
}

impl Profile {
    pub fn new(ip: Ipv4Addr) -> Result<Self, rcgen::Error> {
        let today = OffsetDateTime::now_utc();
        let mut ca = CertificateParams::default();
        ca.distinguished_name
            .push(DnType::CommonName, format!("LinkedVault Home {ip}"));
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        ca.not_before = today - Duration::days(1);
        ca.not_after = today + Duration::days(365);
        let signer = KeyPair::generate()?;
        let root = ca.self_signed(&signer)?;
        let mut leaf = CertificateParams::new(vec![ip.to_string()])?;
        leaf.distinguished_name
            .push(DnType::CommonName, ip.to_string());
        leaf.not_before = ca.not_before;
        leaf.not_after = ca.not_after;
        leaf.key_usages.push(KeyUsagePurpose::DigitalSignature);
        leaf.extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
        leaf.use_authority_key_identifier_extension = true;
        let key = KeyPair::generate()?;
        let cert = leaf.signed_by(&key, &Issuer::new(ca, signer))?;
        Ok(Self {
            ip,
            expires: leaf.not_after.unix_timestamp(),
            root: root.der().to_vec(),
            cert: cert.der().to_vec(),
            key: key.serialize_der(),
            devices: Vec::new(),
        })
    }

    pub fn acceptor(&self) -> Result<TlsAcceptor, rustls::Error> {
        // Use the same provider as the existing HTTPS clients. Adding a second
        // native TLS backend would also change rustls's process-wide defaults.
        #[expect(
            deprecated,
            reason = "ring provides conventional TLS 1.3 without hybrid post-quantum groups"
        )]
        let provider = rustls::crypto::ring::default_provider();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(self.cert.clone())],
                PrivatePkcs8KeyDer::from(self.key.clone()).into(),
            )?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }

    pub fn fingerprint(&self) -> String {
        format!("{:X}", Sha256::digest(&self.root))
    }

    pub fn load(path: &Path) -> Result<Option<Self>, &'static str> {
        if !checked(path)? {
            return Ok(None);
        }
        let encrypted = fs::read(path).map_err(|_| STORAGE)?;
        let bytes = dpapi::unprotect_bytes(&encrypted).map_err(|_| STORAGE)?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| STORAGE)
    }

    pub fn save(&self, path: &Path) -> Result<(), &'static str> {
        checked(path)?;
        let bytes = serde_json::to_vec(self).map_err(|_| STORAGE)?;
        let encrypted =
            dpapi::protect_bytes(&bytes, "LinkedVault home network").map_err(|_| STORAGE)?;
        let mut temp =
            tempfile::NamedTempFile::new_in(path.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
        temp.write_all(&encrypted).map_err(|_| STORAGE)?;
        temp.as_file().sync_all().map_err(|_| STORAGE)?;
        let staged = temp.into_temp_path();
        storage::replace_file_atomic(&staged, path).map_err(|_| STORAGE)
    }

    // Never publish a grant or revocation to the running server before it is durable.
    pub fn commit(&mut self, path: &Path, devices: Vec<Credential>) -> Result<(), &'static str> {
        let previous = std::mem::replace(&mut self.devices, devices);
        if let Err(e) = self.save(path) {
            self.devices = previous;
            return Err(e);
        }
        Ok(())
    }
}

const STORAGE: &str = "Could not access the protected network profile for this Windows account.";

fn checked(path: &Path) -> Result<bool, &'static str> {
    let dir = fs::symlink_metadata(path.parent().ok_or(STORAGE)?).map_err(|_| STORAGE)?;
    if !dir.is_dir() || storage::is_symlink_or_reparse(&dir) {
        return Err(STORAGE);
    }
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.is_file()
                && !storage::is_symlink_or_reparse(&meta)
                && meta.len() <= 256 * 1024 =>
        {
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(STORAGE),
    }
}

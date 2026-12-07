use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    net::{IpAddr, SocketAddrV4},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    sync::Arc,
};

use anyhow::{ensure, Context, Result};
use nix::{libc, unistd::geteuid};
use rcgen::{CertificateParams, KeyPair};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{self, WebPkiSupportedAlgorithms},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::ParsedCertificate,
    ClientConfig, DigitallySignedStruct, ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use time::{Duration, OffsetDateTime};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::Endpoint;

const KEY_FILE: &str = "lan-key.der";

pub fn load_key(state: &Path) -> Result<KeyPair> {
    open_key(state, true)
}

pub fn load_existing_key(state: &Path) -> Result<KeyPair> {
    open_key(state, false)
}

fn open_key(state: &Path, create: bool) -> Result<KeyPair> {
    let path = state.join(KEY_FILE);
    let open = || {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
    };
    let file = match open() {
        Ok(file) => file,
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            let key = KeyPair::generate()?;
            let mut temporary = tempfile::Builder::new()
                .permissions(fs::Permissions::from_mode(0o600))
                .tempfile_in(state)?;
            temporary.write_all(&key.serialize_der())?;
            temporary.as_file().sync_all()?;
            match temporary.persist_noclobber(&path) {
                Ok(_) => File::open(state)?.sync_all()?,
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error.into()),
            }
            open()?
        }
        Err(error) => return Err(error).context("open LAN TLS private key"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.mode() & 0o7777 == 0o600
            && metadata.uid() == geteuid().as_raw()
            && metadata.len() <= 4096,
        "LAN TLS private key must be a user-owned regular file with mode 0600"
    );
    let mut key = Vec::new();
    file.take(4097).read_to_end(&mut key)?;
    KeyPair::try_from(key.as_slice()).context("invalid LAN TLS private key; it was not replaced")
}

use std::os::unix::fs::PermissionsExt;

pub fn server(address: SocketAddrV4, key: &KeyPair) -> Result<(Endpoint, TlsAcceptor)> {
    let mut params = CertificateParams::new(vec![address.ip().to_string()])?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "beardr LAN");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::minutes(5);
    params.not_after = now + Duration::days(90);
    params.serial_number = Some(rand::random::<u64>().into());
    let cert = params.self_signed(key)?;
    let spki = hex::encode(fingerprint(cert.der())?);
    let mut tls = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )?;
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((Endpoint { address, spki }, TlsAcceptor::from(Arc::new(tls))))
}

fn fingerprint(cert: &CertificateDer<'_>) -> Result<[u8; 32], rustls::Error> {
    Ok(Sha256::digest(
        ParsedCertificate::try_from(cert)?
            .subject_public_key_info()
            .as_ref(),
    )
    .into())
}

#[derive(Debug)]
struct Pinned {
    spki: [u8; 32],
    algorithms: WebPkiSupportedAlgorithms,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if bool::from(fingerprint(cert)?.ct_eq(&self.spki)) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("LAN requires TLS 1.3".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        crypto::verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

// This crate uses ring without post-quantum key exchange. Select it locally rather
// than inheriting a process-wide provider installed by another client.
#[allow(deprecated)]
fn provider() -> Arc<crypto::CryptoProvider> {
    Arc::new(crypto::ring::default_provider())
}

pub(super) fn client(spki: &str) -> Result<TlsConnector> {
    let mut pin = [0; 32];
    hex::decode_to_slice(spki, &mut pin)?;
    let builder = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?;
    let verifier = Arc::new(Pinned {
        spki: pin,
        algorithms: builder.crypto_provider().signature_verification_algorithms,
    });
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

pub async fn probe(endpoint: &Endpoint) -> Result<()> {
    timeout(super::proxy::HEADER_TIMEOUT, async {
        let stream = TcpStream::connect(endpoint.address).await?;
        client(&endpoint.spki)?
            .connect(
                ServerName::IpAddress(IpAddr::V4(*endpoint.address.ip()).into()),
                stream,
            )
            .await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context(crate::diagnostic::LAN_VERIFY)?
    .context(crate::diagnostic::LAN_VERIFY)
}

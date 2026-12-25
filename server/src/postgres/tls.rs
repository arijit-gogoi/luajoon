//! Encrypted connections to Postgres. As with other clients, `sslmode=require` only encrypts, and
//! `verify-full` also makes sure that it is the right server.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream};
use tokio_rustls::client::TlsStream as Encrypted;
use tokio_rustls::rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use tokio_rustls::rustls::crypto::{aws_lc_rs, CryptoProvider};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{
    CipherSuite, ClientConfig, DigitallySignedStruct, Error, RootCertStore, SignatureScheme, SupportedCipherSuite,
};
use tokio_rustls::TlsConnector;

/// Who the server has to be.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// Anyone.
    Nothing,
    /// Someone with a certificate that is trusted, for any name.
    Certificate,
    /// The one with this name.
    Name,
}

#[derive(Debug)]
struct Verifier {
    provider: Arc<CryptoProvider>,
    /// Checks everything. `None` to accept any server.
    whole: Option<Arc<dyn ServerCertVerifier>>,
    name: bool,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        use tokio_rustls::rustls::CertificateError::{NotValidForName, NotValidForNameContext};
        let Some(whole) = &self.whole else { return Ok(ServerCertVerified::assertion()) };
        match whole.verify_server_cert(cert, others, name, ocsp, now) {
            // The name is what it looks at last.
            Err(Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. })) if !self.name => {
                Ok(ServerCertVerified::assertion())
            }
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let all = &self.provider.signature_verification_algorithms;
        tokio_rustls::rustls::crypto::verify_tls12_signature(message, cert, signed, all)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        let all = &self.provider.signature_verification_algorithms;
        tokio_rustls::rustls::crypto::verify_tls13_signature(message, cert, signed, all)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Makes connections secure.
#[derive(Clone)]
pub struct Tls {
    config: Arc<ClientConfig>,
}

impl Tls {
    /// `roots` is a file with the certificates to trust, instead of what this computer trusts.
    pub fn new(check: Check, roots: Option<&str>) -> Result<Tls, String> {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let whole = if check == Check::Nothing {
            None
        } else {
            let mut store = RootCertStore::empty();
            match roots {
                Some(path) => {
                    let wrong = |e: &dyn std::fmt::Display| format!("can't read the certificates in `{path}`: {e}");
                    for cert in CertificateDer::pem_file_iter(path).map_err(|e| wrong(&e))? {
                        store.add(cert.map_err(|e| wrong(&e))?).map_err(|e| wrong(&e))?;
                    }
                }
                None => drop(store.add_parsable_certificates(rustls_native_certs::load_native_certs().certs)),
            }
            if store.is_empty() {
                return Err("this computer has no list of trusted certificates; name one with `sslrootcert`".into());
            }
            use tokio_rustls::rustls::client::WebPkiServerVerifier;
            let made = WebPkiServerVerifier::builder_with_provider(Arc::new(store), provider.clone()).build();
            Some(made.map_err(|e| e.to_string())? as Arc<dyn ServerCertVerifier>)
        };
        let verifier = Verifier { provider: provider.clone(), whole, name: check == Check::Name };
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Ok(Tls { config: Arc::new(config) })
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> MakeTlsConnect<S> for Tls {
    type Stream = Secure<S>;
    type TlsConnect = Connect;
    type Error = std::io::Error;

    fn make_tls_connect(&mut self, host: &str) -> std::io::Result<Connect> {
        let name = ServerName::try_from(host.to_string()).map_err(std::io::Error::other)?;
        Ok(Connect { config: self.config.clone(), name })
    }
}

/// Makes one connection secure.
pub struct Connect {
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> TlsConnect<S> for Connect {
    type Stream = Secure<S>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = std::io::Result<Secure<S>>> + Send>>;

    fn connect(self, stream: S) -> Self::Future {
        Box::pin(async move { Ok(Secure(TlsConnector::from(self.config).connect(self.name, stream).await?)) })
    }
}

pub struct Secure<S>(Encrypted<S>);

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Secure<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Secure<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> TlsStream for Secure<S> {
    /// Ties the password to this server's certificate, so that nobody in between can pass it on.
    fn channel_binding(&self) -> ChannelBinding {
        let cert = self.0.get_ref().1.peer_certificates().and_then(|all| all.first());
        match cert.and_then(|c| fingerprint(c)) {
            Some(hash) => ChannelBinding::tls_server_end_point(hash),
            None => ChannelBinding::none(),
        }
    }
}

/// The content of the first element of some DER, and what follows it.
fn element(der: &[u8]) -> Option<(&[u8], &[u8])> {
    let first = *der.get(1)? as usize;
    let (start, length) = if first < 0x80 {
        (2, first)
    } else {
        let digits = der.get(2..2 + (first & 0x7f))?;
        (2 + digits.len(), digits.iter().try_fold(0usize, |n, d| n.checked_mul(256)?.checked_add(*d as usize))?)
    };
    let end = start.checked_add(length)?;
    Some((der.get(start..end)?, der.get(end..)?))
}

/// The hash of a certificate, by the method it is signed with, but at least SHA-256.
fn fingerprint(cert: &[u8]) -> Option<Vec<u8>> {
    let (whole, _) = element(cert)?;
    let (_, rest) = element(whole)?;
    let (algorithm, _) = element(rest)?;
    let (id, _) = element(algorithm)?;
    // Names under these are `sha256WithRSAEncryption`, `ecdsa-with-SHA384` and so on.
    let suite = match id {
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 4 | 5 | 11]
        | [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x01]
        | [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 2] => CipherSuite::TLS13_AES_128_GCM_SHA256,
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 12] | [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 3] => {
            CipherSuite::TLS13_AES_256_GCM_SHA384
        }
        _ => return None,
    };
    let hash = aws_lc_rs::ALL_CIPHER_SUITES.iter().find_map(|s| match s {
        SupportedCipherSuite::Tls13(s) if s.common.suite == suite => Some(s.common.hash_provider),
        _ => None,
    })?;
    Some(hash.hash(cert).as_ref().to_vec())
}

//! Conexiones a servidores con una CA propia, como un cluster de Kubernetes o un Argo CD interno.
//!
//! rustls no acepta un certificado que es a la vez CA y servidor, que es lo que arma `openssl req -x509`. Node
//! sí, y es lo que tiene mucha gente. Acá se lo acepta solo si es exactamente uno de los que cargó el
//! operador, y se le revisa todo lo demás: nombre, fechas y que el servidor tenga su clave.

use crate::outbound::Tls;
use anyhow::{bail, Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{verify_server_name, WebPkiServerVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::SignatureScheme;
use rustls::{CertificateError, ClientConfig, DigitallySignedStruct, Error, RootCertStore};
use std::sync::Arc;

#[derive(Debug)]
struct OwnCa {
    chain: Arc<WebPkiServerVerifier>,
    given: Vec<CertificateDer<'static>>,
}

impl ServerCertVerifier for OwnCa {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let checked = self.chain.verify_server_cert(cert, others, name, ocsp, now);
        match checked {
            // Las fechas y las firmas tienen su propio error: esto es la marca de CA.
            Err(Error::InvalidCertificate(CertificateError::Other(_)))
                if self.given.contains(cert) =>
            {
                verify_server_name(&ParsedCertificate::try_from(cert)?, name)?;
                Ok(ServerCertVerified::assertion())
            }
            checked => checked,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.chain.verify_tls12_signature(message, cert, signed)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        self.chain.verify_tls13_signature(message, cert, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.chain.supported_verify_schemes()
    }
}

/// Confía en las autoridades públicas y, además, en las propias de la empresa.
pub fn public_and(extra_ca: Option<&str>) -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for ca in CertificateDer::pem_slice_iter(extra_ca.unwrap_or_default().as_bytes()) {
        roots.add(ca.context("invalid CA")?).context("invalid CA")?;
    }
    let config = ClientConfig::builder_with_provider(provider());
    let config = config.with_safe_default_protocol_versions()?;
    Ok(config.with_root_certificates(roots).with_no_client_auth())
}

/// La criptografía que ya usan las demás conexiones. rustls la da por vieja porque no resiste computadoras
/// cuánticas; la otra que ofrece no es Rust puro.
#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Una conexión que confía solo en `ca`, y se identifica con el certificado propio si hay uno.
pub fn with_ca(ca: &str, tls: &Tls) -> Result<ClientConfig> {
    let given: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(ca.as_bytes()).collect();
    let given = given.context("invalid CA")?;
    if given.is_empty() {
        bail!("invalid CA: it has no PEM certificate");
    }
    let mut roots = RootCertStore::empty();
    for ca in &given {
        roots.add(ca.clone()).context("invalid CA")?;
    }
    let chain = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build()?;
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(OwnCa { chain, given }));
    let mut config = match (&tls.cert, &tls.key) {
        (Some(cert), Some(key)) => {
            let certs: Result<Vec<_>, _> =
                CertificateDer::pem_slice_iter(cert.as_bytes()).collect();
            let key = PrivateKeyDer::from_pem_slice(key.as_bytes());
            let bad = "invalid client certificate or key";
            config
                .with_client_auth_cert(certs.context(bad)?, key.context(bad)?)
                .context(bad)?
        }
        _ => config.with_no_client_auth(),
    };
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

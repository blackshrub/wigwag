//! The bench reads without TLS, so both sides do the same work.
use tokio_rustls::rustls::ClientConfig;
use tokio_rustls::rustls::pki_types::CertificateDer;

pub fn trusting() -> ClientConfig {
    unimplemented!()
}
pub fn trusting_only(_: Vec<CertificateDer<'static>>) -> ClientConfig {
    unimplemented!()
}
pub fn accepting_anything() -> ClientConfig {
    unimplemented!()
}

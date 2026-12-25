//! Every reqwest client starts here: reqwest is built without a crypto provider (aws-lc's C build was
//! the slowest part of a cold build), so rustls gets iroh's: ring, post-quantum key exchange first.
//!
//! If `TURNOUT_HUB_CA_CERT` points to a PEM CA bundle/certificate, it is added to the root store so
//! `turnoutd join` and Hub discovery work against private-CA / self-signed LAN HTTPS reverse proxies.

use std::sync::Arc;

/// A client builder whose TLS works. Installing the provider again is a no-op.
pub fn http() -> reqwest::ClientBuilder {
    let _ = Arc::unwrap_or_clone(iroh::tls::default_provider()).install_default();
    let mut b = reqwest::Client::builder();
    if let Some(path) = crate::config::var("hub_ca_cert") {
        let path = path.trim();
        if !path.is_empty() {
            match std::fs::read(path)
                .map_err(|e| format!("reading {path}: {e}"))
                .and_then(|pem| {
                    reqwest::Certificate::from_pem_bundle(&pem)
                        .map_err(|e| format!("parsing PEM {path}: {e}"))
                }) {
                Ok(certs) => {
                    for cert in certs {
                        b = b.add_root_certificate(cert);
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "ignoring invalid TURNOUT_HUB_CA_CERT");
                }
            }
        }
    }
    b
}

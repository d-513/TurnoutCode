//! Every reqwest client starts here: reqwest is built without a crypto provider (aws-lc's C build was
//! the slowest part of a cold build), so rustls gets iroh's: ring, post-quantum key exchange first.

use std::sync::Arc;

/// A client builder whose TLS works. Installing the provider again is a no-op.
pub fn http() -> reqwest::ClientBuilder {
    let _ = Arc::unwrap_or_clone(iroh::tls::default_provider()).install_default();
    reqwest::Client::builder()
}

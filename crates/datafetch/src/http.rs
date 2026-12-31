//! The real network transport.

use std::time::Duration;

use crate::{HttpResponse, Transport, TransportError, user_agent};

/// The largest response body accepted, in bytes. Elevation tiles are at
/// most about 15 MB compressed.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

/// HTTP over the network, using `ureq`.
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    pub fn new() -> Self {
        // Choose the crypto implementation for TLS. This fails only if one
        // has been installed already, which is fine.
        //
        // rustls marks the ring provider as deprecated because it lacks
        // post-quantum key exchange. The alternative, aws-lc-rs, includes
        // code under the OpenSSL license, which is not on this project's
        // allow list, and needs extra build tools. Ordinary TLS 1.3 is
        // enough for fetching public map and elevation data.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();

        let tls = ureq::tls::TlsConfig::builder()
            // Trust the certificate authorities the operating system trusts.
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent(user_agent())
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(300)))
            // Statuses such as 404 carry meaning here; do not turn them
            // into errors.
            .http_status_as_error(false)
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl Default for UreqTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for UreqTransport {
    fn get(&self, url: &str) -> Result<HttpResponse, TransportError> {
        let mut response = self
            .agent
            .get(url)
            .call()
            .map_err(|error| TransportError(error.to_string()))?;
        let status = response.status().as_u16();
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_vec()
            .map_err(|error| TransportError(error.to_string()))?;
        Ok(HttpResponse { status, body })
    }
}

//! The real network transport.

use std::time::Duration;

use crate::{FileInfo, HttpResponse, StreamResponse, Transport, TransportError, user_agent};

/// The largest response body [`Transport::get`] accepts, in bytes.
/// Elevation tiles are at most about 15 MB compressed. Larger files are
/// read as streams.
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

/// The parts of a response's headers this crate uses.
fn file_info<B>(response: &ureq::http::Response<B>) -> FileInfo {
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    FileInfo {
        status: response.status().as_u16(),
        content_length: header("content-length").and_then(|value| value.parse().ok()),
        etag: header("etag"),
        last_modified: header("last-modified"),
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

    fn head(&self, url: &str) -> Result<FileInfo, TransportError> {
        let response = self
            .agent
            .head(url)
            .call()
            .map_err(|error| TransportError(error.to_string()))?;
        Ok(file_info(&response))
    }

    fn get_stream(
        &self,
        url: &str,
        resume_from: Option<u64>,
        if_unchanged: Option<&str>,
    ) -> Result<StreamResponse, TransportError> {
        let mut request = self.agent.get(url);
        if let Some(offset) = resume_from {
            request = request.header("Range", format!("bytes={offset}-"));
            if let Some(etag) = if_unchanged {
                request = request.header("If-Range", etag);
            }
        }
        let response = request
            .call()
            .map_err(|error| TransportError(error.to_string()))?;
        let info = file_info(&response);
        Ok(StreamResponse {
            info,
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

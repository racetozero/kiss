//! The HTTP client of kiss: `reqwest` over `rustls`, with the proxies and the certificates of the
//! system. HTTP and TLS are Rust; the ciphers come from `aws-lc`.

pub use reqwest::{
    Body, Client, ClientBuilder, Error, IntoUrl, Method, Request, RequestBuilder, Response, Result,
    StatusCode, Upgraded, Url, Version,
    header::{self, HeaderMap, HeaderName, HeaderValue},
    redirect,
};

use hyper_util::client::proxy::matcher::Matcher;
use reqwest::Certificate;
use std::sync::OnceLock;
use std::time::Duration;

/// Every client of kiss starts here.
///
/// macOS and Windows check each server certificate themselves, so nobody reads their whole list,
/// which takes 80 ms on macOS. `SSL_CERT_FILE` and `SSL_CERT_DIR` replace the certificates of the
/// system on every platform.
pub fn client() -> ClientBuilder {
    static ROOTS: OnceLock<Option<Vec<Certificate>>> = OnceLock::new();
    // Another provider of the program that embeds kiss stays.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let builder = Client::builder();
    match ROOTS.get_or_init(own_roots) {
        Some(roots) => builder.tls_certs_only(roots.iter().cloned()),
        None => builder,
    }
}

/// The certificates to trust, or `None` when the system checks the servers.
fn own_roots() -> Option<Vec<Certificate>> {
    let named = ["SSL_CERT_FILE", "SSL_CERT_DIR"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if cfg!(any(target_os = "macos", windows)) && !named {
        return None;
    }
    let mut found = rustls_native_certs::load_native_certs().certs;
    // One that `rustls` cannot read would fail the whole client.
    found.retain(|certificate| {
        rustls::RootCertStore::empty()
            .add(certificate.clone())
            .is_ok()
    });
    if found.is_empty() {
        // Mozilla's list serves only when there is none at all, as in a small container.
        found = webpki_root_certs::TLS_SERVER_ROOT_CERTS.to_vec();
    }
    Some(
        found
            .iter()
            .filter_map(|certificate| Certificate::from_der(certificate).ok())
            .collect(),
    )
}

/// Whether a proxy serves `url`. Then the proxy looks up its host, not this computer.
pub fn uses_proxy(url: &Url) -> bool {
    static PROXIES: OnceLock<Matcher> = OnceLock::new();
    url.as_str().parse().is_ok_and(|url| {
        PROXIES
            .get_or_init(Matcher::from_system)
            .intercept(&url)
            .is_some()
    })
}

/// Opens a connection to the origin of `url`, so that the next request skips the handshakes. A
/// failure is not reported: the request will meet it again.
pub async fn warm(client: &Client, mut url: Url) {
    url.set_path("/");
    url.set_query(None);
    let request = client.head(url).timeout(Duration::from_secs(10));
    if let Ok(response) = request.send().await {
        // Reading to the end gives the connection back.
        let _ = response.bytes().await;
    }
}

//! The HTTP client of kiss.
//!
//! It has the shape of `reqwest`, of which kiss uses about thirty functions, but libcurl does the
//! work: TLS, HTTP/2 and proxies stay in a library that the system keeps up to date, the program
//! does not carry them, and nothing loads before the first request. A request runs in the task that
//! waits for it. [`upgrade`](Response::upgrade) gives the raw connection to a WebSocket library.
//!
//! - `curl` has the functions of libcurl and all `unsafe` code but the system calls in `wait` and
//!   `system`.
//! - `wait` connects its sockets with Tokio.
//! - `route`, `system` and `roots` decide the proxy and the trusted certificates.

mod client;
mod curl;
mod error;
mod request;
mod response;
mod roots;
mod route;
mod system;
mod wait;

pub use client::{Client, ClientBuilder, IntoUrl};
pub use error::Error;
pub use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Version, header};
pub use request::{Body, Request, RequestBuilder};
pub use response::{Response, Upgraded};
pub use url::Url;

pub type Result<T, E = Error> = std::result::Result<T, E>;

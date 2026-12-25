//! Which proxy serves a URL, by the rules of hyper-util's `Matcher`, which reqwest uses.

use std::net::IpAddr;
use url::{Host, Url};

pub(crate) struct Route {
    http: String,
    https: String,
    domains: Vec<String>,
    networks: Vec<(IpAddr, u8)>,
    /// A CGI program must not take a proxy from a request header, nor from anywhere else.
    cgi: bool,
}

/// The proxy with its scheme, or nothing when the scheme is not one of a proxy.
fn proxy_url(text: &str) -> String {
    let text = text.trim();
    match text.split_once("://") {
        Some(("http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h", _)) => text.into(),
        Some(_) => String::new(),
        None if text.is_empty() => String::new(),
        None => format!("http://{text}"),
    }
}

fn network(text: &str) -> Option<(IpAddr, u8)> {
    let (address, prefix) = match text.split_once('/') {
        Some((address, prefix)) => (address, Some(prefix)),
        None => (text, None),
    };
    let address: IpAddr = address.parse().ok()?;
    let longest = if address.is_ipv4() { 32 } else { 128 };
    let prefix = prefix.map_or(Some(longest), |prefix| prefix.parse().ok())?;
    (prefix <= longest).then_some((address, prefix))
}

fn holds((network, prefix): (IpAddr, u8), address: IpAddr) -> bool {
    match (network, address) {
        (IpAddr::V4(network), IpAddr::V4(address)) => {
            (network.to_bits() ^ address.to_bits())
                .checked_shr(32 - u32::from(prefix))
                .unwrap_or(0)
                == 0
        }
        (IpAddr::V6(network), IpAddr::V6(address)) => {
            (network.to_bits() ^ address.to_bits())
                .checked_shr(128 - u32::from(prefix))
                .unwrap_or(0)
                == 0
        }
        _ => false,
    }
}

impl Route {
    pub fn from_env() -> Self {
        let first = |names: [&str; 2]| {
            names
                .iter()
                .find_map(|name| std::env::var(name).ok())
                .unwrap_or_default()
        };
        let cgi = std::env::var_os("REQUEST_METHOD").is_some();
        let mut route = Self {
            http: String::new(),
            https: String::new(),
            domains: Vec::new(),
            networks: Vec::new(),
            cgi,
        };
        if cgi {
            return route;
        }
        let all = proxy_url(&first(["ALL_PROXY", "all_proxy"]));
        let or_all = |proxy: String| if proxy.is_empty() { all.clone() } else { proxy };
        route.http = or_all(proxy_url(&first(["HTTP_PROXY", "http_proxy"])));
        route.https = or_all(proxy_url(&first(["HTTPS_PROXY", "https_proxy"])));
        for item in first(["NO_PROXY", "no_proxy"]).split(',').map(str::trim) {
            match network(item) {
                Some(network) => route.networks.push(network),
                None if item.is_empty() => {}
                None => route.domains.push(item.to_ascii_lowercase()),
            }
        }
        route
    }

    /// Whether `NO_PROXY` exempts a host: by address, by name, by parent domain, or with `*`.
    fn skips(&self, host: Host<&str>) -> bool {
        let address = match host {
            Host::Ipv4(address) => IpAddr::V4(address),
            Host::Ipv6(address) => IpAddr::V6(address),
            Host::Domain(host) => {
                let host = host.to_ascii_lowercase();
                return self.domains.iter().any(|domain| {
                    let domain = domain.strip_prefix('.').unwrap_or(domain);
                    domain == "*"
                        || host
                            .strip_suffix(domain)
                            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
                });
            }
        };
        self.networks.iter().any(|network| holds(*network, address))
            || self.domains.iter().any(|domain| domain == "*")
    }

    /// The proxy for `url`, or an empty text to connect directly.
    pub fn proxy_for(&self, url: &Url) -> String {
        let secure = matches!(url.scheme(), "https" | "wss");
        let proxy = if secure { &self.https } else { &self.http };
        if self.cgi || url.host().is_none_or(|host| self.skips(host)) {
            return String::new();
        }
        if proxy.is_empty() {
            proxy_url(crate::system::proxy(secure))
        } else {
            proxy.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(no_proxy: &[&str]) -> Route {
        Route {
            http: "http://proxy:1".into(),
            https: "http://proxy:2".into(),
            domains: no_proxy
                .iter()
                .filter(|item| network(item).is_none())
                .map(|item| item.to_string())
                .collect(),
            networks: no_proxy.iter().filter_map(|item| network(item)).collect(),
            cgi: false,
        }
    }

    #[test]
    fn a_scheme_that_is_no_proxy_counts_as_none() {
        assert_eq!(proxy_url(" host:80 "), "http://host:80");
        assert_eq!(proxy_url("socks5h://host"), "socks5h://host");
        assert_eq!(proxy_url("ftp://host"), "");
        assert_eq!(proxy_url(""), "");
    }

    #[test]
    fn hosts_are_exempt_by_name_parent_address_and_network() {
        let route = route(&[
            "example.com",
            ".internal",
            "10.0.0.0/8",
            "::1",
            "0.0.0.0/33",
        ]);
        let proxy = |url: &str| route.proxy_for(&Url::parse(url).unwrap());
        assert_eq!(proxy("https://example.com/"), "");
        assert_eq!(proxy("https://a.EXAMPLE.com/"), "");
        assert_eq!(proxy("http://internal/"), "");
        assert_eq!(proxy("http://10.2.3.4/"), "");
        assert_eq!(proxy("http://[::1]:80/"), "");
        assert_eq!(proxy("https://notexample.com/"), "http://proxy:2");
        assert_eq!(proxy("http://11.0.0.1/"), "http://proxy:1");
    }

    #[test]
    fn a_star_exempts_everything() {
        let route = route(&["*"]);
        assert_eq!(
            route.proxy_for(&Url::parse("https://example.com").unwrap()),
            ""
        );
        assert_eq!(route.proxy_for(&Url::parse("http://1.2.3.4").unwrap()), "");
    }
}

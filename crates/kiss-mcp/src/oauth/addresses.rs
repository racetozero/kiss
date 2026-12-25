//! Which hosts a sign-in may contact.
//!
//! A server's metadata names other URLs, and a hostile server could name one inside the user's
//! network. So private, loopback and link-local addresses are refused, unless the server itself is
//! at such an address.

use anyhow::{Context as _, Result, bail};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use url::{Host, Url};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddressClass {
    Public,
    Loopback,
    Private,
    /// Link-local, multicast, reserved: never allowed.
    Blocked,
}

impl AddressClass {
    fn of(address: IpAddr) -> Self {
        match address {
            IpAddr::V4(address) => Self::of_v4(address),
            IpAddr::V6(address) => Self::of_v6(address),
        }
    }

    fn of_v4(address: Ipv4Addr) -> Self {
        let [a, b, ..] = address.octets();
        if address.is_loopback() {
            Self::Loopback
        } else if address.is_private() || (a == 100 && (64..=127).contains(&b)) {
            Self::Private
        } else if a == 0
            || address.is_link_local()
            || address.is_broadcast()
            || address.is_multicast()
            || (a == 198 && matches!(b, 18 | 19))
        {
            Self::Blocked
        } else {
            Self::Public
        }
    }

    fn of_v6(address: Ipv6Addr) -> Self {
        let embedded = |high: u16, low: u16| {
            Self::of_v4(Ipv4Addr::from(u32::from(high) << 16 | u32::from(low)))
        };
        // Forms that carry an IPv4 address count as that address.
        match address.segments() {
            [0, 0, 0, 0, 0, 0, 0, 1] => Self::Loopback,
            [0, 0, 0, 0, 0, 0, 0, 0] => Self::Blocked,
            [0, 0, 0, 0, 0, 0 | 0xffff, high, low]
            | [0x64, 0xff9b, 0, 0, 0, 0, high, low]
            | [0x2002, high, low, ..] => embedded(high, low),
            // Teredo and local NAT64 carry an address that only the network knows.
            [0x2001, 0, ..] | [0x64, 0xff9b, 1, ..] => Self::Blocked,
            _ if address.is_unique_local() => Self::Private,
            _ if address.is_multicast() || address.is_unicast_link_local() => Self::Blocked,
            _ => Self::Public,
        }
    }

    /// Whether a sign-in to a server of the class `own` may use such an address.
    fn is_allowed_for(self, own: Self) -> bool {
        self == Self::Public || self != Self::Blocked && self == own
    }
}

fn address_of(url: &Url) -> Option<IpAddr> {
    match url.host()? {
        Host::Ipv4(address) => Some(address.into()),
        Host::Ipv6(address) => Some(address.into()),
        Host::Domain(_) => None,
    }
}

/// The name of a host in lower case, without the dot of a full name.
fn name_of(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn is_loopback(url: &Url) -> bool {
    match address_of(url) {
        Some(address) => address.is_loopback(),
        None => {
            let name = name_of(url);
            name == "localhost" || name.ends_with(".localhost")
        }
    }
}

/// Whether metadata of the server at `base` may name `url`. `allow_private` is for an authorization
/// server at the same origin.
pub(super) fn may_name(base: &Url, url: &Url, allow_private: bool) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let is_outside = match address_of(url).map(AddressClass::of) {
        Some(class) => {
            class == AddressClass::Public || allow_private && class == AddressClass::Private
        }
        None => {
            !is_loopback(url)
                && !matches!(
                    name_of(url).as_str(),
                    "metadata" | "metadata.google.internal" | "metadata.azure.internal"
                )
        }
    };
    is_outside || is_loopback(base) && is_loopback(url)
}

/// Looks up the host of `url` and keeps the addresses that a request for the server at `base` may
/// use. `None` means that there is nothing to look up: the host is an address, or `proxied` says that
/// a proxy asks for it.
pub(super) async fn check(base: &Url, url: &Url, proxied: bool) -> Result<Option<Vec<SocketAddr>>> {
    let own = match address_of(base) {
        Some(address) => AddressClass::of(address),
        None if is_loopback(base) => AddressClass::Loopback,
        None => AddressClass::Public,
    };
    if let Some(address) = address_of(url) {
        if url.host() != base.host() && !AddressClass::of(address).is_allowed_for(own) {
            bail!("OAuth request to `{url}` rejected: address not allowed for this resource")
        }
        return Ok(None);
    }
    if proxied {
        return Ok(None);
    }
    let failed = || format!("error sending request for url ({url})");
    let host = url.host_str().with_context(failed)?;
    let port = url.port_or_known_default().unwrap_or(0);
    let mut addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .context("client error (Connect): dns error")
        .with_context(failed)?
        .collect();
    addresses.retain(|address| AddressClass::of(address.ip()).is_allowed_for(own));
    if addresses.is_empty() {
        return Err(anyhow::anyhow!(
            "client error (Connect): dns error: no address of `{}` is allowed for OAuth requests from this resource",
            name_of(url)
        ))
        .with_context(failed);
    }
    Ok(Some(addresses))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_inside_a_network_are_told_apart_from_public_ones() {
        for (address, class) in [
            ("8.8.8.8", AddressClass::Public),
            ("172.32.0.1", AddressClass::Public),
            ("2606:4700::1111", AddressClass::Public),
            ("127.0.0.2", AddressClass::Loopback),
            ("::1", AddressClass::Loopback),
            ("2002:7f00:1::", AddressClass::Loopback),
            ("10.1.2.3", AddressClass::Private),
            ("100.64.0.1", AddressClass::Private),
            ("fd00::1", AddressClass::Private),
            ("::ffff:10.0.0.1", AddressClass::Private),
            ("169.254.169.254", AddressClass::Blocked),
            ("0.0.0.0", AddressClass::Blocked),
            ("fe80::1", AddressClass::Blocked),
            ("::", AddressClass::Blocked),
            ("::169.254.169.254", AddressClass::Blocked),
            ("64:ff9b::a9fe:a9fe", AddressClass::Blocked),
            ("64:ff9b:1::1", AddressClass::Blocked),
            ("2001:0:4136:e378::1", AddressClass::Blocked),
        ] {
            assert_eq!(
                AddressClass::of(address.parse().unwrap()),
                class,
                "{address}"
            );
        }
    }

    #[test]
    fn metadata_may_not_name_a_host_inside_the_network() {
        let url = |text: &str| Url::parse(text).unwrap();
        let base = url("https://mcp.example.com/mcp");
        assert!(may_name(&base, &url("https://auth.example.com/"), false));
        assert!(!may_name(&base, &url("file:///etc/passwd"), false));
        assert!(!may_name(&base, &url("http://localhost:1/"), false));
        assert!(!may_name(
            &base,
            &url("http://metadata.google.internal./"),
            true
        ));
        assert!(!may_name(&base, &url("http://10.0.0.1/"), false));
        assert!(may_name(&base, &url("http://10.0.0.1/"), true));
        assert!(!may_name(&base, &url("http://169.254.169.254/"), true));
        let local = url("http://127.0.0.1:1/");
        assert!(may_name(&local, &url("http://localhost:2/"), false));
    }

    #[tokio::test]
    async fn a_name_that_leads_inside_the_network_is_refused() {
        let url = |text: &str| Url::parse(text).unwrap();
        let public = url("https://mcp.example.com/mcp");
        let inside = url("http://localhost:7/token");
        let error = check(&public, &inside, false).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("no address of `localhost` is allowed"),
            "{error:#}"
        );
        assert!(
            check(&public, &url("http://10.0.0.1/"), false)
                .await
                .is_err()
        );
        assert!(check(&public, &inside, true).await.unwrap().is_none());
        let addresses = check(&url("http://localhost/mcp"), &inside, false).await;
        assert!(!addresses.unwrap().unwrap().is_empty());
    }
}

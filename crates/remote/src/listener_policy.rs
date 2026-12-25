// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeSet,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use axum::http::{HeaderMap, header};

/// An explicitly selected RFC 1918 listener and exact list of expected IPv4 peers.
/// The public constructor validates addressing only. Starting checks local ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateNetwork {
    address: Ipv4Addr,
    peers: BTreeSet<Ipv4Addr>,
}

impl PrivateNetwork {
    pub fn new(address: Ipv4Addr, peers: impl IntoIterator<Item = Ipv4Addr>) -> io::Result<Self> {
        if !address.is_private() {
            return Err(invalid(
                "Enter a private IPv4 address assigned to this computer.",
            ));
        }
        let mut allowed = BTreeSet::new();
        for peer in peers {
            if !peer.is_private() {
                return Err(invalid(
                    "Every allowed client must have a private IPv4 address.",
                ));
            }
            allowed.insert(peer);
            if allowed.len() > crate::MAX_CONNECTIONS {
                return Err(invalid("At most 16 client IPv4 addresses may be allowed."));
            }
        }
        if allowed.is_empty() {
            return Err(invalid("Enter at least one allowed client IPv4 address."));
        }
        Ok(Self {
            address,
            peers: allowed,
        })
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[derive(Clone)]
pub(crate) enum ListenerPolicy {
    Loopback,
    Private(PrivateNetwork),
}

impl ListenerPolicy {
    pub(crate) fn bind_address(&self) -> io::Result<Ipv4Addr> {
        match self {
            Self::Loopback => Ok(Ipv4Addr::LOCALHOST),
            Self::Private(network) => {
                if crate::local_address::contains(network.address)? {
                    Ok(network.address)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::AddrNotAvailable,
                        "That IPv4 address is not assigned to an active local interface.",
                    ))
                }
            }
        }
    }

    pub(crate) fn is_private(&self) -> bool {
        matches!(self, Self::Private(_))
    }

    fn allows_peer(&self, peer: IpAddr) -> bool {
        match (self, peer) {
            (Self::Loopback, IpAddr::V4(peer)) => peer.is_loopback(),
            (Self::Private(network), IpAddr::V4(peer)) => network.peers.contains(&peer),
            _ => false,
        }
    }

    pub(crate) fn allows_request(
        &self,
        bound: SocketAddr,
        peer: IpAddr,
        websocket: bool,
        headers: &HeaderMap,
    ) -> bool {
        if !self.allows_peer(peer) {
            return false;
        }
        let mut hosts = headers.get_all(header::HOST).iter();
        let Some(host) = hosts.next().and_then(|value| value.to_str().ok()) else {
            return false;
        };
        if hosts.next().is_some() {
            return false;
        }
        let numeric = bound.to_string();
        let localhost = !self.is_private() && host == format!("localhost:{}", bound.port());
        // Browsers omit the default HTTP port when serializing an origin.
        let default_port = bound.port() == 80
            && (host == bound.ip().to_string() || (!self.is_private() && host == "localhost"));
        if host != numeric && !localhost && !default_port {
            return false;
        }
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let Some(origin) = origins.next() else {
            return !websocket || !self.is_private();
        };
        let origin_host = if bound.port() == 80 {
            host.strip_suffix(":80").unwrap_or(host)
        } else {
            host
        };
        origins.next().is_none() && origin.as_bytes() == format!("http://{origin_host}").as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(header::HOST, host.parse().unwrap());
        if let Some(origin) = origin {
            map.insert(header::ORIGIN, origin.parse().unwrap());
        }
        map
    }

    #[test]
    fn private_requires_rfc1918_bind_and_peer_addresses() {
        let host = Ipv4Addr::new(192, 168, 12, 4);
        let peer = Ipv4Addr::new(10, 20, 30, 40);
        for rejected in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            Ipv4Addr::new(169, 254, 2, 30),
            Ipv4Addr::new(100, 64, 20, 1),
            Ipv4Addr::new(203, 0, 113, 80),
        ] {
            assert!(PrivateNetwork::new(rejected, [peer]).is_err());
            assert!(PrivateNetwork::new(host, [rejected]).is_err());
        }
        assert!(PrivateNetwork::new(host, []).is_err());
        assert!(PrivateNetwork::new(host, (1..=17).map(|n| Ipv4Addr::new(10, 0, 0, n))).is_err());
        assert!(PrivateNetwork::new(host, [peer]).is_ok());
    }

    #[test]
    fn private_uses_socket_peer_and_only_numeric_same_origin() {
        let host = Ipv4Addr::new(192, 168, 1, 4);
        let peer = Ipv4Addr::new(192, 168, 1, 7);
        let bound = SocketAddr::from((host, 7788));
        let private = ListenerPolicy::Private(PrivateNetwork::new(host, [peer]).unwrap());
        let expected = headers("192.168.1.4:7788", Some("http://192.168.1.4:7788"));
        assert!(private.allows_request(bound, peer.into(), true, &expected));
        let mut forwarded = expected.clone();
        forwarded.insert("x-forwarded-for", "192.168.1.7".parse().unwrap());
        assert!(!private.allows_request(
            bound,
            Ipv4Addr::new(192, 168, 1, 8).into(),
            true,
            &forwarded
        ));
        assert!(!private.allows_request(bound, Ipv4Addr::LOCALHOST.into(), true, &expected));

        for bad in [
            headers("127.0.0.1:7788", Some("http://127.0.0.1:7788")),
            headers("localhost:7788", Some("http://localhost:7788")),
            headers("unknown.invalid:7788", Some("http://unknown.invalid:7788")),
            headers("192.168.1.4:7788", Some("http://unknown.invalid:7788")),
            headers("192.168.1.4:7788", Some("https://192.168.1.4:7788")),
            headers("192.168.1.4:7788", Some("null")),
            headers("192.168.1.4:7788", None),
        ] {
            assert!(!private.allows_request(bound, peer.into(), true, &bad));
        }
        let mut duplicate = expected;
        duplicate.append(header::ORIGIN, "http://192.168.1.4:7788".parse().unwrap());
        assert!(!private.allows_request(bound, peer.into(), true, &duplicate));
        assert!(private.allows_request(
            bound,
            peer.into(),
            false,
            &headers("192.168.1.4:7788", None)
        ));
        assert!(private.allows_request(
            (host, 80).into(),
            peer.into(),
            true,
            &headers("192.168.1.4", Some("http://192.168.1.4"))
        ));
    }

    #[test]
    fn loopback_supports_localhost_and_fixed_usb_forward() {
        let bound = SocketAddr::from((Ipv4Addr::LOCALHOST, 7788));
        let local = Ipv4Addr::LOCALHOST.into();
        let policy = ListenerPolicy::Loopback;
        assert!(policy.allows_request(bound, local, true, &headers("127.0.0.1:7788", None)));
        assert!(policy.allows_request(
            bound,
            local,
            true,
            &headers("localhost:7788", Some("http://localhost:7788"))
        ));
        assert!(!policy.allows_request(
            bound,
            local,
            true,
            &headers("localhost:7788", Some("http://127.0.0.1:7788"))
        ));
        let mut duplicate = headers("localhost:7788", None);
        duplicate.append(header::HOST, "localhost:7788".parse().unwrap());
        assert!(!policy.allows_request(bound, local, true, &duplicate));
    }
}

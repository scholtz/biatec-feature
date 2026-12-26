//! Which addresses may get messages. People of any organization choose them, and the control
//! plane can reach more than the public internet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};

use crate::auth::OPERATOR;

const LONGEST: usize = 2000;

/// `private` allows private networks, and addresses without TLS, for the organization of the
/// operator. The others may belong to anybody.
#[derive(Debug, Clone, Copy, Default)]
pub struct Targets {
    pub private: bool,
}

impl Targets {
    pub fn allows_private(self, organization: &str) -> bool {
        self.private && organization == OPERATOR
    }

    /// `None` when messages may not go there. The address of a name is checked only when it is
    /// used, see `Public`.
    pub fn check(self, organization: &str, url: &str) -> Option<Url> {
        let private = self.allows_private(organization);
        let url = Url::parse(url).ok().filter(|_| url.len() <= LONGEST)?;
        let host = url.host_str()?;
        // The parser has already replaced all other ways to write an address.
        let number = host.trim_matches(['[', ']']).parse::<IpAddr>().ok();
        let place = private || number.is_none_or(is_public);
        let scheme = url.scheme() == "https" || (private && url.scheme() == "http");
        let nobody = url.username().is_empty() && url.password().is_none();
        (place && scheme && nobody).then_some(url)
    }
}

/// Finds only public addresses. The connection uses exactly what this returns, so a name cannot
/// get another address after the check.
pub struct Public;

#[derive(Debug, thiserror::Error)]
#[error("the name is unknown, or has no public address")]
pub struct NotPublic;

impl Resolve for Public {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            // The same error for a name that does not exist: the difference would tell which
            // names there are in the network of the control plane.
            let found = tokio::net::lookup_host((name.as_str(), 0)).await;
            Ok(only_public(found.map_err(|_| NotPublic)?.collect())?)
        })
    }
}

fn only_public(found: Vec<SocketAddr>) -> Result<Addrs, NotPublic> {
    let public: Vec<_> = found.into_iter().filter(|at| is_public(at.ip())).collect();
    if public.is_empty() { Err(NotPublic) } else { Ok(Box::new(public.into_iter())) }
}

fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => is_public_v4(address),
        IpAddr::V6(address) => is_public_v6(address),
    }
}

/// Everything except for the special ranges of the IANA.
fn is_public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    let special = match a {
        0 | 10 | 127 | 224.. => true,
        100 => (64..128).contains(&b),
        169 => b == 254,
        172 => (16..32).contains(&b),
        192 => matches!((b, c), (0, 0 | 2) | (88, 99) | (168, _)),
        198 => matches!((b, c), (18 | 19, _) | (51, 100)),
        203 => (b, c) == (0, 113),
        // Every virtual machine in Azure reaches services of its host here.
        168 => address == Ipv4Addr::new(168, 63, 129, 16),
        _ => false,
    };
    !special
}

/// Only what is given to somebody, without the ranges that lead to other addresses.
fn is_public_v6(address: Ipv6Addr) -> bool {
    let [a, b, c, d, e, f, g, h] = address.segments();
    match (a, b) {
        // The address behind it in a network without IPv4.
        (0x64, 0xff9b) if (c, d, e, f) == (0, 0, 0, 0) => {
            let ([g, h], [i, j]) = (g.to_be_bytes(), h.to_be_bytes());
            is_public_v4(Ipv4Addr::new(g, h, i, j))
        }
        (0x2001, 0..0x200 | 0xdb8) | (0x2002, _) => false,
        (0x3fff, 0..0x1000) => false,
        _ => (0x2000..0x4000).contains(&a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_public_internet_is_allowed() {
        for url in [
            "https://example.com/hook?token=1",
            "https://example.com:8443",
            "https://8.8.8.8/",
            "https://[2606:4700::1111]/",
            "https://[64:ff9b::8.8.8.8]/",
        ] {
            assert!(Targets::default().check(OPERATOR, url).is_some(), "{url}");
        }
        for url in [
            "http://example.com/",
            "ftp://example.com/",
            "example.com",
            "https://",
            "https://user@example.com/",
            "https://:password@example.com/",
            "https://127.0.0.1/",
            "https://127.0.0.1./",
            "https://2130706433/",
            "https://0x7f.1/",
            "https://0177.0.0.1/",
            "https://%31%32%37.0.0.1/",
            "https://0.0.0.0/",
            "https://10.1.2.3/",
            "https://100.64.0.1/",
            "https://168.63.129.16/",
            "https://169.254.169.254/",
            "https://172.31.0.1/",
            "https://192.0.0.1/",
            "https://192.168.1.1/",
            "https://198.18.0.1/",
            "https://224.0.0.1/",
            "https://255.255.255.255/",
            "https://[::]/",
            "https://[::1]/",
            "https://[::ffff:10.0.0.1]/",
            "https://[::10.0.0.1]/",
            "https://[64:ff9b::10.0.0.1]/",
            "https://[64:ff9b:1::1]/",
            "https://[2001:db8::1]/",
            "https://[2001::1]/",
            "https://[2002:a00:1::]/",
            "https://[fc00::1]/",
            "https://[fe80::1]/",
            "https://[fd00:ec2::254]/",
            "https://[ff02::1]/",
        ] {
            assert!(Targets::default().check(OPERATOR, url).is_none(), "{url}");
        }
        let long = format!("https://example.com/{}", "x".repeat(LONGEST));
        assert!(Targets::default().check(OPERATOR, &long).is_none());
    }

    #[test]
    fn the_operator_can_allow_their_own_network() {
        let own = Targets { private: true };
        assert!(own.check(OPERATOR, "http://receiver:8080/").is_some());
        assert!(own.check(OPERATOR, "https://10.1.2.3/").is_some());
        assert!(own.check("acme", "http://receiver:8080/").is_none());
        assert!(own.check("acme", "https://10.1.2.3/").is_none());
        assert!(own.check(OPERATOR, "ftp://receiver/").is_none());
        assert!(own.check(OPERATOR, "http://user:password@receiver/").is_none());
    }

    #[test]
    fn private_addresses_of_a_name_are_left_out() {
        let at = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 0);
        let found = only_public(vec![at("10.0.0.1"), at("8.8.8.8"), at("::1")]).unwrap();
        assert_eq!(found.collect::<Vec<_>>(), [at("8.8.8.8")]);
        assert!(only_public(vec![at("10.0.0.1")]).is_err());
    }
}

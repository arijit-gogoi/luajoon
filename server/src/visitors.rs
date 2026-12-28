//! Who a request comes from, and how much each address can take up at once. How many
//! requests it can send is in `web.rs`, because Rama counts those.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard};

/// Some addresses, such as `10.0.0.0/8`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Network {
    first: IpAddr,
    bits: u32,
}

/// The address as a number, and how many bits it has.
fn number(address: IpAddr) -> (u128, u32) {
    match address {
        IpAddr::V4(a) => (u32::from(a).into(), 32),
        IpAddr::V6(a) => (a.into(), 128),
    }
}

impl Network {
    /// Reads one address, or a network such as `10.0.0.0/8`.
    pub fn read(text: &str) -> Option<Network> {
        let (address, bits) = match text.split_once('/') {
            Some((address, bits)) => (address, Some(bits.parse().ok()?)),
            None => (text, None),
        };
        let first: IpAddr = address.parse().ok()?;
        let all = number(first).1;
        let bits = bits.unwrap_or(all);
        (bits <= all).then_some(Network { first, bits })
    }

    fn has(&self, address: IpAddr) -> bool {
        let ((first, all), (other, others)) = (number(self.first), number(address));
        // A shift by every bit there is would be a mistake.
        all == others && (self.bits == 0 || (first ^ other) >> (all - self.bits) == 0)
    }
}

/// An address in `X-Forwarded-For`, which some servers write with a port.
fn read_address(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    let alone = || text.strip_prefix('[')?.strip_suffix(']')?.parse().ok().map(IpAddr::V6);
    let with_port = || text.parse::<std::net::SocketAddr>().ok().map(|a| a.ip());
    text.parse().ok().or_else(alone).or_else(with_port).map(|a| a.to_canonical())
}

/// Whether an address is of a server in front of this one.
pub fn is_proxy(address: IpAddr, proxies: &[Network]) -> bool {
    proxies.iter().any(|p| p.has(address.to_canonical()))
}

/// The visitor's address. A server that we trust adds the address that it got the request
/// from at the end of `X-Forwarded-For`. What is before that can be made up, unless that is
/// the address of another one that we trust.
pub fn find(peer: IpAddr, forwarded: &str, proxies: &[Network]) -> IpAddr {
    let mut found = peer.to_canonical();
    let mut before = forwarded.rsplit(',');
    while is_proxy(found, proxies) {
        let Some(next) = before.next().and_then(read_address) else { break };
        found = next;
    }
    found
}

/// Whether the visitor came over https to a server in front, which says so in
/// `X-Forwarded-Proto`. We believe the servers named, and any on this computer.
pub fn is_https(peer: IpAddr, said: &str, proxies: &[Network]) -> bool {
    let trusted = peer.to_canonical().is_loopback() || is_proxy(peer, proxies);
    // With several servers in front, the first is the one that the visitor asked.
    trusted && said.split(',').next().is_some_and(|s| s.trim().eq_ignore_ascii_case("https"))
}

/// What to count for an address. Someone with IPv6 has at least 2^64 addresses, which
/// begin alike.
pub fn group(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(a) => Ipv6Addr::from_bits(a.to_bits() & !u128::from(u64::MAX)).into(),
        address => address,
    }
}

/// How many places each address takes up.
pub struct Places {
    taken: Mutex<HashMap<IpAddr, usize>>,
    /// The most for one address.
    limit: usize,
}

/// One place, until this is dropped.
pub struct Place {
    all: Arc<Places>,
    group: IpAddr,
}

impl Places {
    pub fn new(limit: usize) -> Arc<Places> {
        Arc::new(Places { taken: Mutex::default(), limit })
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.taken.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// None if the address has as many as it can.
    pub fn take(self: &Arc<Places>, address: IpAddr) -> Option<Place> {
        let group = group(address);
        let mut taken = self.lock();
        let count = taken.entry(group).or_default();
        if *count >= self.limit {
            return None;
        }
        *count += 1;
        Some(Place { all: self.clone(), group })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut taken = self.all.lock();
        if let Some(count) = taken.get_mut(&self.group) {
            *count -= 1;
            if *count == 0 {
                taken.remove(&self.group);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().expect("an address")
    }

    #[test]
    fn reads_networks() {
        let has = |network, address| Network::read(network).expect("a network").has(ip(address));
        assert!(has("10.0.0.0/8", "10.200.0.1"));
        assert!(!has("10.0.0.0/8", "11.0.0.1"));
        assert!(has("127.0.0.1", "127.0.0.1"));
        assert!(!has("127.0.0.1", "127.0.0.2"));
        assert!(has("0.0.0.0/0", "1.2.3.4"));
        assert!(!has("0.0.0.0/0", "::1"));
        assert!(has("::/0", "::1"));
        assert!(has("2400:cb00::/32", "2400:cb00:1::1"));
        assert!(!has("2400:cb00::/32", "2400:cb01::1"));
        for wrong in ["", "a", "10.0.0.0/33", "10.0.0.0/", "10.0.0.0/-1", "::/129", "10.0.0/8"] {
            assert_eq!(Network::read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn finds_the_visitor() {
        let proxies = [Network::read("127.0.0.1"), Network::read("10.0.0.0/8")].map(|n| n.expect("a network"));
        for (peer, forwarded, visitor) in [
            ("127.0.0.1", "1.2.3.4", "1.2.3.4"),
            ("::ffff:127.0.0.1", "1.2.3.4", "1.2.3.4"),
            // Not from a server that we trust.
            ("5.6.7.8", "1.2.3.4", "5.6.7.8"),
            // The visitor has made up the first one.
            ("127.0.0.1", "9.9.9.9, 1.2.3.4", "1.2.3.4"),
            ("127.0.0.1", "9.9.9.9,1.2.3.4, 10.0.0.7", "1.2.3.4"),
            ("127.0.0.1", "", "127.0.0.1"),
            ("127.0.0.1", "1.2.3.4, unknown", "127.0.0.1"),
            ("127.0.0.1", "1.2.3.4:5678", "1.2.3.4"),
            ("127.0.0.1", "[2001:db8::1]:5678", "2001:db8::1"),
            ("127.0.0.1", "[2001:db8::1]", "2001:db8::1"),
            ("127.0.0.1", "2001:db8::1", "2001:db8::1"),
        ] {
            assert_eq!(find(ip(peer), forwarded, &proxies), ip(visitor), "{peer} {forwarded}");
        }
    }

    #[test]
    fn believes_who_says_https() {
        let proxies = [Network::read("10.0.0.0/8").expect("a network")];
        for (peer, said, https) in [
            ("127.0.0.1", "https", true),
            ("::1", "HTTPS", true),
            ("::ffff:10.0.0.7", "https, http", true),
            ("10.0.0.7", "http", false),
            ("10.0.0.7", "http, https", false),
            ("10.0.0.7", "", false),
            // Not from a server that we trust.
            ("192.168.0.7", "https", false),
            ("5.6.7.8", "https", false),
        ] {
            assert_eq!(is_https(ip(peer), said, &proxies), https, "{peer} {said}");
        }
    }

    #[test]
    fn counts_places() {
        let places = Places::new(2);
        let first = places.take(ip("2001:db8::1")).expect("a place");
        let _second = places.take(ip("2001:db8::2:1")).expect("a place");
        assert!(places.take(ip("2001:db8::3")).is_none());
        let other = places.take(ip("2001:db8:0:1::1")).expect("a place");
        drop(first);
        assert!(places.take(ip("2001:db8::3")).is_some());
        drop(other);
        assert_eq!(places.lock().len(), 1);
    }
}

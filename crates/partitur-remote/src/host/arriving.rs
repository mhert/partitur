//! The places of the connections that are arriving: how many there are, and how many of them one
//! sender may hold.
//!
//! Anybody who can reach the host can take a place, before it is known who that is. So one sender
//! gets only a few, and the others stay free for everybody else. A sender is one IPv4 address, or
//! the first 64 bits of an IPv6 address, since whoever has one of those has all that begin like it.
//! Someone with many addresses can still take every place.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Whom a place is counted for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Sender {
    V4(Ipv4Addr),
    /// The first 64 bits of the address.
    V6(u64),
}

impl Sender {
    fn of(address: IpAddr) -> Self {
        // A socket for both kinds shows an IPv4 address inside of an IPv6 one.
        match address.to_canonical() {
            IpAddr::V4(address) => Self::V4(address),
            IpAddr::V6(address) => {
                let [a, b, c, d, ..] = address.segments();
                Self::V6([a, b, c, d].into_iter().fold(0, |network, part| {
                    network.wrapping_mul(0x1_0000).wrapping_add(part.into())
                }))
            }
        }
    }
}

/// The places among the arriving. Clones share them.
#[derive(Debug, Clone)]
pub(super) struct Places {
    all: usize,
    of_one_sender: usize,
    /// How many places each sender holds; one that holds none is not in it.
    held: Arc<Mutex<HashMap<Sender, usize>>>,
}

impl Places {
    /// `all` places, of which one sender may hold `of_one_sender`.
    pub(super) fn new(all: usize, of_one_sender: usize) -> Self {
        Self {
            all,
            of_one_sender,
            held: Arc::default(),
        }
    }

    /// A place for a connection from `address`, or `None` when there is none for it.
    pub(super) fn take(&self, address: IpAddr) -> Option<Place> {
        let sender = Sender::of(address);
        let mut held = self.held();
        if held.values().sum::<usize>() >= self.all {
            return None;
        }
        let own = held.get(&sender).copied().unwrap_or_default();
        if own >= self.of_one_sender {
            return None;
        }
        held.insert(sender, own + 1);
        Some(Place {
            places: self.clone(),
            sender,
        })
    }

    /// Who holds how many, also after a holder of the lock panicked: each change is whole.
    fn held(&self) -> MutexGuard<'_, HashMap<Sender, usize>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One place among the arriving. Dropping it makes room for another.
#[derive(Debug)]
pub(super) struct Place {
    places: Places,
    sender: Sender,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self.places.held();
        match held.get_mut(&self.sender) {
            Some(own) if *own > 1 => *own -= 1,
            _ => {
                held.remove(&self.sender);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn at(address: &str) -> IpAddr {
        address.parse().unwrap()
    }

    #[test]
    fn one_sender_gets_only_its_share() {
        let places = Places::new(5, 2);
        let first = places.take(at("192.0.2.1")).unwrap();
        let _second = places.take(at("192.0.2.1")).unwrap();

        assert!(places.take(at("192.0.2.1")).is_none());
        let _other = places.take(at("192.0.2.2")).unwrap();

        // One that is given back is free again, and only that one.
        drop(first);
        let _third = places.take(at("192.0.2.1")).unwrap();
        assert!(places.take(at("192.0.2.1")).is_none());
    }

    #[test]
    fn all_senders_together_get_no_more_than_all_places() {
        let places = Places::new(3, 2);
        let _held = [
            places.take(at("192.0.2.1")).unwrap(),
            places.take(at("192.0.2.1")).unwrap(),
        ];
        let last = places.take(at("192.0.2.2")).unwrap();

        assert!(places.take(at("192.0.2.3")).is_none());

        drop(last);
        assert!(places.take(at("192.0.2.3")).is_some());
    }

    #[test]
    fn whoever_holds_no_place_is_forgotten() {
        let places = Places::new(5, 2);
        let held = [places.take(at("192.0.2.1")), places.take(at("192.0.2.1"))];
        assert_eq!(places.held().len(), 1);

        drop(held);

        assert!(places.held().is_empty());
    }

    #[test]
    fn a_sender_is_an_ipv4_address_or_a_network_of_ipv6() {
        let same = |one, other| Sender::of(at(one)) == Sender::of(at(other));

        assert!(same("192.0.2.1", "::ffff:192.0.2.1"));
        assert!(!same("::ffff:192.0.2.1", "::ffff:192.0.2.2"));
        assert!(same("2001:db8:1:2::1", "2001:db8:1:2:ffff:ffff:ffff:ffff"));
        for other in [
            "2001:db8:1:3::1",
            "2001:db8:2:2::1",
            "2001:db9:1:2::1",
            "2002:db8:1:2::1",
        ] {
            assert!(!same("2001:db8:1:2::1", other), "{other}");
        }
    }
}

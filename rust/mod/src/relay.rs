// SPDX-License-Identifier: GPL-2.0-or-later
//! When two players' routers will not let them reach each other, their packets go through the server instead.
//!
//! Every other player is first tried directly. When nothing has come back from one of them WAIT after the first packet
//! to them, or when they already send through the server, packets to them go to the server, wrapped:
//!   MAGIC, the other player's address (4 bytes and the port, low byte first), the packet
//! and the server sends them on with the sender's address in its place. The game sees neither: to it, the packets come
//! and go as before. For testing: D3MP_RELAY=always sends everything through the server, and D3MP_RELAY=blocked drops
//! every packet between players that does not go through it, as a strict router would, so the switch can be seen.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::log;

pub const MAGIC: [u8; 4] = *b"D3R1";
pub const HEAD: usize = 10;
const WAIT: Duration = Duration::from_secs(3);
const MAX_PEERS: usize = 512;

struct Peer {
    first: Instant,
    heard: bool,
    relayed: bool,
}

/// By socket and the other player's address.
static PEERS: Mutex<Option<HashMap<(usize, SocketAddrV4), Peer>>> = Mutex::new(None);

fn setting() -> &'static str {
    static SETTING: OnceLock<String> = OnceLock::new();
    SETTING.get_or_init(|| std::env::var("D3MP_RELAY").unwrap_or_default())
}

fn always() -> bool {
    setting() == "always"
}

/// D3MP_RELAY=blocked: packets between players that do not go through the server are lost.
pub fn blocked() -> bool {
    setting() == "blocked"
}

fn with<T>(f: impl FnOnce(&mut HashMap<(usize, SocketAddrV4), Peer>) -> T) -> T {
    let mut all = PEERS.lock().unwrap();
    let all = all.get_or_insert_with(HashMap::new);
    if all.len() > MAX_PEERS {
        all.clear(); // (a new start for every player: the direct path is tried again)
    }
    f(all)
}

/// Whether a packet to this player goes through the server.
pub fn through_server(socket: usize, to: SocketAddrV4) -> bool {
    if always() {
        return true;
    }
    with(|all| {
        let p = all.entry((socket, to)).or_insert(Peer { first: Instant::now(), heard: false, relayed: false });
        if !p.relayed && !p.heard && p.first.elapsed() >= WAIT {
            p.relayed = true;
            log!("relay: no answer from {to}, through the server from now on");
        }
        p.relayed
    })
}

/// A packet came from this player, directly or through the server.
pub fn heard(socket: usize, from: SocketAddrV4, relayed: bool) {
    with(|all| {
        let p = all.entry((socket, from)).or_insert(Peer { first: Instant::now(), heard: false, relayed: false });
        if relayed && !p.relayed {
            p.relayed = true;
            log!("relay: {from} sends through the server, so we do too");
        }
        p.heard |= !relayed;
    })
}

pub fn forget(socket: usize) {
    with(|all| all.retain(|k, _| k.0 != socket));
}

fn put(out: &mut Vec<u8>, a: SocketAddrV4) {
    out.extend(a.ip().octets());
    out.extend(a.port().to_le_bytes());
}

pub fn wrap(to: SocketAddrV4, packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEAD + packet.len());
    out.extend(MAGIC);
    put(&mut out, to);
    out.extend(packet);
    out
}

/// A keep-alive: the server's way back to this socket stays open in the player's router.
pub fn keep_alive() -> Vec<u8> {
    wrap(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0), &[])
}

/// Who a packet from the server is from, and where the packet starts.
pub fn unwrap(b: &[u8]) -> Option<SocketAddrV4> {
    if b.len() < HEAD || b[..4] != MAGIC {
        return None;
    }
    let a = SocketAddrV4::new(Ipv4Addr::new(b[4], b[5], b[6], b[7]), u16::from_le_bytes([b[8], b[9]]));
    (a.port() != 0).then_some(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_and_unwrapped() {
        let a: SocketAddrV4 = "203.0.113.7:3074".parse().unwrap();
        let w = wrap(a, b"hi");
        assert_eq!((unwrap(&w), &w[HEAD..]), (Some(a), &b"hi"[..]));
        assert_eq!(unwrap(&keep_alive()), None);
        assert_eq!(unwrap(b"D3R1"), None);
    }

    #[test]
    fn direct_first() {
        let (a, b): (SocketAddrV4, SocketAddrV4) = ("203.0.113.7:3074".parse().unwrap(), "203.0.113.8:3074".parse().unwrap());
        assert!(!through_server(1, a));
        heard(1, a, false);
        with(|all| all.get_mut(&(1, a)).unwrap().first -= WAIT);
        assert!(!through_server(1, a), "it answered");
        assert!(!through_server(1, b));
        with(|all| all.get_mut(&(1, b)).unwrap().first -= WAIT);
        assert!(through_server(1, b), "no answer in time");
        heard(2, a, true);
        assert!(through_server(2, a), "it uses the server");
        forget(1);
        assert!(!through_server(1, b));
    }
}

//! UDP: tells a game its public address, introduces a joining player to a host, and passes packets between players
//! whose routers will not let them reach each other (the mod's relay.rs).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use tokio::net::UdpSocket;

use crate::flood::{Kind, Who};
use crate::lobby::Lobby;
use crate::log;

fn put(out: &mut Vec<u8>, a: SocketAddrV4) {
    out.extend(a.ip().octets());
    out.extend(a.port().to_le_bytes());
}

fn get(b: &[u8]) -> Option<SocketAddrV4> {
    let ip = Ipv4Addr::new(b[0], b[1], b[2], b[3]);
    let port = u16::from_le_bytes([b[4], b[5]]);
    (port != 0 && ip != Ipv4Addr::new(0, 255, 0, 255)).then_some(SocketAddrV4::new(ip, port))
}

const RELAY: &[u8; 4] = b"D3R1";
/// A relayed packet's header, and the largest packet passed on.
const HEAD: usize = 10;
const MAX_RELAYED: usize = 1500;
/// What one player may send through the server, in bytes a second.
const RATE: usize = 96 << 10;

/// How much each player has sent through the server this second.
#[derive(Default)]
struct Budget {
    second: Option<Instant>,
    used: HashMap<SocketAddrV4, usize>,
}

impl Budget {
    fn spend(&mut self, from: SocketAddrV4, n: usize, now: Instant) -> bool {
        if self.second.is_none_or(|s| now.duration_since(s) >= Duration::from_secs(1)) {
            (self.second, self.used) = (Some(now), HashMap::new());
        }
        let used = self.used.entry(from).or_default();
        *used += n;
        *used <= RATE
    }
}

/// The answer to one packet, and who gets it. knows: whether a connected player has an address.
fn answer(p: &[u8], from: SocketAddrV4, own: SocketAddrV4, knows: impl Fn(IpAddr) -> bool) -> Option<(Vec<u8>, SocketAddrV4)> {
    match p {
        [30, _, _, ..] => {
            let mut r = vec![31, 2, 0];
            put(&mut r, from);
            Some((r, from))
        }
        [20, _, _, ..] => {
            let mut r = vec![21, 2, 0];
            put(&mut r, from);
            put(&mut r, own);
            Some((r, from))
        }
        // An introduction, passed on to the host. Only between players, or it could be used to send packets anywhere.
        [0x0A, ..] if p.len() == 29 => {
            let to = get(&p[23..])?;
            (knows((*from.ip()).into()) && knows((*to.ip()).into())).then(|| {
                let mut r = p.to_vec();
                r[0] = 0x0B;
                (r, to)
            })
        }
        // Passed on between players, with the sender's address in place of the receiver's. Empty: a keep-alive.
        [b'D', b'3', b'R', b'1', ..] if p.len() > HEAD && p.len() <= MAX_RELAYED + HEAD => {
            let to = get(&p[4..10])?;
            (to != from && knows((*from.ip()).into()) && knows((*to.ip()).into())).then(|| {
                let mut r = Vec::with_capacity(p.len());
                r.extend(RELAY);
                put(&mut r, from);
                r.extend(&p[HEAD..]);
                (r, to)
            })
        }
        _ => None,
    }
}

pub async fn serve(socket: UdpSocket, own: SocketAddrV4, lobby: &Lobby) {
    let (mut buf, mut budget, mut relaying) = ([0u8; 2048], Budget::default(), HashMap::<SocketAddrV4, SocketAddrV4>::new());
    loop {
        // (Windows reports an unreachable earlier destination here: not an error of this socket)
        let Ok((n, SocketAddr::V4(from))) = socket.recv_from(&mut buf).await else { continue };
        let Some((r, to)) = answer(&buf[..n], from, own, |ip| lobby.knows(ip)) else { continue };
        if r.starts_with(RELAY) {
            if !budget.spend(from, n, Instant::now()) {
                continue;
            }
            if relaying.len() > 4096 {
                relaying.clear();
            }
            if relaying.insert(from, to) != Some(to) {
                log!("nat: relaying for a player");
            }
        } else {
            // (relayed packets are the game's own traffic, not requests: they have their budget)
            let kind = if r[0] == 0x0B { Kind::Introduction } else { Kind::Probe };
            let ip = IpAddr::from(*from.ip());
            if lobby.count_address(Who::Udp(ip), ip, kind).is_err() {
                continue;
            }
        }
        if r[0] == 0x0B {
            log!("nat: introduced a player to a host");
        }
        let _ = socket.send_to(&r, to).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_and_introductions() {
        let from: SocketAddrV4 = "192.168.1.5:3074".parse().unwrap();
        let own: SocketAddrV4 = "192.168.1.2:3075".parse().unwrap();
        let (r, to) = answer(&[30, 3, 0], from, own, |_| false).unwrap();
        assert_eq!((r, to), (vec![31, 2, 0, 192, 168, 1, 5, 2, 12], from));
        assert_eq!(answer(&[20, 2, 0, 0], from, own, |_| false).unwrap().0.len(), 15);
        let mut p = vec![0x0A; 29];
        p[23..].copy_from_slice(&[10, 0, 0, 9, 2, 12]);
        assert_eq!(answer(&p, from, own, |_| false), None);
        let (r, to) = answer(&p, from, own, |_| true).unwrap();
        assert_eq!((r[0], &r[1..], to), (0x0B, &p[1..], "10.0.0.9:3074".parse().unwrap()));
    }

    #[test]
    fn relayed() {
        let from: SocketAddrV4 = "198.51.100.5:3074".parse().unwrap();
        let own: SocketAddrV4 = "192.0.2.1:8461".parse().unwrap();
        let mut p = b"D3R1".to_vec();
        p.extend([203, 0, 113, 9, 0x02, 0x0C]);
        p.extend(b"game");
        assert_eq!(answer(&p, from, own, |_| false), None, "only between players");
        let (r, to) = answer(&p, from, own, |_| true).unwrap();
        assert_eq!(to, "203.0.113.9:3074".parse().unwrap());
        assert_eq!(r, [&b"D3R1"[..], &[198, 51, 100, 5, 0x02, 0x0C], b"game"].concat());
        assert_eq!(answer(&p[..10], from, own, |_| true), None, "a keep-alive");
        let mut b = Budget::default();
        let now = Instant::now();
        assert!(b.spend(from, RATE, now) && !b.spend(from, 1, now) && b.spend(own, 1, now));
        assert!(b.spend(from, 1, now + Duration::from_secs(1)));
    }
}

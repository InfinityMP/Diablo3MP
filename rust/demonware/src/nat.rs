//! UDP: tells a game its public address, and introduces a joining player to a host.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};

use tokio::net::UdpSocket;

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
        _ => None,
    }
}

pub async fn serve(socket: UdpSocket, own: SocketAddrV4, lobby: &Lobby) {
    let mut buf = [0u8; 2048];
    loop {
        // (Windows reports an unreachable earlier destination here: not an error of this socket)
        let Ok((n, SocketAddr::V4(from))) = socket.recv_from(&mut buf).await else { continue };
        let Some((r, to)) = answer(&buf[..n], from, own, |ip| lobby.knows(ip)) else { continue };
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
}

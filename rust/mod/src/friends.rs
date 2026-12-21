// SPDX-License-Identifier: GPL-2.0-or-later
//! friend:u: the player's friends, as the Diablo3MP server gives them (GET /friends). Asked again every few seconds;
//! the game is told when something changed.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once};
use std::time::Duration;

use crate::host::{self, Req, Resp};
use crate::{account, config, log, sockets, tls};

const EVERY: Duration = Duration::from_secs(5);
const QUEUE_EMPTY: u32 = 121 | 15 << 9;
/// nn::friends::Friend and Profile
const FRIEND: usize = 0x200;
const PROFILE: usize = 0x100;

#[derive(Clone, Debug, PartialEq)]
struct Friend {
    id: u64,
    online: bool,
    name: String,
}

static FRIENDS: Mutex<Vec<Friend>> = Mutex::new(Vec::new());
/// Goes up with every change of FRIENDS.
static VERSION: AtomicU64 = AtomicU64::new(0);

/// One friend per line: id in hex, 1 online or 0 not, name.
fn parse(text: &str) -> Vec<Friend> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, ' ');
            Some(Friend { id: u64::from_str_radix(f.next()?, 16).ok()?, online: f.next()? == "1", name: f.next()?.into() })
        })
        .collect()
}

fn ask() -> Result<Vec<Friend>, String> {
    let token = account::token(0).ok_or("not signed in")?;
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let to = SocketAddr::V4(SocketAddrV4::new(config().server, sockets::REAL_AUTH));
    // (more than once: see sockets.rs, FRESH)
    let mut tries = [1, 1, 3].into_iter().map(|s| TcpStream::connect_timeout(&to, Duration::from_secs(s)));
    let s = tries.find(|r| !matches!(r, Err(e) if e.kind() == ErrorKind::TimedOut)).ok_or("no answer")?.map_err(|e| text(&e))?;
    s.set_read_timeout(Some(EVERY)).and_then(|()| s.set_write_timeout(Some(EVERY))).map_err(|e| text(&e))?;
    let mut s = tls::connector()?.connect(tls::NAME, s).map_err(|e| text(&e))?;
    write!(s, "GET /friends HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {token}\r\n\r\n", tls::NAME).map_err(|e| text(&e))?;
    let mut answer = Vec::new();
    s.take(256 << 10).read_to_end(&mut answer).map_err(|e| text(&e))?;
    let answer = String::from_utf8_lossy(&answer);
    let (head, body) = answer.split_once("\r\n\r\n").ok_or("no answer")?;
    if head.split(' ').nth(1) != Some("200") {
        return Err(head.lines().next().unwrap_or("").into());
    }
    Ok(parse(body))
}

fn watch() {
    let mut failing = false;
    while !host::stopping() {
        match ask() {
            Ok(now) => {
                failing = false;
                let mut friends = FRIENDS.lock().unwrap();
                if *friends != now {
                    log!("friends: {} ({} online)", now.len(), now.iter().filter(|f| f.online).count());
                    *friends = now;
                    VERSION.fetch_add(1, Relaxed);
                }
            }
            // (the list is kept: a short break of the network is no reason to lose all friends)
            Err(e) if !failing => {
                failing = true;
                log!("friends: cannot ask the server: {e}");
            }
            Err(_) => {}
        }
        std::thread::sleep(EVERY);
    }
}

/// name cut to fit in size bytes with its closing zero
fn put_name(out: &mut [u8], name: &str) {
    let mut n = name.len().min(out.len() - 1);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    out[..n].copy_from_slice(&name.as_bytes()[..n]);
}

fn put_friend(out: &mut [u8], f: &Friend) {
    out.fill(0);
    out[0x10..0x18].copy_from_slice(&f.id.to_le_bytes());
    put_name(&mut out[0x18..0x39], &f.name);
    // Presence: 0 offline, 1 online, 2 playing online; then whether it is in this same game
    out[0x58] = if f.online { 2 } else { 0 };
    out[0x5c] = f.online as u8;
    out[0x128] = 1; // valid
}

fn ids(b: &[u8]) -> impl Iterator<Item = u64> + '_ {
    b.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap()))
}

fn service(req: &Req, resp: &mut Resp) {
    let friends = || FRIENDS.lock().unwrap().clone();
    match req.cmd {
        0 => resp.happened(), // GetCompletionEvent
        10100 | 10101 => {
            // GetFriendListIds, GetFriendList(first)
            let first = req.u32(0) as usize;
            let out = req.output(0);
            let mut n = 0;
            let size = if req.cmd == 10100 { 8 } else { FRIEND };
            for (f, out) in friends().iter().skip(first).zip(out.chunks_exact_mut(size)) {
                if req.cmd == 10100 {
                    out.copy_from_slice(&f.id.to_le_bytes());
                } else {
                    put_friend(out, f);
                }
                n += 1;
            }
            resp.u32(0, n);
            log!("friends: the game took {n}");
        }
        10102 => {
            // UpdateFriendInfo(ids)
            let friends = friends();
            for (id, out) in ids(req.input(0)).zip(req.output(0).chunks_exact_mut(FRIEND)) {
                match friends.iter().find(|f| f.id == id) {
                    Some(f) => put_friend(out, f),
                    None => out.fill(0),
                }
            }
        }
        10500 => {
            // GetProfileList(ids)
            let friends = friends();
            for (id, out) in ids(req.input(0)).zip(req.output(0).chunks_exact_mut(PROFILE)) {
                out.fill(0);
                if let Some(f) = friends.iter().find(|f| f.id == id) {
                    out[..8].copy_from_slice(&id.to_le_bytes());
                    put_name(&mut out[8..0x29], &f.name);
                    out[0xd0] = 1; // valid
                }
            }
        }
        // Presence of its own (other players get it from the server), play history
        c => {
            resp.put(0, &[0; 16]);
            if sockets::trace() {
                log!("friends: cmd {c} (ok)");
            }
        }
    }
}

pub fn root(req: &Req, resp: &mut Resp) {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| _ = std::thread::spawn(watch));
    match req.cmd {
        0 => resp.object(host::service(c"friends:IFriendService", Box::new(service))),
        1 => {
            let told = AtomicU64::new(0);
            resp.object(host::service(
                c"friends:INotificationService",
                Box::new(move |req, resp| match req.cmd {
                    0 => resp.happened(), // GetEvent
                    2 => {
                        // Pop: {1 = the list changed, whose}
                        let now = VERSION.load(Relaxed);
                        if told.swap(now, Relaxed) == now {
                            resp.result = QUEUE_EMPTY;
                        } else {
                            resp.put(0, &[0; 16]);
                            resp.u32(0, 1);
                        }
                    }
                    _ => {} // Clear
                }),
            ));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friend_records() {
        let list = parse("00000000000000ff 1 Deckard Cain\n0000000000000100 0 Leah\nbroken\n");
        assert_eq!(list.len(), 2);
        let mut b = [9u8; FRIEND];
        put_friend(&mut b, &list[0]);
        assert_eq!((b[0x10], &b[0x18..0x25], b[0x58], b[0x5c], b[0x128]), (255, &b"Deckard Cain\0"[..], 2, 1, 1));
        put_friend(&mut b, &Friend { id: 1, online: false, name: "é".repeat(40) });
        assert_eq!((b[0x38], b[0x58], b[0x5c]), (0, 0, 0));
    }
}

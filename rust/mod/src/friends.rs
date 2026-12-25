// SPDX-License-Identifier: GPL-2.0-or-later
//! friend:u: the player's Infinity friends, from the Infinity SDK (infinity.rs). Looked at every few seconds; the game
//! is told when something changed. Online, for the game, is playing Diablo3MP where the player can follow: on a
//! server, which each player's mod tells the SDK (identity.rs, infinity::playing_on).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once};
use std::time::Duration;

use crate::host::{self, Req, Resp};
use crate::{identity, infinity, log, sockets};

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

/// The SDK's friends as the game knows them: by the same account id as the server's (identity::account_id). One whose
/// account the SDK does not know yet is left out until it does.
fn from_sdk(list: Vec<infinity::Friend>) -> Vec<Friend> {
    list.into_iter()
        .filter_map(|f| Some(Friend { id: identity::account_id(&f.uid)?, online: f.here, name: f.name }))
        .collect()
}

fn ask() -> Result<Vec<Friend>, String> {
    let signed_in = infinity::account().is_some_and(|a| a.signed_in());
    if !signed_in {
        return Err("not signed in".into());
    }
    infinity::friends().map(from_sdk).ok_or_else(|| "no Infinity SDK".into())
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
        let sdk = |uid: &str, name: &str, here| infinity::Friend { uid: uid.into(), name: name.into(), here };
        let list = from_sdk(vec![
            sdk("0000000000000ff00000000000000000", "Deckard Cain", true),
            sdk("00000000000010000000000000000000", "Leah", false),
            sdk("", "not known yet", true),
        ]);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].id, list[1].id), (0x0800_0000_0000_00f8, 0x0800_0000_0000_0100));
        let mut b = [9u8; FRIEND];
        put_friend(&mut b, &list[0]);
        assert_eq!((b[0x10], &b[0x18..0x25], b[0x58], b[0x5c], b[0x128]), (0xf8, &b"Deckard Cain\0"[..], 2, 1, 1));
        put_friend(&mut b, &Friend { id: 1, online: false, name: "é".repeat(40) });
        assert_eq!((b[0x38], b[0x58], b[0x5c]), (0, 0, 0));
    }
}

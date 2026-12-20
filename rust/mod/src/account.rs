// SPDX-License-Identifier: GPL-2.0-or-later
//! acc:u0: the runtime's own users, each with an online account and the token the game signs in with.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

use crate::host::{self, Original, Req, Resp, Serve};
use crate::{config, log};

/// The game picks its production servers by this issuer.
const ISSUER: &str = "https://e0d67c509fb203858ebcb2fe3f88c2aa.baas.nintendo.com";

pub fn service() -> Serve {
    let own = Original::named(c"acc:u0");
    Box::new(move |req, resp| {
        own.answer(req, resp);
        // (a user id's last byte is 1 for player 1, 2 for player 2 ...)
        let player = req.data().get(15).map_or(0, |n| n.saturating_sub(1)) as u64;
        if req.cmd == 5 && resp.result == 0 && resp.nobjects == 1 {
            // GetProfile: the runtime names players after the computer's user
            let profile = Original::object(resp.objects[0]);
            resp.objects[0] = host::service(
                c"IProfile",
                Box::new(move |req, resp| {
                    profile.answer(req, resp);
                    if matches!(req.cmd, 0 | 1) && resp.result == 0 {
                        resp.put(0x18, &nickname(player));
                    }
                }),
            );
        }
        if req.cmd == 101 && resp.result == 0 {
            // GetBaasAccountManagerForApplication
            (resp.objects, resp.nobjects) = ([std::ptr::null_mut(); 8], 0);
            resp.object(host::service(c"IManagerForApplication", Box::new(move |q, r| manager(player, q, r))));
        }
    })
}

/// The name in a profile: 32 bytes, the last one zero.
fn nickname(player: u64) -> [u8; 32] {
    let mut name = config().name.clone();
    if player > 0 {
        name += &format!(" {}", player + 1);
    }
    let mut n = name.len().min(31);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    let mut out = [0; 32];
    out[..n].copy_from_slice(&name.as_bytes()[..n]);
    out
}

fn manager(player: u64, req: &Req, resp: &mut Resp) {
    let id = config().id.wrapping_add(player);
    match req.cmd {
        0 => {}                              // CheckAvailability
        1 => resp.put(0, &id.to_le_bytes()), // GetAccountId
        2 => resp.object(host::service(c"IAsyncContext", Box::new(done))), // EnsureIdTokenCacheAsync
        3 => {
            // LoadIdTokenCache
            let token = token(id);
            let out = req.output(0);
            let n = if token.len() <= out.len() { token.len() } else { 0 };
            out[..n].copy_from_slice(&token.as_bytes()[..n]);
            resp.u32(0, n as u32);
            log!("account: the game took its token ({n} bytes)");
        }
        c => log!("account: manager cmd {c} (ok)"),
    }
}

/// Something that has finished.
fn done(req: &Req, resp: &mut Resp) {
    match req.cmd {
        0 => resp.happened(),    // GetSystemEvent
        2 => resp.put(0, &[1]),  // HasDone
        _ => {}                  // Cancel, GetResult
    }
}

/// Unsigned: a server on a local network takes it at its word. Infinity's ticket goes in here later.
pub fn token(id: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let name: String = config().name.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')).take(16).collect();
    let claims = format!(
        r#"{{"iss":"{ISSUER}","sub":"{id:016x}","aud":"01001b300b9be000","iat":{now},"exp":{},"typ":"id_token","d3mp_name":"{name}"}}"#,
        now + 3 * 3600
    );
    let part = |s: &str| URL_SAFE_NO_PAD.encode(s);
    format!("{}.{}.{}", part(r#"{"alg":"RS256","kid":"diablo3mp","typ":"JWT"}"#), part(&claims), URL_SAFE_NO_PAD.encode([0u8; 256]))
}

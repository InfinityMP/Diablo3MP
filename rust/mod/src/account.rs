// SPDX-License-Identifier: GPL-2.0-or-later
//! acc:u0: the runtime's own users, each with an online account and the token the game signs in with.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;

use crate::host::{self, Original, Req, Resp, Serve};
use crate::{identity, log};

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
    let mut name = identity::gamertag();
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
    // (not signed in: a number that is nobody's)
    let id = || identity::account().map_or(1 << 59, |a| a.id) + player;
    match req.cmd {
        0 => {}                              // CheckAvailability
        1 => resp.put(0, &id().to_le_bytes()), // GetAccountId
        2 => resp.object(host::service(c"IAsyncContext", Box::new(done))), // EnsureIdTokenCacheAsync
        3 => {
            // LoadIdTokenCache
            let token = token(player).unwrap_or_default();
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

/// The account token the game signs in with. Its own signature is empty: what counts is the identity token inside, which
/// the server checks: the Infinity SDK's pass for it (identity.rs). None when the player is not signed in to Infinity.
pub fn token(player: u64) -> Option<String> {
    let a = identity::account()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let claims = serde_json::json!({
        "iss": ISSUER, "sub": format!("{:016x}", a.id + player), "aud": "01001b300b9be000", "iat": now, "exp": now + 3 * 3600,
        "typ": "id_token", "d3mp_identity": a.token, "d3mp_guest": player,
    });
    let part = |s: &str| URL_SAFE_NO_PAD.encode(s);
    let head = part(r#"{"alg":"RS256","kid":"diablo3mp","typ":"JWT"}"#);
    Some(format!("{head}.{}.{}", part(&claims.to_string()), URL_SAFE_NO_PAD.encode([0u8; 256])))
}
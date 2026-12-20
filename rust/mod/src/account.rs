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
        if req.cmd == 101 && resp.result == 0 {
            // GetBaasAccountManagerForApplication(user id; its last byte is 1 for player 1, 2 for player 2 ...)
            let player = req.data().get(15).map_or(0, |n| n.saturating_sub(1)) as u64;
            (resp.objects, resp.nobjects) = ([std::ptr::null_mut(); 8], 0);
            resp.object(host::service(c"IManagerForApplication", Box::new(move |q, r| manager(player, q, r))));
        }
    })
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
fn token(id: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let name: String = config().name.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')).take(16).collect();
    let claims = format!(
        r#"{{"iss":"{ISSUER}","sub":"{id:016x}","aud":"01001b300b9be000","iat":{now},"exp":{},"typ":"id_token","d3mp_name":"{name}"}}"#,
        now + 3 * 3600
    );
    let part = |s: &str| URL_SAFE_NO_PAD.encode(s);
    format!("{}.{}.{}", part(r#"{"alg":"RS256","kid":"diablo3mp","typ":"JWT"}"#), part(&claims), URL_SAFE_NO_PAD.encode([0u8; 256]))
}

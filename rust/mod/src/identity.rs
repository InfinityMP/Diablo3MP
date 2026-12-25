// SPDX-License-Identifier: GPL-2.0-or-later
//! The player's Infinity account, from the Infinity SDK (infinity.rs): the gamertag, the account id, and the pass for
//! the Diablo3MP server (an identity token made for its address, good for minutes), which the server checks.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;

use crate::{config, infinity, log};

#[derive(Debug)]
pub struct Account {
    /// The account id the game knows the player by: see account_id.
    pub id: u64,
    pub gamertag: String,
    /// The identity token, passed on to the server, which checks it.
    pub token: String,
}

/// How long the game may wait for a pass when there is none yet.
const WAIT: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(10);

/// The last failure, and when: not asked again for a while.
static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
static SIGNED_IN: Mutex<bool> = Mutex::new(false);

/// 60 bits of Infinity's account id (32 hex digits) with the top bit set and room for the local players 2 to 4 next to
/// it. The server makes the same number.
pub fn account_id(uid: &str) -> Option<u64> {
    let first = uid.get(..16).filter(|_| uid.len() == 32)?;
    Some((u64::from_str_radix(first, 16).ok()? >> 4 | 1 << 59) & !7)
}

/// The account in a pass, as the server reads it.
fn read(token: &str) -> Option<Account> {
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?).ok()?;
    Some(Account { id: account_id(claims["uid"].as_str()?)?, gamertag: claims["name"].as_str()?.into(), token: token.into() })
}

fn sign_in() -> Result<Account, String> {
    let me = infinity::account().ok_or("no Infinity SDK")?;
    if !me.signed_in() {
        return Err("nobody is signed in to Infinity on this computer".into());
    }
    let pass = infinity::server_pass(&config().endpoint, WAIT)?;
    read(&pass).ok_or_else(|| "the pass is not an identity token".into())
}

/// The signed-in account, with a pass that is good now. Blocks while there is none yet (the SDK renews it by itself).
pub fn account() -> Option<Arc<Account>> {
    if FAILED.lock().unwrap().is_some_and(|at| at.elapsed() < RETRY) {
        return None;
    }
    match sign_in() {
        Ok(a) => {
            let mut was = SIGNED_IN.lock().unwrap();
            if !*was {
                log!("identity: signed in as {}", a.gamertag);
                infinity::playing_on(&config().endpoint);
                *was = true;
            }
            *FAILED.lock().unwrap() = None;
            Some(Arc::new(a))
        }
        Err(e) => {
            log!("identity: {e}");
            *FAILED.lock().unwrap() = Some(Instant::now());
            None
        }
    }
}

/// The gamertag for the game's profile: the SDK's, at once when the launcher signed the player in.
pub fn gamertag() -> String {
    infinity::account().map(|a| a.name).filter(|n| !n.is_empty()).unwrap_or_else(|| config().gamertag.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_ids_as_the_server() {
        assert_eq!(account_id("0123456789abcdef0123456789abcdef"), Some(0x0812_3456_789a_bcd8));
        assert_eq!(account_id("0123"), None);
        assert_eq!(account_id("not hexadecimal digits, but 32 !"), None);
    }

    #[test]
    fn reads_its_token() {
        let claims = r#"{"v":1,"sub":"ana","uid":"0123456789abcdef0123456789abcdef","name":"Ana","game":"diablo3mp"}"#;
        let a = read(&format!("nplnid1.{}.sig", URL_SAFE_NO_PAD.encode(claims))).unwrap();
        assert_eq!((a.gamertag.as_str(), a.id), ("Ana", 0x0812_3456_789a_bcd8));
        assert!(read("x").is_none());
    }
}

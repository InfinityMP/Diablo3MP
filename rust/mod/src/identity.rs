// SPDX-License-Identifier: GPL-2.0-or-later
//! The player's Infinity account. The settings file has the gamertag and this device's key, as the launcher writes
//! them; the Identity Provider gives a token for the Diablo3MP server in return, good for minutes.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::{json, Value};

use crate::{config, log};

#[derive(Debug)]
pub struct Account {
    /// The account id the game knows the player by: see account_id.
    pub id: u64,
    pub gamertag: String,
    /// The identity token, passed on to the server, which checks it.
    pub token: String,
}

const FRESH: Duration = Duration::from_secs(5 * 60);
const RETRY: Duration = Duration::from_secs(10);

/// The last sign-in, whether it worked, and when.
static LAST: Mutex<Option<(Instant, Result<Arc<Account>, String>)>> = Mutex::new(None);

/// 60 bits of Infinity's account id (32 hex digits) with the top bit set and room for the local players 2 to 4 next to
/// it. The server makes the same number.
pub fn account_id(uid: &str) -> Option<u64> {
    let first = uid.get(..16).filter(|_| uid.len() == 32)?;
    Some((u64::from_str_radix(first, 16).ok()? >> 4 | 1 << 59) & !7)
}

fn post(http: &ureq::Agent, path: &str, bearer: Option<&str>, body: Value) -> Result<Value, String> {
    let mut r = http.post(&format!("{}/identity/v1/{path}", config().identity));
    if let Some(t) = bearer {
        r = r.set("Authorization", &format!("Bearer {t}"));
    }
    // (nothing was sent when connecting failed, so it can be tried again: see sockets.rs, FRESH)
    let mut tries = (0..6).map(|_| r.clone().send_json(body.clone()));
    let failed = |r: &Result<_, ureq::Error>| matches!(r, Err(ureq::Error::Transport(t)) if t.kind() == ureq::ErrorKind::ConnectionFailed);
    match tries.find(|r| !failed(r)).ok_or_else(|| format!("{path}: no connection"))? {
        Ok(a) => a.into_json().map_err(|e| e.to_string()),
        // (the provider's own word for it, such as PIN_WRONG or BANNED)
        Err(ureq::Error::Status(status, a)) => {
            let a: Value = a.into_json().unwrap_or_default();
            let code = a["error"]["code"].as_str().unwrap_or("");
            let why: String = a["error"]["message"].as_str().unwrap_or("").chars().take(200).collect();
            Err(format!("{path}: {status} {code} {why}"))
        }
        Err(ureq::Error::Transport(t)) => Err(format!("{path}: {}", t.kind())),
    }
}

fn read(token: &str) -> Option<Account> {
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?).ok()?;
    Some(Account { id: account_id(claims["uid"].as_str()?)?, gamertag: claims["name"].as_str()?.into(), token: token.into() })
}

fn sign_in() -> Result<Account, String> {
    let c = config();
    if c.gamertag.is_empty() || c.key.is_empty() {
        return Err("nobody is signed in to Infinity".into());
    }
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let http = ureq::AgentBuilder::new().tls_connector(Arc::new(tls)).timeout_connect(Duration::from_millis(1500)).timeout(Duration::from_secs(10)).build();
    let presence = post(&http, "presence", None, json!({"name": c.gamertag, "pin": c.key}))?;
    let presence = presence["token"].as_str().ok_or("presence: no token")?;
    let answer = post(&http, "tokens", Some(presence), json!({"aud": c.endpoint}));
    // (this sign-in was only for the token: the launcher has its own, which says the player is online)
    let _ = http.delete(&format!("{}/identity/v1/presence", c.identity)).set("Authorization", &format!("Bearer {presence}")).call();
    read(answer?["token"].as_str().unwrap_or("")).ok_or_else(|| "tokens: not an identity token".into())
}

/// The signed-in account. Blocks for the first sign-in, and now and then for a fresh token.
pub fn account() -> Option<Arc<Account>> {
    let mut last = LAST.lock().unwrap();
    let old = match &*last {
        Some((at, Ok(a))) if at.elapsed() < FRESH => return Some(a.clone()),
        Some((at, Err(_))) if at.elapsed() < RETRY => return None,
        Some((_, Ok(a))) => Some(a.clone()),
        _ => None,
    };
    let now = sign_in().map(Arc::new);
    match &now {
        Ok(a) if old.is_none() => log!("identity: signed in as {}", a.gamertag),
        Ok(_) => {}
        Err(e) => log!("identity: {e}"),
    }
    *last = Some((Instant::now(), now.clone()));
    now.ok()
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
        let claims = r#"{"v":1,"sub":"ana","uid":"0123456789abcdef0123456789abcdef","name":"Ana"}"#;
        let a = read(&format!("nplnid1.{}.sig", URL_SAFE_NO_PAD.encode(claims))).unwrap();
        assert_eq!((a.gamertag.as_str(), a.id), ("Ana", 0x0812_3456_789a_bcd8));
        assert!(read("x").is_none());
    }
}

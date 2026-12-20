//! Sign-in (auth3): one JSON request over HTTPS, answered with a ticket.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use serde_json::Value;

use crate::ticket::{Player, Tickets, TITLE};

pub struct SignIn {
    /// The account token the mod gave the game, passed on whole.
    pub token: String,
    task: i64,
    iv_seed: String,
}

/// The game sends its numbers as strings.
fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}

pub fn parse(body: &[u8]) -> Result<SignIn, &'static str> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "not JSON")?;
    if number(&v["title_id"]) != Some(TITLE as i64) {
        return Err("another game");
    }
    let extra: Value = match &v["extra_data"] {
        Value::String(s) => serde_json::from_str(s).map_err(|_| "extra_data is not JSON")?,
        other => other.clone(),
    };
    Ok(SignIn {
        token: extra["token"].as_str().ok_or("no token")?.to_string(),
        task: number(&v["auth_task"]).ok_or("no auth_task")?,
        iv_seed: number(&v["iv_seed"]).unwrap_or(0).to_string(),
    })
}

/// The reply that admits the player. The game reads the fields in this order.
pub fn admit(req: &SignIn, player: Player, tickets: &Tickets) -> Option<String> {
    let ticket = STANDARD.encode(tickets.issue(player)?);
    let extra = r#"{"nso_subscription_status":"1","extended_data":"diablo3mp"}"#;
    Some(format!(
        r#"{{"auth_task":"{}","code":"700","iv_seed":"{}","client_ticket":"{ticket}","server_ticket":"{ticket}","extra_data":{}}}"#,
        req.task.wrapping_add(1),
        req.iv_seed,
        Value::from(extra)
    ))
}

/// What the mod puts in the game's account token: the player's Infinity identity token, to be checked, and which player
/// on that computer it is (0 the account's owner, then the guests next to them).
#[derive(Clone, Debug)]
pub struct Carried {
    pub identity: String,
    pub guest: u8,
}

pub fn carried(token: &str) -> Option<Carried> {
    let claims = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    let guest = claims["d3mp_guest"].as_u64().unwrap_or(0);
    Some(Carried { identity: claims["d3mp_identity"].as_str()?.into(), guest: u8::try_from(guest).ok().filter(|g| *g < 4)? })
}

/// The number the game knows an Infinity account by: 60 bits of its id (32 hex digits) with the top one set, and the
/// last 3 left for guests. The mod makes the same.
pub fn account_id(uid: &str) -> Option<u64> {
    let first = uid.get(..16).filter(|_| uid.len() == 32)?;
    Some((u64::from_str_radix(first, 16).ok()? >> 4 | 1 << 59) & !7)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_in() {
        let token = format!("e30.{}.x", URL_SAFE_NO_PAD.encode(r#"{"d3mp_identity":"nplnid1.a.b","d3mp_guest":1}"#));
        let body = serde_json::json!({"auth_task":"78","iv_seed":"123","title_id":"5745",
            "extra_data": serde_json::json!({"token": token, "username": "x"}).to_string()});
        let req = parse(body.to_string().as_bytes()).unwrap();
        let c = carried(&req.token).unwrap();
        assert_eq!((c.identity.as_str(), c.guest), ("nplnid1.a.b", 1));
        assert_eq!(account_id("0123456789abcdef0123456789abcdef"), Some(0x0812_3456_789a_bcd8));
        assert_eq!(account_id("0123"), None);
        let p = Player { uid: String::new(), id: 255, name: "Tyrael".into() };
        let tickets = Tickets::default();
        let reply = admit(&req, p.clone(), &tickets).unwrap();
        assert!(reply.starts_with(r#"{"auth_task":"79","code":"700","iv_seed":"123","client_ticket":""#));
        let v: Value = serde_json::from_str(&reply).unwrap();
        let t = STANDARD.decode(v["server_ticket"].as_str().unwrap()).unwrap();
        assert_eq!(tickets.find(&t.try_into().unwrap()), Some(p));
        let extra: Value = serde_json::from_str(v["extra_data"].as_str().unwrap()).unwrap();
        assert_eq!(extra["nso_subscription_status"], "1");
    }
}

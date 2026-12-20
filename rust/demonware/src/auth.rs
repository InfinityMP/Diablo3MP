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

/// Takes the token at its word: sub is the account id in hex, d3mp_name the name. Only for servers on a local network.
pub fn unproven(token: &str) -> Option<Player> {
    let claims = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&claims).ok()?;
    let id = u64::from_str_radix(claims["sub"].as_str()?, 16).ok().filter(|id| *id != 0)?;
    let name: String = claims["d3mp_name"].as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(16).collect();
    Some(Player { id, name: if name.trim().is_empty() { "Player".into() } else { name } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_in() {
        let token = format!("e30.{}.x", URL_SAFE_NO_PAD.encode(r#"{"sub":"00000000000000ff","d3mp_name":"Tyrael"}"#));
        let body = serde_json::json!({"auth_task":"78","iv_seed":"123","title_id":"5745",
            "extra_data": serde_json::json!({"token": token, "username": "x"}).to_string()});
        let req = parse(body.to_string().as_bytes()).unwrap();
        let p = unproven(&req.token).unwrap();
        assert_eq!(p, Player { id: 255, name: "Tyrael".into() });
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

//! Who a player is, on the word of an Infinity Identity Provider: the account and its gamertag come only from the
//! identity token it signed for this server. It also gives the player's friends.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use demonware::auth::{account_id, Carried};
use demonware::lobby::Lobby;
use demonware::log;
use demonware::ticket::Player;
use identity_token::{Claims, TokenError, Verifier};
use serde_json::{json, Value};

/// This game's id at the Identity Provider: a token for another game opens nothing here.
const GAME: &str = "diablo3mp";
const KEYS_EVERY: Duration = Duration::from_secs(30);
/// The provider's own limit for one check.
const MAX_CHECK: usize = 32;
const FRIENDS_EVERY: Duration = Duration::from_secs(30);

type Friends = Vec<(u64, String)>;

pub struct Identity {
    url: String,
    /// This server's address in the tokens meant for it.
    endpoint: String,
    http: ureq::Agent,
    keys: Mutex<(Verifier, Option<Instant>)>,
    friends: Mutex<HashMap<u64, (Instant, Arc<Friends>)>>,
    /// Each account's last token, for the question whether it still plays.
    tokens: Mutex<HashMap<u64, String>>,
}

impl Identity {
    pub fn new(url: &str, endpoint: String) -> Self {
        let url = url.trim_end_matches('/').to_string();
        Identity {
            http: ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build(),
            keys: Mutex::new((Verifier::new(&url), None)),
            friends: Mutex::default(),
            tokens: Mutex::default(),
            url,
            endpoint,
        }
    }

    fn get(&self, path: &str, token: Option<&str>) -> Result<Value, String> {
        let mut r = self.http.get(&format!("{}/identity/v1/{path}", self.url));
        if let Some(t) = token {
            r = r.set("Authorization", &format!("Bearer {t}"));
        }
        r.call().map_err(|e| e.to_string())?.into_json().map_err(|e| e.to_string())
    }

    /// Blocks while it asks the Identity Provider.
    pub fn fetch_keys(&self) -> Result<(), String> {
        let answer = self.get("keys", None)?;
        let mut v = Verifier::new(&self.url);
        for k in answer["keys"].as_array().ok_or("an answer without keys")? {
            let (kid, key) = (k["kid"].as_str().unwrap_or(""), k["publicKey"].as_str().unwrap_or(""));
            v.add(kid, key).map_err(|e| e.to_string())?;
        }
        self.keys.lock().unwrap().0 = v;
        Ok(())
    }

    fn check(&self, token: &str) -> Result<Claims, TokenError> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        // (a token that names no game, as the launcher's before games were named, is good here too)
        self.keys.lock().unwrap().0.verify(token, Some(&self.endpoint), now)?.for_game(&[GAME])
    }

    /// The player a token proves. Blocks when its key is a new one.
    pub fn player(&self, who: &Carried) -> Result<Player, String> {
        let mut claims = self.check(&who.identity);
        if claims == Err(TokenError::UnknownKey) {
            let ask = {
                let last = &mut self.keys.lock().unwrap().1;
                let due = last.is_none_or(|t| t.elapsed() > KEYS_EVERY);
                if due {
                    *last = Some(Instant::now());
                }
                due
            };
            if ask {
                self.fetch_keys()?;
                claims = self.check(&who.identity);
            }
        }
        let p = player(&claims.map_err(|e| e.to_string())?, who.guest)?;
        self.tokens.lock().unwrap().insert(p.id & !7, who.identity.clone());
        Ok(p)
    }

    /// Runs for good: keeps the keys fresh, and ends the play of accounts that were banned or deleted.
    pub fn watch(&self, lobby: &Lobby) {
        for round in 0u32.. {
            if round % 10 == 0 {
                if let Err(e) = self.fetch_keys() {
                    log!("identity: keys: {e}");
                }
            }
            match self.gone(lobby) {
                Ok(gone) => gone.into_iter().for_each(|(id, why)| {
                    log!("identity: {id:016x} may no longer play: {why}");
                    lobby.expel(id);
                }),
                Err(e) => log!("identity: check: {e}"),
            }
            std::thread::sleep(Duration::from_secs(30));
        }
    }

    fn gone(&self, lobby: &Lobby) -> Result<Vec<(u64, String)>, String> {
        let here = lobby.accounts();
        let tokens: Vec<(u64, String)> = {
            let mut t = self.tokens.lock().unwrap();
            // (one who signed in a moment ago may not be in the lobby yet, and is added again by the next token)
            t.retain(|id, _| here.contains(id));
            t.iter().map(|(id, t)| (*id, t.clone())).collect()
        };
        let mut gone = Vec::new();
        for some in tokens.chunks(MAX_CHECK) {
            let list: Vec<&String> = some.iter().map(|(_, t)| t).collect();
            let answer = self.http.post(&format!("{}/identity/v1/seats/check", self.url)).send_json(json!({"aud": self.endpoint, "tokens": list}));
            let answer: Value = answer.map_err(|e| e.to_string())?.into_json().map_err(|e| e.to_string())?;
            for g in answer["gone"].as_array().into_iter().flatten() {
                if let Some((id, _)) = g["index"].as_u64().and_then(|i| some.get(i as usize)) {
                    gone.push((*id, g["reason"].as_str().unwrap_or("").to_string()));
                }
            }
        }
        // (most of a full server at once is the provider's mistake, not its players')
        if gone.len() > 5 && gone.len() * 2 > tokens.len() {
            return Err(format!("{} of {} players gone at once: not believed", gone.len(), tokens.len()));
        }
        Ok(gone)
    }

    /// The friends of the token's account. Blocks while it asks; when that fails, the last answer stands.
    pub fn friends(&self, who: &Carried) -> Result<Arc<Friends>, String> {
        let id = self.player(&Carried { guest: 0, ..who.clone() })?.id;
        let last = self.friends.lock().unwrap().get(&id).cloned();
        if let Some((_, list)) = last.as_ref().filter(|(at, _)| at.elapsed() < FRIENDS_EVERY) {
            return Ok(list.clone());
        }
        let list = match self.get("friends/names", Some(&who.identity)) {
            Ok(answer) => Arc::new(friends(&answer)),
            Err(e) => {
                log!("identity: friends: {e}");
                last.ok_or(e)?.1
            }
        };
        let mut all = self.friends.lock().unwrap();
        all.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(3600));
        all.insert(id, (Instant::now(), list.clone()));
        Ok(list)
    }
}

fn player(claims: &Claims, guest: u8) -> Result<Player, String> {
    let uid = claims.uid.as_deref().unwrap_or("");
    let id = account_id(uid).ok_or("a token without an account id")?;
    let name = if guest == 0 { claims.name.clone() } else { format!("{} {}", claims.name, guest + 1) };
    Ok(Player { uid: if guest == 0 { uid.into() } else { String::new() }, id: id + guest as u64, name })
}

fn friends(answer: &Value) -> Friends {
    let list = answer["friendAccounts"].as_array().map(Vec::as_slice).unwrap_or_default();
    list.iter().filter_map(|f| Some((account_id(f["uid"].as_str()?)?, f["name"].as_str()?.to_string()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use identity_token::{Issuer, Subject};

    const URL: &str = "https://id.example.net";
    const HERE: &str = "https://192.168.1.5:8460";
    const UID: &str = "0123456789abcdef0123456789abcdef";

    fn issuer(seed: &str) -> Issuer {
        Issuer::from_seed_b64(URL, "id1", &seed.repeat(43), 600).unwrap()
    }

    #[test]
    fn only_a_proven_gamertag() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let i = issuer("A");
        let server = Identity::new(URL, HERE.into());
        server.keys.lock().unwrap().0 = i.verifier();
        let who = |identity: String, guest| Carried { identity, guest };
        let good = i.sign("ana", UID, "Ana", HERE, now);
        let p = server.player(&who(good.clone(), 0)).unwrap();
        assert_eq!((p.name.as_str(), p.uid.as_str(), Some(p.id)), ("Ana", UID, account_id(UID)));
        let second = server.player(&who(good, 1)).unwrap();
        assert_eq!((second.name.as_str(), second.uid.as_str(), second.id), ("Ana 2", "", p.id + 1));
        for bad in [
            i.sign("ana", UID, "Ana", "https://other.example.net", now), // for another server
            i.sign("ana", UID, "Ana", HERE, now - 3600),                 // too old
            issuer("E").sign("ana", UID, "Ana", HERE, now),              // signed by someone else
            i.sign("ana", "", "Ana", HERE, now),
            "made up".into(),
        ] {
            assert!(server.player(&who(bad, 0)).is_err());
        }
    }

    /// A token another game's server or app was given does not open this one; one that names no game still does.
    #[test]
    fn only_this_games_tokens() {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let i = issuer("A");
        let server = Identity::new(URL, HERE.into());
        server.keys.lock().unwrap().0 = i.verifier();
        let who = Subject { sub: "ana", uid: UID, name: "Ana", aud: HERE, game: None, app: None };
        let try_with = |s: Subject| server.player(&Carried { identity: i.issue(URL, &s, now), guest: 0 });
        assert!(try_with(who).is_ok());
        assert!(try_with(Subject { game: Some(GAME), ..who }).is_ok());
        assert!(try_with(Subject { game: Some(GAME), app: Some("switch"), ..who }).is_ok());
        for other in ["deluxekartmp", "Diablo3MP", ""] {
            let e = try_with(Subject { game: Some(other), ..who }).unwrap_err();
            assert_eq!(e, TokenError::WrongGame.to_string(), "{other}");
        }
    }

    #[test]
    fn friend_accounts() {
        let answer = json!({"friends": ["Bia", "Old"], "friendAccounts": [{"name": "Bia", "uid": UID}, {"name": "Old"}]});
        assert_eq!(friends(&answer), [(account_id(UID).unwrap(), "Bia".to_string())]);
    }
}

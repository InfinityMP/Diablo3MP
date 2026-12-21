//! Lists this server at a Beholder, where players' launchers find it: a signed announcement every 30 seconds.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use demonware::lobby::Lobby;
use demonware::log;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;

use crate::Error;

const GAME: &str = "diablo3mp";
const EVERY: Duration = Duration::from_secs(30);

pub struct Listing {
    key: Ed25519KeyPair,
    url: String,
    name: String,
    region: String,
    endpoint: String,
    identity: String,
}

impl Listing {
    /// None: D3MP_BEHOLDER is not set, so the server is not listed. Its key is made the first time.
    pub fn from_environment(data: &Path, endpoint: &str, identity: &str) -> Result<Option<Listing>, Error> {
        let var = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
        let Some(url) = var("D3MP_BEHOLDER") else { return Ok(None) };
        let file = data.join("beholder.key");
        if !file.exists() {
            let new = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| "no key for the Beholder")?;
            crate::write_private(&file, new.as_ref())?;
        }
        Ok(Some(Listing {
            key: Ed25519KeyPair::from_pkcs8(&std::fs::read(&file)?).map_err(|_| "beholder.key holds no key")?,
            url: format!("{}/v2/{GAME}/announce", url.trim_end_matches('/')),
            name: var("D3MP_NAME").unwrap_or_else(|| "Diablo3MP".into()),
            region: var("D3MP_REGION").unwrap_or_default(),
            endpoint: endpoint.into(),
            identity: identity.trim_end_matches('/').into(),
        }))
    }

    /// The announcement and its signature.
    fn signed(&self, players: usize, rooms: usize, now: u64) -> (String, String) {
        let body = json!({
            "publicKey": B64.encode(self.key.public_key()),
            "issuedAt": now,
            "name": self.name,
            "region": self.region,
            "version": env!("CARGO_PKG_VERSION"),
            "players": players,
            "capacity": crate::MAX_OPEN,
            "endpoint": self.endpoint,
            "identity": self.identity,
            // (how many public games are open: only the number)
            "meta": { "rooms": rooms },
        })
        .to_string();
        let signature = self.key.sign(format!("beholder-v2\nannounce\n{GAME}\n\n{body}").as_bytes());
        (body, B64.encode(signature))
    }

    /// Runs for good.
    pub fn keep(&self, lobby: &Lobby) {
        let http = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
        let mut last = None;
        loop {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let (body, signature) = self.signed(lobby.accounts().len(), lobby.games(), now);
            let sent = http.post(&self.url).set("Content-Type", "application/json").set("Beholder-Signature", &signature).send_string(&body);
            let state = match sent {
                Ok(_) => "listed".to_string(),
                Err(ureq::Error::Status(code, answer)) => format!("refused: {code} {}", answer.into_string().unwrap_or_default()),
                Err(e) => format!("no answer: {e}"),
            };
            if last.as_ref() != Some(&state) {
                log!("beholder: {state}");
                last = Some(state);
            }
            std::thread::sleep(EVERY);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcements_are_signed() {
        let key = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let public = key.public_key().as_ref().to_vec();
        let text = |s: &str| s.to_string();
        let l = Listing {
            key,
            url: text(""),
            name: text("A server"),
            region: text("sa-east"),
            endpoint: text("https://d3.example.net:8460"),
            identity: text("https://id.example.net"),
        };
        let (body, signature) = l.signed(3, 2, 1_800_000_000);
        let message = format!("beholder-v2\nannounce\ndiablo3mp\n\n{body}");
        let check = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, public);
        check.verify(message.as_bytes(), &B64.decode(signature).unwrap()).unwrap();
        assert!(body.contains("\"players\":3") && body.contains("\"meta\":{\"rooms\":2}"));
    }
}

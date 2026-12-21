//! GET /seat/v1/lobbies, for a status page: who plays with whom, by gamertag. Plain HTTP for programs on this machine
//! only, and only with the token.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use demonware::lobby::Lobby;
use demonware::log;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

use crate::Error;

const MIN_TOKEN: usize = 16;

pub struct Status {
    port: u16,
    token: String,
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

impl Status {
    /// None: D3MP_STATS_PORT is not set, so nobody can ask.
    pub fn from_environment() -> Result<Option<Status>, Error> {
        let Some(port) = std::env::var("D3MP_STATS_PORT").ok().filter(|v| !v.is_empty()) else { return Ok(None) };
        let file = std::env::var("D3MP_STATS_TOKEN_FILE").map_err(|_| "D3MP_STATS_PORT needs D3MP_STATS_TOKEN_FILE")?;
        let token = std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?.trim().to_string();
        if token.len() < MIN_TOKEN {
            return Err(format!("{file}: a token of at least {MIN_TOKEN} characters").into());
        }
        Ok(Some(Status { port: port.parse().map_err(|_| "D3MP_STATS_PORT is not a port")?, token }))
    }

    fn answer(&self, what: &str, token: &str, lobby: &Lobby) -> (&'static str, String) {
        if what != "GET /seat/v1/lobbies" {
            return ("404 Not Found", "{}".into());
        }
        if !same(token, &self.token) {
            return ("403 Forbidden", r#"{"error":{"code":"FORBIDDEN","message":"stats token only"}}"#.into());
        }
        ("200 OK", lobby.lobbies().to_string())
    }

    async fn one(&self, mut s: TcpStream, lobby: &Lobby) -> Result<(), Error> {
        let (what, token, _) = crate::request(&mut s).await?;
        let (status, body) = self.answer(&what, &token, lobby);
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        s.write_all(head.as_bytes()).await?;
        s.write_all(body.as_bytes()).await?;
        Ok(s.shutdown().await?)
    }

    pub async fn listen(&self) -> Result<TcpListener, Error> {
        Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, self.port)).await.map_err(|e| format!("127.0.0.1:{}: {e}", self.port))?)
    }

    /// Runs for good.
    pub async fn serve(self: Arc<Self>, listener: TcpListener, lobby: Arc<Lobby>) {
        loop {
            let Ok((s, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            let (me, lobby) = (self.clone(), lobby.clone());
            tokio::spawn(async move {
                if let Ok(Err(e)) = tokio::time::timeout(Duration::from_secs(5), me.one(s, &lobby)).await {
                    log!("lobby list: {e}");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_with_the_token() {
        let file = std::env::temp_dir().join(format!("d3mp-status-{}.db", std::process::id()));
        let lobby = Lobby::new(demonware::store::Store::open(&file).unwrap(), Default::default());
        let s = Status { port: 0, token: "0123456789abcdef".into() };
        let ask = |what, token| s.answer(what, token, &lobby);
        for wrong in ["", "0123456789abcdeF", "0123456789abcdef0"] {
            assert_eq!(ask("GET /seat/v1/lobbies", wrong).0, "403 Forbidden");
        }
        assert_eq!(ask("GET /", "0123456789abcdef").0, "404 Not Found");
        let (status, body) = ask("GET /seat/v1/lobbies", "0123456789abcdef");
        assert!(status == "200 OK" && body.contains(r#""lobbies":[]"#) && body.contains(r#""online":0"#));
        drop(lobby);
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", file.display()));
        }
    }
}

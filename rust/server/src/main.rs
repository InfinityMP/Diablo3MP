//! diablo3mp-server <address or name players reach it on> <Identity Provider's URL> [data folder]
//! diablo3mp-server export <data folder>
//! diablo3mp-server seasons <data folder> [start <number> | reset <number>]
//!
//! TCP 8460 sign-in (TLS), TCP 8461 lobby, UDP 8461 NAT check. It makes its own certificate authority in the data folder
//! the first time; players need its ca.pem. Scores and heroes are kept in its diablo3mp.db.
//!
//! Players are Infinity accounts, proven by the Identity Provider's tokens for https://<address or name>:8460. With a
//! local address, only local players get in. With any other, the server listens on all its addresses. While it moves
//! to another name, it can take the tokens for both:
//!   D3MP_ALSO_AT   other names or addresses players reach it on, separated by commas (tokens for https://<it>:8460)
//!
//! A server open to the internet can be listed for players' launchers, by these in its environment:
//!   D3MP_BEHOLDER  the Beholder's URL
//!   D3MP_NAME      the server's name there
//!   D3MP_REGION    (optional) its region, such as sa-east
//!
//! A status page on the same machine can ask who plays with whom (GET /seat/v1/lobbies), by these:
//!   D3MP_STATS_PORT        the port, on 127.0.0.1 only
//!   D3MP_STATS_TOKEN_FILE  a file with the token it must send
//!
//! Players who keep flooding it with requests (over 10 a second, after 300 at once, for 30 seconds):
//!   D3MP_FLOOD     watch (the default) only writes them to the log, enforce kicks them, off does not count
//!
//! export prints what a website shows (leaderboards and heroes) as JSON, also while the server runs.

mod announce;
mod identity;
mod status;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use demonware::flood::{Kind, Mode, Who};
use demonware::lobby::Lobby;
use demonware::store::Store;
use demonware::{auth, export, log, nat, seasons};
use identity::Identity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio_rustls::rustls::{self, pki_types::PrivateKeyDer};
use tokio_rustls::TlsAcceptor;

type Error = Box<dyn std::error::Error + Send + Sync>;

const AUTH_PORT: u16 = 8460;
const LOBBY_PORT: u16 = 8461;
/// The name in the certificate; the mod checks it.
const TLS_NAME: &str = "diablo3mp.local";
const MAX_REQUEST: usize = 64 << 10;
/// Connections open at once from one address: a few players behind one router.
const MAX_FROM_ONE: usize = 24;
const MAX_OPEN: usize = 4000;
const DATABASE: &str = "diablo3mp.db";

/// The connections open now, by address.
#[derive(Default, Clone)]
struct Open(Arc<Mutex<HashMap<IpAddr, usize>>>);

struct Counted(Open, IpAddr);

impl Open {
    fn enter(&self, ip: IpAddr) -> Option<Counted> {
        let mut all = self.0.lock().unwrap();
        if all.values().sum::<usize>() >= MAX_OPEN || all.get(&ip).is_some_and(|n| *n >= MAX_FROM_ONE) {
            return None;
        }
        *all.entry(ip).or_default() += 1;
        Some(Counted(self.clone(), ip))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut all = self.0 .0.lock().unwrap();
        if let Some(n) = all.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                all.remove(&self.1);
            }
        }
    }
}

/// The IPv4 address of a host, which may be one itself.
fn address(host: &str) -> Result<Ipv4Addr, Error> {
    let found = (host, AUTH_PORT).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.find_map(|a| match a {
        SocketAddr::V4(a) if !a.ip().is_unspecified() => Some(*a.ip()),
        _ => None,
    });
    Ok(found.ok_or_else(|| format!("{host} has no usable IPv4 address"))?)
}

/// The addresses tokens are made for: this server's own, then those in D3MP_ALSO_AT ("a.example.net, b.example.net").
fn endpoints(own: &str, also: &str) -> Vec<String> {
    let mut all = vec![own.to_string()];
    for host in also.split(',').map(str::trim).filter(|h| !h.is_empty()) {
        let e = format!("https://{}:{AUTH_PORT}", host.to_ascii_lowercase());
        if !all.contains(&e) {
            all.push(e);
        }
    }
    all
}

fn local(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() || ip.is_link_local())
}

/// Writes a file only its owner may read, as keys are.
pub fn write_private(file: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(file)?.write_all(data)
}

fn certificate(dir: &Path) -> Result<rustls::ServerConfig, Error> {
    let (ca, cert, key) = (dir.join("ca.pem"), dir.join("server.pem"), dir.join("server.key"));
    if !(ca.exists() && cert.exists() && key.exists()) {
        std::fs::create_dir_all(dir)?;
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name.push(rcgen::DnType::CommonName, "Diablo3MP server");
        p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Constrained(0));
        p.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::CrlSign];
        let ca_key = rcgen::KeyPair::generate()?;
        let authority = p.self_signed(&ca_key)?;
        let mut p = rcgen::CertificateParams::new([TLS_NAME.to_string()])?;
        p.distinguished_name.push(rcgen::DnType::CommonName, TLS_NAME);
        p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        let own_key = rcgen::KeyPair::generate()?;
        // (the authority's key is not kept: it signs this one certificate)
        std::fs::write(&cert, p.signed_by(&own_key, &authority, &ca_key)?.pem())?;
        write_private(&key, own_key.serialize_pem().as_bytes())?;
        std::fs::write(&ca, authority.pem())?;
    }
    let chain = rustls_pemfile::certs(&mut &std::fs::read(&cert)?[..]).collect::<Result<Vec<_>, _>>()?;
    let key: PrivateKeyDer = rustls_pemfile::private_key(&mut &std::fs::read(&key)?[..])?.ok_or("server.key holds no key")?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(chain, key)?)
}

/// One HTTP request: its method and path, its bearer token, and its body.
async fn request(s: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin)) -> Result<(String, String, Vec<u8>), Error> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > MAX_REQUEST || s.read_buf(&mut buf).await? == 0 {
            return Err("an incomplete request".into());
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
    };
    let length: usize = header("content-length").unwrap_or("0").parse()?;
    if length > MAX_REQUEST {
        return Err("a request too large".into());
    }
    if header("expect").is_some() {
        s.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
    }
    let mut body = buf.split_off(head_end);
    while body.len() < length {
        if s.read_buf(&mut body).await? == 0 {
            return Err("an incomplete body".into());
        }
    }
    body.truncate(length);
    let token = header("authorization").and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").to_string();
    Ok((head.split_whitespace().take(2).collect::<Vec<_>>().join(" "), token, body))
}

/// Why a request gets no answer: its status, and the reason for the log and the player.
type Refused = (&'static str, String);

fn forbidden(why: impl ToString) -> Refused {
    ("403 Forbidden", why.to_string())
}

fn too_many(why: String) -> Refused {
    ("429 Too Many Requests", why)
}

/// The friends of a player, for the mod.
async fn friends(token: &str, ip: IpAddr, lobby: &Lobby, identity: Arc<Identity>) -> Result<String, Refused> {
    let proven = match auth::carried(token) {
        Some(who) => {
            let (i, w) = (identity.clone(), who.clone());
            tokio::task::spawn_blocking(move || i.player(&w)).await.map_err(forbidden)?.map(|p| (who, p))
        }
        None => Err("no identity token".into()),
    };
    match proven {
        Ok((who, player)) => {
            lobby.count(&player, ip, Kind::Friends).map_err(|(why, _)| too_many(why))?;
            let list = tokio::task::spawn_blocking(move || identity.friends(&who)).await.map_err(forbidden)?;
            Ok(lobby.friends(&list.map_err(forbidden)?))
        }
        Err(why) => {
            lobby.count_address(Who::Address(ip), ip, Kind::Friends).map_err(too_many)?;
            Err(forbidden(why))
        }
    }
}

async fn admit(body: &[u8], ip: IpAddr, lobby: &Lobby, identity: Arc<Identity>) -> Result<String, Refused> {
    lobby.count_address(Who::Address(ip), ip, Kind::SignIn).map_err(too_many)?;
    let r = auth::parse(body).map_err(forbidden)?;
    let who = auth::carried(&r.token).ok_or_else(|| forbidden("no identity token"))?;
    let p = tokio::task::spawn_blocking(move || identity.player(&who)).await.map_err(forbidden)?.map_err(forbidden)?;
    if let Some(why) = lobby.flood.timed_out(Who::Player(p.id)) {
        return Err(too_many(format!("{}: {why}", p.name)));
    }
    log!("sign-in: {}", p.name);
    Ok(auth::admit(&r, p, &lobby.tickets).ok_or_else(|| forbidden("too many players"))?)
}

async fn sign_in(stream: TcpStream, ip: IpAddr, tls: TlsAcceptor, lobby: &Lobby, identity: Arc<Identity>) -> Result<(), Error> {
    let mut s = match tls.accept(stream).await {
        Ok(s) => s,
        // (a launcher or starter only looked whether the server is there)
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let (what, token, body) = request(&mut s).await?;
    let (part, reply) = match what.as_str() {
        "GET /friends" => ("friends", friends(&token, ip, lobby, identity).await),
        "POST /auth/" => ("sign-in", admit(&body, ip, lobby, identity).await),
        _ => {
            let counted = lobby.count_address(Who::Address(ip), ip, Kind::OtherHttp).map_err(too_many);
            ("sign-in", counted.and(Err(("404 Not Found", format!("{what:?} not served")))))
        }
    };
    let (status, body) = match reply {
        Ok(b) => ("200 OK", b),
        Err((status, why)) => {
            log!("{part}: refused: {why}");
            // (only a flood's reason is the player's to know)
            (status, if status.starts_with("429") { serde_json::json!({ "error": why }).to_string() } else { String::new() })
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await?;
    s.write_all(body.as_bytes()).await?;
    s.shutdown().await?;
    Ok(())
}

const USAGE: &str = "usage: diablo3mp-server <address or name players reach it on> <Identity Provider's URL> [data folder]
       diablo3mp-server export <data folder>
       diablo3mp-server seasons <data folder> [start <number> | reset <number>]";

/// Lists the seasons; `start <number>` starts that one now (and ends the one running). A running server takes it at
/// once: players get it when their game next connects.
fn season_command(store: &Store, what: Option<&str>, number: Option<&str>) -> Result<(), Error> {
    match (what, number) {
        (None, _) => {}
        (Some("start"), Some(n)) => {
            let n: u32 = n.parse().map_err(|_| format!("not a season number: {n}"))?;
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
            store.start_season(n, at)?;
        }
        // (going down is only for starting over: see Store::reset_seasons)
        (Some("reset"), Some(n)) => {
            let n: u32 = n.parse().map_err(|_| format!("not a season number: {n}"))?;
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
            store.reset_seasons(n, at)?;
            println!("Started over at season {n}: the heroes and account saves players uploaded are gone (their sign-ins stay), and their saves must be new.");
        }
        _ => return Err(USAGE.into()),
    }
    let (list, now) = seasons::current(store)?;
    for s in &list {
        let theme = if s.theme().is_empty() { "no theme".into() } else { s.theme().join(" + ") };
        let state = match s {
            s if *s == now.season && now.running => "  <- running",
            s if *s == now.season => "  <- ended",
            s if s.start > now.season.start => "  <- next",
            _ => "",
        };
        println!("season {:>3}  {}  to  {}  {theme}{state}", s.number, seasons::plain(s.start), seasons::plain(s.end));
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1);
    let (host, url) = match (args.next(), args.next()) {
        (Some(what), Some(data)) if what == "export" => {
            let file = Path::new(&data).join(DATABASE);
            if !file.exists() {
                return Err(format!("{} does not exist", file.display()).into());
            }
            println!("{}", export::export(&Store::open(&file)?)?);
            return Ok(());
        }
        (Some(what), Some(data)) if what == "seasons" => {
            let file = Path::new(&data).join(DATABASE);
            if !file.exists() {
                return Err(format!("{} does not exist", file.display()).into());
            }
            return season_command(&Store::open(&file)?, args.next().as_deref(), args.next().as_deref());
        }
        (Some(host), Some(url)) if url.starts_with("http") => (host.to_ascii_lowercase(), url),
        _ => return Err(USAGE.into()),
    };
    let ip = address(&host)?;
    let only_local = local(ip.into());
    let bind = if only_local { ip } else { Ipv4Addr::UNSPECIFIED };
    let data = args.next().unwrap_or_else(|| "diablo3mp-data".into());
    let tls = TlsAcceptor::from(Arc::new(certificate(Path::new(&data))?));
    let flood: Mode = match std::env::var("D3MP_FLOOD").ok().filter(|v| !v.is_empty()) {
        Some(v) => v.parse().map_err(|e| format!("D3MP_FLOOD: {e}"))?,
        None => Mode::default(),
    };
    let lobby = Arc::new(Lobby::new(Store::open(&Path::new(&data).join(DATABASE))?, flood));
    let open = Open::default();
    let sign_ins = TcpListener::bind((bind, AUTH_PORT)).await?;
    let lobbies = TcpListener::bind((bind, LOBBY_PORT)).await?;
    let udp = UdpSocket::bind((bind, LOBBY_PORT)).await?;
    let endpoint = format!("https://{host}:{AUTH_PORT}");
    let listing = if only_local { None } else { announce::Listing::from_environment(Path::new(&data), &endpoint, &url)? };
    let status = match status::Status::from_environment()? {
        Some(s) => Some((s.listen().await?, Arc::new(s))),
        None => None,
    };
    let also = std::env::var("D3MP_ALSO_AT").unwrap_or_default();
    let identity = Arc::new(Identity::new(&url, endpoints(&endpoint, &also)));
    log!("Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow");
    let who = if only_local { "local players only" } else { "open to the internet" };
    log!("Diablo3MP server {} on {host} ({ip}): sign-in {AUTH_PORT}, lobby {LOBBY_PORT}, {who}", env!("CARGO_PKG_VERSION"));

    log!("players who flood the server: {}", format!("{flood:?}").to_lowercase());
    let l = lobby.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            l.flood.sweep();
        }
    });

    let (i, l) = (identity.clone(), lobby.clone());
    std::thread::spawn(move || i.watch(&l));
    if let Some(listing) = listing {
        let l = lobby.clone();
        std::thread::spawn(move || listing.keep(&l));
    }
    if let Some((listener, s)) = status {
        log!("lobby list: {} for this machine", listener.local_addr()?);
        tokio::spawn(s.serve(listener, lobby.clone()));
    }
    let l = lobby.clone();
    tokio::spawn(async move { nat::serve(udp, SocketAddrV4::new(ip, LOBBY_PORT), &l).await });
    loop {
        tokio::select! {
            r = sign_ins.accept() => {
                let Ok((s, from)) = r else { continue };
                let Some(counted) = open.enter(from.ip()).filter(|_| !only_local || local(from.ip())) else { continue };
                let (tls, lobby, identity) = (tls.clone(), lobby.clone(), identity.clone());
                tokio::spawn(async move {
                    let _counted = counted;
                    match tokio::time::timeout(Duration::from_secs(20), sign_in(s, from.ip(), tls, &lobby, identity)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => log!("sign-in: {e}"),
                        Err(_) => log!("sign-in: took too long"),
                    }
                });
            }
            r = lobbies.accept() => {
                let Ok((s, from)) = r else { continue };
                let Some(counted) = open.enter(from.ip()).filter(|_| !only_local || local(from.ip())) else { continue };
                let play = lobby.clone().serve(s, from.ip());
                tokio::spawn(async move {
                    let _counted = counted;
                    play.await;
                });
            }
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn its_addresses() {
        let own = "https://diablo3mp.infinitymp.dev:8460";
        assert_eq!(endpoints(own, ""), [own]);
        assert_eq!(endpoints(own, " Play.Example.net , ,diablo3mp.infinitymp.dev"), [own, "https://play.example.net:8460"]);
    }
}
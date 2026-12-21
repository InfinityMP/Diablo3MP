//! diablo3mp-server <address or name players reach it on> <Identity Provider's URL> [data folder]
//! diablo3mp-server export <data folder>
//!
//! TCP 8460 sign-in (TLS), TCP 8461 lobby, UDP 8461 NAT check. It makes its own certificate authority in the data folder
//! the first time; players need its ca.pem. Scores and heroes are kept in its diablo3mp.db.
//!
//! Players are Infinity accounts, proven by the Identity Provider's tokens for https://<address or name>:8460. With a
//! local address, only local players get in. With any other, the server listens on all its addresses.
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
//! export prints what a website shows (leaderboards and heroes) as JSON, also while the server runs.

mod announce;
mod identity;
mod status;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use demonware::lobby::Lobby;
use demonware::store::Store;
use demonware::{auth, export, log, nat};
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

async fn admit(body: &[u8], lobby: &Lobby, identity: Arc<Identity>) -> Result<String, String> {
    let r = auth::parse(body)?;
    let who = auth::carried(&r.token).ok_or("no identity token")?;
    let p = tokio::task::spawn_blocking(move || identity.player(&who)).await.map_err(|e| e.to_string())??;
    log!("sign-in: {}", p.name);
    Ok(auth::admit(&r, p, &lobby.tickets).ok_or("too many players")?)
}

async fn sign_in(stream: TcpStream, tls: TlsAcceptor, lobby: &Lobby, identity: Arc<Identity>) -> Result<(), Error> {
    let mut s = match tls.accept(stream).await {
        Ok(s) => s,
        // (a launcher or starter only looked whether the server is there)
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let (what, token, body) = request(&mut s).await?;
    let reply = if what == "GET /friends" {
        let list = match auth::carried(&token) {
            Some(who) => tokio::task::spawn_blocking(move || identity.friends(&who)).await?,
            None => Err("no identity token".into()),
        };
        list.map(|l| lobby.friends(&l)).map_err(|why| {
            log!("friends: refused: {why}");
            "403 Forbidden"
        })
    } else if what != "POST /auth/" {
        log!("sign-in: {what:?} not served");
        Err("404 Not Found")
    } else {
        admit(&body, lobby, identity).await.map_err(|why| {
            log!("sign-in: refused: {why}");
            "403 Forbidden"
        })
    };
    let (status, body) = match reply {
        Ok(b) => ("200 OK", b),
        Err(status) => (status, String::new()),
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
        (Some(host), Some(url)) if url.starts_with("http") => (host.to_ascii_lowercase(), url),
        _ => return Err("usage: diablo3mp-server <address or name players reach it on> <Identity Provider's URL> [data folder]".into()),
    };
    let ip = address(&host)?;
    let only_local = local(ip.into());
    let bind = if only_local { ip } else { Ipv4Addr::UNSPECIFIED };
    let data = args.next().unwrap_or_else(|| "diablo3mp-data".into());
    let tls = TlsAcceptor::from(Arc::new(certificate(Path::new(&data))?));
    let lobby = Arc::new(Lobby::new(Store::open(&Path::new(&data).join(DATABASE))?));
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
    let identity = Arc::new(Identity::new(&url, endpoint));
    log!("Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow");
    let who = if only_local { "local players only" } else { "open to the internet" };
    log!("Diablo3MP server {} on {host} ({ip}): sign-in {AUTH_PORT}, lobby {LOBBY_PORT}, {who}", env!("CARGO_PKG_VERSION"));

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
                    match tokio::time::timeout(Duration::from_secs(20), sign_in(s, tls, &lobby, identity)).await {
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

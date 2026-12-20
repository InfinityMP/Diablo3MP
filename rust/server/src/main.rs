//! diablo3mp-server <address players reach it on> <Identity Provider's URL> [data folder]
//!
//! TCP 8460 sign-in (TLS), TCP 8461 lobby, UDP 8461 NAT check. It makes its own certificate authority in the data folder
//! the first time; players need its ca.pem.
//!
//! Players are Infinity accounts, proven by the Identity Provider's tokens for https://<address>:8460. Only local
//! networks for now: players cannot reach each other across the internet yet.

mod identity;

use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use demonware::lobby::Lobby;
use demonware::{auth, log, nat};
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

fn local(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() || ip.is_link_local())
}

fn certificate(dir: &Path) -> Result<rustls::ServerConfig, Error> {
    let (ca, cert, key) = (dir.join("ca.pem"), dir.join("server.pem"), dir.join("server.key"));
    if !(ca.exists() && cert.exists() && key.exists()) {
        std::fs::create_dir_all(dir)?;
        let mut p = rcgen::CertificateParams::default();
        p.distinguished_name.push(rcgen::DnType::CommonName, "Diablo3MP local server");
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
        std::fs::write(&key, own_key.serialize_pem())?;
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
    let mut s = tls.accept(stream).await?;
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
    let (ip, url) = match (args.next().and_then(|a| a.parse::<Ipv4Addr>().ok()), args.next()) {
        (Some(ip), Some(url)) if url.starts_with("http") => (ip, url),
        _ => return Err("usage: diablo3mp-server <address players reach it on> <Identity Provider's URL> [data folder]".into()),
    };
    if !local(ip.into()) {
        return Err("only local addresses for now".into());
    }
    let data = args.next().unwrap_or_else(|| "diablo3mp-data".into());
    let tls = TlsAcceptor::from(Arc::new(certificate(Path::new(&data))?));
    let lobby = Arc::new(Lobby::default());
    let sign_ins = TcpListener::bind((ip, AUTH_PORT)).await?;
    let lobbies = TcpListener::bind((ip, LOBBY_PORT)).await?;
    let udp = UdpSocket::bind((ip, LOBBY_PORT)).await?;
    let identity = Arc::new(Identity::new(&url, format!("https://{ip}:{AUTH_PORT}")));
    log!("Built on NobodyPlaysLonelyNow by anarqz, https://github.com/InfinityMP/NobodyPlaysLonelyNow");
    log!("Diablo3MP server {} on {ip}: sign-in {AUTH_PORT}, lobby {LOBBY_PORT} (local networks only)", env!("CARGO_PKG_VERSION"));

    let (i, l) = (identity.clone(), lobby.clone());
    std::thread::spawn(move || i.watch(&l));
    let l = lobby.clone();
    tokio::spawn(async move { nat::serve(udp, SocketAddrV4::new(ip, LOBBY_PORT), &l).await });
    loop {
        tokio::select! {
            r = sign_ins.accept() => {
                let Ok((s, from)) = r else { continue };
                if !local(from.ip()) { continue }
                let (tls, lobby, identity) = (tls.clone(), lobby.clone(), identity.clone());
                tokio::spawn(async move {
                    match tokio::time::timeout(Duration::from_secs(20), sign_in(s, tls, &lobby, identity)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => log!("sign-in: {e}"),
                        Err(_) => log!("sign-in: took too long"),
                    }
                });
            }
            r = lobbies.accept() => {
                let Ok((s, from)) = r else { continue };
                if !local(from.ip()) { continue }
                tokio::spawn(lobby.clone().serve(s, from.ip()));
            }
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

// SPDX-License-Identifier: GPL-2.0-or-later
//! ssl: the game's encrypted connections, on Windows' own TLS (SChannel) or, on Linux, rustls with graviola (graviola.rs).
//! Only the server's certificate authority (D3MP_CA) is trusted, and the certificate must carry the server's name; what
//! the game itself would trust is not used.

use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;


use crate::host::{self, Req, Resp};
use crate::sockets::{self, Sock};
use crate::{config, log};

pub const NAME: &str = "diablo3mp.local";
const LIMIT: Duration = Duration::from_secs(15);

const fn result(description: u32) -> u32 {
    123 | description << 9
}
const NO_SOCKET: u32 = result(103);
const WOULD_BLOCK: u32 = result(204);
const TIMEOUT: u32 = result(205);
const NOT_TRUSTED: u32 = result(301);
const FAILED: u32 = result(999);

/// An encrypted connection, whichever TLS made it.
trait Channel: Read + Write + Send {}
impl<T: Read + Write + Send> Channel for T {}

/// What trusts the server's certificate authority, and no other.
#[cfg(windows)]
type Connector = native_tls::TlsConnector;
#[cfg(target_os = "linux")]
type Connector = Arc<rustls::ClientConfig>;

#[cfg(windows)]
fn trusting(pem: &[u8]) -> Result<Connector, String> {
    let ca = native_tls::Certificate::from_pem(pem).map_err(|e| e.to_string())?;
    native_tls::TlsConnector::builder()
        .min_protocol_version(Some(native_tls::Protocol::Tlsv12))
        .disable_built_in_roots(true)
        .add_root_certificate(ca)
        .build()
        .map_err(|e| e.to_string())
}
#[cfg(target_os = "linux")]
fn trusting(pem: &[u8]) -> Result<Connector, String> {
    crate::graviola::config(pem)
}

pub fn connector() -> Result<Connector, String> {
    std::fs::read(&config().ca)
        .map_err(|e| e.to_string())
        .and_then(|pem| trusting(&pem))
        .map_err(|e| format!("the certificate authority cannot be used: {e}"))
}

#[cfg(windows)]
fn handshake(connector: Connector, wire: Wire) -> Result<Box<dyn Channel>, String> {
    Ok(Box::new(connector.connect(NAME, wire).map_err(|e| e.to_string())?))
}
#[cfg(target_os = "linux")]
fn handshake(connector: Connector, wire: Wire) -> Result<Box<dyn Channel>, String> {
    Ok(Box::new(crate::graviola::connect(connector, NAME, wire).map_err(|e| e.to_string())?))
}

/// The game's socket. It waits only when it is told to.
#[derive(Debug)]
struct Wire {
    sock: Arc<Sock>,
    waits: Arc<AtomicBool>,
}

impl Wire {
    fn run(&self, events: i16, mut f: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
        loop {
            match f() {
                Err(e) if e.kind() == ErrorKind::WouldBlock && self.waits.load(Relaxed) => {
                    if !self.sock.wait(events, Some(LIMIT)) {
                        return Err(ErrorKind::TimedOut.into());
                    }
                }
                r => return r,
            }
        }
    }
}

impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.run(1, || self.sock.read_now(b))
    }
}
impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.run(4, || self.sock.write_now(b))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Connection {
    fd: Option<u32>,
    sock: Option<Arc<Sock>>,
    stream: Option<Box<dyn Channel>>,
    waits: Arc<AtomicBool>,
    nonblocking: bool,
    keeps_socket: bool,
    host: Vec<u8>,
    /// Decrypted, not read by the game yet.
    ready: Vec<u8>,
    ended: bool,
}

impl Connection {
    fn handshake(&mut self) -> Result<(), u32> {
        let sock = self.sock.clone().ok_or(NO_SOCKET)?;
        let connector = connector().map_err(|e| {
            log!("tls: {e}");
            NOT_TRUSTED
        })?;
        self.waits.store(true, Relaxed);
        match handshake(connector, Wire { sock, waits: self.waits.clone() }) {
            Ok(s) => {
                log!("tls: connected, the server's certificate is trusted");
                self.stream = Some(s);
                Ok(())
            }
            Err(e) => {
                log!("tls: no connection: {e}");
                Err(NOT_TRUSTED)
            }
        }
    }

    /// Has at least one byte ready, or the end. waits: for as long as it takes (up to LIMIT).
    fn fill(&mut self, waits: bool) -> Result<(), u32> {
        if !self.ready.is_empty() || self.ended {
            return Ok(());
        }
        let s = self.stream.as_mut().ok_or(FAILED)?;
        self.waits.store(waits, Relaxed);
        let mut b = [0; 16 << 10];
        match s.read(&mut b) {
            Ok(0) => self.ended = true,
            Ok(n) => self.ready.extend(&b[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Err(WOULD_BLOCK),
            Err(e) if e.kind() == ErrorKind::TimedOut => return Err(TIMEOUT),
            Err(e) if matches!(e.kind(), ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset) => self.ended = true,
            Err(e) => {
                log!("tls: reading failed: {e}");
                return Err(FAILED);
            }
        }
        Ok(())
    }

    fn read(&mut self, out: &mut [u8], peek: bool) -> Result<u32, u32> {
        self.fill(!self.nonblocking)?;
        let n = self.ready.len().min(out.len());
        out[..n].copy_from_slice(&self.ready[..n]);
        if !peek {
            self.ready.drain(..n);
        }
        Ok(n as u32)
    }

    fn write(&mut self, b: &[u8]) -> Result<u32, u32> {
        let s = self.stream.as_mut().ok_or(FAILED)?;
        self.waits.store(true, Relaxed); // (requests are small: always sent whole)
        s.write_all(b).and_then(|()| s.flush()).map_err(|e| {
            log!("tls: writing failed: {e}");
            FAILED
        })?;
        Ok(b.len() as u32)
    }
}

fn connection(c: &Mutex<Connection>, req: &Req, resp: &mut Resp) {
    let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
    let counted = |r: Result<u32, u32>, resp: &mut Resp| match r {
        Ok(n) => resp.u32(0, n),
        Err(e) => {
            resp.u32(0, 0);
            resp.result = e;
        }
    };
    if !matches!(req.cmd, 10..=14) && sockets::trace() {
        log!("tls: connection cmd {} {}", req.cmd, req.shape());
    }
    match req.cmd {
        0 => {
            // SetSocketDescriptor: from here on the socket is this connection's, unless the game asked to keep it
            let fd = req.u32(0);
            c.sock = sockets::get(fd);
            c.fd = Some(fd);
            if c.sock.is_none() {
                resp.result = NO_SOCKET;
            }
            resp.u32(0, if c.keeps_socket { fd } else { u32::MAX });
        }
        1 => c.host = req.input(0).to_vec(),       // SetHostName
        2 => {}                                    // SetVerifyOption (always verified)
        3 => c.nonblocking = req.u32(0) == 2,      // SetIoMode
        4 => resp.u32(0, c.fd.unwrap_or(u32::MAX)), // GetSocketDescriptor
        5 => {
            // GetHostName
            let out = req.output(0);
            let n = c.host.len().min(out.len());
            out[..n].copy_from_slice(&c.host[..n]);
            resp.u32(0, n as u32);
        }
        6 => resp.u32(0, 3),                                    // GetVerifyOption
        7 => resp.u32(0, if c.nonblocking { 2 } else { 1 }),    // GetIoMode
        8 | 9 => {
            // DoHandshake, DoHandshakeGetServerCert (no certificate given)
            if let Err(e) = c.handshake() {
                resp.result = e;
            }
            if req.cmd == 9 {
                resp.put(0, &[0; 8]);
            }
        }
        10 => counted(c.read(req.output(0), false), resp),
        11 => counted(c.write(req.input(0)), resp),
        12 => {
            // Pending
            let _ = c.fill(false);
            resp.u32(0, c.ready.len() as u32);
        }
        13 => counted(c.read(req.output(0), true), resp),
        14 => {
            // Poll(events: 1 read, 2 write; milliseconds)
            let (events, limit) = (req.u32(0), req.u32(4));
            let mut found = events & 2;
            if events & 1 != 0 {
                let mut now = c.fill(false);
                if now == Err(WOULD_BLOCK) && found == 0 {
                    let limit = (limit != u32::MAX).then(|| Duration::from_millis(limit as u64));
                    if c.sock.as_ref().is_some_and(|s| s.wait(1, limit)) {
                        now = c.fill(false);
                    }
                }
                found |= (now != Err(WOULD_BLOCK)) as u32;
            }
            resp.u32(0, found);
            if found == 0 {
                resp.result = TIMEOUT;
            }
        }
        16 | 18 | 21 => resp.u32(0, 0),
        22 => {
            // SetOption(value, option 0: the game keeps its socket)
            if req.u32(4) == 0 {
                c.keeps_socket = req.data().first().is_some_and(|v| *v != 0);
            }
        }
        24 | 27 => resp.put(0, &[0; 8]),
        _ => {}
    }
}

fn context(req: &Req, resp: &mut Resp) {
    static IDS: AtomicU64 = AtomicU64::new(1);
    match req.cmd {
        1 | 3 => resp.u32(0, 0), // GetOption, GetConnectionCount
        2 => {
            let c = Mutex::new(Connection::default());
            resp.object(host::service(c"ssl:ISslConnection", Box::new(move |q, r| connection(&c, q, r))));
        }
        // Certificates of the game's own: not used, but each gets an id
        4 | 5 | 8 | 10 | 12 => resp.put(0, &IDS.fetch_add(1, Relaxed).to_le_bytes()),
        _ => {}
    }
}

pub fn root(req: &Req, resp: &mut Resp) {
    match req.cmd {
        0 => resp.object(host::service(c"ssl:ISslContext", Box::new(context))),
        1..=3 => resp.u32(0, 0),
        _ => {} // SetInterfaceVersion
    }
}

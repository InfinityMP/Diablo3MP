// SPDX-License-Identifier: GPL-2.0-or-later
//! bsd: the game's sockets, as real ones.
//!
//! TCP reaches only the Diablo3MP server. To the game, the server has an address that exists nowhere else (SERVER), so
//! it cannot be mixed up with a player on the same computer; its ports are translated here too. UDP also goes to the
//! other players, whose addresses the server and the host give the game, or through the server when they cannot be
//! reached (relay.rs).

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

use crate::host::{self, Req, Resp};
use crate::os::errno::*;
use crate::{config, log, os, relay};

/// The server as the game sees it: 198.51.100.1 (TEST-NET-2, never a real host).
pub const SERVER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const GAME_AUTH: u16 = 443;
const GAME_LOBBY: u16 = 3074;
pub const REAL_AUTH: u16 = 8460;
const REAL_LOBBY: u16 = 8461;

const NONBLOCK: u32 = 0x2000_0000; // (in a socket's type)
const O_NONBLOCK: u32 = 0x800;
const MSG_PEEK_: u32 = 2;
const MSG_DONTWAIT: u32 = 0x80;

/// When connecting, how long after its start (ms) a fresh connection is tried beside the ones that have no answer yet.
/// On some networks one connection stays without an answer for half a minute while the next gets through at once.
const FRESH: [u64; 10] = [500, 1000, 1700, 2500, 4000, 6000, 9000, 13000, 18000, 24000];

const FIRST: usize = 3;
const MAX: usize = 64;

/// A TCP connection being made: the first to get through becomes the game's.
#[derive(Debug)]
struct Attempts {
    since: Instant,
    to: SocketAddrV4,
    /// Those still without an answer, but for the socket's own.
    fresh: Vec<os::Raw>,
    /// Whether the socket's own is still without an answer.
    own: bool,
    tried: usize,
}

#[derive(Debug)]
pub struct Sock {
    /// (another one once a fresh connection got through first; never changes after that)
    s: Mutex<os::Raw>,
    tcp: bool,
    nonblocking: AtomicBool,
    timeout_ms: AtomicU64,
    /// How connecting ended, until the game asks.
    error: AtomicU32,
    /// UDP: it has sent to the server, so it is kept reachable from there.
    to_server: AtomicBool,
    /// The game's options, for a fresh connection.
    options: Mutex<Vec<(u32, u32, [u8; 4])>>,
    /// TCP: until it is connected, or cannot be.
    connecting: Mutex<Option<Attempts>>,
    /// TCP: it could not be connected.
    failed: AtomicBool,
}

impl Drop for Sock {
    fn drop(&mut self) {
        if let Some(a) = self.connecting.lock().unwrap().take() {
            log!("socket: given up after {:.3} s of connecting", a.since.elapsed().as_secs_f64());
            a.fresh.into_iter().for_each(os::close);
        }
        relay::forget(self.id());
        os::close(self.raw());
    }
}

static TABLE: Mutex<[Option<Arc<Sock>>; MAX]> = Mutex::new([const { None }; MAX]);

pub fn get(fd: u32) -> Option<Arc<Sock>> {
    TABLE.lock().unwrap().get((fd as usize).checked_sub(FIRST)?)?.clone()
}

fn take(fd: u32) -> Option<Arc<Sock>> {
    TABLE.lock().unwrap().get_mut((fd as usize).checked_sub(FIRST)?)?.take()
}

/// Where a packet or connection to a really goes; None: not allowed.
fn outward(a: SocketAddrV4, tcp: bool) -> Option<SocketAddrV4> {
    let server = config().server;
    match (*a.ip() == SERVER, tcp, a.port()) {
        (true, true, GAME_AUTH) => Some(SocketAddrV4::new(server, REAL_AUTH)),
        (true, _, GAME_LOBBY) => Some(SocketAddrV4::new(server, REAL_LOBBY)),
        (true, ..) | (false, true, _) => None,
        (false, false, port) => {
            let ip = a.ip();
            (port >= 1024 && !ip.is_unspecified() && !ip.is_loopback() && !ip.is_broadcast() && !ip.is_multicast()).then_some(a)
        }
    }
}

/// Who a packet is from, as the game knows them.
fn inward(a: SocketAddrV4) -> SocketAddrV4 {
    if *a.ip() == config().server && a.port() == REAL_LOBBY {
        SocketAddrV4::new(SERVER, GAME_LOBBY)
    } else {
        a
    }
}

// The game's addresses: size, family, port and address in network order, 8 zeros
fn read_address(b: &[u8]) -> Option<SocketAddrV4> {
    (b.len() >= 8 && b[1] == 2)
        .then(|| SocketAddrV4::new(Ipv4Addr::new(b[4], b[5], b[6], b[7]), u16::from_be_bytes([b[2], b[3]])))
}

fn write_address(out: &mut [u8], a: SocketAddrV4) -> u32 {
    let mut v = [0u8; 16];
    v[..2].copy_from_slice(&[16, 2]);
    v[2..4].copy_from_slice(&a.port().to_be_bytes());
    v[4..8].copy_from_slice(&a.ip().octets());
    let n = out.len().min(16);
    out[..n].copy_from_slice(&v[..n]);
    if n > 0 { 16 } else { 0 }
}

impl Sock {
    fn new(tcp: bool, nonblocking: bool) -> Result<Sock, i32> {
        let s = os::open(tcp)?; // (it never waits itself: waits are done here, so that they end with the game)
        Ok(Sock {
            s: s.into(),
            tcp,
            nonblocking: nonblocking.into(),
            timeout_ms: 0.into(),
            error: 0.into(),
            to_server: false.into(),
            options: Mutex::default(),
            connecting: Mutex::new(None),
            failed: false.into(),
        })
    }

    fn raw(&self) -> os::Raw {
        *self.s.lock().unwrap()
    }

    /// For the relay: which socket this is.
    fn id(&self) -> usize {
        self.raw() as usize
    }

    /// Waits for events (IN, OUT). False: not in time, or the game is stopping.
    pub fn wait(&self, events: i16, limit: Option<Duration>) -> bool {
        let end = limit.map(|d| Instant::now() + d);
        loop {
            if host::stopping() {
                return false;
            }
            let left = end.map_or(100, |e| e.saturating_duration_since(Instant::now()).as_millis().min(100) as i32);
            if poll(&mut [(Some(self), events, 0)], left) > 0 {
                return true;
            }
            if end.is_some_and(|e| Instant::now() >= e) {
                return false;
            }
        }
    }

    fn limit(&self) -> Option<Duration> {
        Some(self.timeout_ms.load(Relaxed)).filter(|ms| *ms > 0).map(Duration::from_millis)
    }

    /// For TLS: what there is now.
    pub fn read_now(&self, b: &mut [u8]) -> io::Result<usize> {
        os::read(self.raw(), b)
    }
    pub fn write_now(&self, b: &[u8]) -> io::Result<usize> {
        os::write(self.raw(), b)
    }

    fn connect(&self, to: SocketAddrV4) -> Result<(), i32> {
        let real = outward(to, self.tcp).ok_or_else(|| {
            log!("socket: connecting to {to} refused");
            E_NETUNREACH
        })?;
        let mut connecting = self.connecting.lock().unwrap();
        if connecting.is_some() {
            return Err(E_ALREADY);
        }
        self.failed.store(false, Relaxed);
        let begun = os::connect(self.raw(), real);
        if self.tcp && matches!(begun, Err(E_AGAIN | E_INPROGRESS)) {
            *connecting = Some(Attempts { since: Instant::now(), to: real, fresh: Vec::new(), own: true, tried: 0 });
        }
        drop(connecting);
        match begun {
            Ok(()) => Ok(()),
            Err(E_AGAIN | E_INPROGRESS) if self.nonblocking.load(Relaxed) => Err(E_INPROGRESS),
            Err(E_AGAIN | E_INPROGRESS) => {
                if !self.wait(OUT, Some(Duration::from_secs(30))) {
                    return Err(E_TIMEDOUT);
                }
                match self.take_error() {
                    0 => Ok(()),
                    e => Err(e),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Goes on with connecting. True: still without an answer.
    fn still_connecting(&self) -> bool {
        let mut connecting = self.connecting.lock().unwrap();
        let Some(a) = connecting.as_mut() else { return false };
        let own = self.raw();
        let open: Vec<_> = a.own.then_some(own).into_iter().chain(a.fresh.iter().copied()).collect();
        let events = os::poll(&open.iter().map(|s| (*s, OUT)).collect::<Vec<_>>(), 0);
        for (s, _) in open.into_iter().zip(events).filter(|(_, found)| found & (OUT | ERR | HUP) != 0) {
            let error = os::take_error(s);
            if error == 0 && os::name(s, true).is_ok() {
                let after = a.since.elapsed().as_secs_f64();
                match a.tried {
                    0 => log!("socket: connected after {after:.3} s"),
                    n => log!("socket: connected after {after:.3} s, tried {} times", n + 1),
                }
                a.fresh.iter().filter(|f| **f != s).for_each(|f| os::close(*f));
                if s != own {
                    *self.s.lock().unwrap() = s;
                    os::close(own);
                }
                *connecting = None;
                return false;
            }
            self.error.store(if error == 0 { E_CONNREFUSED } else { error } as u32, Relaxed);
            if s == own {
                a.own = false; // (closed with the socket, or when another gets through)
            } else {
                a.fresh.retain(|f| *f != s);
                os::close(s);
            }
        }
        if !a.own && a.fresh.is_empty() {
            log!("socket: not connected after {:.3} s: error {}", a.since.elapsed().as_secs_f64(), self.error.load(Relaxed));
            self.failed.store(true, Relaxed);
            *connecting = None;
            return false;
        }
        if FRESH.get(a.tried).is_some_and(|ms| a.since.elapsed() >= Duration::from_millis(*ms)) {
            a.tried += 1;
            if let Ok(s) = os::open(true) {
                for (level, option, v) in self.options.lock().unwrap().iter() {
                    os::set_option(s, *level, *option, v);
                }
                match os::connect(s, a.to) {
                    Ok(()) | Err(E_AGAIN | E_INPROGRESS) => a.fresh.push(s),
                    Err(_) => os::close(s),
                }
            }
        }
        true
    }

    fn take_error(&self) -> i32 {
        if self.still_connecting() {
            return 0;
        }
        let kept = self.error.swap(0, Relaxed) as i32;
        if self.tcp && !self.failed.load(Relaxed) {
            return os::take_error(self.raw()); // (kept: of an attempt that another one made up for)
        }
        match os::take_error(self.raw()) {
            0 => kept,
            e => e,
        }
    }

    fn send(&self, b: &[u8], to: Option<SocketAddrV4>, flags: u32) -> Result<i32, i32> {
        let mut wrapped = None;
        let to = match to {
            Some(a) if !self.tcp => {
                let real = outward(a, false).ok_or(E_NETUNREACH)?;
                let server = SocketAddrV4::new(config().server, REAL_LOBBY);
                if real == server {
                    self.to_server.store(true, Relaxed);
                    Some(real)
                } else if relay::through_server(self.id(), real) {
                    wrapped = Some(relay::wrap(real, b));
                    Some(server)
                } else if relay::blocked() {
                    return Ok(b.len().min(1 << 30) as i32); // (lost on the way, as far as anyone can tell)
                } else {
                    Some(real)
                }
            }
            _ => None,
        };
        let packet = wrapped.as_deref().unwrap_or(b);
        loop {
            let e = match self.tcp && self.still_connecting() {
                true => Err(E_AGAIN),
                false => os::send(self.raw(), packet, to),
            };
            let e = match e {
                Ok(n) => return Ok(if wrapped.is_some() { b.len().min(1 << 30) as i32 } else { n }),
                Err(e) => e,
            };
            if e != E_AGAIN || self.nonblocking.load(Relaxed) || flags & MSG_DONTWAIT != 0 || !self.wait(OUT, None) {
                return Err(e);
            }
        }
    }

    fn recv(&self, b: &mut [u8], flags: u32) -> Result<(i32, SocketAddrV4), i32> {
        // Not straight into the game's memory: where the renderer watches it for writes, Linux would refuse this one.
        if self.tcp {
            let mut room = vec![0u8; b.len().min(1 << 18)];
            let (n, from) = self.recv_raw(&mut room, flags)?;
            b[..n as usize].copy_from_slice(&room[..n as usize]);
            return Ok((n, from));
        }
        // (room for the relay's header in front of a full packet)
        let mut room = vec![0u8; b.len().min(1 << 16) + relay::HEAD];
        let (n, from) = loop {
            let (n, from) = self.recv_raw(&mut room, flags)?;
            let direct = from.ip() != &SERVER;
            if !(direct && relay::blocked()) {
                break (n, from);
            }
        };
        let got = &room[..n as usize];
        let (packet, from) = match relay::unwrap(got).filter(|_| from == SocketAddrV4::new(SERVER, GAME_LOBBY)) {
            Some(player) => {
                relay::heard(self.id(), player, true);
                (&got[relay::HEAD..], player)
            }
            None => {
                if from.ip() != &SERVER {
                    relay::heard(self.id(), from, false);
                }
                (got, from)
            }
        };
        let n = packet.len().min(b.len());
        b[..n].copy_from_slice(&packet[..n]);
        Ok((n as i32, from))
    }

    fn recv_raw(&self, b: &mut [u8], flags: u32) -> Result<(i32, SocketAddrV4), i32> {
        let end = self.limit().map(|d| Instant::now() + d);
        loop {
            match os::receive(self.raw(), b, flags & MSG_PEEK_ != 0) {
                Ok((n, from)) => return Ok((n, inward(from))),
                Err(E_AGAIN) => {
                    let left = end.map(|e| e.saturating_duration_since(Instant::now()));
                    if self.nonblocking.load(Relaxed) || flags & MSG_DONTWAIT != 0 || !self.wait(IN, left) {
                        return Err(E_AGAIN);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn bind(&self, mut a: SocketAddrV4) -> Result<SocketAddrV4, i32> {
        a.set_ip(Ipv4Addr::UNSPECIFIED);
        if let Err(e) = os::bind(self.raw(), a) {
            // Another copy of the game on this computer has the port: any other will do, the server tells the players.
            if self.tcp {
                return Err(e);
            }
            os::bind(self.raw(), SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
        }
        self.name(false)
    }

    fn name(&self, peer: bool) -> Result<SocketAddrV4, i32> {
        let a = os::name(self.raw(), peer)?;
        Ok(match (peer, a.port()) {
            (true, REAL_AUTH) if self.tcp => SocketAddrV4::new(SERVER, GAME_AUTH),
            (true, REAL_LOBBY) => SocketAddrV4::new(SERVER, GAME_LOBBY),
            _ => a,
        })
    }

    fn set_option(&self, level: u32, option: u32, v: &[u8]) {
        match (level, option) {
            (0xffff, 0x1006) if v.len() >= 16 => {
                let n = |at: usize| i64::from_le_bytes(v[at..at + 8].try_into().unwrap()).max(0) as u64;
                self.timeout_ms.store(n(0) * 1000 + n(8) / 1000, Relaxed);
            }
            _ => {
                if let Some(v) = v.first_chunk() {
                    if self.tcp {
                        let mut kept = self.options.lock().unwrap();
                        kept.retain(|o| (o.0, o.1) != (level, option));
                        kept.push((level, option, *v));
                    }
                    os::set_option(*self.s.lock().unwrap(), level, option, v);
                }
            }
        }
    }
}

/// Waits up to ms for any of the sockets; returns how many have something, each with its events.
fn poll(list: &mut [(Option<&Sock>, i16, i16)], ms: i32) -> usize {
    if list.is_empty() {
        std::thread::sleep(Duration::from_millis(ms.max(0) as u64)); // (Windows does not wait on an empty list)
        return 0;
    }
    let connecting: Vec<bool> = list.iter().map(|(s, ..)| s.is_some_and(Sock::still_connecting)).collect();
    let failed = |s: &Option<&Sock>| s.is_some_and(|s| s.failed.load(Relaxed));
    let known: Vec<_> =
        list.iter().zip(&connecting).filter(|(_, c)| !**c).filter_map(|((s, events, _), _)| s.map(|s| (s.raw(), *events))).collect();
    // (an unknown or failed one answers at once; one that is connecting has to be looked at again soon)
    let at_once = list.iter().any(|(s, ..)| s.is_none() || failed(s));
    let ms = if at_once { 0 } else if connecting.contains(&true) { ms.min(5) } else { ms };
    let mut results = Vec::new().into_iter();
    if !known.is_empty() {
        results = os::poll(&known, ms).into_iter();
    } else if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
    for ((s, events, found), connecting) in list.iter_mut().zip(connecting) {
        if s.is_none() {
            *found = NVAL;
            continue;
        }
        if connecting {
            *found = 0;
            continue;
        }
        let r = results.next().unwrap_or(0) | if failed(s) { OUT | ERR | HUP } else { 0 };
        let read = *events & (IN | RDNORM);
        *found = r & (OUT | ERR | HUP | NVAL) | if r & (IN | RDNORM | HUP) != 0 { read } else { 0 };
    }
    list.iter().filter(|e| e.2 != 0).count()
}

/// poll, for as long as the game asks (None: no limit)
fn poll_for(list: &mut [(Option<&Sock>, i16, i16)], limit: Option<Duration>) -> usize {
    let end = limit.map(|d| Instant::now() + d);
    loop {
        let left = end.map_or(100, |e| e.saturating_duration_since(Instant::now()).as_millis().min(100) as i32);
        let n = poll(list, left);
        if n > 0 || host::stopping() || end.is_some_and(|e| Instant::now() >= e) {
            return n;
        }
    }
}

fn do_poll(req: &Req) -> Result<i32, i32> {
    let n = req.u32(0) as usize;
    let timeout = req.u32(4) as i32;
    let (from, to) = (req.input(0), req.output(0));
    if n > 128 || from.len() < n * 8 || to.len() < n * 8 {
        return Err(E_INVAL);
    }
    let asked = from[..n * 8].to_vec();
    let entries: Vec<(i32, i16)> = asked
        .chunks(8)
        .map(|c| (i32::from_le_bytes(c[..4].try_into().unwrap()), i16::from_le_bytes([c[4], c[5]])))
        .collect();
    let socks: Vec<_> = entries.iter().map(|(fd, _)| get(*fd as u32)).collect();
    // (an entry with a negative number is left out)
    let used: Vec<usize> = (0..n).filter(|i| entries[*i].0 >= 0).collect();
    let mut list: Vec<_> = used.iter().map(|i| (socks[*i].as_deref(), entries[*i].1, 0)).collect();
    let ready = poll_for(&mut list, (timeout >= 0).then(|| Duration::from_millis(timeout as u64)));
    to[..n * 8].copy_from_slice(&asked);
    for i in 0..n {
        to[i * 8 + 6..i * 8 + 8].fill(0);
    }
    for (i, e) in used.iter().zip(&list) {
        to[i * 8 + 6..i * 8 + 8].copy_from_slice(&e.2.to_le_bytes());
    }
    Ok(ready as i32)
}

fn do_select(req: &Req) -> i32 {
    let n = (req.u32(0) as usize).min(1024);
    let forever = req.data().get(0x18).is_none_or(|v| *v != 0);
    let wide = |at| req.u32(at) as u64 | (req.u32(at + 4) as u64) << 32;
    let limit = (!forever).then(|| Duration::from_secs(wide(8).min(1 << 30)) + Duration::from_micros(wide(0x10).min(1 << 40)));
    let has = |set: usize, fd: usize| req.input(set).get(fd / 8).is_some_and(|b| b >> (fd % 8) & 1 != 0);
    let asked: Vec<(usize, i16)> = (0..n)
        .map(|fd| (fd, if has(0, fd) { IN } else { 0 } | if has(1, fd) { OUT } else { 0 } | if has(2, fd) { ERR } else { 0 }))
        .filter(|e| e.1 != 0)
        .collect();
    let socks: Vec<_> = asked.iter().map(|(fd, _)| get(*fd as u32)).collect();
    let mut list: Vec<_> = asked.iter().zip(&socks).map(|((_, e), s)| (s.as_deref(), *e, 0)).collect();
    poll_for(&mut list, limit);
    let mut sets = [[0u8; 128]; 3];
    let mut count = 0;
    for ((fd, wanted), (_, _, found)) in asked.iter().zip(&list) {
        // A failed connection shows as readable, writable and an exception, whichever the game looks at.
        let bad = found & (ERR | HUP) != 0;
        for (set, bit) in [IN, OUT, ERR].into_iter().enumerate() {
            if wanted & bit != 0 && (found & bit != 0 || bad) {
                sets[set][fd / 8] |= 1 << (fd % 8);
                count += 1;
            }
        }
    }
    for (i, set) in sets.iter().enumerate() {
        let out = req.output(i);
        let n = out.len().min(128);
        out[..n].copy_from_slice(&set[..n]);
    }
    count
}

fn open(domain: u32, kind: u32) -> Result<i32, i32> {
    if domain != 2 {
        return Err(E_AFNOSUPPORT);
    }
    let tcp = match kind & 0xffff {
        1 => true,
        2 => false,
        _ => return Err(E_PROTOTYPE),
    };
    let s = Arc::new(Sock::new(tcp, kind & NONBLOCK != 0)?);
    if !tcp {
        static KEEP: Once = Once::new();
        KEEP.call_once(|| _ = std::thread::spawn(keep_alive));
    }
    let mut t = TABLE.lock().unwrap();
    let i = t.iter().position(Option::is_none).ok_or(E_MFILE)?;
    t[i] = Some(s);
    Ok((FIRST + i) as i32)
}

pub fn bsd(req: &Req, resp: &mut Resp) {
    let fd = req.u32(0);
    let sock = || get(fd).ok_or(E_BADF);
    let size_of_sent = |resp: &mut Resp, n: u32| resp.u32(8, n);
    let r: Result<i32, i32> = match req.cmd {
        0 => return resp.put(0, &[0; 8]), // RegisterClient
        1 => return,                      // StartMonitoring
        2 | 3 => open(fd, req.u32(4)),    // Socket
        5 => Ok(do_select(req)),
        6 => do_poll(req),
        8 | 9 | 25 => {
            // Recv, RecvFrom, Read
            let flags = if req.cmd == 25 { 0 } else { req.u32(4) };
            let got = sock().and_then(|s| s.recv(req.output(0), flags));
            if req.cmd == 9 {
                let n = got.as_ref().map_or(0, |(_, from)| write_address(req.output(1), *from));
                size_of_sent(resp, n);
            }
            got.map(|(n, _)| n)
        }
        10 | 24 => sock().and_then(|s| s.send(req.input(0), None, if req.cmd == 10 { req.u32(4) } else { 0 })),
        11 => sock().and_then(|s| s.send(req.input(0), read_address(req.input(1)), req.u32(4))),
        13 => sock().and_then(|s| {
            let a = s.bind(read_address(req.input(0)).ok_or(E_INVAL)?)?;
            log!("socket {fd}: {} port {}", if s.tcp { "TCP" } else { "UDP" }, a.port());
            Ok(0)
        }),
        14 => sock().and_then(|s| {
            let to = read_address(req.input(0)).ok_or(E_INVAL)?;
            log!("socket {fd}: connecting to {to}");
            s.connect(to).map(|()| 0)
        }),
        15 | 16 => {
            // GetPeerName, GetSockName
            let a = sock().and_then(|s| s.name(req.cmd == 15));
            let n = a.as_ref().map_or(0, |a| write_address(req.output(0), *a));
            size_of_sent(resp, n);
            a.map(|_| 0)
        }
        17 => {
            // GetSockOpt
            let v = sock().map(|s| match (req.u32(4), req.u32(8)) {
                (0xffff, 0x1007) => s.take_error(),
                (0xffff, 0x1008) => if s.tcp { 1 } else { 2 },
                (0xffff, 0x1001 | 0x1002) => 0x10000,
                _ => 0,
            });
            let out = req.output(0);
            let n = match v {
                Ok(v) if out.len() >= 4 => {
                    out[..4].copy_from_slice(&v.to_le_bytes());
                    4
                }
                _ => 0,
            };
            size_of_sent(resp, n);
            v.map(|_| 0)
        }
        19 => sock().map(|s| {
            // Ioctl
            match req.u32(4) {
                0x8004_667e => {
                    let b = if req.input(0).is_empty() { &*req.output(0) } else { req.input(0) };
                    s.nonblocking.store(b.iter().take(4).any(|v| *v != 0), Relaxed);
                }
                0x4004_667f => {
                    let n = os::waiting_bytes(s.raw());
                    if let Some(out) = req.output(0).get_mut(..4) {
                        out.copy_from_slice(&n.to_le_bytes());
                    }
                }
                _ => {}
            }
            0
        }),
        20 => sock().map(|s| match req.u32(4) {
            // Fcntl
            3 => 2 | if s.nonblocking.load(Relaxed) { O_NONBLOCK as i32 } else { 0 },
            4 => {
                s.nonblocking.store(req.u32(8) & O_NONBLOCK != 0, Relaxed);
                0
            }
            _ => 0,
        }),
        21 => sock().map(|s| {
            s.set_option(req.u32(4), req.u32(8), req.input(0));
            0
        }),
        22 => sock().map(|s| {
            os::shut_down(s.raw(), req.u32(4));
            0
        }),
        23 => Ok(0),
        26 => take(fd).map(|_| 0).ok_or(E_BADF),
        c => {
            log!("bsd: cmd {c} not supported");
            Err(E_OPNOTSUPP)
        }
    };
    let (n, e) = match r {
        Ok(n) => (n, 0),
        Err(e) => (-1, e),
    };
    if e != E_AGAIN && trace() {
        log!("bsd: cmd {} -> {n} errno {e} {}", req.cmd, req.shape());
    }
    resp.put(0, &n.to_le_bytes());
    resp.put(4, &e.to_le_bytes());
}

/// Every 15 seconds, from each UDP socket that has talked to the server: a packet that keeps the way back open.
fn keep_alive() {
    let packet = relay::keep_alive();
    while !host::stopping() {
        std::thread::sleep(Duration::from_secs(15));
        let server = SocketAddrV4::new(config().server, REAL_LOBBY);
        let socks: Vec<Arc<Sock>> = TABLE.lock().unwrap().iter().flatten().filter(|s| s.to_server.load(Relaxed)).cloned().collect();
        for s in socks {
            let _ = os::send(s.raw(), &packet, Some(server));
        }
    }
}

/// D3MP_TRACE: the first few hundred socket and TLS calls go to the log.
pub fn trace() -> bool {
    static LEFT: std::sync::OnceLock<AtomicU32> = std::sync::OnceLock::new();
    let left = LEFT.get_or_init(|| AtomicU32::new(if std::env::var_os("D3MP_TRACE").is_some() { 600 } else { 0 }));
    left.load(Relaxed) > 0 && left.fetch_sub(1, Relaxed) > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{SocketAddr, TcpListener};

    fn begin(own_to: SocketAddrV4, fresh_to: SocketAddrV4) -> Sock {
        let none = String::new;
        let server = Ipv4Addr::new(203, 0, 113, 1);
        crate::CONFIG.get_or_init(|| crate::Config { server, ca: none(), endpoint: none(), identity: none(), gamertag: none(), key: none() });
        let s = Sock::new(true, true).unwrap();
        s.set_option(6, 1, &1u32.to_le_bytes());
        let _ = os::connect(s.raw(), own_to);
        *s.connecting.lock().unwrap() = Some(Attempts { since: Instant::now(), to: fresh_to, fresh: Vec::new(), own: true, tried: 0 });
        s
    }

    fn listener() -> (TcpListener, SocketAddrV4) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(a) = l.local_addr().unwrap() else { panic!() };
        (l, a)
    }

    fn talks(s: &Sock, l: &TcpListener, a: SocketAddrV4) {
        assert_eq!((s.take_error(), s.name(true)), (0, Ok(a)));
        let port = s.name(false).unwrap().port();
        // (the one the game has, among those the server got)
        let theirs = std::iter::repeat_with(|| l.accept().unwrap()).find(|(_, from)| from.port() == port).unwrap().0;
        io::Write::write_all(&mut &theirs, b"hello").unwrap();
        assert!(s.wait(IN, Some(Duration::from_secs(5))));
        let mut b = [0; 16];
        assert_eq!(s.recv(&mut b, 0).unwrap().0, 5);
        assert_eq!(s.send(b"answer", None, 0), Ok(6));
    }

    #[test]
    fn connects() {
        let (l, a) = listener();
        let s = begin(a, a);
        assert!(s.wait(OUT, Some(Duration::from_secs(5))));
        talks(&s, &l, a);
    }

    #[test]
    fn fresh_connection_when_no_answer() {
        let (l, a) = listener();
        // (192.0.2.1 is TEST-NET-1: nobody answers)
        let s = begin(SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 9), a);
        assert_eq!(s.send(b"early", None, 0), Err(E_AGAIN));
        let begun = Instant::now();
        assert!(s.wait(OUT, Some(Duration::from_secs(10))));
        assert!(begun.elapsed() < Duration::from_secs(3), "{:?}", begun.elapsed());
        talks(&s, &l, a);
    }

    #[test]
    fn refused() {
        let (l, a) = listener();
        drop(l);
        let s = begin(a, a);
        assert!(s.wait(OUT, Some(Duration::from_secs(20))));
        assert_eq!(s.take_error(), E_CONNREFUSED);
        assert!(s.connecting.lock().unwrap().is_none());
    }
}

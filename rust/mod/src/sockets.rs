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

use windows_sys::Win32::Networking::WinSock::*;

use crate::host::{self, Req, Resp};
use crate::{config, log, relay};

/// The server as the game sees it: 198.51.100.1 (TEST-NET-2, never a real host).
pub const SERVER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const GAME_AUTH: u16 = 443;
const GAME_LOBBY: u16 = 3074;
pub const REAL_AUTH: u16 = 8460;
const REAL_LOBBY: u16 = 8461;

// Error numbers as the game knows them: Linux's, though its socket options are FreeBSD's.
const E_BADF: i32 = 9;
const E_INVAL: i32 = 22;
const E_MFILE: i32 = 24;
const E_AGAIN: i32 = 11;
const E_INPROGRESS: i32 = 115;
const E_MSGSIZE: i32 = 90;
const E_PROTOTYPE: i32 = 91;
const E_OPNOTSUPP: i32 = 95;
const E_AFNOSUPPORT: i32 = 97;
const E_NETUNREACH: i32 = 101;
const E_TIMEDOUT: i32 = 110;

const NONBLOCK: u32 = 0x2000_0000; // (in a socket's type)
const O_NONBLOCK: u32 = 0x800;
const MSG_PEEK_: u32 = 2;
const MSG_DONTWAIT: u32 = 0x80;

// Poll events, the game's
const IN: i16 = 1;
const OUT: i16 = 4;
const ERR: i16 = 8;
const HUP: i16 = 0x10;
const NVAL: i16 = 0x20;
const RDNORM: i16 = 0x40;

const FIRST: usize = 3;
const MAX: usize = 64;

#[derive(Debug)]
pub struct Sock {
    s: SOCKET,
    tcp: bool,
    nonblocking: AtomicBool,
    timeout_ms: AtomicU64,
    /// How connecting ended, until the game asks.
    error: AtomicU32,
    /// UDP: it has sent to the server, so it is kept reachable from there.
    to_server: AtomicBool,
}

impl Drop for Sock {
    fn drop(&mut self) {
        relay::forget(self.s);
        unsafe { closesocket(self.s) };
    }
}

static TABLE: Mutex<[Option<Arc<Sock>>; MAX]> = Mutex::new([const { None }; MAX]);

fn last_error() -> i32 {
    translate(unsafe { WSAGetLastError() })
}

fn translate(e: i32) -> i32 {
    match e {
        WSAEINTR => 4,
        WSAEBADF | WSAENOTSOCK => E_BADF,
        WSAEACCES => 13,
        WSAEMFILE => E_MFILE,
        WSAEWOULDBLOCK => E_AGAIN,
        WSAEINPROGRESS => E_INPROGRESS,
        WSAEALREADY => 114,
        WSAEDESTADDRREQ => 89,
        WSAEMSGSIZE => E_MSGSIZE,
        WSAEPROTOTYPE => E_PROTOTYPE,
        WSAENOPROTOOPT => 92,
        WSAEOPNOTSUPP => E_OPNOTSUPP,
        WSAEAFNOSUPPORT => E_AFNOSUPPORT,
        WSAEADDRINUSE => 98,
        WSAEADDRNOTAVAIL => 99,
        WSAENETDOWN => 100,
        WSAENETUNREACH => E_NETUNREACH,
        WSAENETRESET => 102,
        WSAECONNABORTED => 103,
        WSAECONNRESET => 104,
        WSAENOBUFS => 105,
        WSAEISCONN => 106,
        WSAENOTCONN => 107,
        WSAESHUTDOWN => 108,
        WSAETIMEDOUT => E_TIMEDOUT,
        WSAECONNREFUSED => 111,
        WSAEHOSTDOWN => 112,
        WSAEHOSTUNREACH => 113,
        _ => E_INVAL,
    }
}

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

fn native(a: SocketAddrV4) -> SOCKADDR_IN {
    let mut v: SOCKADDR_IN = unsafe { std::mem::zeroed() };
    v.sin_family = AF_INET;
    v.sin_port = a.port().to_be();
    v.sin_addr.S_un.S_addr = u32::from_ne_bytes(a.ip().octets());
    v
}

fn from_native(v: &SOCKADDR_IN) -> SocketAddrV4 {
    SocketAddrV4::new(unsafe { v.sin_addr.S_un.S_addr }.to_ne_bytes().into(), u16::from_be(v.sin_port))
}

const SIZE: i32 = size_of::<SOCKADDR_IN>() as i32;

impl Sock {
    fn new(tcp: bool, nonblocking: bool) -> Result<Sock, i32> {
        static START: Once = Once::new();
        START.call_once(|| unsafe {
            WSAStartup(0x202, &mut std::mem::zeroed());
        });
        unsafe {
            let s = socket(AF_INET as i32, if tcp { SOCK_STREAM } else { SOCK_DGRAM }, 0);
            if s == INVALID_SOCKET {
                return Err(last_error());
            }
            let sock =
                Sock { s, tcp, nonblocking: nonblocking.into(), timeout_ms: 0.into(), error: 0.into(), to_server: false.into() };
            ioctlsocket(s, FIONBIO, &mut 1); // (waits are done here, so that they end with the game)
            if !tcp {
                // Without this, a player who cannot be reached makes the next receive fail.
                let (off, mut n) = (0u32, 0u32);
                WSAIoctl(s, SIO_UDP_CONNRESET, &off as *const u32 as _, 4, std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut(), None);
            }
            Ok(sock)
        }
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
        let n = unsafe { recv(self.s, b.as_mut_ptr(), b.len().min(1 << 30) as i32, 0) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
    }
    pub fn write_now(&self, b: &[u8]) -> io::Result<usize> {
        let n = unsafe { send(self.s, b.as_ptr(), b.len().min(1 << 30) as i32, 0) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
    }

    fn connect(&self, to: SocketAddrV4) -> Result<(), i32> {
        let real = outward(to, self.tcp).ok_or_else(|| {
            log!("socket: connecting to {to} refused");
            E_NETUNREACH
        })?;
        if unsafe { connect(self.s, &native(real) as *const _ as _, SIZE) } == 0 {
            return Ok(());
        }
        match last_error() {
            E_AGAIN if self.nonblocking.load(Relaxed) => Err(E_INPROGRESS),
            E_AGAIN => {
                if !self.wait(OUT, Some(Duration::from_secs(15))) {
                    return Err(E_TIMEDOUT);
                }
                match self.take_error() {
                    0 => Ok(()),
                    e => Err(e),
                }
            }
            e => Err(e),
        }
    }

    fn take_error(&self) -> i32 {
        let (mut v, mut n) = (0i32, 4);
        unsafe { getsockopt(self.s, SOL_SOCKET, SO_ERROR, &mut v as *mut i32 as _, &mut n) };
        let kept = self.error.swap(0, Relaxed) as i32;
        if v != 0 { translate(v) } else { kept }
    }

    fn send(&self, b: &[u8], to: Option<SocketAddrV4>, flags: u32) -> Result<i32, i32> {
        let mut wrapped = None;
        let to = match to {
            Some(a) if !self.tcp => {
                let real = outward(a, false).ok_or(E_NETUNREACH)?;
                let server = SocketAddrV4::new(config().server, REAL_LOBBY);
                if real == server {
                    self.to_server.store(true, Relaxed);
                    Some(native(real))
                } else if relay::through_server(self.s, real) {
                    wrapped = Some(relay::wrap(real, b));
                    Some(native(server))
                } else if relay::blocked() {
                    return Ok(b.len().min(1 << 30) as i32); // (lost on the way, as far as anyone can tell)
                } else {
                    Some(native(real))
                }
            }
            _ => None,
        };
        let packet = wrapped.as_deref().unwrap_or(b);
        loop {
            let len = packet.len().min(1 << 30) as i32;
            let n = match &to {
                Some(a) => unsafe { sendto(self.s, packet.as_ptr(), len, 0, a as *const _ as _, SIZE) },
                None => unsafe { send(self.s, packet.as_ptr(), len, 0) },
            };
            if n >= 0 {
                return Ok(if wrapped.is_some() { b.len().min(1 << 30) as i32 } else { n });
            }
            let e = last_error();
            if e != E_AGAIN || self.nonblocking.load(Relaxed) || flags & MSG_DONTWAIT != 0 || !self.wait(OUT, None) {
                return Err(e);
            }
        }
    }

    fn recv(&self, b: &mut [u8], flags: u32) -> Result<(i32, SocketAddrV4), i32> {
        if self.tcp {
            return self.recv_raw(b, flags);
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
                relay::heard(self.s, player, true);
                (&got[relay::HEAD..], player)
            }
            None => {
                if from.ip() != &SERVER {
                    relay::heard(self.s, from, false);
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
            let mut a = native(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
            let mut size = SIZE;
            let peek = if flags & MSG_PEEK_ != 0 { MSG_PEEK } else { 0 };
            let len = b.len().min(1 << 30) as i32;
            let n = unsafe { recvfrom(self.s, b.as_mut_ptr(), len, peek, &mut a as *mut _ as _, &mut size) };
            if n >= 0 {
                return Ok((n, inward(from_native(&a))));
            }
            match last_error() {
                E_AGAIN => {
                    let left = end.map(|e| e.saturating_duration_since(Instant::now()));
                    if self.nonblocking.load(Relaxed) || flags & MSG_DONTWAIT != 0 || !self.wait(IN, left) {
                        return Err(E_AGAIN);
                    }
                }
                E_MSGSIZE => return Ok((len, inward(from_native(&a)))), // (cut to the buffer, as on the console)
                e => return Err(e),
            }
        }
    }

    fn bind(&self, mut a: SocketAddrV4) -> Result<SocketAddrV4, i32> {
        a.set_ip(Ipv4Addr::UNSPECIFIED);
        if unsafe { bind(self.s, &native(a) as *const _ as _, SIZE) } != 0 {
            // Another copy of the game on this computer has the port: any other will do, the server tells the players.
            let any = native(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
            if self.tcp || unsafe { bind(self.s, &any as *const _ as _, SIZE) } != 0 {
                return Err(last_error());
            }
        }
        self.name(false)
    }

    fn name(&self, peer: bool) -> Result<SocketAddrV4, i32> {
        let mut a = native(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
        let mut size = SIZE;
        let p = &mut a as *mut _ as _;
        let r = unsafe { if peer { getpeername(self.s, p, &mut size) } else { getsockname(self.s, p, &mut size) } };
        if r != 0 {
            return Err(last_error());
        }
        let a = from_native(&a);
        Ok(match (peer, a.port()) {
            (true, REAL_AUTH) if self.tcp => SocketAddrV4::new(SERVER, GAME_AUTH),
            (true, REAL_LOBBY) => SocketAddrV4::new(SERVER, GAME_LOBBY),
            _ => a,
        })
    }

    fn set_option(&self, level: u32, option: u32, v: &[u8]) {
        let set = |level: i32, option: i32| unsafe { setsockopt(self.s, level, option, v.as_ptr(), v.len().min(4) as i32) };
        match (level, option) {
            (0xffff, 0x1006) if v.len() >= 16 => {
                let n = |at: usize| i64::from_le_bytes(v[at..at + 8].try_into().unwrap()).max(0) as u64;
                self.timeout_ms.store(n(0) * 1000 + n(8) / 1000, Relaxed);
            }
            (0xffff, 0x8 | 0x20 | 0x1001 | 0x1002) if v.len() >= 4 => _ = set(SOL_SOCKET, option as i32), // (same numbers)
            (6, 1) if v.len() >= 4 => _ = set(IPPROTO_TCP, TCP_NODELAY),
            _ => {}
        }
    }
}

/// Waits up to ms for any of the sockets; returns how many have something, each with its events.
fn poll(list: &mut [(Option<&Sock>, i16, i16)], ms: i32) -> usize {
    let mut fds: Vec<WSAPOLLFD> = Vec::new();
    for (s, events, found) in list.iter_mut() {
        *found = if s.is_none() { NVAL } else { 0 };
        if let Some(s) = s {
            let read = if *events & (IN | RDNORM) != 0 { POLLRDNORM } else { 0 };
            let write = if *events & OUT != 0 { POLLWRNORM } else { 0 };
            fds.push(WSAPOLLFD { fd: s.s, events: read | write, revents: 0 });
        }
    }
    if fds.is_empty() || fds.len() < list.len() {
        // (an unknown socket answers at once; Windows does not wait on an empty list)
        if fds.is_empty() && list.is_empty() {
            std::thread::sleep(Duration::from_millis(ms.max(0) as u64));
            return 0;
        }
    }
    if !fds.is_empty() {
        unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, if fds.len() < list.len() { 0 } else { ms }) };
    }
    let mut results = fds.iter();
    for (s, events, found) in list.iter_mut() {
        if s.is_none() {
            continue;
        }
        let r = results.next().map_or(0, |f| f.revents);
        if r & POLLRDNORM != 0 {
            *found |= *events & (IN | RDNORM);
        }
        if r & POLLWRNORM != 0 {
            *found |= OUT;
        }
        if r & POLLERR != 0 {
            *found |= ERR;
        }
        if r & POLLHUP != 0 {
            *found |= HUP | (*events & (IN | RDNORM));
        }
        if r & POLLNVAL != 0 {
            *found |= NVAL;
        }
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
                    let mut n = 0u32;
                    unsafe { ioctlsocket(s.s, FIONREAD, &mut n) };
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
            unsafe { shutdown(s.s, req.u32(4).min(2) as i32) };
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
        let server = native(SocketAddrV4::new(config().server, REAL_LOBBY));
        let socks: Vec<Arc<Sock>> = TABLE.lock().unwrap().iter().flatten().filter(|s| s.to_server.load(Relaxed)).cloned().collect();
        for s in socks {
            unsafe { sendto(s.s, packet.as_ptr(), packet.len() as i32, 0, &server as *const _ as _, SIZE) };
        }
    }
}

/// D3MP_TRACE: the first few hundred socket and TLS calls go to the log.
pub fn trace() -> bool {
    static LEFT: std::sync::OnceLock<AtomicU32> = std::sync::OnceLock::new();
    let left = LEFT.get_or_init(|| AtomicU32::new(if std::env::var_os("D3MP_TRACE").is_some() { 600 } else { 0 }));
    left.load(Relaxed) > 0 && left.fetch_sub(1, Relaxed) > 0
}

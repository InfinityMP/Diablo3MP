// SPDX-License-Identifier: GPL-2.0-or-later
//! Windows' sockets.

use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Once;

use windows_sys::Win32::Networking::WinSock::{self as ws, *};

use super::errno::*;

pub type Raw = SOCKET;

const SIZE: i32 = size_of::<SOCKADDR_IN>() as i32;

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

const ANY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);

fn length(b: &[u8]) -> i32 {
    b.len().min(1 << 30) as i32
}

fn done(r: i32) -> Result<(), i32> {
    if r == 0 { Ok(()) } else { Err(last_error()) }
}

/// A socket that never waits.
pub fn open(tcp: bool) -> Result<Raw, i32> {
    static START: Once = Once::new();
    START.call_once(|| unsafe {
        WSAStartup(0x202, &mut std::mem::zeroed());
    });
    unsafe {
        let s = socket(AF_INET as i32, if tcp { SOCK_STREAM } else { SOCK_DGRAM }, 0);
        if s == INVALID_SOCKET {
            return Err(last_error());
        }
        ioctlsocket(s, FIONBIO, &mut 1);
        if !tcp {
            // Without this, a player who cannot be reached makes the next receive fail.
            let (off, mut n) = (0u32, 0u32);
            WSAIoctl(s, SIO_UDP_CONNRESET, &off as *const u32 as _, 4, std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut(), None);
        }
        Ok(s)
    }
}

pub fn close(s: Raw) {
    unsafe { closesocket(s) };
}

pub fn read(s: Raw, b: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { ws::recv(s, b.as_mut_ptr(), length(b), 0) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

pub fn write(s: Raw, b: &[u8]) -> io::Result<usize> {
    let n = unsafe { ws::send(s, b.as_ptr(), length(b), 0) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

pub fn connect(s: Raw, to: SocketAddrV4) -> Result<(), i32> {
    done(unsafe { ws::connect(s, &native(to) as *const _ as _, SIZE) })
}

pub fn bind(s: Raw, to: SocketAddrV4) -> Result<(), i32> {
    done(unsafe { ws::bind(s, &native(to) as *const _ as _, SIZE) })
}

pub fn send(s: Raw, b: &[u8], to: Option<SocketAddrV4>) -> Result<i32, i32> {
    let n = match to {
        Some(a) => unsafe { sendto(s, b.as_ptr(), length(b), 0, &native(a) as *const _ as _, SIZE) },
        None => unsafe { ws::send(s, b.as_ptr(), length(b), 0) },
    };
    if n < 0 { Err(last_error()) } else { Ok(n) }
}

/// What does not fit is lost, as on the console.
pub fn receive(s: Raw, b: &mut [u8], peek: bool) -> Result<(i32, SocketAddrV4), i32> {
    let (mut a, mut size) = (native(ANY), SIZE);
    let n = unsafe { recvfrom(s, b.as_mut_ptr(), length(b), if peek { MSG_PEEK } else { 0 }, &mut a as *mut _ as _, &mut size) };
    match n {
        0.. => Ok((n, from_native(&a))),
        _ => match last_error() {
            E_MSGSIZE => Ok((length(b), from_native(&a))),
            e => Err(e),
        },
    }
}

/// The other end's address, or this one's.
pub fn name(s: Raw, peer: bool) -> Result<SocketAddrV4, i32> {
    let (mut a, mut size) = (native(ANY), SIZE);
    let p = &mut a as *mut _ as _;
    done(unsafe { if peer { getpeername(s, p, &mut size) } else { getsockname(s, p, &mut size) } })?;
    Ok(from_native(&a))
}

/// How connecting ended, once.
pub fn take_error(s: Raw) -> i32 {
    let (mut v, mut n) = (0i32, 4);
    unsafe { getsockopt(s, SOL_SOCKET, SO_ERROR, &mut v as *mut i32 as _, &mut n) };
    if v != 0 { translate(v) } else { 0 }
}

/// One of the game's options (FreeBSD's numbers) that means the same here.
pub fn set_option(s: Raw, level: u32, option: u32, v: &[u8; 4]) {
    let (level, option) = match (level, option) {
        (0xffff, 0x8 | 0x20 | 0x1001 | 0x1002) => (SOL_SOCKET, option as i32), // (the same numbers)
        (6, 1) => (IPPROTO_TCP, TCP_NODELAY),
        _ => return,
    };
    unsafe { setsockopt(s, level, option, v.as_ptr(), 4) };
}

pub fn waiting_bytes(s: Raw) -> u32 {
    let mut n = 0u32;
    unsafe { ioctlsocket(s, FIONREAD, &mut n) };
    n
}

pub fn shut_down(s: Raw, how: u32) {
    unsafe { shutdown(s, how.min(2) as i32) };
}

/// Waits up to ms; the events (the game's numbers) of each socket.
pub fn poll(list: &[(Raw, i16)], ms: i32) -> Vec<i16> {
    let mut fds: Vec<WSAPOLLFD> = list
        .iter()
        .map(|(s, events)| {
            let read = if events & (IN | RDNORM) != 0 { POLLRDNORM } else { 0 };
            let write = if events & OUT != 0 { POLLWRNORM } else { 0 };
            WSAPOLLFD { fd: *s, events: read | write, revents: 0 }
        })
        .collect();
    unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) };
    let known = [(POLLRDNORM, IN | RDNORM), (POLLWRNORM, OUT), (POLLERR, ERR), (POLLHUP, HUP), (POLLNVAL, NVAL)];
    fds.iter().map(|f| known.iter().filter(|(theirs, _)| f.revents & theirs != 0).fold(0, |all, (_, ours)| all | ours)).collect()
}

/// A library loaded while the game runs (infinity.rs); None when it is not there.
pub fn library(path: &std::path::Path) -> Option<*mut std::ffi::c_void> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a zero-ended path; the library stays loaded for as long as the game runs.
    let lib = unsafe { windows_sys::Win32::System::LibraryLoader::LoadLibraryW(wide.as_ptr()) };
    (!lib.is_null()).then_some(lib)
}

pub fn symbol(lib: *mut std::ffi::c_void, name: &std::ffi::CStr) -> Option<*mut std::ffi::c_void> {
    // SAFETY: a library from `library`, and a zero-ended name.
    let at = unsafe { windows_sys::Win32::System::LibraryLoader::GetProcAddress(lib, name.as_ptr().cast()) };
    at.map(|f| f as *mut std::ffi::c_void)
}
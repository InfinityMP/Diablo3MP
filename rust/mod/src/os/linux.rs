// SPDX-License-Identifier: GPL-2.0-or-later
//! Linux's sockets. Its error and poll event numbers are the game's own already.

use std::ffi::{c_int, c_void};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};

use super::errno::*;

pub type Raw = c_int;

const SIZE: libc::socklen_t = size_of::<libc::sockaddr_in>() as _;

fn last_error() -> i32 {
    io::Error::last_os_error().raw_os_error().unwrap_or(E_INVAL)
}

fn native(a: SocketAddrV4) -> libc::sockaddr_in {
    let mut v: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    v.sin_family = libc::AF_INET as _;
    v.sin_port = a.port().to_be();
    v.sin_addr.s_addr = u32::from_ne_bytes(a.ip().octets());
    v
}

fn from_native(v: &libc::sockaddr_in) -> SocketAddrV4 {
    SocketAddrV4::new(v.sin_addr.s_addr.to_ne_bytes().into(), u16::from_be(v.sin_port))
}

const ANY: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);

fn done(r: c_int) -> Result<(), i32> {
    if r == 0 { Ok(()) } else { Err(last_error()) }
}

/// A socket that never waits.
pub fn open(tcp: bool) -> Result<Raw, i32> {
    let kind = if tcp { libc::SOCK_STREAM } else { libc::SOCK_DGRAM };
    let s = unsafe { libc::socket(libc::AF_INET, kind | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0) };
    if s < 0 { Err(last_error()) } else { Ok(s) }
}

pub fn close(s: Raw) {
    unsafe { libc::close(s) };
}

pub fn read(s: Raw, b: &mut [u8]) -> io::Result<usize> {
    let n = unsafe { libc::recv(s, b.as_mut_ptr() as _, b.len(), 0) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

pub fn write(s: Raw, b: &[u8]) -> io::Result<usize> {
    let n = unsafe { libc::send(s, b.as_ptr() as _, b.len(), libc::MSG_NOSIGNAL) };
    if n < 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

pub fn connect(s: Raw, to: SocketAddrV4) -> Result<(), i32> {
    done(unsafe { libc::connect(s, &native(to) as *const _ as _, SIZE) })
}

pub fn bind(s: Raw, to: SocketAddrV4) -> Result<(), i32> {
    done(unsafe { libc::bind(s, &native(to) as *const _ as _, SIZE) })
}

pub fn send(s: Raw, b: &[u8], to: Option<SocketAddrV4>) -> Result<i32, i32> {
    let (p, len) = (b.as_ptr() as *const c_void, b.len().min(1 << 30));
    let n = match to {
        Some(a) => unsafe { libc::sendto(s, p, len, libc::MSG_NOSIGNAL, &native(a) as *const _ as _, SIZE) },
        None => unsafe { libc::send(s, p, len, libc::MSG_NOSIGNAL) },
    };
    if n < 0 { Err(last_error()) } else { Ok(n as i32) }
}

/// What does not fit is lost, as on the console.
pub fn receive(s: Raw, b: &mut [u8], peek: bool) -> Result<(i32, SocketAddrV4), i32> {
    let (mut a, mut size) = (native(ANY), SIZE);
    let flags = if peek { libc::MSG_PEEK } else { 0 };
    let n = unsafe { libc::recvfrom(s, b.as_mut_ptr() as _, b.len().min(1 << 30), flags, &mut a as *mut _ as _, &mut size) };
    if n < 0 { Err(last_error()) } else { Ok((n as i32, from_native(&a))) }
}

/// The other end's address, or this one's.
pub fn name(s: Raw, peer: bool) -> Result<SocketAddrV4, i32> {
    let (mut a, mut size) = (native(ANY), SIZE);
    let p = &mut a as *mut _ as _;
    done(unsafe { if peer { libc::getpeername(s, p, &mut size) } else { libc::getsockname(s, p, &mut size) } })?;
    Ok(from_native(&a))
}

/// How connecting ended, once.
pub fn take_error(s: Raw) -> i32 {
    let (mut v, mut n) = (0i32, 4);
    unsafe { libc::getsockopt(s, libc::SOL_SOCKET, libc::SO_ERROR, &mut v as *mut i32 as _, &mut n) };
    v
}

/// One of the game's options (FreeBSD's numbers) that means the same here.
pub fn set_option(s: Raw, level: u32, option: u32, v: &[u8; 4]) {
    let (level, option) = match (level, option) {
        (0xffff, 0x8) => (libc::SOL_SOCKET, libc::SO_KEEPALIVE),
        (0xffff, 0x20) => (libc::SOL_SOCKET, libc::SO_BROADCAST),
        (0xffff, 0x1001) => (libc::SOL_SOCKET, libc::SO_SNDBUF),
        (0xffff, 0x1002) => (libc::SOL_SOCKET, libc::SO_RCVBUF),
        (6, 1) => (libc::IPPROTO_TCP, libc::TCP_NODELAY),
        _ => return,
    };
    unsafe { libc::setsockopt(s, level, option, v.as_ptr() as _, 4) };
}

pub fn waiting_bytes(s: Raw) -> u32 {
    let mut n: c_int = 0;
    unsafe { libc::ioctl(s, libc::FIONREAD, &mut n) };
    n.max(0) as u32
}

pub fn shut_down(s: Raw, how: u32) {
    unsafe { libc::shutdown(s, how.min(2) as c_int) };
}

/// Waits up to ms; the events (the game's numbers) of each socket.
pub fn poll(list: &[(Raw, i16)], ms: i32) -> Vec<i16> {
    let mut fds: Vec<libc::pollfd> =
        list.iter().map(|(s, events)| libc::pollfd { fd: *s, events: events & (IN | RDNORM | OUT), revents: 0 }).collect();
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, ms) } <= 0 {
        return vec![0; list.len()];
    }
    fds.iter().map(|f| f.revents & (IN | RDNORM | OUT | ERR | HUP | NVAL)).collect()
}

/// A library loaded while the game runs (infinity.rs); None when it is not there.
pub fn library(path: &std::path::Path) -> Option<*mut c_void> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a zero-ended path; the library stays loaded for as long as the game runs.
    let lib = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    (!lib.is_null()).then_some(lib)
}

pub fn symbol(lib: *mut c_void, name: &std::ffi::CStr) -> Option<*mut c_void> {
    // SAFETY: a library from `library`, and a zero-ended name.
    let at = unsafe { libc::dlsym(lib, name.as_ptr()) };
    (!at.is_null()).then_some(at)
}
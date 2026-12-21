// SPDX-License-Identifier: GPL-2.0-or-later
//! Sockets, the one thing that differs between Windows and Linux: the same functions in both. Errors and events are numbers as the game knows
//! them: Linux's, though its socket options are FreeBSD's.

pub mod errno {
    #![allow(dead_code)] // (not every system needs all of them)
    pub const E_BADF: i32 = 9;
    pub const E_AGAIN: i32 = 11;
    pub const E_INVAL: i32 = 22;
    pub const E_MFILE: i32 = 24;
    pub const E_MSGSIZE: i32 = 90;
    pub const E_PROTOTYPE: i32 = 91;
    pub const E_OPNOTSUPP: i32 = 95;
    pub const E_AFNOSUPPORT: i32 = 97;
    pub const E_NETUNREACH: i32 = 101;
    pub const E_TIMEDOUT: i32 = 110;
    pub const E_CONNREFUSED: i32 = 111;
    pub const E_ALREADY: i32 = 114;
    pub const E_INPROGRESS: i32 = 115;

    // Poll events
    pub const IN: i16 = 1;
    pub const OUT: i16 = 4;
    pub const ERR: i16 = 8;
    pub const HUP: i16 = 0x10;
    pub const NVAL: i16 = 0x20;
    pub const RDNORM: i16 = 0x40;
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

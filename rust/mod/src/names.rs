// SPDX-License-Identifier: GPL-2.0-or-later
//! sfdnsres: the game's server names lead to the Diablo3MP server, and no other name exists. Real DNS is never asked.

use crate::host::{Req, Resp};
use crate::log;
use crate::sockets::SERVER;

const NO_HOST: u32 = 1; // h_errno HOST_NOT_FOUND
const NO_NAME: u32 = 8; // EAI_NONAME

fn known(name: &str) -> bool {
    let known = name.to_ascii_lowercase().ends_with(".demonware.net");
    log!("name {name:?}: {}", if known { "the server" } else { "refused" });
    known
}

/// The game's library reads an address as one big-endian number and keeps it in memory order, so its bytes go reversed.
fn address() -> [u8; 4] {
    let mut a = SERVER.octets();
    a.reverse();
    a
}

/// name, u32 alias count, u16 family, u16 address size, u32 count, addresses (big-endian)
fn host_entry(name: &str) -> Vec<u8> {
    let mut v = name.as_bytes().to_vec();
    v.push(0);
    v.extend(0u32.to_be_bytes());
    v.extend(2u16.to_be_bytes());
    v.extend(4u16.to_be_bytes());
    v.extend(1u32.to_be_bytes());
    v.extend(address());
    v
}

/// For TCP and UDP: magic, flags, family, type, protocol, size, then the address and the name; a zero ends the list.
fn addresses(name: &str, port: u16, kind: u32) -> Vec<u8> {
    let mut v = Vec::new();
    for (t, protocol) in [(1u32, 6u32), (2, 17)] {
        if kind != 0 && kind != t {
            continue;
        }
        for n in [0xBEEF_CAFE, 0, 2, t, protocol, 16] {
            v.extend(n.to_be_bytes());
        }
        v.extend([16, 2]);
        v.extend(port.to_le_bytes()); // (reversed, as the address)
        v.extend(address());
        v.extend([0; 8]);
        v.extend(name.as_bytes());
        v.push(0);
    }
    v.extend([0; 4]);
    v
}

pub fn resolver(req: &Req, resp: &mut Resp) {
    let by_name = matches!(req.cmd, 2 | 10);
    let with_options = matches!(req.cmd, 10 | 12);
    let answer = match req.cmd {
        2 | 10 => {
            let name = req.input_string(0);
            known(&name).then(|| host_entry(&name))
        }
        6 | 12 => {
            let name = req.input_string(0);
            let kind = req.input(2).get(12..16).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
            known(&name).then(|| addresses(&name, req.input_string(1).parse().unwrap_or(0), kind))
        }
        8 => return resp.u32(0, 1), // GetCancelHandle
        9 => return,                // Cancel
        c => {
            log!("sfdnsres: cmd {c} not supported");
            None
        }
    };
    let out = req.output(0);
    let answer = answer.filter(|a| a.len() <= out.len());
    let size = answer.as_ref().map_or(0, |a| {
        out[..a.len()].copy_from_slice(a);
        a.len() as u32
    });
    let error = if size > 0 { 0 } else if by_name { NO_HOST } else { NO_NAME };
    // {size, error, errno} with options; without: {h_errno, errno, size} by name, {errno, error, size} for addresses
    let fields = if with_options { [size, error, 0] } else if by_name { [error, 0, size] } else { [0, error, size] };
    for (i, f) in fields.into_iter().enumerate() {
        resp.u32(4 * i, f);
    }
}

/// nsd: the console turns server names into those of its environment first. Here they stay as they are (the runtime's
/// stand-in answers with an empty name).
pub fn environment(req: &Req, resp: &mut Resp) {
    match req.cmd {
        20 | 21 => {
            // Resolve, ResolveEx
            let name = req.input_string(0);
            let out = req.output(0);
            out.fill(0);
            if name.len() < out.len() {
                out[..name.len()].copy_from_slice(name.as_bytes());
            }
            resp.u32(0, 0);
        }
        c => log!("nsd: cmd {c} (ok)"),
    }
}

// SPDX-License-Identifier: GPL-2.0-or-later
//! Diablo3MP, loaded into Diablo III Recomp by its starter. It stands in for the Switch's network services, so the
//! game's own online code reaches a Diablo3MP server. Set by the starter, for one run:
//!   D3MP_SERVER  the server's IPv4 address
//!   D3MP_CA      the file with the certificate authority to trust
//!   D3MP_ENDPOINT  the server's own URL, which identity tokens are made for
//!   D3MP_IDENTITY  the Identity Provider's URL
//!   D3MP_NAME    the player's gamertag
//!   D3MP_KEY     this device's key for it (taken out of the environment when read)
//!   D3MP_LOG     the log file
//!   D3MP_TRACE   (optional) also log the network calls
//!   D3MP_RELAY   (optional) for testing: always (every other player through the server) or blocked (no direct
//!                packets between players, so the switch to the server happens)
//! Without D3MP_SERVER, nothing is changed.

#[cfg(not(all(windows, target_pointer_width = "64")))]
compile_error!("Diablo3MP runs in the Windows x64 build of Diablo III Recomp");

mod account;
mod friends;
mod host;
mod identity;
mod names;
mod network;
mod relay;
mod sockets;
mod tls;

use std::ffi::c_void;
use std::fs::File;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub struct Config {
    pub server: Ipv4Addr,
    pub ca: String,
    pub endpoint: String,
    pub identity: String,
    pub gamertag: String,
    pub key: String,
}

static CONFIG: OnceLock<Config> = OnceLock::new();
static LOG: OnceLock<(Mutex<File>, Instant)> = OnceLock::new();

pub fn config() -> &'static Config {
    CONFIG.get().expect("set when loaded")
}

pub fn write_log(line: std::fmt::Arguments) {
    use std::io::Write;
    if let Some((f, start)) = LOG.get() {
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{:9.3} {line}", start.elapsed().as_secs_f64());
        }
    }
}

#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { $crate::write_log(format_args!($($a)*)) };
}

/// This computer's address on the way to the server.
pub fn own_address() -> Ipv4Addr {
    static OWN: OnceLock<Ipv4Addr> = OnceLock::new();
    *OWN.get_or_init(|| {
        let found = UdpSocket::bind("0.0.0.0:0").and_then(|s| {
            s.connect((config().server, 9))?;
            s.local_addr()
        });
        match found {
            Ok(std::net::SocketAddr::V4(a)) => *a.ip(),
            _ => Ipv4Addr::LOCALHOST,
        }
    })
}

/// The services this mod answers.
fn find(name: &[u8]) -> Option<*mut host::Service> {
    Some(match name {
        b"acc:u0" => host::service(c"acc:u0", account::service()),
        b"bsd:u" | b"bsd:s" => host::service(c"bsd:u", Box::new(sockets::bsd)),
        b"friend:u" | b"friend:a" | b"friend:v" => host::service(c"friend:u", Box::new(friends::root)),
        b"nifm:u" | b"nifm:a" | b"nifm:s" => host::service(c"nifm:u", Box::new(network::root)),
        b"nsd:u" | b"nsd:a" => host::service(c"nsd:u", Box::new(names::environment)),
        b"sfdnsres" => host::service(c"sfdnsres", Box::new(names::resolver)),
        b"ssl" => host::service(c"ssl", Box::new(tls::root)),
        _ => return None,
    })
}

fn load() -> Result<(), &'static str> {
    let var = |n| std::env::var(n).ok().filter(|v| !v.is_empty());
    let Some(server) = var("D3MP_SERVER") else { return Ok(()) };
    if let Some(f) = var("D3MP_LOG").and_then(|p| File::create(p).ok()) {
        let _ = LOG.set((Mutex::new(f), Instant::now()));
    }
    let server: Ipv4Addr = server.parse().map_err(|_| "D3MP_SERVER is not an IPv4 address")?;
    let ca = var("D3MP_CA").ok_or("no D3MP_CA")?;
    let endpoint = var("D3MP_ENDPOINT").ok_or("no D3MP_ENDPOINT")?;
    let identity = var("D3MP_IDENTITY").ok_or("no D3MP_IDENTITY")?;
    let gamertag = var("D3MP_NAME").ok_or("no D3MP_NAME")?;
    let key = var("D3MP_KEY").ok_or("no D3MP_KEY")?;
    std::env::remove_var("D3MP_KEY");
    let _ = CONFIG.set(Config { server, ca, endpoint, identity, gamertag, key });
    unsafe { host::install()? };
    log!("Diablo3MP {}: server {server}", env!("CARGO_PKG_VERSION"));
    Ok(())
}

/// # Safety
/// Called by Windows.
#[no_mangle]
pub unsafe extern "system" fn DllMain(_: *mut c_void, reason: u32, _: *mut c_void) -> i32 {
    if reason != 1 {
        return 1;
    }
    match load() {
        Ok(()) => 1,
        Err(e) => {
            log!("not loaded: {e}");
            0 // (the starter sees it, and does not start the game)
        }
    }
}

// SPDX-License-Identifier: GPL-2.0-or-later
//! The player's Infinity account, friends and passes, from the Infinity SDK (its include/infinity.h, MIT). The library
//! is a file of its own beside the mod (infinity.dll, on Linux libinfinity.so), loaded while the game runs, as
//! infinity_load.h does it: nothing of it is built into the mod.
//!
//! A player whom the launcher signed in on this computer is signed in here too: the mod never sees a key or PIN.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::{log, os};

/// The game's app key: the only place it is written. With infinity-dev, its id alone does; a network with apps takes the
/// one on the app's page (app_diablo3mp_...). release.yml refuses to release a build with the id alone.
pub const APP_KEY: &str = "diablo3mp";

const OK: c_int = 0;
const WAIT: c_int = 1;
const SIGNED_IN: u32 = 3;
const FRIEND_PLAYING: u32 = 2;
const MAX_PASS: usize = 1025;

#[repr(C)]
struct Config {
    size: u32,
    flags: u32,
    app_key: *const c_char,
    version: *const c_char,
    data_folder: *const c_char,
    identity: *const c_char,
    beholder: *const c_char,
    scores: *const c_char,
    log: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    user: *mut c_void,
}

#[repr(C)]
struct Event {
    size: u32,
    kind: u32,
    error: i32,
    peer: u32,
    id: [u8; 64],
    name: [u8; 32],
    text: [u8; 256],
}

#[repr(C)]
struct RawAccount {
    size: u32,
    state: u32,
    online: u32,
    name: [u8; 32],
    id: [u8; 64],
    avatar_url: [u8; 256],
    code: [u8; 16],
    url: [u8; 256],
    message: [u8; 256],
}

#[repr(C)]
#[derive(Clone)]
struct RawFriend {
    size: u32,
    state: u32,
    joinable: u32,
    name: [u8; 32],
    id: [u8; 64],
    avatar_url: [u8; 256],
    game: [u8; 48],
    join: [u8; 64],
}

/// The functions of infinity.h this mod calls.
struct Library {
    open: unsafe extern "C" fn(*const Config, *mut *mut c_void) -> c_int,
    poll: unsafe extern "C" fn(*mut c_void, *mut Event) -> c_int,
    account: unsafe extern "C" fn(*mut c_void, *mut RawAccount) -> c_int,
    friends: unsafe extern "C" fn(*mut c_void, *mut RawFriend, u32) -> c_int,
    server_pass: unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, u32) -> c_int,
    playing_on: unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int,
}

impl Library {
    /// None: no such file, or one without these functions.
    fn load(path: &Path) -> Option<Library> {
        let lib = os::library(path)?;
        /// SAFETY: F is the function's type, as include/infinity.h (version 1) declares it.
        unsafe fn function<F: Copy>(lib: *mut c_void, name: &CStr) -> Option<F> {
            const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
            // SAFETY: a function's address, of the type the caller says.
            os::symbol(lib, name).map(|at| unsafe { std::mem::transmute_copy::<*mut c_void, F>(&at) })
        }
        // SAFETY: the functions of infinity.h version 1, with these types.
        unsafe {
            Some(Library {
                open: function(lib, c"infinity_open")?,
                poll: function(lib, c"infinity_poll")?,
                account: function(lib, c"infinity_account")?,
                friends: function(lib, c"infinity_friends")?,
                server_pass: function(lib, c"infinity_server_pass")?,
                playing_on: function(lib, c"infinity_playing_on")?,
            })
        }
    }
}

struct Sdk {
    lib: Library,
    inf: *mut c_void,
}

// SAFETY: every function of infinity.h may be called from any thread (its rules).
unsafe impl Send for Sdk {}
unsafe impl Sync for Sdk {}

static SDK: OnceLock<Sdk> = OnceLock::new();

/// A zero-ended text out of a fixed field.
fn text(b: &[u8]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

fn zeroed<T>() -> T {
    // SAFETY: only for the plain C structs above, for which all zeroes is a valid value.
    unsafe { std::mem::zeroed() }
}

unsafe extern "C" fn log_line(_: *mut c_void, line: *const c_char) {
    // SAFETY: a zero-ended text, for as long as this call (infinity.h).
    let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
    log!("infinity: {line}");
}

/// Opens the SDK, once. `library`: infinity.dll or libinfinity.so; `folder`: where it may keep its small key;
/// `identity`: the Identity service the server takes passes of.
pub fn open(library: &Path, folder: &Path, identity: &str) -> Result<(), String> {
    let lib = Library::load(library).ok_or_else(|| format!("{}: not the Infinity SDK", library.display()))?;
    let cstr = |s: &str| CString::new(s).map_err(|_| format!("{s:?}: has a zero in it"));
    let (app, version) = (cstr(APP_KEY)?, cstr(env!("CARGO_PKG_VERSION"))?);
    let (folder, identity) = (cstr(&folder.to_string_lossy())?, cstr(identity)?);
    let config = Config {
        size: size_of::<Config>() as u32,
        flags: 0,
        app_key: app.as_ptr(),
        version: version.as_ptr(),
        data_folder: folder.as_ptr(),
        identity: identity.as_ptr(),
        beholder: std::ptr::null(),
        scores: std::ptr::null(),
        log: Some(log_line),
        user: std::ptr::null_mut(),
    };
    let mut inf = std::ptr::null_mut();
    // SAFETY: a config of its size, with texts that live until it returns.
    let done = unsafe { (lib.open)(&config, &mut inf) };
    if done != OK || inf.is_null() {
        return Err(format!("the Infinity SDK did not start ({done}): see the log"));
    }
    SDK.set(Sdk { lib, inf }).map_err(|_| "opened twice")?;
    std::thread::spawn(drain);
    Ok(())
}

fn sdk() -> Option<&'static Sdk> {
    SDK.get()
}

/// Takes the SDK's events, which it keeps until they are taken. The mod asks for what it needs when it needs it.
fn drain() {
    let mut was = (u32::MAX, String::new());
    while !crate::host::stopping() {
        let Some(s) = sdk() else { return };
        let mut e = Event { size: size_of::<Event>() as u32, ..zeroed() };
        // SAFETY: an event of its size.
        while unsafe { (s.lib.poll)(s.inf, &mut e) } == 1 {}
        if let Some(a) = account() {
            if (a.state, &a.name) != (was.0, &was.1) {
                log!("infinity: account {} ({})", if a.state == SIGNED_IN { &a.name } else { "-" }, a.state);
                was = (a.state, a.name);
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub struct Account {
    pub state: u32,
    pub name: String,
    /// The account's id at Infinity: 32 hex digits.
    pub uid: String,
}

impl Account {
    pub fn signed_in(&self) -> bool {
        self.state == SIGNED_IN && !self.uid.is_empty()
    }
}

pub fn account() -> Option<Account> {
    let s = sdk()?;
    let mut a = RawAccount { size: size_of::<RawAccount>() as u32, ..zeroed() };
    // SAFETY: an account of its size.
    (unsafe { (s.lib.account)(s.inf, &mut a) } == OK).then(|| Account { state: a.state, name: text(&a.name), uid: text(&a.id) })
}

/// The pass for this server, waiting for it at most `wait`. Err: why there is none.
pub fn server_pass(address: &str, wait: Duration) -> Result<String, String> {
    let s = sdk().ok_or("no Infinity SDK")?;
    let address = CString::new(address).map_err(|_| "a server address with a zero in it")?;
    let until = Instant::now() + wait;
    loop {
        let mut out = vec![0u8; MAX_PASS];
        // SAFETY: room for the longest pass.
        let got = unsafe { (s.lib.server_pass)(s.inf, address.as_ptr(), out.as_mut_ptr().cast(), MAX_PASS as u32) };
        match got {
            OK => return Ok(text(&out)),
            WAIT if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            WAIT => return Err("no pass yet".into()),
            e => return Err(format!("no pass ({e})")),
        }
    }
}

/// The game plays on this server now, so friends see it and can follow.
pub fn playing_on(address: &str) {
    let (Some(s), Ok(address)) = (sdk(), CString::new(address)) else { return };
    // SAFETY: a zero-ended text.
    unsafe { (s.lib.playing_on)(s.inf, address.as_ptr()) };
}

pub struct Friend {
    pub uid: String,
    pub name: String,
    /// Plays Diablo3MP where the player can follow: on a server.
    pub here: bool,
}

pub fn friends() -> Option<Vec<Friend>> {
    let s = sdk()?;
    let mut list = vec![RawFriend { size: size_of::<RawFriend>() as u32, ..zeroed() }; 256];
    // SAFETY: room for list.len() friends, each with its size.
    let n = unsafe { (s.lib.friends)(s.inf, list.as_mut_ptr(), list.len() as u32) };
    let n = usize::try_from(n).ok()?.min(list.len());
    Some(
        list[..n]
            .iter()
            .filter(|f| f.state <= FRIEND_PLAYING) // (not those who were asked, or who ask)
            .map(|f| Friend { uid: text(&f.id), name: text(&f.name), here: f.state == FRIEND_PLAYING && f.joinable != 0 })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_as_in_infinity_h() {
        // (x86-64: pointers are 8 bytes)
        assert_eq!(size_of::<Config>(), 8 + 6 * 8 + 8 + 8);
        assert_eq!(size_of::<Event>(), 16 + 64 + 32 + 256);
        assert_eq!(size_of::<RawAccount>(), 12 + 32 + 64 + 256 + 16 + 256 + 256);
        assert_eq!(size_of::<RawFriend>(), 12 + 32 + 64 + 256 + 48 + 64);
    }

    #[test]
    fn texts() {
        assert_eq!(text(b"Ana\0rest"), "Ana");
        assert_eq!(text(b"full"), "full");
    }
}

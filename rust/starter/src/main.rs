// SPDX-License-Identifier: GPL-2.0-or-later
//! diablo3mp <game folder> <settings file> [save folder]
//!
//! Starts Diablo III Recomp with diablo3mp_mod.dll (next to this program) loaded. The game's files are not changed.
//! The settings file:
//!   server    the Diablo3MP server, https://<host>:8460
//!   identity  the Identity Provider the player's account is at
//!   pin_name  the player's gamertag
//!   pin       this device's key for it
//!   ca        (optional) the server's certificate authority; ca.pem next to the settings file if not given

use std::error::Error;
use std::ffi::OsStr;
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{absolute, Path, PathBuf};
use std::process::{Child, Command, Stdio};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, OpenThread, ResumeThread, WaitForSingleObject, CREATE_SUSPENDED, THREAD_SUSPEND_RESUME,
};

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// Loads the DLL into the program before its first instruction.
unsafe fn load_into(process: HANDLE, dll: &Path) -> Result<(), &'static str> {
    let path = wide(dll.as_os_str());
    let size = path.len() * 2;
    let there = VirtualAllocEx(process, std::ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    if there.is_null() || WriteProcessMemory(process, there, path.as_ptr() as _, size, std::ptr::null_mut()) == 0 {
        return Err("the game's memory cannot be written");
    }
    let kernel = GetModuleHandleW(wide(OsStr::new("kernel32.dll")).as_ptr());
    let load = GetProcAddress(kernel, c"LoadLibraryW".as_ptr() as _).ok_or("no LoadLibraryW")?;
    let load = std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn(*mut std::ffi::c_void) -> u32>(load);
    let thread = CreateRemoteThread(process, std::ptr::null(), 0, Some(load), there, 0, std::ptr::null_mut());
    if thread.is_null() {
        return Err("the mod cannot be loaded");
    }
    let mut loaded = 0;
    WaitForSingleObject(thread, 30_000);
    GetExitCodeThread(thread, &mut loaded);
    CloseHandle(thread);
    if loaded == 0 || loaded == 259 {
        return Err("the mod did not load: see diablo3mp.log in the save folder");
    }
    Ok(())
}

/// The suspended program's only thread so far.
unsafe fn resume(child: &Child) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
    let list = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
    let mut t: THREADENTRY32 = std::mem::zeroed();
    t.dwSize = size_of::<THREADENTRY32>() as u32;
    let mut more = Thread32First(list, &mut t);
    let mut resumed = false;
    while more != 0 {
        if t.th32OwnerProcessID == child.id() {
            let h = OpenThread(THREAD_SUSPEND_RESUME, 0, t.th32ThreadID);
            resumed |= !h.is_null() && ResumeThread(h) != u32::MAX;
            CloseHandle(h);
        }
        more = Thread32Next(list, &mut t);
    }
    CloseHandle(list);
    resumed.then_some(()).ok_or("the game cannot be started")
}

/// What the settings file says about playing online. The launcher writes it before each start: "key = value" lines.
struct Settings(String);

impl Settings {
    fn get(&self, key: &str) -> Option<&str> {
        let lines = self.0.trim_start_matches('\u{feff}').lines().map(str::trim).filter(|l| !l.starts_with([';', '#']));
        let mut pairs = lines.filter_map(|l| l.split_once('='));
        pairs.find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().trim_matches('"')).filter(|v| !v.is_empty())
    }

    fn need(&self, key: &str) -> Result<&str, String> {
        self.get(key).ok_or_else(|| format!("the settings file has no {key}"))
    }
}

/// The server's own URL and its address.
fn server(url: &str) -> Result<(String, Ipv4Addr), Box<dyn Error>> {
    let url = url.trim_end_matches('/');
    let host = url.strip_prefix("https://").and_then(|u| u.strip_suffix(":8460")).ok_or("server must be https://<host>:8460")?;
    let found = (host, 8460).to_socket_addrs()?.find_map(|a| match a {
        SocketAddr::V4(a) => Some(*a.ip()),
        _ => None,
    });
    Ok((url.into(), found.ok_or("the server has no IPv4 address")?))
}
fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [game, settings, save @ ..] = &args[..] else {
        return Err("usage: diablo3mp <game folder> <settings file> [save folder]".into());
    };
    let file = absolute(settings)?;
    let settings = Settings(std::fs::read_to_string(&file).map_err(|e| format!("the settings file: {e}"))?);
    let (endpoint, address) = server(settings.need("server")?)?;
    let game = absolute(game)?;
    let data = game.join("data");
    let save = match save.first() {
        Some(s) => absolute(s)?,
        None => data.join("save"),
    };
    std::fs::create_dir_all(&save)?;
    let dll: PathBuf = std::env::current_exe()?.with_file_name("diablo3mp_mod.dll");
    if !dll.exists() {
        return Err("diablo3mp_mod.dll is not next to this program".into());
    }
    let log = std::fs::File::create(save.join("game.log"))?;
    let mut child = Command::new(game.join("bin").join("lasrecomp.exe"))
        .current_dir(&data)
        .env("D3MP_SERVER", address.to_string())
        .env("D3MP_ENDPOINT", endpoint)
        .env("D3MP_CA", file.with_file_name(settings.get("ca").unwrap_or("ca.pem")))
        .env("D3MP_IDENTITY", settings.need("identity")?.trim_end_matches('/'))
        .env("D3MP_NAME", settings.need("pin_name")?)
        .env("D3MP_KEY", settings.need("pin")?)
        .env("D3MP_LOG", save.join("diablo3mp.log"))
        .env("LARECOMP_SAVE_DIR", &save)
        .env("D3_MENU_ALL", "1") // (the runtime hides the online menus)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .creation_flags(CREATE_SUSPENDED)
        .spawn()?;
    let started = unsafe { load_into(child.as_raw_handle() as HANDLE, &dll).and_then(|()| resume(&child)) };
    if let Err(e) = started {
        let _ = child.kill();
        return Err(e.into());
    }
    println!("{}", child.id());
    Ok(())
}

// SPDX-License-Identifier: GPL-2.0-or-later
//! Sets up Diablo III Recomp from the player's game files, and starts it with diablo3mp_mod.dll (next to this program)
//! loaded. The game's own files are not changed.
//!
//!   diablo3mp setup --install <folder> [--game <nsp> --update <nsp> --keys <prod.keys>] [--dlc <folder>]
//!   diablo3mp play --install <folder> [--settings <file>] [--save <folder>]
//!
//! setup: see setup.rs. play ends with the game, and with its exit code. The settings file (settings.ini next to this
//! program if not given):
//!   server    the Diablo3MP server, https://<host>:8460
//!   identity  the Identity Provider the player's account is at
//!   pin_name  the player's gamertag
//!   pin       this device's key for it
//!   ca        (optional) the server's certificate authority; ca.pem next to the settings file if not given
//! Without a server, a player or an answer from the server, the game starts without the mod, for playing offline.

mod setup;

use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{absolute, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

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

/// "--name value" or "--name=value"
pub struct Args(Vec<(String, OsString)>);

impl Args {
    fn read(mut list: impl Iterator<Item = OsString>) -> Result<Args, String> {
        let mut found = Vec::new();
        while let Some(a) = list.next() {
            let wide: Vec<u16> = a.encode_wide().collect();
            let end = wide.iter().position(|c| *c == b'=' as u16).unwrap_or(wide.len());
            let name = OsString::from_wide(&wide[..end]).to_string_lossy().into_owned();
            let name = name.strip_prefix("--").ok_or_else(|| format!("{name}: not an option"))?.to_string();
            let value = match wide.get(end + 1..) {
                Some(v) => OsString::from_wide(v),
                None => list.next().ok_or_else(|| format!("--{name} needs a value"))?,
            };
            found.push((name, value));
        }
        Ok(Args(found))
    }

    /// None also when the value is empty.
    pub fn path(&self, name: &str) -> Option<&Path> {
        self.0.iter().find(|(n, v)| n == name && !v.is_empty()).map(|(_, v)| Path::new(v))
    }
}

/// What the mod needs for playing online, or why it cannot be.
fn online(file: &Path) -> Result<Vec<(&'static str, OsString)>, Box<dyn Error>> {
    let settings = Settings(std::fs::read_to_string(file).map_err(|e| format!("the settings file: {e}"))?);
    let (name, key) = (settings.need("pin_name")?, settings.need("pin")?);
    let identity = settings.need("identity")?.trim_end_matches('/');
    let (endpoint, address) = server(settings.need("server")?)?;
    let ca = file.with_file_name(settings.get("ca").unwrap_or("ca.pem"));
    if !ca.exists() {
        return Err("the server's ca.pem is missing".into());
    }
    TcpStream::connect_timeout(&(address, 8460).into(), Duration::from_secs(4)).map_err(|e| format!("the server does not answer: {e}"))?;
    Ok(vec![
        ("D3MP_SERVER", address.to_string().into()),
        ("D3MP_ENDPOINT", endpoint.into()),
        ("D3MP_CA", ca.into()),
        ("D3MP_IDENTITY", identity.into()),
        ("D3MP_NAME", name.into()),
        ("D3MP_KEY", key.into()),
        ("D3_MENU_ALL", "1".into()), // (the runtime hides the online menus)
    ])
}

fn play(args: &Args) -> Result<i32, Box<dyn Error>> {
    let install = absolute(args.path("install").ok_or("play needs --install")?)?;
    let data = install.join("data");
    if !data.join("extracted").join("lasgame.dll").exists() {
        return Err("The game is not set up yet.".into());
    }
    // (the player's keys, if a setup was killed while it used them)
    let _ = std::fs::remove_dir_all(setup::keys_folder(&data));
    let program = std::env::current_exe()?;
    let dll: PathBuf = program.with_file_name("diablo3mp_mod.dll");
    let file = args.path("settings").map_or(Ok(program.with_file_name("settings.ini")), absolute)?;
    let save = args.path("save").map_or(Ok(data.join("save")), absolute)?;
    std::fs::create_dir_all(&save)?;
    let online = online(&file).inspect_err(|e| println!("playing offline: {e}")).ok();
    if online.is_some() && !dll.exists() {
        return Err("diablo3mp_mod.dll is not next to this program.".into());
    }
    let log = std::fs::File::create(save.join("game.log"))?;
    let mut child = Command::new(install.join("bin").join("lasrecomp.exe"))
        .current_dir(&data)
        .env("LARECOMP_SAVE_DIR", &save)
        .env("LARECOMP_NO_LAUNCHER", "1")
        .env("D3MP_LOG", save.join("diablo3mp.log"))
        .envs(online.iter().flatten().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .creation_flags(CREATE_SUSPENDED)
        .spawn()?;
    let loaded = if online.is_some() { unsafe { load_into(child.as_raw_handle() as HANDLE, &dll) } } else { Ok(()) };
    if let Err(e) = loaded.and_then(|()| unsafe { resume(&child) }) {
        let _ = child.kill();
        return Err(e.into());
    }
    println!("playing {}", child.id());
    Ok(child.wait()?.code().unwrap_or(1))
}

fn main() {
    let mut list = std::env::args_os().skip(1);
    let what = list.next().unwrap_or_default();
    let done = Args::read(list).map_err(Into::into).and_then(|args| match what.to_str() {
        Some("setup") => setup::run(&args).map(|()| 0),
        Some("play") => play(&args),
        _ => Err("usage: diablo3mp setup|play --install <folder> ...".into()),
    });
    std::process::exit(done.unwrap_or_else(|e| {
        println!("{e}");
        1
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let read = |a: &[&str]| Args::read(a.iter().map(OsString::from));
        let a = read(&["--install", "C:\\My Games", "--game=D:\\a=b.nsp", "--dlc="]).unwrap();
        assert_eq!(a.path("install"), Some(Path::new("C:\\My Games")));
        assert_eq!(a.path("game"), Some(Path::new("D:\\a=b.nsp")));
        assert_eq!((a.path("dlc"), a.path("keys")), (None, None));
        assert!(read(&["--install"]).is_err() && read(&["install"]).is_err());
    }
}
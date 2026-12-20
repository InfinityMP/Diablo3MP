// SPDX-License-Identifier: GPL-2.0-or-later
//! diablo3mp <game folder> <server address> <ca.pem> <player name> [save folder]
//!
//! Starts Diablo III Recomp with diablo3mp_mod.dll (next to this program) loaded. The game's files are not changed. The
//! account id is made once and kept in the save folder.

use std::error::Error;
use std::ffi::OsStr;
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

fn account_id(save: &Path) -> Result<String, Box<dyn Error>> {
    let file = save.join("diablo3mp-account.txt");
    if let Ok(id) = std::fs::read_to_string(&file) {
        return Ok(id.trim().to_string());
    }
    // Random keys of the standard library's hasher; the top bits are cleared so that ids stay plain positive numbers
    use std::hash::{BuildHasher, Hasher};
    let id = std::collections::hash_map::RandomState::new().build_hasher().finish() >> 4 | 1 << 59;
    let id = format!("{:016x}", id & !7);
    std::fs::write(&file, &id)?;
    Ok(id)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [game, server, ca, name, save @ ..] = &args[..] else {
        return Err("usage: diablo3mp <game folder> <server address> <ca.pem> <player name> [save folder]".into());
    };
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
        .env("D3MP_SERVER", server)
        .env("D3MP_CA", absolute(ca)?)
        .env("D3MP_NAME", name)
        .env("D3MP_ID", account_id(&save)?)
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

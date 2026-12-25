// SPDX-License-Identifier: GPL-2.0-or-later
//! What differs between Windows and Linux: names of files, and how programs are started.

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(windows)]
pub use windows::*;

use std::path::Path;

/// Whether this Diablo III Recomp has the mod interface: it names the variable that a mod is given in.
pub fn takes_mods(game: &Path) -> bool {
    std::fs::read(game).is_ok_and(|b| b.windows(MARK.len()).any(|w| w == MARK))
}
const MARK: &[u8] = b"D3_MOD\0";

#[cfg(windows)]
mod windows {
    use std::ffi::{OsStr, OsString};
    use std::io::{Error, PipeWriter, Result};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    pub const GAME: &str = "lasrecomp.exe";
    pub const GAME_CODE: &str = "lasgame.dll";
    pub const HACTOOL: &str = "hactool.exe";
    pub const MOD: &str = "diablo3mp_mod.dll";
    pub const INFINITY: &str = "infinity.dll"; // (the Infinity SDK, beside the mod)

    /// "--name=value" in its two parts.
    pub fn split_option(a: &OsStr) -> (String, Option<OsString>) {
        let wide: Vec<u16> = a.encode_wide().collect();
        let end = wide.iter().position(|c| *c == b'=' as u16).unwrap_or(wide.len());
        (String::from_utf16_lossy(&wide[..end]), wide.get(end + 1..).map(OsString::from_wide))
    }

    pub fn free_space(dir: &Path) -> Option<u64> {
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        (unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
    }

    /// Started from a console: what is printed goes there. (This program has none of its own, so none ever opens.)
    pub fn console() {
        unsafe {
            if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    /// A program that shows no window.
    pub fn helper(program: &Path) -> Command {
        let mut c = Command::new(program);
        c.creation_flags(CREATE_NO_WINDOW);
        c
    }

    /// Lets the programs started from here write to the pipe; its number for them, in hex.
    pub fn inherited(pipe: &PipeWriter) -> Result<String> {
        let handle = pipe.as_raw_handle();
        if unsafe { SetHandleInformation(handle as HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(Error::last_os_error());
        }
        Ok(format!("{:x}", handle as usize))
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::ffi::{CString, OsStr, OsString};
    use std::io::{Error, PipeWriter, Result};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    pub const GAME: &str = "lasrecomp";
    pub const GAME_CODE: &str = "lasgame.so";
    pub const HACTOOL: &str = "hactool";
    pub const MOD: &str = "libdiablo3mp_mod.so";
    pub const INFINITY: &str = "libinfinity.so"; // (the Infinity SDK, beside the mod)

    /// "--name=value" in its two parts.
    pub fn split_option(a: &OsStr) -> (String, Option<OsString>) {
        let b = a.as_bytes();
        let end = b.iter().position(|c| *c == b'=').unwrap_or(b.len());
        (String::from_utf8_lossy(&b[..end]).into_owned(), b.get(end + 1..).map(|v| OsString::from_vec(v.to_vec())))
    }

    pub fn free_space(dir: &Path) -> Option<u64> {
        let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statvfs(path.as_ptr(), &mut v) } == 0).then(|| v.f_bavail as u64 * v.f_frsize as u64)
    }

    pub fn console() {}

    /// A program that ends when this one does, also when this one is killed.
    pub fn helper(program: &Path) -> Command {
        let mut c = Command::new(program);
        unsafe {
            c.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        c
    }

    /// Lets the programs started from here write to the pipe; its number for them, in hex.
    pub fn inherited(pipe: &PipeWriter) -> Result<String> {
        let fd = pipe.as_raw_fd();
        if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } < 0 {
            return Err(Error::last_os_error());
        }
        Ok(format!("{fd:x}"))
    }
}

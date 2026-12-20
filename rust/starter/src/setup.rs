// SPDX-License-Identifier: GPL-2.0-or-later
//! Makes an installed Diablo III Recomp ready to play from the player's own game files, for a launcher.
//!
//! The files are read where they are: only add-ons are copied, because the game opens them itself. Every step that is
//! done already is left out, so a setup that was stopped goes on at the next one. What a launcher reads, line by line:
//!   progress <0 to 1> <what is being done>
//!   wrong-input <game|update|prod_keys|dlc> <why>
//! Anything else is the reason it failed.

use std::error::Error;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{absolute, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::Args;

const GAME: u64 = 0x0100_1B30_0B9B_E000;
const UPDATE: u64 = 0x0100_1B30_0B9B_E800;
const ADD_ONS: u64 = 0x0100_1B30_0B9B_F000;
/// Update 2.7.7: its program's build ID, and the size of the game's files with it.
const BUILD_ID: [u8; 20] = [
    0x26, 0x07, 0xa7, 0x4f, 0x5d, 0xf7, 0x75, 0x4c, 0xc0, 0x35, 0x7b, 0x5d, 0xf7, 0xe4, 0x96, 0x93, 0x13, 0x55, 0xd8, 0xca,
];
const FILES: u64 = 17_144_415_892;
/// For the game's code and its build, besides the files.
const ROOM: u64 = 4 << 30;
/// An add-on with more than this holds data (a voice pack); the others only say that the player has them.
const ADD_ON_DATA: u64 = 8 << 20;
/// Unpacking's part of the progress, as Diablo III Recomp's own setup counts it.
const UNPACKING: f64 = 0.4;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn progress(part: f64, what: &str) {
    println!("progress {:.3} {what}", part.clamp(0.0, 1.0));
}

fn wrong(input: &str, why: &str) -> Box<dyn Error> {
    println!("wrong-input {input} {why}");
    why.into()
}

/// What is needed of one of the player's packages (NSP).
struct Package {
    file: PathBuf,
    title: u64,
    /// Its largest content archive: the program's, or an add-on's data.
    offset: u64,
    size: u64,
    /// From its tickets: rights ID and title key.
    keys: Vec<(String, String)>,
}

fn at(f: &mut File, offset: u64, n: usize) -> std::io::Result<Vec<u8>> {
    let mut b = vec![0; n];
    f.seek(SeekFrom::Start(offset))?;
    f.read_exact(&mut b)?;
    Ok(b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

impl Package {
    fn read(file: &Path) -> std::result::Result<Package, String> {
        let read = || -> std::io::Result<Option<Package>> {
            let f = &mut File::open(file)?;
            let word = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let long = |b: &[u8], i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
            let head = at(f, 0, 16)?;
            let (count, names) = (word(&head, 4) as usize, word(&head, 8) as usize);
            if &head[..4] != b"PFS0" || !(1..=4096).contains(&count) || names > 1 << 20 {
                return Ok(None);
            }
            let entries = at(f, 16, count * 24)?;
            let names = at(f, 16 + entries.len() as u64, names)?;
            let data = 16 + (entries.len() + names.len()) as u64;
            let mut p = Package { file: file.into(), title: 0, offset: 0, size: 0, keys: Vec::new() };
            for e in entries.chunks(24) {
                let (offset, size) = (data.saturating_add(long(e, 0)), long(e, 8));
                let name = names.get(word(e, 16) as usize..).and_then(|n| n.split(|b| *b == 0).next()).unwrap_or_default();
                let name = String::from_utf8_lossy(name).to_ascii_lowercase();
                if name.ends_with(".tik") && size >= 0x2b0 {
                    let t = at(f, offset, 0x2b0)?;
                    p.keys.push((hex(&t[0x2a0..0x2b0]), hex(&t[0x180..0x190])));
                    if p.title == 0 {
                        p.title = u64::from_be_bytes(t[0x2a0..0x2a8].try_into().unwrap());
                    }
                } else if name.ends_with(".nca") && !name.ends_with(".cnmt.nca") && size > p.size {
                    (p.offset, p.size) = (offset, size);
                }
            }
            if p.title == 0 {
                let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let id = name.split("[0100").nth(1).and_then(|r| r.get(..12));
                p.title = id.and_then(|id| u64::from_str_radix(&format!("0100{id}"), 16).ok()).unwrap_or(0);
            }
            Ok(Some(p).filter(|p| p.size > 0))
        };
        match read() {
            Ok(Some(p)) => Ok(p),
            Ok(None) => Err("This file is not a Switch game package (NSP).".into()),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err("This file is not complete.".into()),
            Err(e) => Err(format!("This file cannot be read: {e}")),
        }
    }
}

fn size_of_folder(dir: &Path) -> u64 {
    let Ok(list) = fs::read_dir(dir) else { return 0 };
    list.flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size_of_folder(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

fn free_space(dir: &Path) -> Option<u64> {
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    (unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(free)
}

/// Where hactool finds the keys: a home folder of its own, only while it runs.
pub fn keys_folder(data: &Path) -> PathBuf {
    data.join("extracted").join(".setup").join("home")
}

/// The game's data folder, and what the steps need.
struct Setup {
    bin: PathBuf,
    data: PathBuf,
}

impl Setup {
    fn unpacked(&self, what: &str) -> PathBuf {
        self.data.join("extracted").join(what)
    }

    fn home(&self) -> PathBuf {
        keys_folder(&self.data)
    }

    fn right_version(&self) -> bool {
        File::open(self.unpacked("exefs").join("main")).and_then(|mut f| at(&mut f, 0x40, 20)).is_ok_and(|id| id == BUILD_ID)
    }

    fn hactool(&self, args: &[String], file: &Path, mut each_second: impl FnMut()) -> Result<bool> {
        let log = File::options().create(true).append(true).open(self.unpacked(".setup").join("hactool.log"))?;
        let mut child = Command::new(self.bin.join("hactool.exe"))
            .args(args)
            .arg(file)
            .current_dir(&self.data)
            .env("HOME", self.home())
            .env("USERPROFILE", self.home())
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("hactool.exe cannot be started: {e}"))?;
        loop {
            if let Some(s) = child.try_wait()? {
                return Ok(s.success());
            }
            std::thread::sleep(Duration::from_secs(1));
            each_second();
        }
    }

    fn unpack(&self, game: &Package, update: &Package) -> Result<()> {
        let have = size_of_folder(&self.unpacked("romfs")).min(FILES);
        if let Some(free) = free_space(&self.data).filter(|f| *f < FILES - have + ROOM) {
            let gb = |n: u64| n as f64 / (1u64 << 30) as f64;
            return Err(format!("Not enough free disk space: {:.0} GB needed, {:.1} GB free.", gb(FILES - have + ROOM).ceil(), gb(free)).into());
        }
        let from = [
            format!("--ncaoffset={}", update.offset),
            format!("--basenca={}", game.file.display()),
            format!("--basencaoffset={}", game.offset),
        ];
        let with = |last: &str| [&from[..], &[last.to_string()]].concat();
        if !self.right_version() {
            progress(0.0, "Checking the game files");
            let main = self.unpacked("exefs").join("main");
            let _ = fs::remove_file(&main); // (of another version, or half written)
            self.hactool(&with("--exefsdir=extracted\\exefs"), &update.file, || {})?;
            if !main.exists() {
                return Err(wrong("prod_keys", "The game could not be unpacked with these keys. They must be from firmware 22.5.0 or newer."));
            }
            if !self.right_version() {
                return Err(wrong("update", "This update is not version 2.7.7."));
            }
        }
        let files = self.unpacked("romfs");
        let shown = || progress(UNPACKING * size_of_folder(&files) as f64 / FILES as f64, "Unpacking the game");
        shown();
        self.hactool(&with("--romfsdir=extracted\\romfs"), &update.file, shown)?;
        if size_of_folder(&files) < FILES {
            return Err("Unpacking the game stopped before it was done. See data\\extracted\\.setup\\hactool.log.".into());
        }
        Ok(())
    }

    /// The game reads its add-ons in data\dlc: the package, and the data of those that hold some.
    fn add_on(&self, p: &Package, keys: bool) -> Result<()> {
        let dlc = self.data.join("dlc");
        let to = dlc.join(p.file.file_name().unwrap_or_default());
        if fs::metadata(&to).map(|m| m.len()).ok() != Some(fs::metadata(&p.file)?.len()) {
            let part = to.with_extension("part");
            fs::copy(&p.file, &part)?;
            fs::rename(&part, &to)?;
        }
        let folder = dlc.join(format!("{:016x}", p.title));
        let data = folder.join("romfs.bin");
        if p.size >= ADD_ON_DATA && keys && !data.exists() {
            fs::create_dir_all(&folder)?;
            let part = folder.join("romfs.bin.part");
            let out = format!("--romfs={}", part.display());
            self.hactool(&[format!("--ncaoffset={}", p.offset), out], &p.file, || {})?;
            if !fs::metadata(&part).is_ok_and(|m| m.len() > 0x50) {
                return Err(wrong("dlc", &format!("{} could not be unpacked.", to.file_name().unwrap_or_default().to_string_lossy())));
            }
            fs::rename(&part, &data)?;
        }
        Ok(())
    }

    /// Diablo III Recomp's own setup, which now only has the game's code left to build.
    fn build(&self) -> Result<()> {
        let (reader, writer) = std::io::pipe()?;
        let handle = writer.as_raw_handle();
        if unsafe { SetHandleInformation(handle as HANDLE, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut child = Command::new(self.bin.join("lasrecomp.exe"))
            .arg("--d3-setup")
            .current_dir(&self.data)
            .env("D3_SETUP_OUT", format!("{:x}", handle as usize))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Diablo III Recomp cannot be started: {e}"))?;
        drop(writer);
        let (mut part, mut step) = (UNPACKING, String::from("Building the game's code"));
        let (mut ready, mut failed) = (false, None);
        for line in BufReader::new(reader).split(b'\n') {
            let line = String::from_utf8_lossy(&line?).trim().to_string();
            match line.split_once(' ').unwrap_or((&line, "")) {
                ("PROG", n) => part = n.parse().unwrap_or(0.0) / 1000.0,
                ("STEP", s) => step = s.trim_end_matches('.').into(),
                ("FAIL", why) => {
                    failed = Some(why.replace("\\n", " "));
                    break;
                }
                ("READY", _) => {
                    ready = true;
                    break;
                }
                _ => continue,
            }
            progress(part, &step);
        }
        child.wait()?;
        match failed {
            Some(why) => Err(why.into()),
            None if ready => Ok(()),
            None => Err("Building the game's code stopped. See bin\\lasrecomp.log.".into()),
        }
    }
}

/// Keys are gone when this is, also after a failure.
struct Keys(PathBuf);

impl Drop for Keys {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn package(args: &Args, input: &str, title: u64, other: &str) -> Result<Option<Package>> {
    let Some(file) = args.path(input) else { return Ok(None) };
    let p = Package::read(&absolute(file)?).map_err(|why| wrong(input, &why))?;
    if p.title != title {
        return Err(wrong(input, other));
    }
    Ok(Some(p))
}

fn add_ons(dir: &Path) -> Vec<Package> {
    let Ok(list) = fs::read_dir(dir) else { return Vec::new() };
    let packages = list.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("nsp")));
    packages.filter_map(|p| Package::read(&p).ok()).filter(|p| p.title & !0xFFF == ADD_ONS && p.title != ADD_ONS).collect()
}

pub fn run(args: &Args) -> Result<()> {
    let install = absolute(args.path("install").ok_or("setup needs --install")?)?;
    let s = Setup { bin: install.join("bin"), data: install.join("data") };
    if !s.bin.join("lasrecomp.exe").exists() || !s.bin.join("hactool.exe").exists() {
        return Err("Diablo III Recomp is not installed there, or not complete.".into());
    }
    let keys = Keys(s.home());
    let _ = fs::remove_dir_all(&keys.0); // (left by a setup that was stopped)
    progress(0.0, "Checking the game files");

    let game = package(args, "game", GAME, "This is not the Diablo III base game.")?;
    let update = package(args, "update", UPDATE, "This is not the Diablo III update.")?;
    let dlc = match args.path("dlc") {
        None => Vec::new(),
        Some(dir) => {
            let found = add_ons(&absolute(dir)?);
            if found.is_empty() {
                return Err(wrong("dlc", "There are no Diablo III add-ons in this folder."));
            }
            found
        }
    };
    if let Some(file) = args.path("keys") {
        let text = fs::read_to_string(file).unwrap_or_default();
        if !text.lines().any(|l| l.trim_start().starts_with("header_key")) {
            return Err(wrong("prod_keys", "This is not a prod.keys file."));
        }
        let folder = keys.0.join(".switch");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("prod.keys"), text)?;
        // (hactool stops at a rights ID it has seen)
        let mut titles: Vec<_> = game.iter().chain(&update).chain(&dlc).flat_map(|p| &p.keys).collect();
        titles.sort();
        titles.dedup_by(|a, b| a.0 == b.0);
        fs::write(folder.join("title.keys"), titles.iter().map(|(id, key)| format!("{id} = {key}\n")).collect::<String>())?;
    }
    let have_keys = args.path("keys").is_some();

    if !s.right_version() || size_of_folder(&s.unpacked("romfs")) < FILES {
        let need = |input: &str| wrong(input, "This file is needed: the game is not unpacked yet.");
        let game = game.ok_or_else(|| need("game"))?;
        let update = update.ok_or_else(|| need("update"))?;
        if !have_keys {
            return Err(need("prod_keys"));
        }
        s.unpack(&game, &update)?;
    }
    if !dlc.is_empty() {
        progress(UNPACKING, "Adding the add-ons");
        fs::create_dir_all(s.data.join("dlc"))?;
        fs::create_dir_all(s.unpacked(".setup"))?;
        dlc.iter().try_for_each(|p| s.add_on(p, have_keys))?;
    }
    drop(keys);
    s.build()?;
    progress(1.0, "Ready to play");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let (mut entries, mut names, mut data) = (Vec::new(), Vec::new(), Vec::new());
        for (name, content) in files {
            entries.extend((data.len() as u64).to_le_bytes());
            entries.extend((content.len() as u64).to_le_bytes());
            entries.extend((names.len() as u32).to_le_bytes());
            entries.extend([0; 4]);
            names.extend(name.bytes().chain([0]));
            data.extend(content);
        }
        let mut f = b"PFS0".to_vec();
        f.extend((files.len() as u32).to_le_bytes());
        f.extend((names.len() as u32).to_le_bytes());
        f.extend([0; 4]);
        [f, entries, names, data].concat()
    }

    #[test]
    fn packages() {
        let file = std::env::temp_dir().join(format!("diablo3mp-{}.nsp", std::process::id()));
        let mut ticket = vec![0; 0x2c0];
        ticket[0x180..0x190].fill(0xAB);
        ticket[0x2a0..0x2a8].copy_from_slice(&UPDATE.to_be_bytes());
        let whole = made(&[("a.cnmt.nca", vec![1; 900]), ("b.nca", vec![2; 100]), ("c.NCA", vec![3; 500]), ("d.tik", ticket)]);
        fs::write(&file, &whole).unwrap();
        let p = Package::read(&file).unwrap();
        assert_eq!((p.title, p.size), (UPDATE, 500));
        assert_eq!(at(&mut File::open(&file).unwrap(), p.offset, 500).unwrap(), [3; 500]);
        assert_eq!(p.keys, [("01001b300b9be8000000000000000000".to_string(), "ab".repeat(16))]);
        for (broken, why) in [(&whole[..60], "not complete"), (&b"something else, not a package"[..], "not a Switch")] {
            fs::write(&file, broken).unwrap();
            assert!(Package::read(&file).err().unwrap().contains(why));
        }
        fs::remove_file(&file).unwrap();
    }
}

// SPDX-License-Identifier: GPL-2.0-or-later
//! Sets up Diablo III Recomp from the player's game files, and starts it with the mod (diablo3mp_mod.dll, on Linux
//! libdiablo3mp_mod.so; next to this program). The game's own files are not changed.
//!
//!   diablo3mp setup --install <folder> [--game <nsp> --update <nsp> --keys <prod.keys>] [--dlc <folder>]
//!   diablo3mp play --install <folder> [--settings <file>] [--save <folder>]
//!   diablo3mp achievements --install <folder>    (for a server's Discord bot: achievements.rs)
//!
//! setup: see setup.rs. play ends with the game, and with its exit code. The settings file (settings.ini next to this
//! program if not given):
//!   server    the Diablo3MP server, https://<host>:8460
//!   identity  the Identity Provider the player's account is at
//!   pin_name  (optional) the player's gamertag, shown also offline
//!   ca        (optional) the server's certificate authority; ca.pem next to the settings file if not given
//! The player's account itself is the one the launcher signed in on this computer: the mod has it from the Infinity SDK
//! (infinity.dll, on Linux libinfinity.so, next to the mod). Without a server or an answer from it, the game starts
//! without the mod, for playing offline.
//!
//! No step opens a window: what a launcher shows comes from the lines printed here. play ends with exit code 75 when the
//! game has to be set up (again) first, such as after an update.

#![cfg_attr(windows, windows_subsystem = "windows")] // (no console window; see os::console)

mod achievements;
mod os;
mod setup;

use std::error::Error;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{absolute, Path};
use std::process::{Command, Stdio};
use std::time::Duration;

/// The exit code of a game that could not load the mod it was given (its runtime/mod_api.h).
const MOD_FAILED: i32 = 86;
/// This program's: setup is needed before play.
const SET_UP_FIRST: i32 = 75;
/// The game's, by D3_RESTART_EXIT: the player chose "Restart Now" in its settings.
const RESTART: i32 = 87;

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
            let (name, value) = os::split_option(&a);
            let name = name.strip_prefix("--").ok_or_else(|| format!("{name}: not an option"))?.to_string();
            let value = match value {
                Some(v) => v,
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
    let identity = settings.need("identity")?.trim_end_matches('/');
    let (endpoint, address) = server(settings.need("server")?)?;
    let ca = file.with_file_name(settings.get("ca").unwrap_or("ca.pem"));
    if !ca.exists() {
        return Err("the server's ca.pem is missing".into());
    }
    // (more than once: on some networks one connection stays without an answer while the next gets through at once)
    let mut tries = [1, 1, 2, 3, 3].into_iter().map(|s| TcpStream::connect_timeout(&(address, 8460).into(), Duration::from_secs(s)));
    let answer = tries.find(|r| !matches!(r, Err(e) if e.kind() == ErrorKind::TimedOut)).ok_or("the server does not answer")?;
    answer.map_err(|e| format!("the server does not answer: {e}"))?;
    Ok(vec![
        ("D3MP_SERVER", address.to_string().into()),
        ("D3MP_ENDPOINT", endpoint.into()),
        ("D3MP_CA", ca.into()),
        ("D3MP_IDENTITY", identity.into()),
        ("D3_MENU_ALL", "1".into()), // (the runtime hides the online menus)
    ])
}

fn play(args: &Args) -> Result<i32, Box<dyn Error>> {
    let install = absolute(args.path("install").ok_or("play needs --install")?)?;
    let data = install.join("data");
    if !data.join("extracted").join(os::GAME_CODE).exists() {
        println!("The game is not set up yet.");
        return Ok(SET_UP_FIRST);
    }
    // (the player's keys, if a setup was killed while it used them)
    let _ = std::fs::remove_dir_all(setup::keys_folder(&data));
    let program = std::env::current_exe()?;
    let module = program.with_file_name(os::MOD);
    let file = args.path("settings").map_or(Ok(program.with_file_name("settings.ini")), absolute)?;
    let save = args.path("save").map_or(Ok(data.join("save")), absolute)?;
    std::fs::create_dir_all(&save)?;
    let online = online(&file).inspect_err(|e| println!("playing offline: {e}")).ok();
    let sdk = program.with_file_name(os::INFINITY);
    for needed in [&module, &sdk] {
        if online.is_some() && !needed.exists() {
            return Err(format!("{} is not next to this program.", needed.file_name().unwrap_or_default().to_string_lossy()).into());
        }
    }
    let game = install.join("bin").join(os::GAME);
    let ours = os::takes_mods(&game);
    if online.is_some() && !ours {
        return Err("This Diablo III Recomp cannot load mods: install Diablo3MP's build of it.".into());
    }
    // (exit code 3: something is left for its setup, such as code that an update of the game changed)
    if ours && os::helper(&game).arg("--d3-check").current_dir(&data).env("LARECOMP_DATA_ROOT", &data).env("D3_SETUP_OUT", "0")
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?.code() == Some(3)
    {
        println!("The game has to be set up again.");
        return Ok(SET_UP_FIRST);
    }
    let log = std::fs::File::create(save.join("game.log"))?;
    let mut game = Command::new(game);
    // (the gamertag also offline: the game would show this computer's user name)
    if let Some(name) = std::fs::read_to_string(&file).ok().and_then(|t| Settings(t).get("pin_name").map(str::to_string)) {
        game.env("D3_PLAYER_NAME", name);
    }
    game.current_dir(&data)
        .env("LARECOMP_SAVE_DIR", &save)
        .env("LARECOMP_NO_LAUNCHER", "1")
        .env("D3_RESTART_EXIT", RESTART.to_string())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if let Some(online) = online {
        game.env("D3_MOD", &module).env("D3MP_LOG", save.join("diablo3mp.log")).env("D3MP_INFINITY", &sdk);
        game.env("D3MP_DATA", &save).envs(online);
        // (the gamertag until the SDK says it: see the mod's identity.rs)
        if let Some(name) = std::fs::read_to_string(&file).ok().and_then(|t| Settings(t).get("pin_name").map(str::to_string)) {
            game.env("D3MP_NAME", name);
        }
    }
    loop {
        let mut child = game.spawn()?;
        println!("playing {}", child.id());
        match child.wait()?.code().unwrap_or(1) {
            RESTART => println!("The game starts again."),
            MOD_FAILED => return Err("The mod did not load: see game.log in the save folder.".into()),
            code => return Ok(code),
        }
    }
}

fn main() {
    os::console();
    let mut list = std::env::args_os().skip(1);
    let what = list.next().unwrap_or_default();
    let done = Args::read(list).map_err(Into::into).and_then(|args| match what.to_str() {
        Some("setup") => setup::run(&args).map(|()| 0),
        Some("play") => play(&args),
        Some("achievements") => achievements::run(args.path("install").ok_or("achievements needs --install")?).map(|()| 0),
        _ => Err("usage: diablo3mp setup|play|achievements --install <folder> ...".into()),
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
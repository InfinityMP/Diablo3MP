# Diablo3MP

Online play for Diablo III Recomp (the PC build of the Switch version, game 2.7.7): a mod that gives the game a working
network, and the server it signs in to. Part of [InfinityMP](https://github.com/InfinityMP) · Discord:
https://discord.gg/ZQqmRuD4MJ

> **In development.** Signing in with an Infinity account, friends, invites, the season files, and hosting and joining
> public games work between two copies on one computer. Two computers, and players meeting across the internet, are not
> tested yet.
## What is here

| Folder | What |
|---|---|
| `rust/demonware` | the online service: sign-in, encrypted lobby, public games, NAT check, leaderboards, heroes |
| `rust/server` | the server program |
| `rust/mod` | the mod: sockets, DNS, TLS, network state and account for the game |
| `rust/starter` | sets the game up from the player's files, and starts it with the mod loaded |

## Build

With [Rust](https://rustup.rs) on Windows x64:

    cd rust
    cargo test --release
    cargo build --release

The programs are in `rust/target/release`.

## Run a server

    diablo3mp-server <address or name players reach it on> <Identity Provider's URL> [data folder]

With a local address, only local players get in. With any other, the server listens on all its addresses. The first start
makes the server's certificate in the data folder (`diablo3mp-data`). Players need its `ca.pem`; the other files there are
the server's own, keep them private.

| Port | For |
|---|---|
| TCP 8460 | sign-in |
| TCP 8461 | lobby |
| UDP 8461 | NAT check, and introducing players to each other |

Players are Infinity accounts: the server takes a player's gamertag and friends only from the Identity Provider, by a
token made for `https://<address or name>:8460`. Accounts that are banned or deleted are disconnected.

Games are hosted by the players themselves, over UDP 3074 (another port if it is taken).

To list a server that is open to the internet at a Beholder, set `D3MP_BEHOLDER` (its URL), `D3MP_NAME` and, if you like,
`D3MP_REGION` in the server's environment.

### Leaderboards and heroes

The server keeps Greater Rift scores, and the heroes players upload, in `diablo3mp.db` (SQLite) in the data folder. This
prints them as JSON for a website, also while the server runs:

    diablo3mp-server export <data folder>

Heroes live on the players' own computers, so the server cannot check scores or heroes: each is marked `"checked": false`.

## Play

Diablo III Recomp 1.10.1 must be unpacked in a folder. Keep `diablo3mp.exe` and `diablo3mp_mod.dll` together. Once, to
unpack your own game files and build the game (about 20 minutes, 21 GB):

    diablo3mp setup --install <folder> --game <base game NSP> --update <update 2.7.7 NSP> --keys <prod.keys> [--dlc <folder>]

Your files are read where they are, and not changed. A setup that was stopped goes on when started again. Then:

    diablo3mp play --install <folder> [--settings <file>] [--save <folder>]

The settings file (`settings.ini` next to `diablo3mp.exe`), as the Infinity launcher writes it (`pin` is this device's
key: keep the file private):

    server = https://<server address>:8460
    identity = <Identity Provider's URL>
    pin_name = <gamertag>
    pin = <key>
    ca = <the server's ca.pem; next to this file if left out>

Without a server or an account, or when the server does not answer, the game starts for playing offline. The mod's log is
`diablo3mp.log` in the save folder (`data\save`).

`package.ps1` makes the zip a launcher installs.
## License

Server: AGPL-3.0. Mod and starter: GPL-2.0-or-later. See [NOTICE.md](NOTICE.md).
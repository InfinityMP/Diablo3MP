# Diablo3MP

Online play for Diablo III Recomp (the PC build of the Switch version, game 2.7.7): a mod that gives the game a working
network, and the server it signs in to. Part of [InfinityMP](https://github.com/InfinityMP) · Discord:
https://discord.gg/ZQqmRuD4MJ

> **In development, for local networks only.** Signing in with an Infinity account, friends, invites, the season files, and
> hosting and joining public games work between two copies on one computer. Two computers are not tested, leaderboards are
> not there yet, and players cannot reach each other across the internet, so the server only takes local addresses.

## What is here

| Folder | What |
|---|---|
| `rust/demonware` | the online service: sign-in, encrypted lobby, public games, NAT check |
| `rust/server` | the server program |
| `rust/mod` | the mod: sockets, DNS, TLS, network state and account for the game |
| `rust/starter` | starts the game with the mod loaded; no game file is changed |

## Build

With [Rust](https://rustup.rs) on Windows x64:

    cd rust
    cargo test --release
    cargo build --release

The programs are in `rust/target/release`.

## Run a server

    diablo3mp-server <this computer's local address> <Identity Provider's URL> [data folder]

The first start makes the server's certificate in the data folder (`diablo3mp-data`). Players need its `ca.pem`; the
other files there are the server's own, keep them private.

| Port | For |
|---|---|
| TCP 8460 | sign-in |
| TCP 8461 | lobby |
| UDP 8461 | NAT check, and introducing players to each other |

Players are Infinity accounts: the server takes a player's gamertag and friends only from the Identity Provider, by a
token made for `https://<local address>:8460`. Accounts that are banned or deleted are disconnected.

Games are hosted by the players themselves, over UDP 3074 (another port if it is taken).

## Play

Diablo III Recomp 1.10.1 must be installed and working. Keep `diablo3mp.exe` and `diablo3mp_mod.dll` together:

    diablo3mp <game folder> <settings file> [save folder]

The settings file, as the Infinity launcher writes it for a game's mod (`pin` is this device's key: keep the file private):

    server = https://<server address>:8460
    identity = <Identity Provider's URL>
    pin_name = <gamertag>
    pin = <key>
    ca = <the server's ca.pem; next to this file if left out>

Give a separate save folder while testing. The mod's log is `diablo3mp.log` in the save folder.

## License

Server: AGPL-3.0. Mod and starter: GPL-2.0-or-later. See [NOTICE.md](NOTICE.md).
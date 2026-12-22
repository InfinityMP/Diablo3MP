//! The online service Diablo III on Switch signs in to, after the protocol notes and code of OpenPak's Demonware server
//! (https://github.com/openpak/demonware, AGPL-3.0). See NOTICE.md.

pub mod auth;
mod channel;
pub mod export;
mod files;
pub mod flood;
mod games;
mod lobbies;
pub mod lobby;
pub mod nat;
pub mod seasons;
mod stats;
pub mod store;
pub mod ticket;
mod wire;

/// A line of the log, with the time (UTC).
#[macro_export]
macro_rules! log {
    ($($a:tt)*) => {{
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() % 86400;
        println!("{:02}:{:02}:{:02} {}", t / 3600, t / 60 % 60, t % 60, format_args!($($a)*))
    }};
}

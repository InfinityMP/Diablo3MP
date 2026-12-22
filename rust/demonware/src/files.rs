//! The text files the game downloads when it connects. They set the season (seasons.rs) and the community events.

use crate::seasons::{self, Now, Season};
use crate::store::Store;

const EVENTS: &[&str] = &[
    "DoubleGoblins",
    "DoubleBountyBags",
    "RoyalGrandeur",
    "LegacyOfNightmares",
    "TriunesWill",
    "Pandemonium",
    "KanaiPowers",
    "TrialsOfTempests",
    "SeasonOnly",
    "ShadowClones",
    "FourthKanaisCubeSlot",
    "EtherealItems",
    "SoulShards",
    "SwarmRifts",
    "SanctifiedItems",
    "DarkAlchemy",
    "ParagonCap",
    "NestingPortals",
    "EasterEggWorld",
    "DoubleRiftKeystones",
    "DoubleBloodShards",
];

/// The season's theme is on while it runs; in the break between two seasons, none is.
fn config(now: &Now) -> String {
    let theme = if now.running { now.season.theme() } else { &[] };
    let mut s = String::from(
        "HeroPublishFrequencyMinutes \"10\"\nEnableCrossPlatformSaveMigration \"0\"\n\
         SeasonalGlobalLeaderboardsEnabled \"1\"\nEnableDiablo4Advertisement \"0\"\n\
         CommunityBuffStart \"Sat, 16 Sep 2023 00:00:00 GMT\"\nCommunityBuffEnd \"Tue, 01 Jan 2036 00:00:00 GMT\"\n",
    );
    for e in EVENTS {
        s += &format!("CommunityBuff{e} \"{}\"\n", theme.contains(e) as u8);
    }
    s + "CommunityBuffLegendaryFind \"1.0\"\nCommunityBuffGoldFind \"1.0\"\nCommunityBuffXP \"1.0\"\nUpdateVersion \"1\"\n"
}

fn of(name: &str, list: &[Season], now: &Now) -> Option<String> {
    match name {
        "config.txt" => Some(config(now)),
        "seasons.txt" => Some(seasons::file(list)),
        "blacklist.txt" => Some("[GBID]\n\n[SNO]\n".into()),
        _ => None,
    }
}

/// None: there is no such file, which is a normal answer.
///
/// For testing only: with D3MP_TEST_FILES set to a folder, a file of the same name there (in lower case, such as
/// seasons.txt) is served in place of the server's own, read again at every request.
pub fn get(name: &str, store: &Store) -> rusqlite::Result<Option<String>> {
    let name = name.to_ascii_lowercase();
    if let Some(dir) = std::env::var_os("D3MP_TEST_FILES") {
        if !name.contains(['/', '\\']) && !name.starts_with('.') {
            if let Ok(text) = std::fs::read_to_string(std::path::Path::new(&dir).join(&name)) {
                return Ok(Some(text));
            }
        }
    }
    let (list, now) = seasons::current(store)?;
    Ok(of(&name, &list, &now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_runs_with_its_season() {
        let s = Season { number: 38, start: 100, end: 200 };
        let on = |c: &str| -> Vec<String> {
            c.lines().filter(|l| l.starts_with("CommunityBuff") && l.ends_with("\"1\"")).map(String::from).collect()
        };
        let running = Now { season: s, running: true, before: None };
        assert_eq!(on(&config(&running)), ["CommunityBuffEtherealItems \"1\""]);
        let ended = Now { running: false, ..running };
        assert!(on(&config(&ended)).is_empty());
        assert_eq!(of("seasons.txt", &[s], &running).unwrap(), seasons::file(&[s]));
        assert_eq!(of("update-1.cpk", &[s], &running), None);
    }
}

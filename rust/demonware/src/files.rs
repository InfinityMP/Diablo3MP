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

/// The bonuses of a weekend, as Blizzard ran them: +100% experience every weekend, and +100% legendary and gold find
/// too on the last weekend of each month. A weekend is Friday 00:00 to Monday 00:00 UTC; the month's last one starts on
/// its last Friday. Fractions: 1.0 is +100%.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bonuses {
    pub xp: f32,
    pub legendary_find: f32,
    pub gold_find: f32,
}

pub fn bonuses(at: i64) -> Bonuses {
    const NONE: Bonuses = Bonuses { xp: 0.0, legendary_find: 0.0, gold_find: 0.0 };
    let day = at.div_euclid(86_400);
    // (1970-01-01 was a Thursday: 0 is Monday)
    let since_friday = (day + 3 - 4).rem_euclid(7);
    if since_friday > 2 {
        return NONE;
    }
    let friday = day - since_friday;
    let last_of_month = seasons::civil_month(friday) != seasons::civil_month(friday + 7);
    Bonuses { xp: 1.0, legendary_find: if last_of_month { 1.0 } else { 0.0 }, gold_find: if last_of_month { 1.0 } else { 0.0 } }
}

/// The season's theme is on while it runs; in the break between two seasons, none is. The bonuses are the day's
/// (`bonuses`). The game drops all of them outside the CommunityBuffStart-End window and takes them again only with
/// a new Config.txt, when it connects: so the window stays open, and what is in it changes from one connection to
/// the next.
fn config(now: &Now, at: i64) -> String {
    let theme = if now.running { now.season.theme() } else { &[] };
    let b = bonuses(at);
    let mut s = String::from(
        "HeroPublishFrequencyMinutes \"10\"\nEnableCrossPlatformSaveMigration \"0\"\n\
         SeasonalGlobalLeaderboardsEnabled \"1\"\nEnableDiablo4Advertisement \"0\"\n\
         CommunityBuffStart \"Sat, 16 Sep 2023 00:00:00 GMT\"\nCommunityBuffEnd \"Tue, 01 Jan 2036 00:00:00 GMT\"\n",
    );
    for e in EVENTS {
        s += &format!("CommunityBuff{e} \"{}\"\n", theme.contains(e) as u8);
    }
    s + &format!(
        "CommunityBuffLegendaryFind \"{:.1}\"\nCommunityBuffGoldFind \"{:.1}\"\nCommunityBuffXP \"{:.1}\"\nUpdateVersion \"1\"\n",
        b.legendary_find, b.gold_find, b.xp
    )
}

fn of(name: &str, list: &[Season], now: &Now, at: i64) -> Option<String> {
    match name {
        "config.txt" => Some(config(now, at)),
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
    Ok(of(&name, &list, &now, crate::store::now()))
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
        assert_eq!(on(&config(&running, TUESDAY)), ["CommunityBuffEtherealItems \"1\""]);
        let ended = Now { running: false, ..running };
        assert!(on(&config(&ended, TUESDAY)).is_empty());
        assert_eq!(of("seasons.txt", &[s], &running, TUESDAY).unwrap(), seasons::file(&[s]));
        assert_eq!(of("update-1.cpk", &[s], &running, TUESDAY), None);
    }

    const DAY: i64 = 86_400;
    /// 2026-12-22 00:00 UTC
    const TUESDAY: i64 = 1_797_897_600;

    #[test]
    fn weekends_have_bonuses() {
        let none = Bonuses { xp: 0.0, legendary_find: 0.0, gold_find: 0.0 };
        let xp = Bonuses { xp: 1.0, ..none };
        let all = Bonuses { xp: 1.0, legendary_find: 1.0, gold_find: 1.0 };
        // the week of 22 Dec 2026: Tue to Thu none, then Fri 25 to Sun 27 (the last weekend of December: everything)
        for (d, want) in [(0, none), (2, none), (3, all), (4, all), (5, all), (6, none)] {
            assert_eq!(bonuses(TUESDAY + d * DAY + 3600), want, "day {d}");
        }
        // the edges: Thursday 23:59:59 and Monday 00:00
        assert_eq!(bonuses(TUESDAY + 3 * DAY - 1), none);
        assert_eq!(bonuses(TUESDAY + 6 * DAY), none);
        // the weekend before (Fri 18 Dec) is a plain one; Fri 29 Jan 2027 is January's last
        assert_eq!(bonuses(TUESDAY - 4 * DAY), xp);
        assert_eq!(bonuses(TUESDAY + 31 * DAY), xp); // Fri 22 Jan
        assert_eq!(bonuses(TUESDAY + 38 * DAY), all); // Fri 29 Jan
        // a weekend over two months belongs to its Friday's: Fri 30 Apr 2027 to Sun 2 May
        let apr_30 = TUESDAY + 129 * DAY;
        assert_eq!(seasons::date(apr_30), "Fri, 30 Apr 2027 00:00:00 GMT");
        assert_eq!(bonuses(apr_30 + 2 * DAY), all);
        let c = config(&Now { season: Season { number: 4, start: 0, end: 1 }, running: true, before: None }, TUESDAY + 3 * DAY);
        assert!(c.contains("CommunityBuffXP \"1.0\"") && c.contains("CommunityBuffGoldFind \"1.0\""));
        assert!(config(&Now { season: Season { number: 4, start: 0, end: 1 }, running: true, before: None }, TUESDAY).contains("CommunityBuffXP \"0.0\""));
    }
}

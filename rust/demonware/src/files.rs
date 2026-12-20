//! The text files the game downloads when it connects. They set the season and the community events.

/// Season 37, the one known to work with game 2.7.7. Its theme is KanaiPowers. Changing the season of a running server
/// can damage players' saves.
pub const SEASON: u32 = 37;
const THEME: &[&str] = &["KanaiPowers"];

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

fn config() -> String {
    let mut s = String::from(
        "HeroPublishFrequencyMinutes \"10\"\nEnableCrossPlatformSaveMigration \"0\"\n\
         SeasonalGlobalLeaderboardsEnabled \"1\"\nEnableDiablo4Advertisement \"0\"\n\
         CommunityBuffStart \"Sat, 16 Sep 2023 00:00:00 GMT\"\nCommunityBuffEnd \"Tue, 01 Jan 2036 00:00:00 GMT\"\n",
    );
    for e in EVENTS {
        s += &format!("CommunityBuff{e} \"{}\"\n", THEME.contains(e) as u8);
    }
    s + "CommunityBuffLegendaryFind \"1.0\"\nCommunityBuffGoldFind \"1.0\"\nCommunityBuffXP \"1.0\"\nUpdateVersion \"1\"\n"
}

/// None: there is no such file, which is a normal answer.
pub fn get(name: &str) -> Option<String> {
    match name.to_ascii_lowercase().as_str() {
        "config.txt" => Some(config()),
        "seasons.txt" => Some(format!("[Season {SEASON}]\nStart \"Wed, 01 Jan 2020 00:00:00 GMT\"\nEnd \"Tue, 01 Jan 2036 00:00:00 GMT\"\n")),
        "blacklist.txt" => Some("[GBID]\n\n[SNO]\n".into()),
        _ => None,
    }
}

//! Seasons, as in the original game: each has a number, a start, an end and a theme. One season lasts LENGTH_MONTHS;
//! after it the game shows "Season ended" for BREAK_DAYS, then the next one starts by itself. The game does the rest
//! itself, from the dates alone: when its season has ended, seasonal heroes play as regular ones, and a new season lets
//! new seasonal heroes be made.
//!
//! What a season has (Season Journey, conquests, rewards) is the game's own data, by number: content set
//! (number - 1) % 12 + 1 of its achievements (":seasons_in_cycle:" 12), and no Season Journey rewards for seasons 1 to 3
//! (Achievements::GetAllRewardsOfTypes, game 2.7.7). So every season from 4 on is complete.
//!
//! Numbers only go up. A save remembers the last season it saw; a number that goes down (or jumps around) has left
//! consoles refusing every new seasonal hero until their save was deleted (OpenPak's notes). One step up, from an ended
//! season to the next, was tested with game 2.7.7.

use crate::store::{now, Store};

pub const LENGTH_MONTHS: u32 = 3;
pub const BREAK_DAYS: i64 = 7;
const DAY: i64 = 86_400;

/// What a server had before seasons were kept: season 37 from 2020 to 2036 (keep dates before 2038: the game holds
/// them in 32 bits).
pub const FIRST: Season = Season { number: 37, start: 1_577_836_800, end: 2_082_758_400 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Season {
    pub number: u32,
    /// Unix seconds
    pub start: i64,
    pub end: i64,
}

impl Season {
    /// The season after this one, after the break.
    pub fn next(&self) -> Season {
        let start = self.end + BREAK_DAYS * DAY;
        Season { number: self.number + 1, start, end: add_months(start, LENGTH_MONTHS) }
    }

    /// Which of the game's community events are on in it: the original game's for that season.
    pub fn theme(&self) -> &'static [&'static str] {
        theme(self.number)
    }
}

/// The original game's season themes. From season 30 on they came back every 6 seasons, and they keep doing so here.
pub fn theme(number: u32) -> &'static [&'static str] {
    const FROM_30: [&[&str]; 6] = [
        &["SoulShards"],
        &["KanaiPowers"],
        &["EtherealItems"],
        &["ShadowClones", "FourthKanaisCubeSlot"],
        &["SanctifiedItems"],
        &["Pandemonium"],
    ];
    match number {
        14 => &["DoubleGoblins"],
        15 => &["DoubleBountyBags"],
        16 => &["RoyalGrandeur"],
        17 => &["LegacyOfNightmares"],
        18 => &["TriunesWill"],
        19 => &["Pandemonium"],
        20 => &["KanaiPowers"],
        21 => &["TrialsOfTempests"],
        22 => &["ShadowClones", "FourthKanaisCubeSlot"],
        24 => &["EtherealItems"],
        25 => &["SoulShards"],
        26 => &["SwarmRifts"],
        27 => &["SanctifiedItems"],
        28 => &["DarkAlchemy"],
        29 => &["NestingPortals"],
        30.. => FROM_30[(number - 30) as usize % 6],
        _ => &[],
    }
}

/// Where the game is in a list of seasons (oldest first, none empty).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    /// The latest season that has started (the first one, before any has): scores go to it.
    pub season: Season,
    /// Whether it is running, not ended.
    pub running: bool,
    /// The one before it, which the game is told about too.
    pub before: Option<Season>,
}

/// The seasons to add so the list goes on until `at`: after a season ends, the next one is planned at once, so the
/// game can show when it starts.
pub fn planned(list: &[Season], at: i64) -> Vec<Season> {
    let mut added = Vec::new();
    let mut last = *list.last().unwrap_or(&FIRST);
    while last.end <= at {
        last = last.next();
        added.push(last);
    }
    added
}

pub fn now_in(list: &[Season], at: i64) -> Now {
    let started = list.iter().rposition(|s| s.start <= at).unwrap_or(0);
    let season = list.get(started).copied().unwrap_or(FIRST);
    Now { season, running: season.start <= at && at < season.end, before: started.checked_sub(1).map(|i| list[i]) }
}

/// Seasons.txt: the latest two. The game takes the one running, or shows that the last one ended (and when the next
/// one starts).
pub fn file(list: &[Season]) -> String {
    let from = list.len().saturating_sub(2);
    list[from..].iter().map(|s| format!("[Season {}]\nStart \"{}\"\nEnd \"{}\"\n", s.number, date(s.start), date(s.end))).collect()
}

/// The seasons now, after adding those that are due.
pub fn current(store: &Store) -> rusqlite::Result<(Vec<Season>, Now)> {
    let at = now();
    let mut list = store.seasons()?;
    if list.is_empty() {
        store.add_season(&FIRST)?;
        list.push(FIRST);
    }
    for s in planned(&list, at) {
        store.add_season(&s)?;
        list.push(s);
    }
    let now = now_in(&list, at);
    Ok((list, now))
}

/// The day of a Unix time, counted from 1970-01-01: (year, month 1-12, day 1-31).
fn civil(days: i64) -> (i64, u32, u32) {
    // (Howard Hinnant's days_from_civil, backwards)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// The (year, month) of a day counted from 1970-01-01.
pub fn civil_month(days: i64) -> (i64, u32) {
    let (y, m, _) = civil(days);
    (y, m)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The same day and time `months` later; a day the month lacks becomes its last.
pub fn add_months(t: i64, months: u32) -> i64 {
    let (days, secs) = (t.div_euclid(DAY), t.rem_euclid(DAY));
    let (y, m, d) = civil(days);
    let m0 = m as i64 - 1 + months as i64;
    let (y, m) = (y + m0.div_euclid(12), (m0.rem_euclid(12) + 1) as u32);
    let last = civil(days_from_civil(if m == 12 { y + 1 } else { y }, if m == 12 { 1 } else { m + 1 }, 1) - 1).2;
    days_from_civil(y, m, d.min(last)) * DAY + secs
}

/// As the game reads it: "Wed, 01 Jan 2020 00:00:00 GMT", always two digits for the day.
pub fn date(t: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (days, secs) = (t.div_euclid(DAY), t.rem_euclid(DAY));
    let (y, m, d) = civil(days);
    let wd = DAYS[days.rem_euclid(7) as usize];
    format!("{wd}, {d:02} {} {y} {:02}:{:02}:{:02} GMT", MONTHS[m as usize - 1], secs / 3600, secs / 60 % 60, secs % 60)
}

/// "2026-12-22 13:05" (UTC), for people.
pub fn plain(t: i64) -> String {
    let (days, secs) = (t.div_euclid(DAY), t.rem_euclid(DAY));
    let (y, m, d) = civil(days);
    format!("{y}-{m:02}-{d:02} {:02}:{:02} UTC", secs / 3600, secs / 60 % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEC_22: i64 = 1_797_897_600; // 2026-12-22 00:00 UTC

    #[test]
    fn dates_as_the_game_reads_them() {
        assert_eq!(date(FIRST.start), "Wed, 01 Jan 2020 00:00:00 GMT");
        assert_eq!(date(FIRST.end), "Tue, 01 Jan 2036 00:00:00 GMT");
        assert_eq!(date(DEC_22 + 13 * 3600 + 5 * 60 + 9), "Tue, 22 Dec 2026 13:05:09 GMT");
        assert_eq!(plain(DEC_22), "2026-12-22 00:00 UTC");
    }

    #[test]
    fn months_later() {
        assert_eq!(date(add_months(DEC_22, 3)), "Mon, 22 Mar 2027 00:00:00 GMT");
        let jan_31 = add_months(DEC_22 + 9 * DAY, 1); // 31 Dec 2026 -> 31 Jan 2027
        assert_eq!(date(jan_31), "Sun, 31 Jan 2027 00:00:00 GMT");
        assert_eq!(date(add_months(jan_31, 1)), "Sun, 28 Feb 2027 00:00:00 GMT");
        assert_eq!(date(add_months(DEC_22 + 3600, 12)), "Wed, 22 Dec 2027 01:00:00 GMT");
    }

    #[test]
    fn themes_as_in_the_original_and_on() {
        assert_eq!(theme(1), &[] as &[&str]);
        assert_eq!(theme(23), &[] as &[&str]);
        assert_eq!(theme(37), ["KanaiPowers"]);
        assert_eq!(theme(38), ["EtherealItems"]);
        assert_eq!(theme(39), ["ShadowClones", "FourthKanaisCubeSlot"]);
        assert_eq!(theme(40), ["SanctifiedItems"]);
        assert_eq!(theme(42), ["SoulShards"]);
    }

    #[test]
    fn a_season_then_the_break_then_the_next() {
        let s = Season { number: 1, start: DEC_22, end: add_months(DEC_22, 3) };
        let list = vec![s];
        // running: nothing to add, scores to season 1
        assert!(planned(&list, DEC_22 + DAY).is_empty());
        let n = now_in(&list, DEC_22 + DAY);
        assert_eq!((n.season.number, n.running, n.before), (1, true, None));
        assert_eq!(file(&list), "[Season 1]\nStart \"Tue, 22 Dec 2026 00:00:00 GMT\"\nEnd \"Mon, 22 Mar 2027 00:00:00 GMT\"\n");

        // ended: season 2 is planned a week later, and the game is told both
        let added = planned(&list, s.end);
        assert_eq!(added, [Season { number: 2, start: s.end + 7 * DAY, end: add_months(s.end + 7 * DAY, 3) }]);
        let list = [list, added].concat();
        let n = now_in(&list, s.end + DAY);
        assert_eq!((n.season.number, n.running), (1, false));
        assert!(file(&list).starts_with("[Season 1]") && file(&list).contains("[Season 2]\nStart \"Mon, 29 Mar 2027"));

        // season 2 started
        let n = now_in(&list, s.end + 7 * DAY);
        assert_eq!((n.season.number, n.running, n.before.map(|b| b.number)), (2, true, Some(1)));

        // a server stopped for a year plans every season it missed, in order
        let added = planned(&list, s.end + 365 * DAY);
        assert_eq!(added.iter().map(|s| s.number).collect::<Vec<_>>(), [3, 4, 5]);
        assert!(added.windows(2).all(|w| w[1].start == w[0].end + 7 * DAY));
    }

    #[test]
    fn a_server_from_before_keeps_season_37() {
        let s = Store::in_memory().unwrap();
        let (list, n) = current(&s).unwrap();
        assert_eq!(list, [FIRST]);
        assert_eq!((n.season, n.running), (FIRST, true));
        assert_eq!(file(&list), "[Season 37]\nStart \"Wed, 01 Jan 2020 00:00:00 GMT\"\nEnd \"Tue, 01 Jan 2036 00:00:00 GMT\"\n");
    }
}

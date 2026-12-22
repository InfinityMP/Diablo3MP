//! What the server keeps about its players, as JSON for a website: leaderboards, heroes and achievements.
//!
//! Achievements are the game's own (not Nintendo's), from the account players upload: how many each has earned, and the
//! ones earned in the last days by id (`diablo3mp achievements` prints their names from one's own game files).
//!
//! Players are named by their Infinity account's ID and their gamertag now. Guests' heroes are left out.
//! Heroes are saved on the players' own computers, so the server checks none of this ("checked": false).

use std::collections::HashMap;
use std::io::Read;

use serde_json::{json, Value};

use crate::seasons;
use crate::store::{now, Score, Store};

const TOP: u32 = 100;
/// Heroes played in the last 90 days, the last 15 of each player.
const DAYS: i64 = 90;
const HEROES: usize = 15;
/// Achievements earned in the last 7 days, the newest 50 of each player: a bot that reads every snapshot sees each one
/// at least once. Older ones are only counted.
const RECENT_DAYS: i64 = 7;
const RECENT: usize = 50;
/// A completion before this (2010) is not a time: the achievement is not earned yet.
const EARLIEST: i64 = 1_262_304_000;
/// The Identity Provider takes 5 MiB. Boards come first, newest season first; then players, last played first.
const MAX_BOARDS: usize = 5 << 19;
const MAX_ALL: usize = 9 << 19;

/// The game's number for a class, its name, and its board.
const CLASSES: [(u32, &str, u32); 7] = [
    (0x4FB9_1EE2, "barbarian", 2),
    (0xBE27_DC19, "crusader", 3),
    (0xC88B_9649, "demon-hunter", 4),
    (0x003D_AC15, "monk", 5),
    (0x0343_C22A, "witch-doctor", 6),
    (0x1D46_81B1, "wizard", 7),
    (0x8D4D_94ED, "necromancer", 8),
];

fn class(gbid: u64) -> Option<&'static str> {
    CLASSES.iter().find(|c| c.0 as u64 == gbid).map(|c| c.1)
}

// ---- protocol buffers, as much as is needed: a message's fields by number

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
}

struct Message<'a>(Vec<(u64, Field<'a>)>);

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let (first, rest) = b.split_first()?;
        *b = rest;
        v |= ((first & 0x7F) as u64) << shift;
        if first & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

impl<'a> Message<'a> {
    fn read(mut b: &'a [u8]) -> Option<Self> {
        let mut fields = Vec::new();
        while !b.is_empty() {
            let key = varint(&mut b)?;
            let size = match key & 7 {
                0 => {
                    fields.push((key >> 3, Field::Number(varint(&mut b)?)));
                    continue;
                }
                1 => 8,
                2 => usize::try_from(varint(&mut b)?).ok()?,
                5 => 4,
                _ => return None,
            };
            if size > b.len() {
                return None;
            }
            let (v, rest) = b.split_at(size);
            b = rest;
            let v = match key & 7 {
                2 => Field::Bytes(v),
                _ => Field::Number(v.iter().rev().fold(0, |n, b| n << 8 | *b as u64)),
            };
            fields.push((key >> 3, v));
        }
        Some(Message(fields))
    }

    fn number(&self, field: u64) -> Option<u64> {
        self.0.iter().find_map(|(n, v)| match v {
            Field::Number(v) if *n == field => Some(*v),
            _ => None,
        })
    }

    fn bytes(&self, field: u64) -> impl Iterator<Item = &'a [u8]> + '_ {
        self.0.iter().filter_map(move |(n, v)| match v {
            Field::Bytes(v) if *n == field => Some(*v),
            _ => None,
        })
    }

    fn message(&self, field: u64) -> Option<Message<'a>> {
        Message::read(self.bytes(field).next()?)
    }

    fn text(&self, field: u64) -> Option<String> {
        let b = self.bytes(field).next()?;
        Some(String::from_utf8_lossy(b).chars().filter(|c| !c.is_control()).take(64).collect())
    }
}

/// D3.Hero.SavedDefinition
fn hero(id: &str, data: &[u8], written: i64, paragon: Option<u64>) -> Option<Value> {
    let saved = Message::read(data)?;
    let digest = saved.message(2)?;
    let profile = saved.message(10).and_then(|console| console.message(1));
    let level = digest.number(5)?;
    let flags = digest.number(6)?;
    let (season, hardcore) = (digest.number(22).unwrap_or(0), flags & 1 != 0);
    Some(json!({
        "id": id,
        "name": digest.text(3).unwrap_or_default(),
        "class": class(digest.number(4)?)?,
        "gender": if flags & 2 != 0 { "female" } else { "male" },
        "level": (level >> 1) as i64 ^ -((level & 1) as i64),
        // (which of the account's other paragon levels belong to seasons and hardcore is not known yet)
        "paragon": paragon.filter(|_| season == 0 && !hardcore),
        "season": season,
        "hardcore": hardcore,
        "dead": profile.and_then(|p| p.number(22)).unwrap_or(0) != 0,
        "secondsPlayed": digest.number(15).unwrap_or(0),
        "lastPlayed": digest.number(18).map_or(written, |t| t as i64),
        "bestSoloRiftTier": digest.number(25).unwrap_or(0),
        "checked": false,
    }))
}

/// D3.Account.SavedDefinition: the paragon level outside seasons and hardcore.
fn paragon(data: &[u8]) -> Option<u64> {
    let account = Message::read(data)?;
    let mut partitions = account.bytes(20).filter_map(Message::read);
    partitions.find(|p| p.number(1) == Some(0))?.number(8)
}

/// D3.Account.SavedDefinition: the achievements earned (console_data's achievement_snapshot, D3.Achievements.Snapshot)
/// and when, by the player's clock.
fn achievements(data: &[u8]) -> Option<Vec<(u64, i64)>> {
    let snapshot = Message::read(data)?.message(21)?.message(2)?;
    let records = snapshot.bytes(1).filter_map(Message::read);
    // (completion is an int32: -1, a varint of 64 bits, is "not yet")
    let mut all: Vec<(u64, i64)> = records.filter_map(|r| Some((r.number(1)?, r.number(2)? as i64))).filter(|a| a.1 >= EARLIEST).collect();
    // (the game keeps each one twice: once each, at its first time)
    all.sort_unstable();
    all.dedup_by_key(|a| a.0);
    Some(all)
}

/// How many achievements a player has earned, and the recent ones (newest first), for a Discord bot to tell.
fn earned(mut all: Vec<(u64, i64)>, at: i64) -> Value {
    let count = all.len();
    all.retain(|a| a.1 > at - RECENT_DAYS * 86_400 && a.1 <= at + 86_400);
    all.sort_by_key(|a| (std::cmp::Reverse(a.1), a.0));
    all.truncate(RECENT);
    // (ids as text: they can be larger than a JSON number keeps exactly)
    let recent: Vec<Value> = all.iter().map(|(id, at)| json!({"id": id.to_string(), "at": at})).collect();
    json!({"earned": count, "recent": recent})
}

/// D3.Leaderboard.Metadata, as it is or, after a 0 (which no message starts with), compressed.
fn metadata(details: &[u8]) -> Option<Vec<u8>> {
    let Some(b) = details.strip_prefix(&[0]) else { return Some(details.to_vec()) };
    let compressed = Message::read(b)?.bytes(2).next()?;
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(compressed).take(1 << 20).read_to_end(&mut out).ok()?;
    Some(out)
}

/// What a board ranks; None: not a Greater Rift's. The numbers: see `stats`.
fn board(number: u32) -> Option<(String, Value)> {
    let n = number % 100_000;
    let (solo, hardcore) = (n >= 10_000, n % 10_000 >= 1000);
    let (what, class, party) = match n % 1000 {
        n @ 10..=12 => (format!("party-{}", n - 8), None, n - 8),
        13 => ("solo".into(), None, 1),
        n => {
            let name = CLASSES.iter().find(|c| c.2 == n)?.1;
            (name.to_string(), Some(name), 1)
        }
    };
    let id = format!("rift-{what}{}{}", if hardcore { "-hardcore" } else { "" }, if solo { "-ssf" } else { "" });
    Some((id, json!({"party": party, "class": class, "hardcore": hardcore, "soloSelfFound": solo})))
}

/// Account IDs and names.
type Names = HashMap<u64, (String, String)>;

fn who(uid: &str, name: &str) -> Value {
    json!({"uid": Some(uid).filter(|u| !u.is_empty()), "name": name})
}

fn row(s: &Score, names: &Names) -> Value {
    let plain = metadata(&s.details).unwrap_or_default();
    let members: Vec<Message> = Message::read(&plain).iter().flat_map(|m| m.bytes(10)).filter_map(Message::read).collect();
    let own = members.iter().find(|m| m.number(1) == Some(s.account)).or(members.first());
    let player = names.get(&s.account).map_or_else(|| who("", &s.name), |(uid, name)| who(uid, name));
    let mut party: Vec<Value> = members.iter().filter_map(|m| names.get(&m.number(1)?)).map(|(uid, name)| who(uid, name)).collect();
    if party.is_empty() {
        party.push(player.clone());
    }
    json!({
        "rank": s.rank,
        "player": player,
        "party": party,
        "class": own.and_then(|m| class(m.number(3)?)),
        "tier": s.packed >> 56,
        "timeMs": !(s.packed >> 32) & 0xFF_FFFF,
        "date": s.written,
        "checked": false,
    })
}

/// The first of some values that fit in size bytes of JSON, and how many do not.
fn fitting(all: Vec<Value>, size: usize) -> (Vec<Value>, usize, usize) {
    let (count, mut used, mut kept) = (all.len(), 0, Vec::new());
    for v in all {
        let n = v.to_string().len() + 1;
        if used + n > size {
            break;
        }
        used += n;
        kept.push(v);
    }
    let left_out = count - kept.len();
    (kept, used, left_out)
}

pub fn export(store: &Store) -> rusqlite::Result<Value> {
    let names: Names = store.players()?.into_iter().map(|(id, uid, name)| (id, (uid, name))).collect();
    let files = store.files()?;
    let accounts = || files.iter().filter(|f| f.name == "account");
    let paragons: HashMap<u64, u64> = accounts().filter_map(|f| Some((f.account, paragon(&f.data)?))).collect();
    let mut achieved: HashMap<u64, Value> = accounts().filter_map(|f| Some((f.account, earned(achievements(&f.data)?, now())))).collect();
    let mut heroes: HashMap<u64, Vec<Value>> = HashMap::new();
    for f in files.iter().filter(|f| f.written > now() - DAYS * 86_400) {
        let Some(id) = f.name.strip_prefix("hero-") else { continue };
        if let Some(h) = hero(id, &f.data, f.written, paragons.get(&f.account).copied()) {
            heroes.entry(f.account).or_default().push(h);
        }
    }
    // (the same data gives the same JSON, so an unchanged snapshot can be told and not sent)
    let last = |h: &Value| (std::cmp::Reverse(h["lastPlayed"].as_i64()), h["id"].as_str().map(String::from));
    let mut players = Vec::new();
    for (account, mut heroes) in heroes {
        let Some((uid, name)) = names.get(&account).filter(|(uid, _)| !uid.is_empty()) else { continue };
        heroes.sort_by_key(last);
        heroes.truncate(HEROES);
        let achievements = achieved.remove(&account).unwrap_or(Value::Null);
        let player = json!({"uid": uid, "name": name, "heroes": heroes, "achievements": achievements});
        players.push(((last(&heroes[0]).0, uid.clone()), player));
    }
    players.sort_by(|a, b| a.0.cmp(&b.0));

    // (read as they are: planning the next season is the running server's)
    let list = Some(store.seasons()?).filter(|l| !l.is_empty()).unwrap_or(vec![seasons::FIRST]);
    let current = seasons::now_in(&list, now());
    let shown = |s: &seasons::Season| json!({
        "number": s.number, "start": s.start, "end": s.end, "theme": s.theme(),
        "running": s.start <= now() && now() < s.end,
    });

    let mut boards = Vec::new();
    // (this season and the last, which are what the game shows)
    let season_now = current.season.number;
    for (season, number) in store.boards()?.into_iter().filter(|(season, _)| *season == season_now || season + 1 == season_now) {
        let Some((id, mut b)) = board(number) else { continue };
        let rows: Vec<Value> = store.range(season, number, 1, TOP)?.iter().map(|s| row(s, &names)).collect();
        (b["id"], b["season"], b["rows"]) = (id.into(), season.into(), rows.into());
        boards.push(b);
    }
    let (boards, used, boards_out) = fitting(boards, MAX_BOARDS);
    let (players, _, players_out) = fitting(players.into_iter().map(|p| p.1).collect(), MAX_ALL - used);
    Ok(json!({
        "format": 1,
        // (when it was made; a job that tells changes leaves it out)
        "at": now(),
        "season": season_now,
        // (the latest three, newest first: the one before, the latest started, the next if planned)
        "seasons": list.iter().rev().take(3).map(shown).collect::<Vec<_>>(),
        "players": players,
        "boards": boards,
        "leftOut": {"players": players_out, "boards": boards_out},
    }))
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn put(out: &mut Vec<u8>, mut v: u64) {
        while v > 0x7F {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    fn field(out: &mut Vec<u8>, n: u64, v: Field) {
        match v {
            Field::Number(v) => {
                put(out, n << 3);
                put(out, v);
            }
            Field::Bytes(b) => {
                put(out, n << 3 | 2);
                put(out, b.len() as u64);
                out.extend(b);
            }
        }
    }

    #[test]
    fn what_a_website_gets() {
        use Field::*;
        let s = Store::in_memory().unwrap();
        s.seen(8, "a", "Ana").unwrap();
        s.seen(16, "b", "Bia").unwrap();
        let mut digest = Vec::new();
        for (n, v) in [(3, Bytes(b"Kune")), (5, Number(140)), (6, Number(0x280_0003)), (22, Number(37)), (25, Number(90))] {
            field(&mut digest, n, v);
        }
        digest.extend([4 << 3 | 5, 0xB1, 0x81, 0x46, 0x1D]);
        let mut saved = Vec::new();
        field(&mut saved, 2, Bytes(&digest));
        s.put(8, "hero-00112233445566aa", &saved).unwrap();
        s.put(8, "hero-00112233445566ab", b"\xff\xff").unwrap(); // (not a hero: left out)

        let mut members = Vec::new();
        for account in [8, 16] {
            let mut m = Vec::new();
            field(&mut m, 1, Number(account));
            m.extend([3 << 3 | 5, 0x49, 0x96, 0x8B, 0xC8]);
            field(&mut members, 10, Bytes(&m));
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(9));
        z.write_all(&members).unwrap();
        let mut details = vec![0];
        field(&mut details, 2, Bytes(&z.finish().unwrap()));
        let packed = 101 << 56 | (0xFF_FFFF - 583_021) << 32;
        s.write(37, 101_010, &Score { account: 8, packed, details, ..Score::default() }).unwrap();
        s.write(37, 101_510, &Score { account: 8, ..Score::default() }).unwrap();
        s.write(37, 100_004, &Score { account: 16, packed, details: members, ..Score::default() }).unwrap();

        s.seen(9, "", "Ana 2").unwrap();
        s.put(9, "hero-00112233445566aa", &saved).unwrap(); // (a guest's)

        let v = export(&s).unwrap();
        let same = |mut v: Value| {
            v.as_object_mut().unwrap().remove("at");
            v
        };
        assert_eq!(same(v.clone()), same(export(&s).unwrap()));
        assert_eq!(v["players"].as_array().unwrap().len(), 1);
        assert_eq!((&v["players"][0]["uid"], &v["players"][0]["name"]), (&json!("a"), &json!("Ana")));
        assert_eq!(v["leftOut"], json!({"players": 0, "boards": 0}));
        let heroes = v["players"][0]["heroes"].as_array().unwrap();
        assert_eq!(heroes.len(), 1);
        let is = |v: &Value, key: &str, want: Value| assert_eq!(v[key], want, "{key}");
        for (k, want) in [("name", json!("Kune")), ("class", json!("wizard")), ("gender", json!("female")), ("level", json!(70))] {
            is(&heroes[0], k, want);
        }
        for (k, want) in [("season", json!(37)), ("hardcore", json!(true)), ("bestSoloRiftTier", json!(90)), ("paragon", json!(null))] {
            is(&heroes[0], k, want);
        }
        let boards = v["boards"].as_array().unwrap();
        assert_eq!(boards.len(), 2);
        is(&boards[0], "id", json!("rift-demon-hunter"));
        is(&boards[0]["rows"][0], "party", json!([who("a", "Ana"), who("b", "Bia")]));
        is(&boards[1], "id", json!("rift-party-2-hardcore"));
        is(&boards[1], "season", json!(37));
        let r = &boards[1]["rows"][0];
        for (k, want) in [("party", json!([who("a", "Ana"), who("b", "Bia")])), ("class", json!("demon-hunter")), ("tier", json!(101)), ("timeMs", json!(583_021))] {
            is(r, k, want);
        }
    }

    #[test]
    fn achievements_earned() {
        use Field::*;
        let t = now();
        let mut snapshot = Vec::new();
        // (recent; recent but not earned: -1; earned long ago; a big id; in an hour: the player's clock runs ahead)
        for (id, at) in [(74_987_243_307_034, t - 3600), (5, -1), (6, t - 30 * 86_400), (u64::MAX - 1, t - 60)] {
            let mut r = Vec::new();
            field(&mut r, 1, Number(id));
            field(&mut r, 2, Number(at as u64));
            field(&mut snapshot, 1, Bytes(&r));
        }
        // (the game's second copy of each: the first time counts)
        for at in [t + 3600, t + 7200] {
            let mut late = Vec::new();
            field(&mut late, 1, Number(7));
            field(&mut late, 2, Number(at as u64));
            field(&mut snapshot, 1, Bytes(&late));
        }
        let mut again = Vec::new();
        field(&mut again, 1, Number(74_987_243_307_034));
        field(&mut again, 2, Number((t - 1800) as u64));
        field(&mut snapshot, 1, Bytes(&again));
        let (mut console, mut account) = (Vec::new(), Vec::new());
        field(&mut console, 2, Bytes(&snapshot));
        field(&mut account, 21, Bytes(&console));

        let all = achievements(&account).unwrap();
        assert_eq!(all.len(), 4, "-1 is not earned, and each counts once");
        assert!(all.contains(&(7, t + 3600)) && all.contains(&(74_987_243_307_034, t - 3600)), "at its first time");
        let v = earned(all, t);
        assert_eq!(v["earned"], json!(4));
        let ids: Vec<&str> = v["recent"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["7", "18446744073709551614", "74987243307034"], "newest first, the old one only counted");
        assert_eq!(v["recent"][2]["at"], json!(t - 3600));
        assert!(achievements(b"\x0a\x00").is_none(), "an account without them");

        let s = Store::in_memory().unwrap();
        s.seen(8, "a", "Ana").unwrap();
        let mut digest = Vec::new();
        field(&mut digest, 5, Number(140));
        digest.extend([4 << 3 | 5, 0xB1, 0x81, 0x46, 0x1D]);
        field(&mut digest, 6, Number(0));
        let mut saved = Vec::new();
        field(&mut saved, 2, Bytes(&digest));
        s.put(8, "hero-00112233445566aa", &saved).unwrap();
        assert_eq!(export(&s).unwrap()["players"][0]["achievements"], Value::Null, "no account uploaded yet");
        s.put(8, "account", &account).unwrap();
        assert_eq!(export(&s).unwrap()["players"][0]["achievements"]["earned"], json!(4));
    }

    #[test]
    fn what_fits() {
        let (kept, used, out) = fitting(vec![json!("abcd"), json!("ef"), json!("g")], 12);
        assert_eq!((kept.len(), used, out), (2, 12, 1));
    }

    #[test]
    fn broken_messages() {
        for b in [&b"\x0a\xff\xff\xff\xff\x7f"[..], b"\x80", b"\x0b", b"\x0d\x01"] {
            assert!(Message::read(b).is_none());
        }
    }
}

//! What the server keeps about its players, as JSON for a website: leaderboards and heroes.
//!
//! Heroes are saved on the players' own computers, so the server checks none of this ("checked": false).

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use serde_json::{json, Value};

use crate::files::SEASON;
use crate::store::{Score, Store};

const TOP: u32 = 100;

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

fn row(s: &Score, names: &HashMap<u64, String>) -> Value {
    let plain = metadata(&s.details).unwrap_or_default();
    let members: Vec<Message> = Message::read(&plain).iter().flat_map(|m| m.bytes(10)).filter_map(Message::read).collect();
    let own = members.iter().find(|m| m.number(1) == Some(s.account)).or(members.first());
    let mut party: Vec<&str> = members.iter().filter_map(|m| names.get(&m.number(1)?)).map(String::as_str).collect();
    if party.is_empty() {
        party.push(&s.name);
    }
    json!({
        "rank": s.rank,
        "player": s.name,
        "party": party,
        "class": own.and_then(|m| class(m.number(3)?)),
        "tier": s.packed >> 56,
        "timeMs": !(s.packed >> 32) & 0xFF_FFFF,
        "date": s.written,
        "checked": false,
    })
}

pub fn export(store: &Store) -> rusqlite::Result<Value> {
    let names: HashMap<u64, String> = store.players()?.into_iter().collect();
    let files = store.files()?;
    let paragons: HashMap<u64, u64> =
        files.iter().filter(|f| f.name == "account").filter_map(|f| Some((f.account, paragon(&f.data)?))).collect();
    let mut heroes: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for f in &files {
        let (Some(id), Some(name)) = (f.name.strip_prefix("hero-"), names.get(&f.account)) else { continue };
        if let Some(h) = hero(id, &f.data, f.written, paragons.get(&f.account).copied()) {
            heroes.entry(name).or_default().push(h);
        }
    }
    let mut boards = Vec::new();
    for (season, number) in store.boards()? {
        let Some((id, mut b)) = board(number) else { continue };
        let rows: Vec<Value> = store.range(season, number, 1, TOP)?.iter().map(|s| row(s, &names)).collect();
        (b["id"], b["season"], b["rows"]) = (id.into(), season.into(), rows.into());
        boards.push(b);
    }
    Ok(json!({
        "format": 1,
        "season": SEASON,
        "players": heroes.into_iter().map(|(name, heroes)| json!({"name": name, "heroes": heroes})).collect::<Vec<_>>(),
        "boards": boards,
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
        s.seen(8, "Ana").unwrap();
        s.seen(16, "Bia").unwrap();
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

        let v = export(&s).unwrap();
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
        is(&boards[0]["rows"][0], "party", json!(["Ana", "Bia"]));
        is(&boards[1], "id", json!("rift-party-2-hardcore"));
        is(&boards[1], "season", json!(37));
        let r = &boards[1]["rows"][0];
        for (k, want) in [("party", json!(["Ana", "Bia"])), ("class", json!("demon-hunter")), ("tier", json!(101)), ("timeMs", json!(583_021))] {
            is(r, k, want);
        }
    }

    #[test]
    fn broken_messages() {
        for b in [&b"\x0a\xff\xff\xff\xff\x7f"[..], b"\x80", b"\x0b", b"\x0d\x01"] {
            assert!(Message::read(b).is_none());
        }
    }
}

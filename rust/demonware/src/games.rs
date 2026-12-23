//! Public games (service 21): hosts list theirs, Quick Match searches them.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::lobbies::{Public, Session};
use crate::wire::{self, Reader, Writer};

const CREATE: u8 = 1;
const UPDATE: u8 = 2;
const DELETE: u8 = 3;
const FIND: u8 = 5;
const PLAYERS: u8 = 12;

const MAX_RESULTS: usize = 50;
const MAX_INFO: usize = 4096;
/// A game nobody has updated for this long is gone.
const STALE: Duration = Duration::from_secs(6 * 3600);

struct Game {
    conn: u64,
    host_id: u64,
    addr: Vec<u8>,
    kind: u32,
    max: u32,
    players: u32,
    /// As the host sent them; the searcher gets them back the same way.
    attrs: Vec<u8>,
    updated: Instant,
}

struct Info {
    addr: Vec<u8>,
    kind: u32,
    max: u32,
    attrs: Vec<u8>,
}

fn info(r: &mut Reader) -> Option<Info> {
    let i = Info { addr: r.blob()?, kind: r.u32()?, max: r.u32()?, attrs: r.rest() };
    (i.addr.len() <= 256 && i.attrs.len() <= MAX_INFO).then_some(i)
}

/// The session in a game's attributes: after three numbers, its id and its key.
fn session(attrs: &[u8]) -> Option<Session> {
    let mut r = Reader::new(attrs.get(15..)?);
    let (id, key) = (r.blob()?, r.blob()?);
    [id, key].concat().try_into().ok()
}

#[derive(Default)]
pub struct Games(HashMap<[u8; 8], Game>);

/// Who is asking: the lobby connection and the player.
#[derive(Clone, Copy)]
pub struct Caller {
    pub conn: u64,
    pub id: u64,
}

impl Games {
    pub fn left(&mut self, conn: u64) {
        self.0.retain(|_, g| g.conn != conn);
    }

    /// How many public games are open, full ones too.
    pub fn count(&self) -> usize {
        self.0.values().filter(|g| g.updated.elapsed() < STALE).count()
    }

    /// The public games open now, in the order their hosts connected.
    pub fn public(&self) -> Vec<Public> {
        let mut all: Vec<_> = self.0.values().filter(|g| g.updated.elapsed() < STALE).collect();
        all.sort_by_key(|g| (g.conn, g.host_id));
        all.iter().map(|g| Public { host: g.host_id, max: g.max, session: session(&g.attrs) }).collect()
    }

    fn own(&mut self, c: Caller, r: &mut Reader) -> Option<&mut Game> {
        let id: [u8; 8] = r.blob()?.try_into().ok()?;
        self.0.get_mut(&id).filter(|g| g.conn == c.conn)
    }

    /// The reply, and a line for the log.
    pub fn task(&mut self, c: Caller, task: u8, r: &mut Reader) -> (Vec<u8>, String) {
        let bad = |why: &str| (wire::fail(), why.to_string());
        match task {
            CREATE => {
                let Some(i) = info(r) else { return bad("create: unreadable") };
                self.0.retain(|_, g| g.host_id != c.id);
                let id: [u8; 8] = rand::random();
                let log = format!("create: type {} max {} attrs {}", i.kind, i.max, wire::describe(&i.attrs));
                self.0.insert(
                    id,
                    Game {
                        conn: c.conn,
                        host_id: c.id,
                        addr: i.addr,
                        kind: i.kind,
                        max: i.max,
                        players: 1,
                        attrs: i.attrs,
                        updated: Instant::now(),
                    },
                );
                let mut w = Writer::default();
                w.blob(&id);
                (wire::rows(task, 1, &w), log)
            }
            UPDATE | PLAYERS => {
                let Some(g) = self.own(c, r) else { return bad("update: not their game") };
                if task == PLAYERS {
                    let Some(n) = r.u32() else { return bad("players: unreadable") };
                    g.players = n;
                }
                match info(r) {
                    Some(i) => (g.addr, g.kind, g.max, g.attrs) = (i.addr, i.kind, i.max, i.attrs),
                    None if task == UPDATE => return bad("update: unreadable"),
                    None => {}
                }
                g.updated = Instant::now();
                (wire::empty(task), format!("update: {}/{} players, attrs {}", g.players, g.max, wire::describe(&g.attrs)))
            }
            DELETE => {
                if let Some(id) = r.blob() {
                    self.0.retain(|k, g| k[..] != id[..] || g.conn != c.conn);
                }
                (wire::empty(task), "delete".into())
            }
            FIND => self.find(c, r),
            _ => bad("not known"),
        }
    }

    fn find(&mut self, c: Caller, r: &mut Reader) -> (Vec<u8>, String) {
        let (Some(query), Some(start), Some(max)) = (r.u32(), r.u32(), r.u32()) else {
            return (wire::fail(), "find: unreadable".into());
        };
        let filters = r.rest();
        self.0.retain(|_, g| g.updated.elapsed() < STALE);
        let mut refused = Vec::new();
        let mut open = 0;
        let mut found: Vec<_> = Vec::new();
        for (id, g) in &self.0 {
            if g.host_id == c.id || g.players >= g.max {
                continue;
            }
            open += 1;
            match rank(query, &filters, &g.attrs) {
                Ok(d) => found.push((d, id, g)),
                Err(why) => refused.push(why),
            }
        }
        found.sort_by_key(|(d, _, g)| (*d, std::cmp::Reverse(g.updated)));
        let limit = if max == 0 { MAX_RESULTS } else { (max as usize).min(MAX_RESULTS) };
        let mut w = Writer::default();
        let mut n = 0;
        for (_, id, g) in found.into_iter().skip(start as usize).take(limit) {
            w.blob(&g.addr).blob(&id[..]).u32(g.kind).u32(g.max).u32(g.players).raw(&g.attrs);
            n += 1;
        }
        let log = format!("find: query {query} filters {} open {open} returned {n} refused {refused:?}", wire::describe(&filters));
        (wire::rows(FIND, n, &w), log)
    }
}

/// How far a game is from what the search asks for (smaller is better), or what does not match.
fn rank(query: u32, filters: &[u8], attrs: &[u8]) -> Result<u64, &'static str> {
    let (Some(f), Some(a)) = (wire::values(filters), wire::values(attrs)) else { return Ok(u64::MAX) };
    if f.len() < 12 || a.len() < 13 {
        return Ok(u64::MAX); // (a layout not known here: let the game decide)
    }
    let same = |ai: usize, fi: usize, what| if a[ai].n == f[fi].n { Ok(()) } else { Err(what) };
    same(5, 5, "mode")?;
    same(9, 9, "difficulty")?;
    // 7 is not a version but the game's language, an index into its locale table (Diablo3Recomp hle/d3_voice.c): 2 enUS
    // on a PC in English, 11 ptBR on a Switch in Portuguese. Players of different languages play together (they do by
    // invitation), so it only orders the results: the same language first.
    let language = u64::from(a[7].n != f[7].n) << 40;
    same(8, 8, "region")?;
    same(10, 10, "option")?;
    same(12, 11, "flag")?;
    if a[0].n < f[1].n || a[0].n > f[2].n {
        return Err("level");
    }
    if a[6].n < f[6].n {
        return Err("room");
    }
    // The query: 1 this act and quest, 2 this act, 3 any act
    if query == 1 || query == 2 {
        same(1, 3, "act")?;
    }
    if query == 1 {
        same(2, 4, "quest")?;
    }
    Ok(language | u64::from(a[0].n.abs_diff(f[0].n)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::T_I32;

    fn i32s(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|n| std::iter::once(T_I32).chain(n.to_le_bytes())).collect()
    }
    const EN_US: i32 = 2;
    const PT_BR: i32 = 11;

    fn attrs(level: i32, difficulty: i32) -> Vec<u8> {
        attrs_in(EN_US, level, difficulty)
    }
    fn attrs_in(language: i32, level: i32, difficulty: i32) -> Vec<u8> {
        let mut w = Writer(i32s(&[level, 3000, -1]));
        w.blob(&[0; 8]).blob(&[0; 16]);
        w.raw(&i32s(&[2])).u32(3).raw(&i32s(&[language, 1, difficulty, 0, 0, 1]));
        w.0
    }
    fn search(level: i32, difficulty: i32) -> Vec<u8> {
        search_in(EN_US, level, difficulty)
    }
    fn search_in(language: i32, level: i32, difficulty: i32) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(2).u32(0).u32(20).raw(&i32s(&[level, level - 5, level + 5, 3000, -1, 2])).u32(1);
        w.raw(&i32s(&[language, 1, difficulty, 0, 1]));
        w.0.push(0);
        w.0
    }
    fn count(reply: &[u8]) -> u32 {
        let mut r = Reader::new(reply);
        assert_eq!((r.u64().is_some(), r.u32(), r.u8()), (true, Some(0), Some(FIND)));
        r.u32().unwrap()
    }

    #[test]
    fn host_then_quick_match() {
        let (host, guest) = (Caller { conn: 1, id: 10 }, Caller { conn: 2, id: 20 });
        let mut games = Games::default();
        let mut w = Writer::default();
        w.blob(&[9; 67]).u32(0).u32(4).raw(&attrs(70, 4));
        w.0.push(0);
        let (reply, _) = games.task(host, CREATE, &mut Reader::new(&w.0));
        let mut r = Reader::new(&reply);
        (r.u64(), r.u32(), r.u8(), r.u32(), r.u32());
        let id = r.blob().unwrap();

        let find = |games: &mut Games, c, level, diff| count(&games.task(c, FIND, &mut Reader::new(&search(level, diff))).0);
        assert_eq!(find(&mut games, guest, 70, 4), 1);
        assert_eq!(find(&mut games, host, 70, 4), 0);
        assert_eq!(find(&mut games, guest, 50, 4), 0);
        assert_eq!(find(&mut games, guest, 70, 5), 0);

        // Full games are not offered, and only the host may change the count.
        let mut w = Writer::default();
        w.blob(&id).u32(4);
        games.task(guest, PLAYERS, &mut Reader::new(&w.0));
        assert_eq!(find(&mut games, guest, 70, 4), 1);
        games.task(host, PLAYERS, &mut Reader::new(&w.0));
        assert_eq!(find(&mut games, guest, 70, 4), 0);

        assert_eq!(games.count(), 1);
        let public = games.public();
        assert_eq!((public[0].host, public[0].max, public[0].session), (10, 4, Some([0; 24])));
        games.left(1);
        assert_eq!(games.count(), 0);
        assert!(games.0.is_empty());
    }

    /// A Switch in Portuguese and a PC in English find each other's games (seen 2026-12-23: the console's attribute 7 was
    /// 11, the PC's 2, and the search was refused); a game in the searcher's own language comes first.
    #[test]
    fn other_languages_match_own_first() {
        let mut games = Games::default();
        let host = |games: &mut Games, conn, id, language, level| {
            let mut w = Writer::default();
            w.blob(&[9; 67]).u32(0).u32(4).raw(&attrs_in(language, level, 4));
            w.0.push(0);
            let (reply, _) = games.task(Caller { conn, id }, CREATE, &mut Reader::new(&w.0));
            let mut r = Reader::new(&reply);
            (r.u64(), r.u32(), r.u8(), r.u32(), r.u32());
            r.blob().unwrap().to_vec()
        };
        let console = host(&mut games, 1, 10, PT_BR, 70);
        let guest = Caller { conn: 9, id: 90 };
        let found = |games: &mut Games, language| {
            let reply = games.task(guest, FIND, &mut Reader::new(&search_in(language, 70, 4))).0;
            let mut r = Reader::new(&reply);
            (r.u64(), r.u32(), r.u8());
            let n = r.u32().unwrap();
            // (the count again, then each row: the host's address, then the game's id)
            let first = (n > 0).then(|| {
                r.u32().unwrap();
                r.blob().unwrap();
                r.blob().unwrap().to_vec()
            });
            (n, first)
        };
        assert_eq!(found(&mut games, EN_US), (1, Some(console.clone())));
        // A game in English, though two levels further, is offered first to a player in English, and the other way round.
        let pc = host(&mut games, 2, 20, EN_US, 68);
        assert_eq!(found(&mut games, EN_US), (2, Some(pc)));
        assert_eq!(found(&mut games, PT_BR), (2, Some(console)));
    }
}

//! Leaderboards (service 4), the files players upload (service 10) and counters (service 23).
//!
//! A board's number says what it ranks:
//!   + 100000  of an odd season (an even one's goes without it, so two seasons in a row never mix)
//!   +  10000  solo self-found heroes
//!   +   1000  hardcore heroes
//!   +    500  a second copy the game keeps of a player's own scores
//!   1 season challenges; 2 to 8 Greater Rifts alone, by class; 10 to 12 with 2 to 4 players; 13 alone, any class;
//!   41 to 82 alone, by class and item set; from 101 conquests

use crate::lobby::MAX_IDS;
use crate::log;
use crate::seasons;
use crate::store::{now, Score, Store};
use crate::wire::{self, Reader, Writer};

/// What the game reads a row's details into.
const MAX_DETAILS: usize = 0x2000 - 1;
const MAX_ROWS: u32 = 100;
const MAX_WRITES: usize = 32;
const MAX_FILE: usize = 768 << 10;
/// In the answer for several boards: no row there.
const NO_ROW: u32 = 1;

/// The season a board is of: the current one (the latest that has started), or the one before.
fn season(board: u32, current: u32) -> u32 {
    if board / 100_000 % 2 == current % 2 { current } else { current.saturating_sub(1) }
}

fn current_season(store: &Store) -> rusqlite::Result<u32> {
    seasons::current(store).map(|(_, now)| now.season.number)
}

fn row(w: &mut Writer, s: &Score) {
    w.u64(s.account).i64(s.rating).u64(s.rank).string(&s.name).u32((now() - s.written).max(0) as u32);
    w.u64(s.packed).i64(s.stamp).blob(&s.details);
}

type Reply = (Vec<u8>, String);

fn answer(task: u8, rows: &[Score], what: String) -> Reply {
    let mut w = Writer::default();
    rows.iter().for_each(|s| row(&mut w, s));
    (wire::rows(task, rows.len() as u32, &w), format!("{what}: {} rows", rows.len()))
}

/// None: the request cannot be read.
fn read(store: &Store, task: u8, r: &mut Reader) -> Option<rusqlite::Result<Reply>> {
    let current = match current_season(store) {
        Ok(c) => c,
        Err(e) => return Some(Err(e)),
    };
    Some(match task {
        // By rank: board, first rank, how many
        4 => {
            let (board, first, count) = (r.u32()?, r.u64()?, r.u32()?.min(MAX_ROWS));
            store.range(season(board, current), board, first, count).map(|s| answer(task, &s, format!("board {board} from {first}")))
        }
        // Around a player: board, player, how many
        5 => {
            let (board, account, count) = (r.u32()?, r.u64()?, r.u32()?.min(MAX_ROWS));
            let around = store.of(season(board, current), board, account).and_then(|own| match own {
                Some(own) => store.range(season(board, current), board, own.rank.saturating_sub(count as u64 / 2).max(1), count),
                None => Ok(Vec::new()),
            });
            around.map(|s| answer(task, &s, format!("board {board} around a player")))
        }
        // Some players: board, how many, the players
        13 => {
            let (board, n) = (r.u32()?, r.u32()? as usize);
            let ids = r.u64_list(n.min(MAX_IDS));
            let found: rusqlite::Result<Vec<_>> = ids.iter().map(|id| store.of(season(board, current), board, *id)).collect();
            found.map(|s| {
                let mut s: Vec<Score> = s.into_iter().flatten().collect();
                s.sort_by_key(|s| s.rank);
                s.truncate(MAX_ROWS as usize);
                answer(task, &s, format!("board {board} for {} players", ids.len()))
            })
        }
        // A player on several boards: 1, the player, how many, the boards. Each board gets an answer.
        11 => {
            let (1, id) = (r.u32()?, r.u64()?) else { return None };
            let asked = r.u32()?.min(MAX_ROWS);
            let boards: Vec<u32> = (0..asked).map_while(|_| r.u32()).collect();
            let (mut w, mut found) = (Writer::default(), 0);
            for board in &boards {
                w.u32(*board);
                match store.of(season(*board, current), *board, id) {
                    Ok(Some(s)) => {
                        w.u32(0);
                        row(&mut w, &s);
                        found += 1;
                    }
                    Ok(None) => _ = w.u32(NO_ROW).u64(id),
                    Err(e) => return Some(Err(e)),
                }
            }
            Ok((wire::rows(task, boards.len() as u32, &w), format!("{} boards for a player: {found} rows", boards.len())))
        }
        _ => return None,
    })
}

/// Rows, one after another: board, player, how to keep it (4: the best), rating, packed score, when, details.
fn write(store: &Store, me: u64, r: &mut Reader) -> Option<rusqlite::Result<Reply>> {
    let current = match current_season(store) {
        Ok(c) => c,
        Err(e) => return Some(Err(e)),
    };
    let (mut rows, mut best) = (Vec::new(), Vec::new());
    while r.peek() == Some(wire::T_U32) && rows.len() < MAX_WRITES {
        let (board, account, _) = (r.u32()?, r.u64()?, r.u8()?);
        let s = Score { account, rating: r.i64()?, packed: r.u64()?, stamp: r.i64()?, details: r.blob()?, ..Score::default() };
        // (the game sends the packed score's upper 63 bits as the rating)
        if account != me || s.details.len() > MAX_DETAILS || s.rating as u64 != s.packed >> 1 {
            return None;
        }
        rows.push((board, s));
    }
    if rows.is_empty() {
        return None;
    }
    for (board, s) in &rows {
        match store.write(season(*board, current), *board, s) {
            Ok(true) => best.push(*board),
            Ok(false) => {}
            Err(e) => return Some(Err(e)),
        }
    }
    Some(Ok((wire::empty(1), format!("{} scores, the player's best on boards {best:?}", rows.len()))))
}

/// A player's hero or account: context, name, whether others may see it, data, tags.
fn upload(store: &Store, me: u64, r: &mut Reader) -> Option<rusqlite::Result<Reply>> {
    r.string()?;
    let name = r.string()?;
    r.bool()?;
    let data = r.blob()?;
    let hero = name.strip_prefix("hero-").is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()));
    if !(hero || name == "account") || data.len() > MAX_FILE {
        return None;
    }
    let what = if hero { "hero" } else { "account" };
    Some(store.put(me, &name, &data).map(|kept| {
        let reply = if kept { wire::empty(10) } else { wire::fail() };
        (reply, format!("{what} of {} bytes, kept: {kept}", data.len()))
    }))
}

/// Counters the game adds to: number and amount, one after another.
fn counters(store: &Store, r: &mut Reader) -> Option<rusqlite::Result<Reply>> {
    let mut n = 0;
    while let (Some(id), Some(by), true) = (r.u32(), r.i64(), n < 64) {
        if let Err(e) = store.count(id, by) {
            return Some(Err(e));
        }
        n += 1;
    }
    Some(Ok((wire::empty(1), format!("{n} counters"))))
}

/// Whether task() answers this one.
pub fn knows(service: u8, task: u8) -> bool {
    matches!((service, task), (4, 1 | 4 | 5 | 11 | 13) | (10, 10) | (23, 1))
}

pub fn task(store: &Store, me: u64, service: u8, task: u8, r: &mut Reader) -> Reply {
    let done = match (service, task) {
        (4, 1) => write(store, me, r),
        (4, _) => read(store, task, r),
        (10, _) => upload(store, me, r),
        _ => counters(store, r),
    };
    match done {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            log!("store: {e}");
            (wire::fail(), "failed".into())
        }
        None => (wire::fail(), "refused: not readable, or not the player's own".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(board: u32, account: u64, rating: i64, packed: u64) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(board).u64(account).u8(4).i64(rating).u64(packed).i64(5).blob(&[0, 1]);
        w.0
    }

    #[test]
    fn a_score_comes_back() {
        let s = Store::in_memory().unwrap();
        s.seen(8, "a", "Ana").unwrap();
        let (board, packed) = (100_002, 150 << 56 | 0xFFF000 << 32 | 2);
        let rating = (packed >> 1) as i64;
        let mut two = sent(board, 8, rating, packed);
        two.extend(sent(board + 500, 8, rating, packed));
        two.push(0);
        assert!(task(&s, 8, 4, 1, &mut Reader::new(&two)).1.starts_with("2 scores"));
        for bad in [sent(board, 16, rating, packed), sent(board, 8, rating + 1, packed), vec![], vec![wire::T_U32, 1]] {
            assert!(task(&s, 8, 4, 1, &mut Reader::new(&bad)).1.starts_with("refused"));
        }
        for t in [4, 5, 13, 11] {
            let mut w = Writer::default();
            match t {
                4 => w.u32(board).u64(1).u32(35).u32(0),
                5 => w.u32(board).u64(8).u32(35).u32(0),
                13 => w.u32(board).u32(2).u64(8).u64(99).u32(0),
                _ => w.u32(1).u64(8).u32(2).u32(board + 1).u32(board),
            };
            let reply = task(&s, 8, 4, t, &mut Reader::new(&w.0)).0;
            let mut r = Reader::new(&reply);
            assert_eq!((r.u64().is_some(), r.u32(), r.u8()), (true, Some(0), Some(t)));
            let n = if t == 11 { 2 } else { 1 };
            assert_eq!((r.u32(), r.u32()), (Some(n), Some(n)));
            if t == 11 {
                assert_eq!((r.u32(), r.u32(), r.u64()), (Some(board + 1), Some(NO_ROW), Some(8)));
                assert_eq!((r.u32(), r.u32()), (Some(board), Some(0)));
            }
            assert_eq!((r.u64(), r.i64(), r.u64()), (Some(8), Some(rating), Some(1)));
            assert_eq!((r.string().as_deref(), r.u32().is_some()), (Some("Ana"), true));
            assert_eq!((r.u64(), r.i64(), r.blob()), (Some(packed), Some(5), Some(vec![0, 1])));
        }
    }

    #[test]
    fn uploads() {
        let s = Store::in_memory().unwrap();
        for (name, good) in [("account", true), ("hero-00112233445566aa", true), ("hero-../../x", false), ("other", false)] {
            let mut w = Writer::default();
            w.string("switch").string(name).bool(true).blob(b"abc");
            assert_eq!(!task(&s, 8, 10, 10, &mut Reader::new(&w.0)).1.starts_with("refused"), good, "{name}");
        }
        assert_eq!(s.files().unwrap().len(), 2);
    }
}

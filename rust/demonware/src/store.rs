//! What players leave on the server, in one SQLite file: leaderboard scores, and their uploaded heroes and account.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Result, Row};

use crate::seasons::{self, Season};

const MAX_FILES: i64 = 40;

pub struct Store(Mutex<Connection>);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Score {
    pub account: u64,
    pub name: String,
    pub rating: i64,
    /// The score as the game packs it: see `export`.
    pub packed: u64,
    /// When, on the player's clock.
    pub stamp: i64,
    pub details: Vec<u8>,
    /// When, on the server's clock (Unix seconds).
    pub written: i64,
    pub rank: u64,
}

pub struct File {
    pub account: u64,
    pub name: String,
    pub data: Vec<u8>,
    pub written: i64,
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64
}

const COLUMNS: &str = "s.account, coalesce(p.name, ''), s.rating, s.packed, s.stamp, s.details, s.written";
const FROM: &str = "FROM scores s LEFT JOIN players p ON p.account = s.account WHERE s.season = ?1 AND s.board = ?2";

fn score(r: &Row) -> Result<Score> {
    Ok(Score {
        account: r.get::<_, i64>(0)? as u64,
        name: r.get(1)?,
        rating: r.get(2)?,
        packed: r.get::<_, i64>(3)? as u64,
        stamp: r.get(4)?,
        details: r.get(5)?,
        written: r.get(6)?,
        rank: 0,
    })
}

impl Store {
    pub fn open(file: &Path) -> Result<Self> {
        Self::ready(Connection::open(file)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::ready(Connection::open_in_memory()?)
    }

    fn ready(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;
             CREATE TABLE IF NOT EXISTS players(
                 account INTEGER PRIMARY KEY, uid TEXT NOT NULL, name TEXT NOT NULL, seen INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS scores(
                 season INTEGER NOT NULL, board INTEGER NOT NULL, account INTEGER NOT NULL, rating INTEGER NOT NULL,
                 packed INTEGER NOT NULL, stamp INTEGER NOT NULL, details BLOB NOT NULL, written INTEGER NOT NULL,
                 PRIMARY KEY(season, board, account)) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS ranking ON scores(season, board, rating DESC, written, account);
             CREATE TABLE IF NOT EXISTS files(
                 account INTEGER NOT NULL, name TEXT NOT NULL, data BLOB NOT NULL, written INTEGER NOT NULL,
                 PRIMARY KEY(account, name));
             CREATE TABLE IF NOT EXISTS counters(id INTEGER PRIMARY KEY, total INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS seasons(
                 number INTEGER PRIMARY KEY, start INTEGER NOT NULL, end INTEGER NOT NULL);",
        )?;
        Ok(Store(Mutex::new(db)))
    }

    /// A player signed in: their name may have changed.
    pub fn seen(&self, account: u64, uid: &str, name: &str) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT INTO players VALUES(?1, ?2, ?3, ?4) ON CONFLICT(account) DO UPDATE SET uid = ?2, name = ?3, seen = ?4",
            params![account as i64, uid, name, now()],
        )?;
        Ok(())
    }

    /// Keeps a score if it is the player's best there.
    pub fn write(&self, season: u32, board: u32, s: &Score) -> Result<bool> {
        let n = self.0.lock().unwrap().execute(
            "INSERT INTO scores VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(season, board, account) DO UPDATE SET
                 rating = ?4, packed = ?5, stamp = ?6, details = ?7, written = ?8 WHERE ?4 > rating",
            params![season, board, s.account as i64, s.rating, s.packed as i64, s.stamp, s.details, now()],
        )?;
        Ok(n > 0)
    }

    /// The ranks from first (1 is the best) on.
    pub fn range(&self, season: u32, board: u32, first: u64, count: u32) -> Result<Vec<Score>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare_cached(&format!(
            "SELECT {COLUMNS} {FROM} ORDER BY s.rating DESC, s.written, s.account LIMIT ?3 OFFSET ?4"
        ))?;
        let first = first.clamp(1, i64::MAX as u64);
        let found = q.query_map(params![season, board, count, (first - 1) as i64], score)?;
        found.enumerate().map(|(i, s)| s.map(|s| Score { rank: first + i as u64, ..s })).collect()
    }

    /// A player's own row, with its rank.
    pub fn of(&self, season: u32, board: u32, account: u64) -> Result<Option<Score>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare_cached(&format!("SELECT {COLUMNS} {FROM} AND s.account = ?3"))?;
        let Some(s) = q.query_row(params![season, board, account as i64], score).optional()? else { return Ok(None) };
        let mut q = db.prepare_cached(
            "SELECT count(*) FROM scores WHERE season = ?1 AND board = ?2
             AND (rating > ?3 OR (rating = ?3 AND (written < ?4 OR (written = ?4 AND account < ?5))))",
        )?;
        let better: i64 = q.query_row(params![season, board, s.rating, s.written, account as i64], |r| r.get(0))?;
        Ok(Some(Score { rank: better as u64 + 1, ..s }))
    }

    /// Every (season, board) with a score.
    pub fn boards(&self) -> Result<Vec<(u32, u32)>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT DISTINCT season, board FROM scores ORDER BY season DESC, board")?;
        let found = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        found.collect()
    }

    /// Replaces a player's file. False: they have too many.
    pub fn put(&self, account: u64, name: &str, data: &[u8]) -> Result<bool> {
        let n = self.0.lock().unwrap().execute(
            "INSERT INTO files SELECT ?1, ?2, ?3, ?4
                 WHERE (SELECT count(*) FROM files WHERE account = ?1 AND name != ?2) < ?5
             ON CONFLICT(account, name) DO UPDATE SET data = ?3, written = ?4",
            params![account as i64, name, data, now(), MAX_FILES],
        )?;
        Ok(n > 0)
    }

    pub fn files(&self) -> Result<Vec<File>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT account, name, data, written FROM files ORDER BY account, name")?;
        let found = q.query_map([], |r| {
            Ok(File { account: r.get::<_, i64>(0)? as u64, name: r.get(1)?, data: r.get(2)?, written: r.get(3)? })
        })?;
        found.collect()
    }

    /// Their numbers, account IDs (empty: a guest) and names.
    pub fn players(&self) -> Result<Vec<(u64, String, String)>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT account, uid, name FROM players ORDER BY account")?;
        let found = q.query_map([], |r| Ok((r.get::<_, i64>(0)? as u64, r.get(1)?, r.get(2)?)))?;
        found.collect()
    }

    /// Every season, oldest first.
    pub fn seasons(&self) -> Result<Vec<Season>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare_cached("SELECT number, start, end FROM seasons ORDER BY number")?;
        let found = q.query_map([], |r| Ok(Season { number: r.get(0)?, start: r.get(1)?, end: r.get(2)? }))?;
        found.collect()
    }

    /// Adds a season after the others (or does nothing if its number is there already).
    pub fn add_season(&self, s: &Season) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT INTO seasons SELECT ?1, ?2, ?3 WHERE ?1 > (SELECT coalesce(max(number), 0) FROM seasons)",
            params![s.number, s.start, s.end],
        )?;
        Ok(())
    }

    /// Starts season `number` at `at`, for LENGTH_MONTHS: the season running then ends at once, and one only planned
    /// is dropped. Err: `number` is not above every season that has started (numbers only go up: see seasons.rs).
    pub fn start_season(&self, number: u32, at: i64) -> std::result::Result<Season, String> {
        let mut db = self.0.lock().unwrap();
        let t = db.transaction().map_err(|e| e.to_string())?;
        let last: u32 = t
            .query_row("SELECT coalesce(max(number), 0) FROM seasons WHERE start <= ?1", [at], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if number <= last {
            return Err(format!("season {number} cannot start: season {last} has been played, and numbers only go up"));
        }
        let s = Season { number, start: at, end: seasons::add_months(at, seasons::LENGTH_MONTHS) };
        let done = t
            .execute("DELETE FROM seasons WHERE start > ?1", [at])
            .and_then(|_| t.execute("UPDATE seasons SET end = ?1 WHERE end > ?1", [at]))
            .and_then(|_| t.execute("INSERT INTO seasons VALUES(?1, ?2, ?3)", params![s.number, s.start, s.end]))
            .and_then(|_| t.commit());
        done.map(|_| s).map_err(|e| e.to_string())
    }

    /// Starts over at season `number`, now: every season is forgotten, and so is every hero and account save players
    /// uploaded (not who they are: the players table). Only for a server whose players all start with new saves: a save that has seen a higher season can
    /// refuse new seasonal heroes (see seasons.rs). Leaderboard scores are kept under their seasons' numbers.
    pub fn reset_seasons(&self, number: u32, at: i64) -> Result<Season> {
        let s = Season { number, start: at, end: seasons::add_months(at, seasons::LENGTH_MONTHS) };
        let mut db = self.0.lock().unwrap();
        let t = db.transaction()?;
        t.execute("DELETE FROM seasons", [])?;
        t.execute("DELETE FROM files", [])?;
        t.execute("INSERT INTO seasons VALUES(?1, ?2, ?3)", params![s.number, s.start, s.end])?;
        t.commit()?;
        Ok(s)
    }

    /// The game's own event counters.
    pub fn count(&self, id: u32, by: i64) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT INTO counters VALUES(?1, ?2) ON CONFLICT(id) DO UPDATE SET total = total + ?2",
            params![id, by.clamp(0, 1 << 32)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_scores_and_ranks() {
        let s = Store::in_memory().unwrap();
        s.seen(1, "a", "Ana").unwrap();
        let of = |account, rating| Score { account, rating, ..Score::default() };
        assert!(s.write(37, 2, &of(1, 50)).unwrap());
        assert!(!s.write(37, 2, &of(1, 40)).unwrap());
        assert!(s.write(37, 2, &of(1, 60)).unwrap());
        for (a, r) in [(2, 70), (3, 10)] {
            s.write(37, 2, &of(a, r)).unwrap();
        }
        s.write(36, 2, &of(9, 999)).unwrap();
        let ranks: Vec<_> = s.range(37, 2, 1, 35).unwrap().iter().map(|r| (r.rank, r.account)).collect();
        assert_eq!(ranks, [(1, 2), (2, 1), (3, 3)]);
        assert_eq!(s.range(37, 2, 3, 1).unwrap()[0].account, 3);
        let own = s.of(37, 2, 1).unwrap().unwrap();
        assert_eq!((own.rank, own.rating, own.name.as_str()), (2, 60, "Ana"));
        assert_eq!(s.of(37, 2, 9).unwrap(), None);
    }

    #[test]
    fn a_players_files() {
        let s = Store::in_memory().unwrap();
        for i in 0..MAX_FILES {
            assert!(s.put(1, &format!("hero-{i}"), b"a").unwrap());
        }
        assert!(!s.put(1, "one more", b"a").unwrap());
        assert!(s.put(1, "hero-3", b"new").unwrap());
        assert!(s.put(2, "account", b"a").unwrap());
        assert_eq!(s.files().unwrap().len(), MAX_FILES as usize + 1);
    }

    #[test]
    fn seasons_start_and_only_go_up() {
        let s = Store::in_memory().unwrap();
        let first = seasons::FIRST;
        s.add_season(&first).unwrap();
        s.add_season(&Season { number: 5, ..first }).unwrap();
        s.add_season(&Season { number: 4, ..first }).unwrap(); // (below the last: left out)
        assert_eq!(s.seasons().unwrap().iter().map(|s| s.number).collect::<Vec<_>>(), [37]);

        // 37 runs until 2036: starting 38 now ends it now
        let at = 1_797_944_000;
        assert!(s.start_season(37, at).is_err());
        assert!(s.start_season(1, at).is_err());
        let new = s.start_season(38, at).unwrap();
        assert_eq!((new.start, new.end), (at, seasons::add_months(at, 3)));
        assert_eq!(s.seasons().unwrap(), [Season { end: at, ..first }, new]);

        // in the break, a planned season is replaced by the one started
        let after = new.next();
        s.add_season(&after).unwrap();
        let again = s.start_season(39, new.end + 86_400).unwrap();
        let numbers: Vec<_> = s.seasons().unwrap().iter().map(|s| (s.number, s.start)).collect();
        assert_eq!(numbers, [(37, first.start), (38, at), (39, again.start)]);

        // starting over: only season 1, and no uploaded saves
        s.put(1, "account", b"a").unwrap();
        let one = s.reset_seasons(1, at).unwrap();
        assert_eq!(s.seasons().unwrap(), [one]);
        assert!(s.files().unwrap().is_empty());
        assert!(s.start_season(2, at + 1).is_ok());
    }
}

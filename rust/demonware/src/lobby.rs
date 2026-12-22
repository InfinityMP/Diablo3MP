//! The lobby: one encrypted TCP connection per player, and the remote tasks the game calls over it.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::channel::{self, Derived, Keys};
use crate::flood::{Flood, Kind, Mode, Verdict, Who};
use crate::games::{Caller, Games};
use crate::lobbies::{self, Seen};
use crate::ticket::{self, Player, Tickets};
use crate::store::Store;
use crate::wire::{self, Reader, Writer};
use crate::{files, log, stats};

const HANDSHAKE: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_secs(30 * 60);
const WRITE: Duration = Duration::from_secs(15);
const MAX_FRAME: u32 = 1 << 20;
const MAX_STORED: usize = 64 << 10;
const MAX_MESSAGE: usize = 4096;
pub(crate) const MAX_IDS: usize = 512;
const PUSH_MESSAGE: u32 = 21;

/// What waits to be written to a player.
enum Out {
    Sealed(u8, Vec<u8>),
    KeepAlive,
    /// Ends the connection.
    End,
}

struct Online {
    player: Player,
    ip: IpAddr,
    out: mpsc::Sender<Out>,
}

struct Presence {
    platform: String,
    flag: u8,
    data: Vec<u8>,
}

#[derive(Default)]
struct State {
    online: HashMap<u64, Online>,
    games: Games,
    /// (player, context): kept while the server runs.
    user_data: HashMap<(u64, String), Vec<u8>>,
    presence: HashMap<u64, Presence>,
}

pub struct Lobby {
    pub tickets: Tickets,
    store: Store,
    state: Mutex<State>,
    connections: AtomicU64,
    pub flood: Flood,
}

struct Request<'a> {
    service: u8,
    task: u8,
    args: Reader<'a>,
    raw_args: &'a [u8],
}

impl Lobby {
    pub fn new(store: Store, flood: Mode) -> Self {
        Lobby { tickets: Tickets::default(), store, state: Mutex::default(), connections: AtomicU64::default(), flood: Flood::new(flood) }
    }

    /// Counts one request of a signed-in player. Err: it is refused, for this reason, and true if the player was kicked.
    pub fn count(&self, player: &Player, ip: IpAddr, kind: Kind) -> Result<(), (String, bool)> {
        match self.flood.count(Who::Player(player.id), kind, || format!("name {:?}, address {ip}", player.name)) {
            Verdict::Serve => Ok(()),
            Verdict::Refuse(why) => Err((why, false)),
            Verdict::Kick(why) => {
                self.expel(player.id & !7);
                Err((why, true))
            }
        }
    }

    /// Counts one request from before sign-in, or over UDP: who is the address it came from.
    pub fn count_address(&self, who: Who, ip: IpAddr, kind: Kind) -> Result<(), String> {
        let shown = || {
            let s = self.state.lock().unwrap();
            let mut here: Vec<&str> = s.online.values().filter(|o| o.ip == ip).map(|o| o.player.name.as_str()).collect();
            here.sort_unstable();
            here.dedup();
            format!("address {ip}, players there now: {here:?}")
        };
        match self.flood.count(who, kind, shown) {
            Verdict::Serve => Ok(()),
            Verdict::Refuse(why) | Verdict::Kick(why) => Err(why),
        }
    }

    /// Whether a connected player has this address.
    pub fn knows(&self, ip: IpAddr) -> bool {
        self.state.lock().unwrap().online.values().any(|o| o.ip == ip)
    }

    /// For the mod, a friend a line: id in hex, 1 online or 0 not, name.
    pub fn friends(&self, list: &[(u64, String)]) -> String {
        let s = self.state.lock().unwrap();
        // (online once their presence is here: until then the game would ask for it without a pause)
        let online = |id| s.presence.contains_key(&id);
        list.iter().map(|(id, name)| format!("{id:016x} {} {name}\n", online(*id) as u8)).collect()
    }

    /// The accounts connected now.
    pub fn accounts(&self) -> HashSet<u64> {
        self.state.lock().unwrap().online.values().map(|o| o.player.id & !7).collect()
    }

    /// Public games open now.
    pub fn games(&self) -> usize {
        self.state.lock().unwrap().games.count()
    }

    /// The games open now with their players, for a status page.
    pub fn lobbies(&self) -> serde_json::Value {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let s = self.state.lock().unwrap();
        let session = |id| s.presence.get(&id).and_then(|p| lobbies::session(&p.data));
        let players = s.online.values().map(|o| Seen { id: o.player.id, name: o.player.name.clone(), session: session(o.player.id) }).collect();
        let games = s.games.public();
        drop(s);
        lobbies::view(at, players, &games)
    }

    /// Ends an account's connections and tickets.
    pub fn expel(&self, account: u64) {
        self.tickets.revoke(account);
        for o in self.state.lock().unwrap().online.values().filter(|o| o.player.id & !7 == account) {
            let _ = o.out.try_send(Out::End);
        }
    }

    pub async fn serve(self: Arc<Self>, stream: TcpStream, ip: IpAddr) {
        if let Err(why) = self.count_address(Who::Address(ip), ip, Kind::Connect) {
            return log!("lobby: refused: {why}");
        }
        let conn = 0xD300_0000_0000 + self.connections.fetch_add(1, Ordering::Relaxed);
        let _ = stream.set_nodelay(true);
        let (mut rd, mut wr) = stream.into_split();
        let (d, player) = match timeout(HANDSHAKE, self.handshake(&mut rd, &mut wr, conn)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return log!("lobby: refused: {e}"),
            Err(_) => return log!("lobby: refused: no handshake in time"),
        };
        let name = player.name.clone();
        log!("lobby: {name} connected");
        if let Err(e) = self.store.seen(player.id, &player.uid, &name) {
            log!("store: {e}");
        }

        let (out, queue) = mpsc::channel(256);
        self.state.lock().unwrap().online.insert(conn, Online { player: player.clone(), ip, out: out.clone() });
        let writer = tokio::spawn(write_loop(wr, d.from_server.clone(), queue));
        let who = Caller { conn, id: player.id };
        let why = tokio::select! {
            why = self.read_loop(&mut rd, &d.from_client, who, &player, ip, &out) => why,
            _ = out.closed() => "the connection could not be written to".into(),
        };
        writer.abort();

        let mut s = self.state.lock().unwrap();
        s.online.remove(&conn);
        s.games.left(conn);
        if !s.online.values().any(|o| o.player.id == player.id) {
            s.presence.remove(&player.id);
        }
        log!("lobby: {name} left: {why}");
    }

    async fn handshake(
        &self,
        rd: &mut (impl AsyncReadExt + Unpin),
        wr: &mut (impl AsyncWriteExt + Unpin),
        conn: u64,
    ) -> Result<(Derived, Player), String> {
        let io = |e: std::io::Error| e.to_string();
        // Hello: u32 200, 200, 210, 220, the largest frame, then 8 random bytes
        let mut hello = [0u8; 28];
        rd.read_exact(&mut hello).await.map_err(io)?;
        let versions: Vec<u32> = hello[..16].chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
        if versions != [200, 200, 210, 220] {
            return Err(format!("unknown versions {versions:?}"));
        }
        let mut greeting = 220u32.to_le_bytes().to_vec();
        greeting.extend(conn.to_le_bytes());
        greeting.extend(rand::random::<[u8; 8]>());
        let greeting = channel::frame(channel::MSG_HELLO, &greeting);
        wr.write_all(&greeting).await.map_err(io)?;

        let f = loop {
            if let Some(f) = read_frame(rd).await? {
                break f;
            }
        };
        if f[5] != channel::MSG_AUTH || f.len() < 6 + 8 {
            return Err(format!("message {:#x} instead of a ticket", f[5]));
        }
        let (message, tag) = f.split_at(f.len() - 8);
        let proven = ticket::locate(&message[6..]).and_then(|t| {
            let player = self.tickets.find(&t)?;
            let mut transcript = hello[8..].to_vec();
            transcript.extend(&greeting);
            transcript.extend(message);
            let d = channel::derive(&transcript, ticket::lobby_key(&t));
            channel::same(&d.tag, tag).then_some((d, player))
        });
        let Some((d, player)) = proven else {
            let _ = wr.write_all(&channel::frame(channel::MSG_AUTH_FAIL, &1u32.to_le_bytes())).await;
            return Err("no valid ticket".into());
        };
        wr.write_all(&channel::frame(channel::MSG_AUTH_OK, &d.check)).await.map_err(io)?;
        Ok((d, player))
    }

    async fn read_loop(
        &self,
        rd: &mut (impl AsyncReadExt + Unpin),
        keys: &Keys,
        who: Caller,
        player: &Player,
        ip: IpAddr,
        out: &mpsc::Sender<Out>,
    ) -> String {
        loop {
            let f = match timeout(IDLE, read_frame(rd)).await {
                Err(_) => return "idle".into(),
                Ok(Err(e)) => return e,
                Ok(Ok(None)) => {
                    match self.count(player, ip, Kind::KeepAlive) {
                        Ok(()) => {}
                        Err((_, true)) => return "kicked for flooding".into(),
                        Err((_, false)) => continue,
                    }
                    if out.send(Out::KeepAlive).await.is_err() {
                        return "closed".into();
                    }
                    continue;
                }
                Ok(Ok(Some(f))) => f,
            };
            let sealed = f[5] == channel::MSG_SEALED;
            let opened = if sealed { channel::open(keys, &f) } else { None };
            let kind = match &opened {
                Some((channel::INNER_TASK, p)) if p.len() >= 3 && p[1] == wire::T_U8 => Kind::Task(p[0], p[2]),
                _ => Kind::OtherMessage,
            };
            match self.count(player, ip, kind) {
                Ok(()) => {}
                Err((_, true)) => return "kicked for flooding".into(),
                // (every task gets an answer, see below)
                Err((_, false)) => {
                    if matches!(opened, Some((channel::INNER_TASK, _))) && out.send(Out::Sealed(channel::INNER_REPLY, wire::fail())).await.is_err() {
                        return "closed".into();
                    }
                    continue;
                }
            }
            if !sealed {
                log!("lobby: {}: clear message {:#x} ignored", player.name, f[5]);
                continue;
            }
            let Some((inner, p)) = opened else { return "a message failed its check".into() };
            if inner != channel::INNER_TASK {
                log!("lobby: {}: inner message {inner:#x} ignored", player.name);
                continue;
            }
            let reply = match p.as_slice() {
                [service, wire::T_U8, task, args @ ..] => {
                    self.task(who, player, Request { service: *service, task: *task, args: Reader::new(args), raw_args: args })
                }
                _ => {
                    log!("lobby: {}: unreadable task of {} bytes", player.name, p.len());
                    wire::fail()
                }
            };
            if out.send(Out::Sealed(channel::INNER_REPLY, reply)).await.is_err() {
                return "closed".into();
            }
        }
    }

    /// Every task gets an answer: one left open ends the game's whole session.
    fn task(&self, who: Caller, player: &Player, mut r: Request) -> Vec<u8> {
        let task = r.task;
        if stats::knows(r.service, task) {
            let (reply, note) = stats::task(&self.store, who.id, r.service, task, &mut r.args);
            log!("lobby: {}: task {}/{task}: {note}", player.name, r.service);
            return reply;
        }
        let mut s = self.state.lock().unwrap();
        let (reply, note) = match (r.service, task) {
            (6, 14) => send_message(&s, player, &mut r.args),
            (10, 21) => {
                let name = r.args.string().and_then(|_| r.args.string()).unwrap_or_default();
                match files::get(&name, &self.store) {
                    Ok(Some(text)) => {
                        let mut w = Writer::default();
                        w.blob(text.as_bytes());
                        (wire::rows(task, 1, &w), format!("file {name}"))
                    }
                    Ok(None) => (wire::empty(task), format!("file {:?}: none", name.chars().take(64).collect::<String>())),
                    Err(e) => (wire::empty(task), format!("file {name}: {e}")),
                }
            }
            (12, 6) => {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as u32;
                let mut w = Writer::default();
                w.u32(now);
                (wire::rows(task, 1, &w), "server time".into())
            }
            (12, 9) => {
                let ids = r.args.u64_list(MAX_IDS);
                let (mut w, mut n) = (Writer::default(), 0);
                for id in &ids {
                    if let Some(o) = s.online.values().find(|o| o.player.id == *id) {
                        w.u64(*id).string(&o.player.name);
                        n += 1;
                    }
                }
                (wire::rows(task, n, &w), format!("names: {n} of {} online", ids.len()))
            }
            (21, _) => s.games.task(who, task, &mut r.args),
            (29, 1) => match (r.args.string(), r.args.blob()) {
                (Some(context), Some(data)) if data.len() <= MAX_STORED && context.len() <= 64 => {
                    let note = format!("user data {context}: {} bytes", data.len());
                    let mine = s.user_data.keys().filter(|k| k.0 == who.id).count();
                    let key = (who.id, context);
                    if mine < 16 || s.user_data.contains_key(&key) {
                        s.user_data.insert(key, data);
                        (wire::empty(task), note)
                    } else {
                        (wire::fail(), "user data: too many".into())
                    }
                }
                _ => (wire::fail(), "user data: unreadable".into()),
            },
            (29, 4) => {
                let context = r.args.string().unwrap_or_default();
                let _ = r.args.bool();
                let (mut w, mut n) = (Writer::default(), 0);
                for id in r.args.u64_list(MAX_IDS) {
                    if let Some(d) = s.user_data.get(&(id, context.clone())) {
                        w.u64(id).blob(d);
                        n += 1;
                    }
                }
                (wire::rows(task, n, &w), format!("user data {context:?} asked: {n}"))
            }
            (68, 3) => (wire::empty(task), set_presence(&mut s, who.id, &mut r.args).unwrap_or("presence: unreadable").into()),
            (68, 4 | 5) => {
                let (mut w, mut n) = (Writer::default(), 0);
                let _ = r.args.string();
                let asked = r.args.u32().unwrap_or(0).min(MAX_IDS as u32);
                for _ in 0..asked {
                    let (Some(id), Some(_)) = (r.args.u64(), r.args.string()) else { break };
                    if let Some(p) = s.presence.get(&if id == 0 { who.id } else { id }) {
                        w.u64(id).string(&p.platform).u8(p.flag).blob(&p.data);
                        n += 1;
                    }
                }
                (wire::rows(task, n, &w), format!("presence asked: {n} of {asked}"))
            }
            _ => (wire::empty(task), format!("not known, answered empty; args {}", wire::describe(r.raw_args))),
        };
        log!("lobby: {}: task {}/{task}: {note}", player.name, r.service);
        reply
    }
}

/// Party invites, join requests and their answers.
fn send_message(s: &State, from: &Player, r: &mut Reader) -> (Vec<u8>, String) {
    let (Some(to), Some(data)) = (r.u64(), r.blob()) else { return (wire::fail(), "message: unreadable".into()) };
    if data.len() > MAX_MESSAGE {
        return (wire::fail(), "message: too long".into());
    }
    let mut w = Writer::default();
    w.u32(PUSH_MESSAGE).u64(from.id).string(&from.name).blob(&data);
    let sent = to != from.id
        && s.online.values().any(|o| o.player.id == to && o.out.try_send(Out::Sealed(channel::INNER_PUSH, w.0.clone())).is_ok());
    (wire::empty(14), format!("message of {} bytes, delivered: {sent}", data.len()))
}

fn set_presence(s: &mut State, me: u64, r: &mut Reader) -> Option<&'static str> {
    r.string()?;
    let id = r.u64()?;
    let p = Presence { platform: r.string()?, flag: r.u8()?, data: r.blob()? };
    if (id != 0 && id != me) || p.data.len() > 16 << 10 || p.platform.len() > 64 {
        return Some("presence: refused");
    }
    s.presence.insert(me, p);
    Some("presence set")
}

async fn write_loop(mut wr: impl AsyncWriteExt + Unpin, keys: Keys, mut queue: mpsc::Receiver<Out>) {
    let mut seq = 0u32;
    while let Some(m) = queue.recv().await {
        let f = match m {
            Out::End => return,
            Out::KeepAlive => vec![0; 4],
            Out::Sealed(inner, p) => {
                seq = seq.wrapping_add(1);
                channel::seal(&keys, seq, inner, &p)
            }
        };
        if !matches!(timeout(WRITE, wr.write_all(&f)).await, Ok(Ok(()))) {
            return;
        }
    }
}

/// A whole frame with its length, or None for a keepalive.
async fn read_frame(rd: &mut (impl AsyncReadExt + Unpin)) -> Result<Option<Vec<u8>>, String> {
    let mut head = [0u8; 4];
    rd.read_exact(&mut head).await.map_err(|e| e.to_string())?;
    let n = u32::from_le_bytes(head);
    if n == 0 {
        return Ok(None);
    }
    if !(2..=MAX_FRAME).contains(&n) {
        return Err(format!("a frame of {n} bytes"));
    }
    let mut f = head.to_vec();
    f.resize(4 + n as usize, 0);
    rd.read_exact(&mut f[4..]).await.map_err(|e| e.to_string())?;
    if f[4] != channel::MARK {
        return Err("a frame without its mark".into());
    }
    Ok(Some(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// Plays the game's side of the handshake, then asks for the server time.
    #[tokio::test]
    async fn a_client_connects() {
        let lobby = Arc::new(Lobby::new(Store::in_memory().unwrap(), Mode::Enforce));
        let t = lobby.tickets.issue(Player { uid: String::new(), id: 5, name: "Deckard".into() }).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let server = lobby.clone();
        tokio::spawn(async move {
            loop {
                let (s, a) = l.accept().await.unwrap();
                tokio::spawn(server.clone().serve(s, a.ip()));
            }
        });

        for good in [true, false] {
            let mut c = TcpStream::connect(addr).await.unwrap();
            let mut hello: Vec<u8> = [200u32, 200, 210, 220, 0x1FFFFF].iter().flat_map(|v| v.to_le_bytes()).collect();
            hello.extend([3; 8]);
            c.write_all(&hello).await.unwrap();
            let greeting = read_frame(&mut c).await.unwrap().unwrap();
            assert_eq!(greeting[5], channel::MSG_HELLO);
            let mut body = vec![0; 8];
            body.extend(t);
            body.extend([0; 8]);
            let mut f = channel::frame(channel::MSG_AUTH, &body);
            let end = f.len() - 8;
            let mut transcript = hello[8..].to_vec();
            transcript.extend(&greeting);
            transcript.extend(&f[..end]);
            let d = channel::derive(&transcript, if good { ticket::lobby_key(&t) } else { &[0; 24] });
            f[end..].copy_from_slice(&d.tag);
            c.write_all(&f).await.unwrap();
            let answer = read_frame(&mut c).await.unwrap().unwrap();
            if !good {
                assert_eq!(answer[5], channel::MSG_AUTH_FAIL);
                continue;
            }
            assert_eq!((answer[5], &answer[6..]), (channel::MSG_AUTH_OK, &d.check[..]));
            c.write_all(&channel::seal(&d.from_client, 1, channel::INNER_TASK, &[12, wire::T_U8, 6, 0])).await.unwrap();
            let reply = read_frame(&mut c).await.unwrap().unwrap();
            let (inner, p) = channel::open(&d.from_server, &reply).unwrap();
            assert_eq!(inner, channel::INNER_REPLY);
            let mut r = Reader::new(&p);
            assert_eq!((r.u64().is_some(), r.u32(), r.u8(), r.u32(), r.u32()), (true, Some(0), Some(6), Some(1), Some(1)));
            assert!(r.u32().unwrap() > 1_700_000_000);
            assert_eq!(lobby.friends(&[(5, "Deckard".into())]), "0000000000000005 0 Deckard\n");
            assert_eq!(lobby.accounts(), HashSet::from([0]));
            // A burst over the budget: each task still gets an answer, the ones too many a refusal.
            for i in 0..400 {
                c.write_all(&channel::seal(&d.from_client, 2 + i, channel::INNER_TASK, &[12, wire::T_U8, 6, 0])).await.unwrap();
            }
            let mut refused = 0;
            for _ in 0..400 {
                let (_, p) = channel::open(&d.from_server, &read_frame(&mut c).await.unwrap().unwrap()).unwrap();
                let mut r = Reader::new(&p);
                refused += (r.u64().is_some() && r.u32() == Some(1)) as usize;
            }
            assert!((50..=101).contains(&refused), "{refused}");
            lobby.expel(0);
            assert!(read_frame(&mut c).await.is_err());
            assert_eq!(lobby.tickets.find(&t), None);
        }
    }
}

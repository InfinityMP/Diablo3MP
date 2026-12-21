//! Players who flood the server with requests. The rule is the one of all Infinity's servers, after NobodyPlaysLonelyNow's:
//! every request a player makes, of every kind and over all its connections, takes from one bucket. One that has been
//! empty for a while is a flood; a short burst is not. Everything here is forgotten when the server restarts.

use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::log;

/// Requests at once, and how many come back each second. Normal play makes 1-2 a second, and about 70 at its start.
const BURST: f64 = 300.0;
const PER_SECOND: f64 = 10.0;
/// A bucket empty for this long is a flood, which is over when this much is back.
const SUSTAINED: Duration = Duration::from_secs(30);
const RECOVERED: f64 = 150.0;
/// For the first kick, the second, and each one after it, within a day. The last is long enough for staff to look at it.
const TIMEOUTS: [Duration; 3] = [Duration::from_secs(600), Duration::from_secs(3600), Duration::from_secs(86_400)];
const STRIKES: Duration = Duration::from_secs(86_400);
/// Kinds of request remembered for the log, and buckets kept at once (senders of UDP packets can make up addresses).
const MAX_KINDS: usize = 16;
const MAX_BUCKETS: usize = 50_000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mode {
    Off,
    /// Only writes to the log who would be kicked.
    #[default]
    Watch,
    /// Refuses requests over the budget, and kicks who keeps it up.
    Enforce,
}

impl std::str::FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Mode::Off),
            "watch" => Ok(Mode::Watch),
            "enforce" => Ok(Mode::Enforce),
            _ => Err(format!("{s:?} is not off, watch or enforce")),
        }
    }
}

/// Whose requests are counted together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Who {
    /// A signed-in player. Each guest on a computer has a bucket; a kick is for the whole account.
    Player(u64),
    /// Before sign-in.
    Address(IpAddr),
    /// UDP. Its sender can be faked, so it never gets anyone kicked: what is too much is dropped.
    Udp(IpAddr),
}

impl Who {
    /// Who a timeout is for.
    fn whole(self) -> Self {
        match self {
            Who::Player(id) => Who::Player(id & !7),
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    SignIn,
    Friends,
    OtherHttp,
    Connect,
    Task(u8, u8),
    OtherMessage,
    KeepAlive,
    Probe,
    Introduction,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Kind::SignIn => f.write_str("sign-in"),
            Kind::Friends => f.write_str("friends"),
            Kind::OtherHttp => f.write_str("other http"),
            Kind::Connect => f.write_str("lobby connection"),
            Kind::Task(service, task) => write!(f, "task {service}/{task}"),
            Kind::OtherMessage => f.write_str("other lobby message"),
            Kind::KeepAlive => f.write_str("keep-alive"),
            Kind::Probe => f.write_str("nat probe"),
            Kind::Introduction => f.write_str("nat introduction"),
        }
    }
}

/// What to do with a request.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Serve,
    /// Refuse this one, for this reason.
    Refuse(String),
    /// Refuse it and end the player's play.
    Kick(String),
}

struct Bucket {
    left: f64,
    at: Instant,
    /// Since when it is empty, not yet back at RECOVERED.
    dry: Option<Instant>,
    /// Requests since then.
    calls: u64,
    kinds: HashMap<Kind, u64>,
    /// Set once a flood is in the log: who, for the line at its end.
    shown: Option<String>,
}

impl Bucket {
    fn new(left: f64, at: Instant) -> Self {
        Bucket { left, at, dry: None, calls: 0, kinds: HashMap::new(), shown: None }
    }

    fn left_at(&self, now: Instant) -> f64 {
        (self.left + now.saturating_duration_since(self.at).as_secs_f64() * PER_SECOND).min(BURST)
    }

    /// The numbers from when it ran dry to its last request.
    fn numbers(&self) -> String {
        let seconds = self.dry.map_or(0.0, |d| self.at.saturating_duration_since(d).as_secs_f64());
        let mut top: Vec<_> = self.kinds.iter().collect();
        top.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let top: Vec<String> = top.iter().take(3).map(|(k, n)| format!("{k}: {n}")).collect();
        format!("{seconds:.0} s, {} calls, {:.1}/s, busiest: {}", self.calls, self.calls as f64 / seconds.max(1.0), top.join(", "))
    }

    /// The line for a flood that is over, if one was.
    fn over(&self, now: Instant) -> Option<String> {
        let who = self.shown.as_ref().filter(|_| self.left_at(now) >= RECOVERED)?;
        Some(format!("flooding ended: {who}, {}", self.numbers()))
    }
}

#[derive(Default)]
struct State {
    buckets: HashMap<Who, Bucket>,
    strikes: HashMap<Who, Vec<Instant>>,
    timeouts: HashMap<Who, Instant>,
}

#[derive(Default)]
pub struct Flood {
    mode: Mode,
    state: Mutex<State>,
}

fn message(left: Duration) -> String {
    let minutes = left.as_secs().div_ceil(60).max(1);
    let wait = match minutes {
        1 => "1 minute".to_string(),
        m if m < 120 => format!("{m} minutes"),
        m => format!("{} hours", m.div_ceil(60)),
    };
    let review = if left > TIMEOUTS[1] { " Staff will review it." } else { "" };
    format!("Kicked for flooding the server with requests. You can play online again in {wait}.{review}")
}

impl Flood {
    pub fn new(mode: Mode) -> Self {
        Flood { mode, state: Mutex::default() }
    }

    /// Why a player or address may not play now, if so.
    pub fn timed_out(&self, who: Who) -> Option<String> {
        self.timed_out_at(who, Instant::now())
    }

    fn timed_out_at(&self, who: Who, now: Instant) -> Option<String> {
        let until = *self.state.lock().unwrap().timeouts.get(&who.whole())?;
        (until > now).then(|| message(until - now))
    }

    /// Counts one request. shown: the player's name and address, for the log.
    pub fn count(&self, who: Who, kind: Kind, shown: impl FnOnce() -> String) -> Verdict {
        let (verdict, line) = self.count_at(who, kind, shown, Instant::now());
        if let Some(line) = line {
            log!("{line}");
        }
        verdict
    }

    fn count_at(&self, who: Who, kind: Kind, shown: impl FnOnce() -> String, now: Instant) -> (Verdict, Option<String>) {
        if self.mode == Mode::Off {
            return (Verdict::Serve, None);
        }
        if let Some(why) = self.timed_out_at(who, now) {
            return (Verdict::Refuse(why), None);
        }
        let enforce = self.mode == Mode::Enforce;
        let mut s = self.state.lock().unwrap();
        if s.buckets.len() >= MAX_BUCKETS && !s.buckets.contains_key(&who) {
            return (Verdict::Serve, None);
        }
        let b = s.buckets.entry(who).or_insert_with(|| Bucket::new(BURST, now));
        let left = b.left_at(now);
        let mut line = None;
        if b.dry.is_some() && left >= RECOVERED {
            line = b.over(now);
            *b = Bucket::new(left, now);
        }
        (b.left, b.at) = (left, now);
        let within = left >= 1.0;
        if within {
            b.left -= 1.0;
        } else if b.dry.is_none() {
            b.dry = Some(now);
        }
        if b.dry.is_some() {
            b.calls += 1;
            if b.kinds.len() < MAX_KINDS || b.kinds.contains_key(&kind) {
                *b.kinds.entry(kind).or_default() += 1;
            }
        }
        if within {
            return (Verdict::Serve, line);
        }
        let refused = || if enforce { Verdict::Refuse("Too many requests.".into()) } else { Verdict::Serve };
        if b.shown.is_some() || b.dry.is_none_or(|d| now.duration_since(d) < SUSTAINED) {
            return (refused(), line);
        }
        let shown = match who {
            Who::Player(id) => format!("player {id:016x}, {}", shown()),
            Who::Address(_) => format!("not signed in, {}", shown()),
            Who::Udp(_) => format!("udp, {}", shown()),
        };
        let numbers = b.numbers();
        b.shown = Some(shown.clone());
        if !enforce {
            return (Verdict::Serve, Some(format!("flooding (watch only): would kick: {shown}, {numbers}")));
        }
        if let Who::Udp(_) = who {
            return (refused(), Some(format!("flooding: its packets are dropped: {shown}, {numbers}")));
        }
        s.buckets.remove(&who);
        let strikes = s.strikes.entry(who.whole()).or_default();
        strikes.retain(|at| now.duration_since(*at) < STRIKES);
        strikes.push(now);
        let strike = strikes.len();
        let timeout = TIMEOUTS[strike.min(TIMEOUTS.len()) - 1];
        s.timeouts.insert(who.whole(), now + timeout);
        let line = format!("flooding: kicked: strike {strike}, for {} min: {shown}, {numbers}", timeout.as_secs() / 60);
        (Verdict::Kick(message(timeout)), Some(line))
    }

    /// To be called every few seconds: writes to the log which floods are over, and forgets what is no longer needed.
    pub fn sweep(&self) {
        for line in self.sweep_at(Instant::now()) {
            log!("{line}");
        }
    }

    fn sweep_at(&self, now: Instant) -> Vec<String> {
        let mut s = self.state.lock().unwrap();
        let mut lines = Vec::new();
        s.buckets.retain(|_, b| {
            if let Some(line) = b.over(now) {
                lines.push(line);
                *b = Bucket::new(b.left_at(now), now);
            }
            b.left_at(now) < BURST
        });
        s.strikes.retain(|_, all| all.iter().any(|at| now.duration_since(*at) < STRIKES));
        s.timeouts.retain(|_, until| *until > now);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Who = Who::Player(0x0812_3456_789a_bcd8);

    /// Requests at a steady rate: when the first line was written, the line, and the verdict with it.
    fn steady(f: &Flood, who: Who, per_second: f64, from: Instant, seconds: f64) -> Option<(f64, String, Verdict)> {
        (0..(per_second * seconds) as u32).find_map(|i| {
            let at = i as f64 / per_second;
            let (v, line) = f.count_at(who, Kind::Task(21, 5), || "Tyrael".into(), from + Duration::from_secs_f64(at));
            line.map(|l| (at, l, v))
        })
    }

    #[test]
    fn normal_play_is_no_flood() {
        let (f, t) = (Flood::default(), Instant::now());
        let after = |s| t + Duration::from_secs(s);
        assert_eq!(steady(&f, A, 70.0, t, 1.0), None);
        assert_eq!(steady(&f, A, 17.0, after(1), 20.0), None);
        assert_eq!(steady(&f, A, 2.0, after(21), 3600.0), None);
        assert_eq!(steady(&f, Who::Player(8), 10.0, t, 600.0), None);
        // (400 at once is over the budget, and still only a burst)
        assert_eq!(steady(&f, Who::Player(16), 400.0, t, 1.0), None);
        assert_eq!(steady(&f, Who::Player(16), 2.0, after(1), 600.0), None);
    }

    #[test]
    fn watching_writes_one_line_and_one_at_the_end() {
        let (f, t) = (Flood::new(Mode::Watch), Instant::now());
        let (at, line, v) = steady(&f, A, 15.0, t, 540.0).unwrap();
        assert!((85.0..100.0).contains(&at), "{at}");
        assert!(line.starts_with("flooding (watch only): would kick: player 08123456789abcd8, Tyrael, 30 s, 45"), "{line}");
        assert!(line.ends_with("busiest: task 21/5: 451") || line.contains("busiest: task 21/5: 45"), "{line}");
        assert_eq!(v, Verdict::Serve);
        let from = t + Duration::from_secs_f64(at + 0.1);
        assert_eq!(steady(&f, A, 40.0, from, 60.0), None, "one line for a flood");
        assert!(f.sweep_at(from + Duration::from_secs(61)).is_empty());
        // The player left: nothing more is counted, and the end is still written.
        let end = f.sweep_at(from + Duration::from_secs(80));
        assert!(end.len() == 1 && end[0].starts_with("flooding ended: player 08123456789abcd8, Tyrael, 90 s, "), "{end:?}");
        assert!(f.sweep_at(from + Duration::from_secs(200)).is_empty() && f.state.lock().unwrap().buckets.is_empty());
        let off = Flood::new(Mode::Off);
        assert_eq!(steady(&off, A, 100.0, t, 300.0), None);
    }

    #[test]
    fn enforcing_kicks_for_longer_each_time() {
        let (f, mut t) = (Flood::new(Mode::Enforce), Instant::now());
        for (strike, minutes, wait) in [(1, 10, "10 minutes."), (2, 60, "60 minutes."), (3, 1440, "24 hours. Staff"), (4, 1440, "24 hours. Staff")] {
            let (at, line, v) = steady(&f, A, 40.0, t, 120.0).unwrap();
            assert!((35.0..50.0).contains(&at) && line.starts_with(&format!("flooding: kicked: strike {strike}, for {minutes} min: ")), "{line}");
            let Verdict::Kick(why) = v else { panic!("{v:?}") };
            assert!(why.contains(wait), "{why}");
            t += Duration::from_secs_f64(at + 1.0);
            // (a guest of the account too, and no one else)
            assert!(f.timed_out_at(Who::Player(0x0812_3456_789a_bcd9), t).is_some() && f.timed_out_at(Who::Player(8), t).is_none());
            assert!(matches!(f.count_at(A, Kind::Friends, String::new, t).0, Verdict::Refuse(_)));
            t += Duration::from_secs(if strike < 3 { minutes * 60 } else { 0 });
            if strike >= 3 {
                f.state.lock().unwrap().timeouts.clear();
            }
        }
        f.sweep_at(t + STRIKES);
        assert!(f.state.lock().unwrap().strikes.is_empty());
    }

    #[test]
    fn enforcing_refuses_what_is_too_much() {
        let (f, t) = (Flood::new(Mode::Enforce), Instant::now());
        let burst: Vec<Verdict> = (0..301).map(|_| f.count_at(A, Kind::Friends, String::new, t).0).collect();
        assert!(burst[..300].iter().all(|v| *v == Verdict::Serve) && matches!(burst[300], Verdict::Refuse(_)));
        assert_eq!(f.count_at(A, Kind::Friends, String::new, t + Duration::from_secs(1)).0, Verdict::Serve);
    }

    #[test]
    fn faked_senders_get_no_one_kicked() {
        let (f, t, ip) = (Flood::new(Mode::Enforce), Instant::now(), IpAddr::from([198, 51, 100, 5]));
        let (at, line, v) = steady(&f, Who::Udp(ip), 40.0, t, 120.0).unwrap();
        assert!(line.starts_with("flooding: its packets are dropped: udp, ") && matches!(v, Verdict::Refuse(_)), "{line}");
        let now = t + Duration::from_secs_f64(at);
        assert!(f.timed_out_at(Who::Udp(ip), now).is_none() && f.timed_out_at(Who::Address(ip), now).is_none());
    }

    #[test]
    fn the_setting() {
        assert_eq!(("watch".parse(), "enforce".parse(), "off".parse()), (Ok(Mode::Watch), Ok(Mode::Enforce), Ok(Mode::Off)));
        assert!("Enforce ".parse::<Mode>().is_err());
    }
}

use crate::ask::clean;
use crate::gpu;
use crate::hogs::{self, Group, Kind, Stop};
use crate::rules::{Cost, Tier};
use crate::sample::{self, Pressure};
use crate::timeline::{self, Recorder};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const GB: u64 = 1 << 20;
const QUIET: u64 = 6 * 3600;
const PASS: u64 = 60;

#[derive(Clone, Default, Serialize)]
pub struct Reclaim {
    pub safe_kb: u64,
    pub review_kb: u64,
    pub manual_kb: u64,
    pub top: Vec<Top>,
    pub grew: Vec<Grew>,
}

#[derive(Clone, Serialize)]
pub struct Top {
    pub id: String,
    pub title: String,
    pub tier: Tier,
    pub cost: Cost,
    pub kb: u64,
}

#[derive(Clone, Serialize)]
pub struct Grew {
    pub path: String,
    pub kb: u64,
    pub since: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warn,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Action {
    Clean { label: String, ids: Vec<String> },
    Stop { label: String, group: String },
    Open { label: String, view: String },
    Ask { label: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Alert {
    pub id: String,
    pub kind: String,
    pub severity: Severity,
    pub raised: u64,
    pub title: String,
    pub body: String,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    key: String,
    cleared: Option<u64>,
    alert: Alert,
}

#[derive(Debug, PartialEq)]
enum Event {
    Alert(Alert),
    Clear(String),
}

#[derive(Default)]
struct Sample {
    free_kb: u64,
    pressure: Pressure,
    swapins: u64,
    groups: Option<Vec<Group>>,
    reclaim: Option<Reclaim>,
}

#[derive(Default)]
struct Rules {
    records: Vec<Record>,
    wants_reclaim: bool,
    held: Option<u64>,
    last: u64,
    reclaim: Option<(u64, Reclaim)>,
    groups: Vec<Group>,
    short: Option<u64>,
    critical: Option<u64>,
    relaxed: Option<u64>,
    swapins: VecDeque<(u64, u64)>,
    busy: HashMap<String, VecDeque<f64>>,
}

fn lasted(since: &mut Option<u64>, holds: bool, now: u64) -> u64 {
    if !holds {
        *since = None;
        return 0;
    }
    now.saturating_sub(*since.get_or_insert(now))
}

struct Text {
    name: &'static str,
    title: String,
    body: String,
    actions: Vec<Action>,
}

impl Rules {
    fn feed(&mut self, now: u64, s: Sample) -> Vec<Event> {
        if now.abs_diff(self.last) > 2 * PASS {
            (self.short, self.critical, self.relaxed) = (None, None, None);
            self.swapins.clear();
            self.busy.clear();
        }
        self.last = now;
        self.records.retain(|r| r.cleared.is_none_or(|t| now < t + QUIET));
        let mut events = Vec::new();
        if let Some(r) = s.reclaim {
            self.growth(now, &r, &mut events);
            self.reclaim = Some((now, r));
        }
        if let Some(groups) = s.groups {
            self.groups = groups;
            self.cpu(now, &mut events);
        }
        self.memory(now, s.pressure, s.swapins, &mut events);
        self.disk(now, s.free_kb, &mut events);
        events
    }

    fn raised(&self, key: &str) -> Option<&Alert> {
        self.records.iter().find(|r| r.key == key && r.cleared.is_none()).map(|r| &r.alert)
    }

    fn is_news(&self, key: &str, severity: Severity) -> bool {
        self.records.iter().find(|r| r.key == key).is_none_or(|r| r.alert.severity < severity)
    }

    fn raise(&mut self, now: u64, key: &str, severity: Severity, text: Text) -> Event {
        let kind = key.split(':').next().unwrap_or(key).to_string();
        let id = self.raised(key).map_or_else(|| format!("{}-{:04x}", text.name, hash(key, now) & 0xffff), |a| a.id.clone());
        let Text { title, body, mut actions, .. } = text;
        actions.push(Action::Ask { label: "Ask T3".into() });
        let alert = Alert { id, kind, severity, raised: now, title, body, actions };
        self.records.retain(|r| r.key != key);
        self.records.push(Record { key: key.into(), cleared: None, alert: alert.clone() });
        Event::Alert(alert)
    }

    fn clear(&mut self, now: u64, key: &str) -> Option<Event> {
        let r = self.records.iter_mut().find(|r| r.key == key && r.cleared.is_none())?;
        r.cleared = Some(now);
        Some(Event::Clear(r.alert.id.clone()))
    }

    fn disk(&mut self, now: u64, free: u64, events: &mut Vec<Event>) {
        if free > 20 * GB {
            events.extend(self.clear(now, "disk"));
        } else if free > 9 * GB
            && let Some(r) = self.records.iter_mut().find(|r| r.key == "disk" && r.cleared.is_none())
        {
            r.alert.severity = Severity::Warn;
        }
        let severity = if free < 6 * GB { Severity::Critical } else { Severity::Warn };
        let due = free < 15 * GB && self.is_news("disk", severity);
        let waited = lasted(&mut self.held, due, now);
        let fresh = self.reclaim.as_ref().is_some_and(|(at, _)| now.saturating_sub(*at) <= PASS);
        self.wants_reclaim = due && !fresh && waited < 30;
        if !due || self.wants_reclaim {
            return;
        }
        let none = Reclaim::default();
        let r = self.reclaim.as_ref().map_or(&none, |(_, r)| r);
        let mut body = format!("{} free.", hogs::size(free));
        if r.safe_kb > 0 {
            body += &format!(" {} can be cleaned with nothing lost.", hogs::size(r.safe_kb));
        }
        let safe: Vec<&Top> = r.top.iter().filter(|t| t.tier == Tier::Safe).collect();
        let mut actions = vec![Action::Open { label: "Show details".into(), view: "clean".into() }];
        if !safe.is_empty() {
            let label = format!("Clean {}", hogs::size(safe.iter().map(|t| t.kb).sum()));
            actions.insert(0, Action::Clean { label, ids: safe.iter().map(|t| t.id.clone()).collect() });
        }
        let title = if severity == Severity::Critical { "Disk is almost out of space" } else { "Disk is nearly full" };
        events.push(self.raise(now, "disk", severity, Text { name: "disk-low", title: title.into(), body, actions }));
        self.held = None;
    }

    fn growth(&mut self, now: u64, r: &Reclaim, events: &mut Vec<Event>) {
        let big = |g: &&Grew| g.kb >= 5 * GB && now.saturating_sub(g.since) < 48 * 3600;
        let keys: Vec<(String, &Grew)> = r.grew.iter().filter(big).map(|g| (format!("growth:{}", g.path), g)).collect();
        let over = |r: &&Record| r.key.starts_with("growth:") && !keys.iter().any(|(k, _)| *k == r.key);
        for key in self.records.iter().filter(over).map(|r| r.key.clone()).collect::<Vec<_>>() {
            events.extend(self.clear(now, &key));
        }
        for (key, g) in keys {
            if self.is_news(&key, Severity::Warn) {
                let text = Text {
                    name: "disk-growth",
                    title: format!("One folder grew by {}", hogs::size(g.kb)),
                    body: format!("{} grew by {} since yesterday.", clean(&g.path), hogs::size(g.kb)),
                    actions: vec![Action::Open { label: "Show details".into(), view: "explore".into() }],
                };
                events.push(self.raise(now, &key, Severity::Warn, text));
            }
        }
    }

    fn memory(&mut self, now: u64, pressure: Pressure, swapins: u64, events: &mut Vec<Event>) {
        self.swapins.push_back((now, swapins));
        while self.swapins.get(1).is_some_and(|s| s.0 + 60 <= now) {
            self.swapins.pop_front();
        }
        let (then, before) = self.swapins[0];
        let swapping = swapins.saturating_sub(before) > 500 * now.saturating_sub(then).max(60);
        let short = lasted(&mut self.short, pressure >= Pressure::Warn, now);
        let critical = lasted(&mut self.critical, pressure == Pressure::Critical, now);
        if lasted(&mut self.relaxed, pressure == Pressure::Normal, now) >= 600 {
            events.extend(self.clear(now, "memory"));
        }
        let severity = match (critical >= 10, short >= 300 && swapping) {
            (true, _) => Severity::Critical,
            (_, true) => Severity::Warn,
            _ => return,
        };
        if !self.is_news("memory", severity) {
            return;
        }
        let title = if severity == Severity::Critical { "Memory is used up" } else { "Memory is running low" };
        let top = self.groups.iter().filter(|g| g.stop != Stop::None).max_by_key(|g| g.footprint_kb);
        let body = top.map_or("The Mac is reading memory back from disk, which makes it slow.".into(), |g| {
            format!("The Mac is slow because memory is full. {} uses {}.", g.name, hogs::size(g.footprint_kb))
        });
        let actions = top.and_then(stop_action).into_iter().chain([details()]).collect();
        events.push(self.raise(now, "memory", severity, Text { name: "memory-low", title: title.into(), body, actions }));
    }

    fn cpu(&mut self, now: u64, events: &mut Vec<Event>) {
        let mut pct: HashMap<String, f64> = self
            .records
            .iter()
            .filter(|r| r.cleared.is_none())
            .filter_map(|r| Some((r.key.strip_prefix("cpu:")?.to_string(), 0.0)))
            .collect();
        pct.extend(self.groups.iter().filter(|g| g.kind != Kind::System).map(|g| (g.id.clone(), g.cpu_pct)));
        self.busy.retain(|id, _| pct.contains_key(id));
        for (id, pct) in pct {
            let last = self.busy.entry(id.clone()).or_default();
            last.push_back(pct);
            if last.len() > 10 {
                last.pop_front();
            }
            let (count, mean) = (last.len(), last.iter().sum::<f64>() / last.len() as f64);
            let idle = count >= 5 && last.iter().rev().take(5).all(|&p| p < 40.0);
            let key = format!("cpu:{id}");
            if idle {
                events.extend(self.clear(now, &key));
            } else if count == 10 && mean > 80.0 && self.is_news(&key, Severity::Warn) {
                let Some(g) = self.groups.iter().find(|g| g.id == id) else {
                    continue;
                };
                let text = Text {
                    name: "cpu-high",
                    title: format!("{} keeps the CPU busy", g.name),
                    body: format!("It used {:.1} cores on average over the last 10 minutes.", mean / 100.0),
                    actions: stop_action(g).into_iter().chain([details()]).collect(),
                };
                events.push(self.raise(now, &key, Severity::Warn, text));
            }
        }
    }
}

fn details() -> Action {
    Action::Open { label: "Show details".into(), view: "activity".into() }
}

fn stop_action(g: &Group) -> Option<Action> {
    let verb = match g.stop {
        Stop::Quit => "Quit",
        Stop::Terminate => "Stop",
        Stop::None => return None,
    };
    Some(Action::Stop { label: format!("{verb} {}", g.name), group: g.id.clone() })
}

fn hash(key: &str, now: u64) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (key, now).hash(&mut h);
    h.finish()
}

fn load(cache: &Path) -> Vec<Record> {
    std::fs::read(cache.join("alerts.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(cache: &Path, records: &[Record]) -> io::Result<()> {
    std::fs::create_dir_all(cache)?;
    let new = cache.join(format!("alerts.{}.tmp", std::process::id()));
    std::fs::write(&new, serde_json::to_vec(records)?)?;
    std::fs::rename(new, cache.join("alerts.json"))
}

pub fn raised(cache: &Path) -> Vec<Alert> {
    load(cache).into_iter().filter(|r| r.cleared.is_none()).map(|r| r.alert).collect()
}

pub fn find(cache: &Path, id: &str) -> Option<Alert> {
    load(cache).into_iter().map(|r| r.alert).find(|a| a.id == id)
}

pub fn run(cache: &Path, json: bool, record: bool, interval: Duration, reclaim: &dyn Fn() -> Reclaim) {
    let (ask, asked) = mpsc::channel();
    let (reply, ready) = mpsc::channel();
    let cache = cache.to_owned();
    let interval = interval.clamp(Duration::from_secs(1), Duration::from_secs(PASS));
    std::thread::spawn(move || sample_until_closed(&cache, json, record, interval, &ask, &ready));
    for () in asked {
        if reply.send(reclaim()).is_err() {
            break;
        }
    }
}

fn sample_until_closed(cache: &Path, json: bool, record: bool, interval: Duration, ask: &Sender<()>, ready: &Receiver<Reclaim>) {
    let has_parent = stdin_can_close();
    let mut rules = Rules { records: load(cache), ..Rules::default() };
    let mut saved = serde_json::to_string(&rules.records).unwrap_or_default();
    let mut meter = hogs::Meter::default();
    let mut recorder = record.then(Recorder::new);
    let (mut ticks, mut drawn, mut looked) = (sample::ticks(), gpu::spending(), Instant::now());
    let (mut passed, mut refreshed): (Option<Instant>, Option<Instant>) = (None, None);
    let (mut waiting, mut told) = (false, vec![]);
    let due = |last: Option<Instant>, secs| last.is_none_or(|t| t.elapsed() >= Duration::from_secs(secs));
    let mut pause = Duration::from_millis(250);
    while open_after(has_parent, pause) {
        pause = interval;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let (memory, before, free_kb) = (sample::memory(), ticks, sample::disk().1);
        ticks = sample::ticks();
        let (gpu_before, over) = (std::mem::replace(&mut drawn, gpu::spending()), looked.elapsed());
        looked = Instant::now();
        let fresh = ready.try_recv().ok();
        waiting &= fresh.is_none();
        let first = passed.is_none();
        let look = due(passed, PASS).then(|| {
            passed = Some(Instant::now());
            meter.look()
        });
        let groups = look.as_ref().map(|l| l.groups.clone());
        let events = rules.feed(now, Sample { free_kb, pressure: memory.pressure, swapins: memory.swapins, groups, reclaim: fresh });
        if let Some(r) = &mut recorder {
            r.hear(now);
            told.extend(events.iter().filter_map(|e| match e {
                Event::Alert(a) => Some(timeline::Event::new(now, "alert", &a.title, a.body.clone())),
                Event::Clear(_) => None,
            }));
            if let Some(look) = look.filter(|_| !first) {
                r.pass(now, &look, sample::booted(), std::mem::take(&mut told));
            }
        }
        if !waiting && (rules.wants_reclaim || due(refreshed, 600)) {
            waiting = ask.send(()).is_ok();
            refreshed = Some(Instant::now());
        }
        let state = serde_json::to_string(&rules.records).unwrap_or_default();
        if state != saved && save(cache, &rules.records).is_ok() {
            saved = state;
        }
        let (cpu_pct, mem_pct) = (ticks.busy_pct(before), 100 - memory.free_pct.min(100));
        let mut lines = vec![if json {
            json!({"type": "sample", "ts": now, "free_kb": free_kb, "mem_pct": mem_pct, "pressure": memory.pressure,
                   "swap_used_kb": memory.swap_used_kb, "cpu_pct": cpu_pct, "gpu_pct": gpu::busy_pct(&gpu::spent(&gpu_before, &drawn), over)})
            .to_string()
        } else {
            format!("{} free, memory {mem_pct}%, CPU {cpu_pct}%", hogs::size(free_kb))
        }];
        lines.extend(events.iter().map(|e| match e {
            Event::Alert(a) if json => json!({"type": "alert", "alert": a}).to_string(),
            Event::Clear(id) if json => json!({"type": "clear", "id": id}).to_string(),
            Event::Alert(a) => format!("{}: {} ({})", a.title, a.body, a.id),
            Event::Clear(id) => format!("{id} is over"),
        }));
        if writeln!(io::stdout(), "{}", lines.join("\n")).is_err() {
            return;
        }
    }
}

pub fn stream(interval: Duration) {
    let has_parent = stdin_can_close();
    let mut meter = hogs::Meter::default();
    meter.look();
    let mut pause = Duration::from_millis(500);
    while open_after(has_parent, pause) {
        pause = interval;
        if writeln!(io::stdout(), "{}", json!(meter.look())).is_err() {
            return;
        }
    }
}

fn stdin_can_close() -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    unsafe { libc::fstat(0, &mut st) == 0 && st.st_mode & libc::S_IFMT != libc::S_IFCHR }
}

fn open_after(has_parent: bool, pause: Duration) -> bool {
    let end = Instant::now() + pause;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let mut fd = libc::pollfd { fd: if has_parent { 0 } else { -1 }, events: libc::POLLIN, revents: 0 };
        let n = unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32) };
        if n > 0 && !matches!(io::stdin().read(&mut [0; 512]), Ok(1..)) {
            return false;
        }
        if n == 0 {
            return true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_700_000_000;

    fn sample(free_gb: f64) -> Sample {
        Sample { free_kb: (free_gb * GB as f64) as u64, ..Sample::default() }
    }

    fn reclaim(grew_gb: u64) -> Option<Reclaim> {
        let top = |id: &str, tier: Tier, gb: u64| Top { id: id.into(), title: id.into(), tier, cost: Cost::Download, kb: gb * GB };
        let grew = vec![Grew { path: "/Users/me/Movies".into(), kb: grew_gb * GB, since: T0 - 3600 }];
        Some(Reclaim {
            safe_kb: 7 * GB,
            review_kb: 3 * GB,
            manual_kb: 0,
            top: vec![top("caches", Tier::Safe, 7), top("models", Tier::Review, 3)],
            grew,
        })
    }

    fn hog(id: &str, kind: Kind, cpu_pct: f64, footprint_kb: u64) -> Group {
        let stop = if kind == Kind::App { Stop::Quit } else { Stop::None };
        Group {
            id: id.into(),
            name: id.into(),
            kind,
            footprint_kb,
            resident_kb: 0,
            cpu_pct,
            gpu_pct: 0.0,
            procs: 1,
            pids: vec![],
            since: 0,
            advice: None,
            stop,
            parts: vec![],
        }
    }

    fn severity(e: &[Event]) -> Vec<Option<Severity>> {
        e.iter().map(|e| if let Event::Alert(a) = e { Some(a.severity) } else { None }).collect()
    }

    fn run(r: &mut Rules, from: u64, secs: u64, make: &dyn Fn(u64) -> Sample) -> Vec<(u64, Option<Severity>)> {
        (0..=secs).step_by(5).flat_map(|t| severity(&r.feed(from + t, make(t))).into_iter().map(move |s| (t, s))).collect()
    }

    fn disk(r: &mut Rules, now: u64, free_gb: f64) -> Vec<Option<Severity>> {
        severity(&r.feed(now, Sample { reclaim: reclaim(0), ..sample(free_gb) }))
    }

    #[test]
    fn disk_raises_and_clears_with_a_gap_between() {
        let mut r = Rules::default();
        let steps = [
            (15.0, vec![]),
            (14.9, vec![Some(Severity::Warn)]),
            (19.0, vec![]),
            (14.0, vec![]),
            (5.9, vec![Some(Severity::Critical)]),
            (8.0, vec![]),
            (5.0, vec![]),
            (20.0, vec![]),
            (20.1, vec![None]),
        ];
        for (i, (free, want)) in steps.into_iter().enumerate() {
            assert_eq!(disk(&mut r, T0 + 5 * i as u64, free), want, "step {i} at {free} GB");
        }
    }

    #[test]
    fn a_disk_alert_waits_for_fresh_numbers_but_not_forever() {
        let mut r = Rules::default();
        assert!(r.feed(T0, sample(10.0)).is_empty());
        assert!(r.wants_reclaim);
        let e = r.feed(T0 + 5, Sample { reclaim: reclaim(0), ..sample(9.85) });
        let [Event::Alert(a)] = &e[..] else { panic!("{e:?}") };
        assert_eq!((a.title.as_str(), a.body.as_str()), ("Disk is nearly full", "9.8 GB free. 7.0 GB can be cleaned with nothing lost."));
        assert_eq!(a.actions[0], Action::Clean { label: "Clean 7.0 GB".into(), ids: vec!["caches".into()] });
        assert!(crate::ask::valid(&a.id) && a.id.starts_with("disk-low-"));
        assert!(!r.wants_reclaim);
        assert_eq!(run(&mut Rules::default(), T0, 60, &|_| sample(10.0)), [(30, Some(Severity::Warn))]);
    }

    #[test]
    fn memory_needs_five_minutes_of_pressure_and_swapping() {
        let at = |pressure, per_s: u64| move |t: u64| Sample { pressure, swapins: t * per_s, ..sample(50.0) };
        assert_eq!(run(&mut Rules::default(), T0, 900, &at(Pressure::Warn, 400)), [], "not swapping");
        assert_eq!(run(&mut Rules::default(), T0, 900, &at(Pressure::Normal, 9000)), [], "no pressure");
        let mut r = Rules::default();
        assert_eq!(run(&mut r, T0, 900, &at(Pressure::Warn, 600)), [(300, Some(Severity::Warn))]);
        assert_eq!(run(&mut r, T0 + 905, 1200, &at(Pressure::Normal, 0)), [(600, None)]);
        let dip = |t: u64| Sample {
            pressure: if t.is_multiple_of(295) { Pressure::Normal } else { Pressure::Warn },
            swapins: t * 600,
            ..sample(50.0)
        };
        assert_eq!(run(&mut Rules::default(), T0, 900, &dip), [], "interrupted pressure starts over");
    }

    #[test]
    fn critical_memory_is_raised_in_ten_seconds() {
        let bad = |_| Sample { pressure: Pressure::Critical, ..sample(50.0) };
        assert_eq!(run(&mut Rules::default(), T0, 60, &bad), [(10, Some(Severity::Critical))]);
    }

    fn passes(r: &mut Rules, from: u64, mins: u64, kind: Kind, cpu: &dyn Fn(u64) -> f64) -> Vec<(u64, Option<Severity>)> {
        let make = |t: u64| Sample { groups: t.is_multiple_of(60).then(|| vec![hog("app-x", kind, cpu(t / 60), 0)]), ..sample(50.0) };
        run(r, from, mins * 60, &make).into_iter().map(|(t, s)| (t / 60, s)).collect()
    }

    #[test]
    fn cpu_is_averaged_over_ten_minutes() {
        let mut r = Rules::default();
        assert_eq!(passes(&mut r, T0, 30, Kind::App, &|m| if m % 2 == 0 { 170.0 } else { 0.0 }), [(9, Some(Severity::Warn))]);
        assert_eq!(passes(&mut r, T0 + 1805, 9, Kind::App, &|m| if m == 2 { 41.0 } else { 0.0 }), [(7, None)]);
        assert_eq!(passes(&mut Rules::default(), T0, 30, Kind::App, &|m| if m % 2 == 0 { 150.0 } else { 0.0 }), []);
        assert_eq!(passes(&mut Rules::default(), T0, 30, Kind::System, &|_| 300.0), []);
        let mut r = Rules::default();
        passes(&mut r, T0, 10, Kind::App, &|_| 90.0);
        let gone = |t: u64| Sample { groups: t.is_multiple_of(60).then(Vec::new), ..sample(50.0) };
        assert_eq!(run(&mut r, T0 + 660, 600, &gone), [(240, None)], "a group that ended is idle");
    }

    #[test]
    fn growth_of_one_folder_within_a_day() {
        let mut r = Rules::default();
        let grew = |r: &mut Rules, now, gb| severity(&r.feed(now, Sample { reclaim: reclaim(gb), ..sample(50.0) }));
        assert!(grew(&mut r, T0, 4).is_empty());
        assert_eq!(grew(&mut r, T0 + 5, 5), [Some(Severity::Warn)]);
        assert!(grew(&mut r, T0 + 10, 6).is_empty());
        assert_eq!(grew(&mut r, T0 + 15, 1), [None]);
        assert_eq!(
            grew(&mut Rules::default(), T0 + 46 * 3600, 9),
            [Some(Severity::Warn)],
            "late in the day, against yesterday's first look"
        );
        assert!(grew(&mut Rules::default(), T0 + 48 * 3600, 9).is_empty(), "nobody looked yesterday");
    }

    #[test]
    fn a_cleared_alert_stays_quiet_for_six_hours_unless_it_got_worse() {
        let mut r = Rules::default();
        assert_eq!(disk(&mut r, T0, 14.0), [Some(Severity::Warn)]);
        assert_eq!(disk(&mut r, T0 + 5, 21.0), [None]);
        assert!(disk(&mut r, T0 + 10, 14.0).is_empty());
        assert_eq!(disk(&mut r, T0 + 15, 5.0), [Some(Severity::Critical)]);
        assert_eq!(disk(&mut r, T0 + 20, 21.0), [None]);
        assert!(disk(&mut r, T0 + 19 + QUIET, 5.0).is_empty());
        assert_eq!(disk(&mut r, T0 + 20 + QUIET, 5.0), [Some(Severity::Critical)]);
    }

    #[test]
    fn a_restart_does_not_raise_the_same_alert_again() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("new");
        let mut r = Rules::default();
        disk(&mut r, T0, 14.0);
        save(&dir, &r.records).unwrap();
        let id = raised(&dir)[0].id.clone();
        let mut r = Rules { records: load(&dir), ..Rules::default() };
        assert!(disk(&mut r, T0 + 60, 13.0).is_empty());
        assert_eq!(r.feed(T0 + 65, Sample { reclaim: reclaim(0), ..sample(30.0) }), [Event::Clear(id.clone())]);
        save(&dir, &r.records).unwrap();
        assert!(raised(&dir).is_empty());
        assert_eq!(find(&dir, &id).unwrap().id, id, "still explainable after it cleared");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left");
    }

    #[test]
    fn memory_alert_names_the_biggest_group_that_can_be_stopped() {
        let groups =
            || Some(vec![hog("system", Kind::System, 0.0, 9 * GB), hog("chrome", Kind::App, 0.0, 3 * GB), hog("t", Kind::App, 0.0, GB)]);
        let mut r = Rules::default();
        r.feed(T0, Sample { pressure: Pressure::Critical, groups: groups(), ..sample(50.0) });
        let e = r.feed(T0 + 10, Sample { pressure: Pressure::Critical, ..sample(50.0) });
        let [Event::Alert(a)] = &e[..] else { panic!("{e:?}") };
        assert_eq!(a.actions[0], Action::Stop { label: "Quit chrome".into(), group: "chrome".into() });
        assert!(a.body.contains("chrome uses 3.0 GB"), "{}", a.body);
    }
}

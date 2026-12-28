use crate::hogs::{Group, Kind, Look};
use crate::live;
use crate::rules::home;
use crate::sample::tenth;
use crate::sensors::{self, Heat, Thermometer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const DAY: u64 = 86_400;
const KEPT_DAYS: u64 = 14;
const BUCKETS: u64 = 480;
const PASS: u64 = 60;

#[derive(Serialize, Deserialize)]
struct Point {
    t: u64,
    cpu: f64,
    gpu: f64,
    mem: f64,
    #[serde(flatten)]
    heat: Heat,
    top: Vec<(String, f64, f64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub t: u64,
    pub kind: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl Event {
    pub fn new(t: u64, kind: &str, name: &str, detail: String) -> Event {
        Event { t, kind: kind.into(), name: name.into(), detail }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Point(Point),
    Event(Event),
}

fn folder() -> PathBuf {
    home().join(".local/share/diskwiz/timeline")
}

fn days(dir: &Path) -> Vec<(u64, PathBuf)> {
    let day = |p: PathBuf| Some((p.file_stem()?.to_str()?.parse().ok()?, p));
    let mut all: Vec<(u64, PathBuf)> = fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| day(e.path())).collect();
    all.sort();
    all
}

fn read(file: &Path) -> impl Iterator<Item = Line> {
    let lines = File::open(file).ok().map(|f| BufReader::new(f).lines().map_while(Result::ok));
    lines.into_iter().flatten().filter_map(|l| serde_json::from_str(&l).ok())
}

fn shown(g: &Group) -> &str {
    if g.kind == Kind::Agent { g.name.split(':').next().unwrap_or(&g.name) } else { &g.name }
}

pub struct Recorder {
    dir: PathBuf,
    thermometer: Thermometer,
    running: Option<HashMap<String, String>>,
    last: u64,
    listening: HashMap<i32, (u64, String)>,
}

impl Recorder {
    pub fn new() -> Recorder {
        let dir = folder();
        let last =
            days(&dir).last().and_then(|(_, f)| read(f).filter_map(|l| if let Line::Point(p) = l { Some(p.t) } else { None }).last());
        Recorder { dir, thermometer: Thermometer::new(), running: None, last: last.unwrap_or(0), listening: HashMap::new() }
    }

    fn write(&self, now: u64, lines: &[Line]) {
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        let text: String = lines.iter().filter_map(|l| serde_json::to_string(l).ok()).map(|l| l + "\n").collect();
        let file = File::options().create(true).append(true).open(self.dir.join(format!("{}.jsonl", now / DAY)));
        let _ = file.and_then(|mut f| f.write_all(text.as_bytes()));
        for (_, old) in days(&self.dir).iter().filter(|(day, _)| day + KEPT_DAYS < now / DAY) {
            let _ = fs::remove_file(old);
        }
    }

    pub fn hear(&mut self, now: u64) {
        let pids: HashSet<i32> = sensors::listening().into_iter().collect();
        let mut lines = Vec::new();
        for pid in pids.iter().filter(|p| !self.listening.contains_key(p)).copied().collect::<Vec<_>>() {
            let name = live::proc(pid).map_or("An app".into(), |p| program(&p.exe));
            lines.push(Line::Event(Event::new(now, "microphone", &name, String::new())));
            self.listening.insert(pid, (now, name));
        }
        let over: Vec<i32> = self.listening.keys().filter(|p| !pids.contains(p)).copied().collect();
        for (since, name) in over.into_iter().filter_map(|p| self.listening.remove(&p)) {
            let long = format!("for {}", lasted(now.saturating_sub(since).max(1)));
            lines.push(Line::Event(Event::new(since, "microphone", &name, long)));
        }
        if !lines.is_empty() {
            self.write(now, &lines);
        }
    }

    pub fn pass(&mut self, now: u64, look: &Look, booted: u64, told: Vec<Event>) {
        let mut lines: Vec<Line> = told.into_iter().chain(self.changes(now, &look.groups, booted)).map(Line::Event).collect();
        lines.push(Line::Point(point(now, look, self.thermometer.read())));
        self.write(now, &lines);
        self.last = now;
    }

    fn changes(&mut self, now: u64, groups: &[Group], booted: u64) -> Vec<Event> {
        let kinds = [Kind::App, Kind::Agent, Kind::Server];
        let groups: Vec<&Group> = groups.iter().filter(|g| kinds.contains(&g.kind)).collect();
        let before = self.running.replace(groups.iter().map(|g| (g.id.clone(), g.name.clone())).collect());
        let mut out = Vec::new();
        if booted > self.last && self.last > 0 {
            out.push(Event::new(booted, "boot", "The Mac started", String::new()));
        }
        for g in &groups {
            let known = before.as_ref().is_some_and(|b| b.contains_key(&g.id));
            if !known && (before.is_some() || (g.since > self.last && self.last > 0)) {
                out.push(Event::new(g.since.clamp(self.last.min(now), now), "start", &g.name, String::new()));
            }
        }
        let gone = before.iter().flatten().filter(|(id, _)| !groups.iter().any(|g| g.id == **id));
        out.extend(gone.map(|(_, name)| Event::new(now, "end", name, String::new())));
        out.sort_by_key(|e| e.t);
        out
    }
}

fn program(exe: &Path) -> String {
    let app = exe.iter().find_map(|c| c.to_str()?.strip_suffix(".app"));
    app.map_or_else(|| exe.file_name().unwrap_or_default().to_string_lossy().into_owned(), String::from)
}

fn lasted(secs: u64) -> String {
    let (n, unit) = match secs {
        s if s < 60 => (s, "second"),
        s if s < 3600 => (s / 60, "minute"),
        s => (s / 3600, "hour"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn point(t: u64, look: &Look, heat: Heat) -> Point {
    let mut all: BTreeMap<&str, (f64, f64, u64)> = BTreeMap::new();
    for g in &look.groups {
        let own = all.entry(shown(g)).or_default();
        *own = (own.0 + g.cpu_pct / look.cpu.cores as f64, own.1 + g.gpu_pct, own.2 + (g.resident_kb >> 10));
    }
    let mut keep = HashSet::new();
    for (by, n) in [(&(|v: &(f64, f64, u64)| v.0) as &dyn Fn(&(f64, f64, u64)) -> f64, 6), (&|v| v.2 as f64, 6), (&|v| v.1, 2)] {
        let mut order: Vec<_> = all.iter().filter(|(_, v)| by(v) > 0.05).collect();
        order.sort_by(|a, b| by(b.1).total_cmp(&by(a.1)));
        keep.extend(order.into_iter().take(n).map(|(name, _)| *name));
    }
    let top = all.into_iter().filter(|(n, _)| keep.contains(n)).map(|(n, v)| (n.to_string(), tenth(v.0), tenth(v.1), v.2)).collect();
    let mem = 100.0 - look.memory.free_pct as f64;
    Point { t, cpu: look.cpu.busy_pct, gpu: look.gpu.as_ref().map_or(0.0, |g| g.busy_pct), mem, heat, top }
}

struct Mean(Vec<(f64, u32)>);

impl Mean {
    fn new(n: usize) -> Mean {
        Mean(vec![(0.0, 0); n])
    }
    fn add(&mut self, at: usize, v: f64) {
        self.0[at] = (self.0[at].0 + v, self.0[at].1 + 1);
    }
    fn over(&self, counts: &[u32]) -> Vec<Option<f64>> {
        self.0.iter().zip(counts).map(|(v, n)| (*n > 0).then(|| tenth(v.0 / f64::from(*n)))).collect()
    }
    fn own(&self) -> Vec<Option<f64>> {
        self.over(&self.0.iter().map(|v| v.1).collect::<Vec<_>>())
    }
}

fn drawn(lines: impl Iterator<Item = Line>, from: u64, to: u64) -> Value {
    let step = ((to - from).div_ceil(BUCKETS)).max(PASS).next_multiple_of(PASS);
    let n = (to - from).div_ceil(step) as usize;
    let mut all: [Mean; 6] = std::array::from_fn(|_| Mean::new(n));
    let mut apps: HashMap<String, [Mean; 3]> = HashMap::new();
    let mut events: Vec<Event> = Vec::new();
    let mut last = 0;
    for line in lines {
        match line {
            Line::Event(e) if (from..=to).contains(&e.t) => events.push(e),
            Line::Point(p) if (from..to).contains(&p.t) => {
                let at = ((p.t - from) / step) as usize;
                let slipped = step == PASS && last >= from && p.t < last + PASS + PASS / 2 && at as u64 == (last - from) / step + 2;
                last = p.t;
                for at in at - usize::from(slipped)..=at {
                    let values = [Some(p.cpu), Some(p.gpu), Some(p.mem), p.heat.chip, p.heat.ssd, p.heat.battery];
                    all.iter_mut().zip(values).filter_map(|(m, v)| Some((m, v?))).for_each(|(m, v)| m.add(at, v));
                    for (name, cpu, gpu, mb) in &p.top {
                        let own = apps.entry(name.clone()).or_insert_with(|| std::array::from_fn(|_| Mean::new(n)));
                        own.iter_mut().zip([*cpu, *gpu, *mb as f64]).for_each(|(m, v)| m.add(at, v));
                    }
                }
            }
            _ => {}
        }
    }
    let over: HashSet<(u64, String)> =
        events.iter().filter(|e| e.kind == "microphone" && !e.detail.is_empty()).map(|e| (e.t, e.name.clone())).collect();
    events.retain(|e| e.kind != "microphone" || !e.detail.is_empty() || !over.contains(&(e.t, e.name.clone())));
    let counts: Vec<u32> = all[0].0.iter().map(|v| v.1).collect();
    let total = |m: &Mean| m.0.iter().map(|v| v.0).sum::<f64>();
    let mut apps: Vec<_> = apps.into_iter().collect();
    apps.sort_by(|a, b| total(&b.1[0]).total_cmp(&total(&a.1[0])).then(a.0.cmp(&b.0)));
    let apps: Vec<Value> = apps
        .iter()
        .take(12)
        .map(|(name, [cpu, gpu, mb])| json!({ "name": name, "cpu": cpu.over(&counts), "gpu": gpu.over(&counts), "mb": mb.own() }))
        .collect();
    let [cpu, gpu, mem, chip, ssd, battery] = all.each_ref().map(Mean::own);
    json!({ "from": from, "step": step, "cpu": cpu, "gpu": gpu, "mem": mem, "chip": chip, "ssd": ssd, "battery": battery, "apps": apps, "events": events })
}

const SERVICES: [(&str, &str); 14] = [
    ("SystemPolicyAllFiles", "Full Disk Access"),
    ("SystemPolicyDocumentsFolder", "the Documents folder"),
    ("SystemPolicyDownloadsFolder", "the Downloads folder"),
    ("SystemPolicyDesktopFolder", "the Desktop folder"),
    ("SystemPolicyAppData", "the data of other apps"),
    ("ScreenCapture", "screen recording"),
    ("Accessibility", "control of the Mac"),
    ("ListenEvent", "the keyboard"),
    ("Microphone", "the microphone"),
    ("Camera", "the camera"),
    ("AppleEvents", "control of another app"),
    ("AddressBook", "Contacts"),
    ("Calendar", "Calendar"),
    ("MediaLibrary", "Music"),
];

fn permission(row: &Value) -> Option<Event> {
    let service = row["service"].as_str()?.trim_start_matches("kTCCService");
    let client = row["client"].as_str()?;
    let answer = if row["auth_value"].as_u64()? >= 2 { "allowed" } else { "refused" };
    let what = SERVICES.iter().find(|s| s.0 == service).map_or(service, |s| s.1);
    let name = if client.starts_with('/') { program(Path::new(client)) } else { client.into() };
    Some(Event::new(row["last_modified"].as_u64()?, "permission", &name, format!("{answer}: {what}")))
}

fn permissions(from: u64, to: u64) -> Option<Vec<Event>> {
    let sql = format!("select service, client, auth_value, last_modified from access where last_modified between {from} and {to}");
    let ask = |db: PathBuf| -> Option<Vec<Event>> {
        File::open(&db).ok()?;
        let out = Command::new("/usr/bin/sqlite3")
            .args(["-readonly", "-json"])
            .arg(&db)
            .arg(&sql)
            .output()
            .ok()
            .filter(|o| o.status.success())?;
        let rows: Vec<Value> = if out.stdout.is_empty() { vec![] } else { serde_json::from_slice(&out.stdout).ok()? };
        Some(rows.iter().filter_map(permission).collect())
    };
    let db = "Library/Application Support/com.apple.TCC/TCC.db";
    let mut own = ask(home().join(db))?;
    own.extend(ask(Path::new("/").join(db)).unwrap_or_default());
    Some(own)
}

fn cleans(cache: &Path) -> Vec<Event> {
    let rows = File::open(cache.join("ops.log")).ok().map(|f| BufReader::new(f).lines().map_while(Result::ok));
    let row = |l: String| {
        let r: Value = serde_json::from_str(&l).ok()?;
        let kb = r["kb"].as_u64().filter(|kb| *kb > 0)?;
        Some(Event::new(r["ts"].as_u64()?, "clean", r["title"].as_str()?, format!("{} freed", crate::hogs::size(kb))))
    };
    rows.into_iter().flatten().filter_map(row).collect()
}

pub fn show(cache: &Path, from: u64, to: u64) -> Value {
    let files = days(&folder());
    let lines = files.iter().filter(|(day, _)| *day >= from / DAY).flat_map(|(_, f)| read(f));
    let asked = permissions(from, to);
    let mut v = drawn(lines.chain(cleans(cache).into_iter().chain(asked.iter().flatten().cloned()).map(Line::Event)), from, to);
    v["permissions"] = json!(asked.is_some());
    v["first"] = json!(files.first().and_then(|(_, f)| read(f).find_map(|l| if let Line::Point(p) = l { Some(p.t) } else { None })));
    if let Some(events) = v["events"].as_array_mut() {
        events.sort_by_key(|e| std::cmp::Reverse(e["t"].as_u64()));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hogs::Stop;

    fn group(id: &str, name: &str, kind: Kind, since: u64) -> Group {
        let (advice, pids, parts) = (None, vec![], vec![]);
        Group {
            id: id.into(),
            name: name.into(),
            kind,
            footprint_kb: 0,
            resident_kb: 0,
            cpu_pct: 0.0,
            gpu_pct: 0.0,
            procs: 1,
            pids,
            since,
            advice,
            stop: Stop::None,
            parts,
        }
    }

    fn recorder(last: u64) -> Recorder {
        Recorder { dir: PathBuf::new(), thermometer: Thermometer::new(), running: None, last, listening: HashMap::new() }
    }

    fn told(events: Vec<Event>) -> Vec<(u64, String, String)> {
        events.into_iter().map(|e| (e.t, e.kind, e.name)).collect()
    }

    #[test]
    fn only_what_started_or_ended_since_the_last_look_is_told() {
        let mut r = recorder(1000);
        let first = [group("a", "Old", Kind::App, 400), group("b", "New", Kind::App, 1030), group("s", "macOS", Kind::System, 1040)];
        assert_eq!(told(r.changes(1060, &first, 300)), [(1030, "start".into(), "New".into())]);
        r.last = 1060;
        let next = [group("b", "New", Kind::App, 1030), group("c", "Claude Code: x", Kind::Agent, 1100)];
        assert_eq!(
            told(r.changes(1120, &next, 300)),
            [(1100, "start".into(), "Claude Code: x".into()), (1120, "end".into(), "Old".into())]
        );
    }

    #[test]
    fn a_first_run_tells_nothing_and_a_restart_of_the_mac_is_told() {
        let apps = [group("a", "Old", Kind::App, 400)];
        assert_eq!(told(recorder(0).changes(1060, &apps, 300)), []);
        assert_eq!(
            told(recorder(200).changes(1060, &apps, 300)),
            [(300, "boot".into(), "The Mac started".into()), (400, "start".into(), "Old".into())]
        );
    }

    fn at(t: u64, cpu: f64, top: Vec<(String, f64, f64, u64)>) -> Line {
        Line::Point(Point { t, cpu, gpu: 1.0, mem: 50.0, heat: Heat { chip: Some(60.0), ..Heat::default() }, top })
    }

    #[test]
    fn a_long_range_is_averaged_and_time_without_the_mac_stays_empty() {
        let hours = 40 * 3600;
        let app = |cpu| vec![("Chrome".to_string(), cpu, 0.0, 100)];
        let v = drawn([at(0, 10.0, app(6.0)), at(60, 30.0, vec![]), at(hours - 1, 5.0, app(1.0))].into_iter(), 0, hours);
        assert_eq!(v["step"], 300);
        assert_eq!((v["cpu"][0].as_f64(), v["cpu"][1].is_null(), v["cpu"][479].as_f64()), (Some(20.0), true, Some(5.0)));
        assert_eq!((v["apps"][0]["cpu"][0].as_f64(), v["apps"][0]["mb"][0].as_f64()), (Some(3.0), Some(100.0)));
        assert_eq!((v["chip"][0].as_f64(), v["ssd"][0].is_null()), (Some(60.0), true));
    }

    #[test]
    fn a_minute_that_took_a_little_longer_leaves_no_gap_but_sleep_does() {
        let v = drawn([at(59, 10.0, vec![]), at(120, 30.0, vec![]), at(240, 5.0, vec![])].into_iter(), 0, 3600);
        assert_eq!(v["cpu"].as_array().unwrap()[..5], [json!(10.0), json!(30.0), json!(30.0), Value::Null, json!(5.0)]);
    }

    #[test]
    fn a_microphone_in_use_is_shown_at_once_and_only_once() {
        let mic = |t, long: &str| Line::Event(Event::new(t, "microphone", "Zoom", long.into()));
        let v = drawn([mic(5, ""), mic(5, "for 9 minutes"), mic(700, "")].into_iter(), 0, 3600);
        let shown: Vec<_> = v["events"].as_array().unwrap().iter().map(|e| (e["t"].as_u64().unwrap(), e["detail"].as_str())).collect();
        assert_eq!(shown, [(5, Some("for 9 minutes")), (700, None)]);
    }

    #[test]
    fn lines_survive_being_written_and_read() {
        let lines = [at(7, 1.5, vec![("A b".into(), 1.0, 2.0, 3)]), Line::Event(Event::new(8, "start", "X", String::new()))];
        let back: Vec<Line> = lines.iter().map(|l| serde_json::from_str(&serde_json::to_string(l).unwrap()).unwrap()).collect();
        assert!(matches!(&back[0], Line::Point(p) if p.t == 7 && p.heat.chip == Some(60.0) && p.heat.ssd.is_none() && p.top[0].3 == 3));
        assert!(matches!(&back[1], Line::Event(e) if e.kind == "start"));
    }

    #[test]
    fn a_permission_row_reads_as_a_sentence() {
        let row =
            json!({ "service": "kTCCServiceScreenCapture", "client": "com.tinyspeck.slackmacgap", "auth_value": 2, "last_modified": 9 });
        assert_eq!(permission(&row), Some(Event::new(9, "permission", "com.tinyspeck.slackmacgap", "allowed: screen recording".into())));
        let row = json!({ "service": "kTCCServiceNew", "client": "/Applications/Zoom.app/Contents/MacOS/zoom", "auth_value": 0, "last_modified": 9 });
        assert_eq!(permission(&row), Some(Event::new(9, "permission", "Zoom", "refused: New".into())));
    }
}

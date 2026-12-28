use crate::ask::clean;
use crate::gpu::{self, Gpu};
use crate::live::{self, Proc};
use crate::sample::{self, Cpu, Memory, Ticks, Usage, tenth};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    App,
    Agent,
    Server,
    System,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stop {
    Quit,
    Terminate,
    None,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Part {
    pub name: String,
    pub footprint_kb: u64,
    pub resident_kb: u64,
    pub cpu_pct: f64,
    pub gpu_pct: f64,
    pub procs: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub footprint_kb: u64,
    pub resident_kb: u64,
    pub cpu_pct: f64,
    pub gpu_pct: f64,
    pub procs: usize,
    pub pids: Vec<i32>,
    pub since: u64,
    pub advice: Option<String>,
    pub stop: Stop,
    pub parts: Vec<Part>,
}

struct Row {
    proc: Proc,
    responsible: i32,
    used: Usage,
    cpu_pct: f64,
    gpu_pct: f64,
}

const SYSTEM: &str = if cfg!(target_os = "macos") { "macOS and security software" } else { "System" };
const GB: u64 = 1 << 20;
const T3: &str = "T3 Code";

pub fn size(kb: u64) -> String {
    if kb < GB / 10 { format!("{} MB", kb >> 10) } else { format!("{:.1} GB", (kb * 10 / GB) as f64 / 10.0) }
}

fn base(path: &[u8]) -> &str {
    std::str::from_utf8(path.rsplit(|&b| b == b'/').next().unwrap_or(path)).unwrap_or("")
}

fn exe(p: &Proc) -> &str {
    p.exe.file_name().and_then(|n| n.to_str()).unwrap_or("")
}

fn arg(p: &Proc, n: usize) -> &str {
    p.args.get(n).map_or("", |a| base(a))
}

fn app(p: &Proc) -> Option<&str> {
    if system(p) { None } else { p.exe.iter().find_map(|c| c.to_str()?.strip_suffix(".app")) }
}

fn system(p: &Proc) -> bool {
    let path = p.exe.to_string_lossy();
    let dirs = [
        "/System/",
        "/usr/libexec/",
        "/usr/sbin/",
        "/usr/bin/",
        "/sbin/",
        "/Library/Apple/",
        "/Library/SystemExtensions/",
        "/Library/Application Support/Mosyle/",
    ];
    dirs.iter().any(|d| path.starts_with(d)) && (!path.contains("/Applications/") || path.contains(".appex/"))
}

fn runtime(p: &Proc) -> bool {
    let e = exe(p);
    ["node", "bun", "deno", "uv", "ruby", "java", "php"].contains(&e) || e.to_ascii_lowercase().starts_with("python")
}

fn shell(p: &Proc) -> bool {
    ["zsh", "bash", "fish"].contains(&exe(p))
}

fn agent(p: &Proc) -> Option<&'static str> {
    let script = if runtime(p) { arg(p, 1) } else { "" };
    [exe(p), arg(p, 0), script].iter().find_map(|n| match *n {
        "claude" => Some("Claude Code"),
        "omp" => Some("omp"),
        "codex" => Some("Codex"),
        _ => None,
    })
}

fn script(p: &Proc) -> Option<String> {
    let args: Vec<&str> = p.args.iter().map(|a| std::str::from_utf8(a).unwrap_or("")).collect();
    let first = args.first()?;
    let name = if let Some(package) = first.strip_prefix("npm exec ") {
        let package = package.split(' ').next()?;
        package.rfind('@').filter(|&i| i > 0).map_or(package, |i| &package[..i])
    } else {
        let file = |a: &str| [".js", ".mjs", ".cjs", ".ts", ".py"].iter().any(|e| a.ends_with(e));
        let named = |w: &&[&str]| w[0] == *first || w[0] == "-m" || file(w[1]);
        let path = args.windows(2).filter(|w| !w[1].starts_with('-')).find(named)?[1];
        match path.rsplit_once("node_modules/").map(|(_, p)| p.trim_start_matches(".bin/")) {
            Some(p) => p.match_indices('/').nth(usize::from(p.starts_with('@'))).map_or(p, |(i, _)| &p[..i]),
            None => base(path.as_bytes()),
        }
    };
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"@/._-".contains(&b);
    ((1..=48).contains(&name.len()) && !name.starts_with('-') && name.bytes().all(plain)).then(|| name.into())
}

fn label(p: &Proc) -> String {
    let name = exe(p);
    let known = agent(p).map(String::from);
    let script = if runtime(p) && name != "uv" { script(p) } else { None };
    clean(&known.or(script).unwrap_or_else(|| if name.is_empty() { "unknown".into() } else { known_as(name).into() }))
}

fn known_as(name: &str) -> &str {
    match name {
        "mds" | "mds_stores" | "mdworker" | "mdworker_shared" | "mdbulkimport" | "corespotlightd" => "Spotlight, which indexes files",
        "WindowServer" => "WindowServer, which draws the screen",
        n if n.starts_with("com.mosyle.") => "Mosyle security",
        n => n,
    }
}

fn slug(name: &str) -> String {
    let dashed: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    dashed.split('-').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("-")
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum Owner<'a> {
    App(&'a str),
    Agent(i32),
    Server(i32),
    Other(&'a str),
    System,
}

struct Table<'a> {
    rows: &'a [Row],
    at: HashMap<i32, usize>,
}

impl<'a> Table<'a> {
    fn get(&self, pid: i32) -> Option<&'a Row> {
        self.at.get(&pid).map(|&i| &self.rows[i])
    }

    fn line(&self, r: &'a Row) -> impl Iterator<Item = &'a Row> {
        std::iter::successors(Some(r), |r| self.get(r.proc.ppid)).take(64)
    }

    fn owner(&self, r: &'a Row) -> Owner<'a> {
        if let Some(root) = self.line(r).filter(|r| agent(&r.proc).is_some()).last() {
            return Owner::Agent(root.proc.pid);
        }
        if let Some(name) = app(&r.proc) {
            return Owner::App(name);
        }
        let host = self.get(r.responsible).and_then(|h| app(&h.proc));
        let started_by_hand = |r: &&Row| {
            runtime(&r.proc)
                && match self.get(r.proc.ppid) {
                    Some(parent) => shell(&parent.proc),
                    None => host.is_none_or(|h| h.starts_with(T3)),
                }
        };
        if let Some(root) = self.line(r).take_while(|r| app(&r.proc).is_none()).filter(started_by_hand).last() {
            return Owner::Server(root.proc.pid);
        }
        if let Some(name) = host.or_else(|| self.line(r).find_map(|r| app(&r.proc))) {
            return Owner::App(name);
        }
        if system(&r.proc) {
            return Owner::System;
        }
        let top = self.line(r).take_while(|r| !system(&r.proc)).last().unwrap_or(r);
        Owner::Other(exe(&top.proc))
    }

    fn children(&self, of: i32, pids: &[i32]) -> Vec<Vec<&'a Row>> {
        let tops = pids.iter().filter_map(|&p| self.get(p)).filter(|r| r.proc.ppid == of && !shell(&r.proc));
        tops.map(|t| pids.iter().filter_map(|&p| self.get(p)).filter(|r| self.line(r).any(|a| a.proc.pid == t.proc.pid)).collect())
            .collect()
    }
}

fn advice(t: &Table, owner: Owner, pids: &[i32], kb: u64, own: bool) -> Option<String> {
    let gives = size(kb);
    match owner {
        Owner::Agent(_) if own => Some("diskwiz runs inside this session, so it will not stop it.".into()),
        Owner::Agent(root) => {
            let mcp = |c: &Vec<&Row>| c.iter().any(|r| r.proc.args.iter().any(|a| a.windows(3).any(|w| w == b"mcp")));
            let servers: Vec<_> = t.children(root, pids).into_iter().filter(mcp).collect();
            let used = servers.iter().flatten().map(|r| r.used.footprint >> 10).sum();
            let s = if servers.len() == 1 { " uses" } else { "s use" };
            Some(match servers.len() {
                0 => format!("Closing this session gives back {gives}."),
                n => format!("{n} MCP server{s} {} of it; closing this session gives back {gives}.", size(used)),
            })
        }
        Owner::App(n) if n.starts_with(T3) => Some("It hosts your agent sessions, so diskwiz will not stop it.".into()),
        Owner::App("OrbStack") => Some(format!("Quitting it stops every container and gives back {gives}.")),
        Owner::App(_) if kb >= GB => Some(format!("Quitting it gives back {gives} from {} processes.", pids.len())),
        Owner::Server(root) if t.get(root).is_some_and(|r| r.proc.ppid == 1) => {
            Some(format!("Stopping it gives back {gives}, unless a login item starts it again."))
        }
        Owner::Server(_) => Some(format!("Stopping it gives back {gives}.")),
        Owner::System => Some("They belong to the Mac, so diskwiz does not stop them.".into()),
        _ => None,
    }
}

fn group(rows: &[Row], own: &HashSet<i32>, cwd: &dyn Fn(i32) -> PathBuf) -> Vec<Group> {
    let t = Table { rows, at: rows.iter().enumerate().map(|(i, r)| (r.proc.pid, i)).collect() };
    let mut owners: HashMap<Owner, Vec<&Row>> = HashMap::new();
    for r in rows {
        owners.entry(t.owner(r)).or_default().push(r);
    }
    let folder = |pid| cwd(pid).file_name().map(|f| f.to_string_lossy().into_owned());
    let mut out: Vec<Group> = owners
        .into_iter()
        .map(|(owner, mut members)| {
            members.sort_by_key(|r| (r.proc.start, r.proc.pid));
            let pids: Vec<i32> = members.iter().map(|r| r.proc.pid).collect();
            let mine = pids.iter().any(|p| own.contains(p));
            let top = |pid| &t.get(pid).unwrap_or(members[0]).proc;
            let unique = |kind: &str, pid| format!("{kind}-{pid}-{:04x}", top(pid).start & 0xffff);
            let (id, name, kind, stop) = match owner {
                Owner::App(n) => {
                    let quits = !n.starts_with(T3) && main_process(members.iter().map(|r| &r.proc)).is_some();
                    let name = if n == "OrbStack" { "OrbStack (Docker)" } else { n };
                    (format!("app-{}", slug(n)), name.into(), Kind::App, if quits { Stop::Quit } else { Stop::None })
                }
                Owner::Agent(pid) => {
                    let tool = agent(top(pid)).unwrap_or_default();
                    let name = folder(pid).map_or(tool.into(), |f| format!("{tool}: {f}"));
                    (unique(&slug(tool), pid), name, Kind::Agent, Stop::Terminate)
                }
                Owner::Server(pid) => {
                    let name = label(top(pid));
                    let name = folder(pid).map_or(name.clone(), |f| format!("{name} in {f}"));
                    (unique("server", pid), name, Kind::Server, Stop::Terminate)
                }
                Owner::Other(n) => (format!("other-{}", slug(n)), n.into(), Kind::Other, Stop::None),
                Owner::System => ("system".into(), SYSTEM.into(), Kind::System, Stop::None),
            };
            let footprint_kb = members.iter().map(|r| r.used.footprint >> 10).sum();
            let mut parts: BTreeMap<String, Vec<&Row>> = BTreeMap::new();
            for r in &members {
                parts.entry(label(&r.proc)).or_default().push(r);
            }
            let resident_kb = |rows: &[&Row]| rows.iter().map(|r| r.used.resident >> 10).sum();
            let gpu_pct = |rows: &[&Row]| tenth(rows.iter().map(|r| r.gpu_pct).sum());
            let part = |(name, rows): (String, Vec<&Row>)| Part {
                name,
                footprint_kb: rows.iter().map(|r| r.used.footprint >> 10).sum(),
                resident_kb: resident_kb(&rows),
                cpu_pct: tenth(rows.iter().map(|r| r.cpu_pct).sum()),
                gpu_pct: gpu_pct(&rows),
                procs: rows.len(),
            };
            let mut parts: Vec<Part> = parts.into_iter().map(part).collect();
            parts.sort_by_key(|p| std::cmp::Reverse(p.footprint_kb));
            Group {
                id,
                name: clean(&name),
                kind,
                footprint_kb,
                resident_kb: resident_kb(&members),
                cpu_pct: 0.0,
                gpu_pct: gpu_pct(&members),
                procs: pids.len(),
                since: members[0].proc.start,
                advice: advice(&t, owner, &pids, footprint_kb, mine),
                stop: if mine { Stop::None } else { stop },
                pids,
                parts,
            }
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.footprint_kb));
    out
}

impl Group {
    fn take(&mut self, more: impl Iterator<Item = Part>) {
        for p in more {
            (self.procs, self.resident_kb, self.gpu_pct) =
                (self.procs + p.procs, self.resident_kb + p.resident_kb, tenth(self.gpu_pct + p.gpu_pct));
            match self.parts.iter_mut().find(|own| own.name == p.name) {
                Some(own) => {
                    (own.procs, own.resident_kb) = (own.procs + p.procs, own.resident_kb + p.resident_kb);
                    (own.cpu_pct, own.gpu_pct) = (tenth(own.cpu_pct + p.cpu_pct), tenth(own.gpu_pct + p.gpu_pct));
                }
                None => self.parts.push(Part { cpu_pct: tenth(p.cpu_pct), gpu_pct: tenth(p.gpu_pct), ..p }),
            }
        }
    }
}

#[derive(Clone)]
struct Spent {
    start: u64,
    parent: i32,
    ns: u64,
    id: String,
}

type Spending = HashMap<i32, Spent>;

fn spent(before: &Spending, now: &Spending) -> HashMap<String, u64> {
    let lives = |pid: i32| now.get(&pid).zip(before.get(&pid)).is_some_and(|(n, b)| n.start == b.start);
    let mut known: HashMap<i32, u64> = HashMap::new();
    for (&pid, p) in before {
        let heir = if lives(pid) {
            Some(pid)
        } else {
            std::iter::successors(Some(p.parent), |pid| Some(before.get(pid)?.parent)).take(64).find(|&p| lives(p))
        };
        if let Some(heir) = heir {
            *known.entry(heir).or_default() += p.ns;
        }
    }
    let mut out: HashMap<String, u64> = HashMap::new();
    for (pid, p) in now {
        *out.entry(p.id.clone()).or_default() += p.ns.saturating_sub(known.get(pid).copied().unwrap_or(0));
    }
    out
}

fn keep_unreaped(before: &Spending, now: &mut Spending, pids: &[i32], readable: &HashSet<i32>) {
    for pid in pids.iter().filter(|p| !readable.contains(p)) {
        if let Some(p) = before.get(pid) {
            now.insert(*pid, p.clone());
        }
    }
}

#[derive(Serialize)]
pub struct Look {
    pub at: f64,
    pub memory: Memory,
    pub cpu: Cpu,
    pub gpu: Option<Gpu>,
    pub groups: Vec<Group>,
}

struct Before {
    at: Instant,
    ticks: Ticks,
    cpu: Spending,
    own: HashMap<i32, (u64, u64)>,
    gpu: gpu::Spending,
    closed: HashMap<i32, u64>,
}

#[derive(Default)]
pub struct Meter(Option<Before>);

impl Meter {
    pub fn look(&mut self) -> Look {
        let (at, ticks, gpu) = (Instant::now(), sample::ticks(), gpu::spending());
        let pids = live::pids().unwrap_or_default();
        let mut rows: Vec<Row> = pids
            .iter()
            .filter_map(|&pid| {
                Some(Row { used: sample::usage(pid)?, responsible: responsible(pid), proc: live::proc(pid)?, cpu_pct: 0.0, gpu_pct: 0.0 })
            })
            .collect();
        let readable: HashSet<i32> = rows.iter().map(|r| r.proc.pid).collect();
        let mut closed = sample::everyone();
        closed.retain(|p| !readable.contains(&p.pid));
        let mut chip = gpu::look();
        let mut hidden: HashMap<&str, Part> = HashMap::new();
        for p in &closed {
            let name = known_as(base(p.exe.as_bytes()));
            let part = hidden.entry(name).or_insert_with(|| Part { name: name.into(), ..Part::default() });
            (part.procs, part.resident_kb) = (part.procs + 1, part.resident_kb + p.resident_kb);
        }
        if let Some(b) = &self.0 {
            let share = |ns: u64| 100.0 * ns as f64 / (at - b.at).as_nanos() as f64;
            let mut drawn = gpu::spent(&b.gpu, &gpu);
            if let Some(chip) = &mut chip {
                chip.busy_pct = gpu::busy_pct(&drawn, at - b.at);
            }
            for r in &mut rows {
                let own = b.own.get(&r.proc.pid).filter(|o| o.0 == r.proc.start).map_or(0, |o| o.1);
                r.cpu_pct = share(r.used.own_cpu_ns.saturating_sub(own));
                r.gpu_pct = share(drawn.remove(&r.proc.pid).unwrap_or(0));
            }
            for p in &closed {
                let part = hidden.get_mut(known_as(base(p.exe.as_bytes()))).expect("made above");
                part.cpu_pct += share(p.cpu_ns.saturating_sub(b.closed.get(&p.pid).copied().unwrap_or(0)));
                part.gpu_pct += share(drawn.remove(&p.pid).unwrap_or(0));
            }
        }
        let me = std::process::id() as i32;
        let own = std::iter::successors(Some(me), |&p| Some(live::proc(p)?.ppid)).take(64).collect();
        let mut groups = group(&rows, &own, &live::cwd);
        let ids: HashMap<i32, &str> = groups.iter().flat_map(|g| g.pids.iter().map(|&p| (p, g.id.as_str()))).collect();
        let mut now: Spending = rows
            .iter()
            .map(|r| (r.proc.pid, Spent { start: r.proc.start, parent: r.proc.ppid, ns: r.used.cpu_ns, id: ids[&r.proc.pid].into() }))
            .collect();
        now.extend(closed.iter().map(|p| (p.pid, Spent { start: 0, parent: p.ppid, ns: p.cpu_ns, id: String::new() })));
        if let Some(b) = &self.0 {
            keep_unreaped(&b.cpu, &mut now, &pids, &readable);
        }
        let mut cpu = Cpu { busy_pct: 0.0, cores: sample::cores() };
        if let Some(b) = &self.0 {
            let (spent, ns) = (spent(&b.cpu, &now), (at - b.at).as_nanos() as f64);
            cpu.busy_pct = ticks.busy_pct(b.ticks);
            let mut others = cpu.busy_pct * cpu.cores as f64;
            for g in groups.iter_mut().filter(|g| g.kind != Kind::System) {
                g.cpu_pct = tenth(100.0 * spent.get(&g.id).copied().unwrap_or(0) as f64 / ns);
                others -= g.cpu_pct;
            }
            if let Some(g) = groups.iter_mut().find(|g| g.kind == Kind::System) {
                g.cpu_pct = tenth(others.max(0.0));
            }
        }
        if let Some(g) = groups.iter_mut().find(|g| g.kind == Kind::System) {
            g.take(hidden.into_values());
        }
        let own = rows.iter().map(|r| (r.proc.pid, (r.proc.start, r.used.own_cpu_ns))).collect();
        let closed = closed.into_iter().map(|p| (p.pid, p.cpu_ns)).collect();
        self.0 = Some(Before { at, ticks, cpu: now, own, gpu, closed });
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        Look { at, memory: sample::memory(), cpu, gpu: chip, groups }
    }
}

pub fn look(over: Duration) -> Look {
    let mut meter = Meter::default();
    meter.look();
    std::thread::sleep(over);
    meter.look()
}

#[cfg(target_os = "macos")]
fn responsible(pid: i32) -> i32 {
    use std::sync::OnceLock;
    type Lookup = unsafe extern "C" fn(i32) -> i32;
    static LOOKUP: OnceLock<Option<Lookup>> = OnceLock::new();
    let lookup = LOOKUP.get_or_init(|| unsafe {
        let f = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr());
        (!f.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Lookup>(f))
    });
    lookup.map_or(pid, |f| unsafe { f(pid) })
}

#[cfg(not(target_os = "macos"))]
fn responsible(pid: i32) -> i32 {
    pid
}

fn end(pid: i32, start: u64, how: Stop) -> bool {
    live::proc(pid).is_some_and(|p| p.start == start)
        && match how {
            Stop::None => false,
            Stop::Terminate => unsafe { libc::kill(pid, libc::SIGTERM) == 0 },
            Stop::Quit => ask_to_quit(pid),
        }
}

fn ask_to_quit(pid: i32) -> bool {
    let script = format!("ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationWithProcessIdentifier({pid}).terminate");
    let out = std::process::Command::new("/usr/bin/osascript").args(["-l", "JavaScript", "-e", &script]).output();
    out.is_ok_and(|o| o.stdout.starts_with(b"true"))
}

pub fn stop(id: &str, apply: bool) -> Result<Value, String> {
    let group = Meter::default().look().groups.into_iter().find(|g| g.id == id).ok_or("no such group is running")?;
    let procs: Vec<Proc> = group.pids.iter().filter_map(|&p| live::proc(p)).collect();
    let mut targets: Vec<(i32, u64)> = procs.iter().map(|p| (p.pid, p.start)).collect();
    match group.stop {
        Stop::None => return Err(format!("diskwiz never stops {}", group.name)),
        Stop::Terminate => {}
        Stop::Quit => {
            let main = main_process(procs.iter()).ok_or(format!("{} has no main process to quit", group.name))?;
            targets.retain(|t| t.0 == main);
        }
    }
    if apply {
        targets.retain(|&(pid, start)| end(pid, start, group.stop));
        if targets.is_empty() {
            return Err(format!("{} did not take the request, it still runs", group.name));
        }
    }
    let pids: Vec<i32> = targets.into_iter().map(|t| t.0).collect();
    Ok(
        json!({ "id": group.id, "name": group.name, "stop": group.stop, "applied": apply, "pids": pids, "footprint_kb": group.footprint_kb }),
    )
}

fn main_process<'a>(procs: impl Iterator<Item = &'a Proc>) -> Option<i32> {
    let nested = |p: &Proc, e: &str| p.exe.iter().filter(|c| Path::new(c).extension().is_some_and(|x| x == e)).count();
    let program = |p: &&Proc| p.exe.parent().is_some_and(|d| d.ends_with("Contents/MacOS")) && nested(p, "appex") + nested(p, "xpc") == 0;
    procs.filter(program).min_by_key(|p| (nested(p, "app"), p.start)).map(|p| p.pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T3: &str = "/Applications/T3 Code (Beta).app/Contents/MacOS/T3 Code (Beta)";
    const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    const HELPER: &str = "/Applications/Google Chrome.app/Contents/Frameworks/F.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)";
    const OBSIDIAN: &str = "/private/var/folders/8c/x/T/AppTranslocation/B9D2/d/Obsidian.app/Contents/MacOS/Obsidian";
    const CLAUDE: &str = "/Users/me/.local/share/claude/versions/2.1.356";
    const NODE: &str = "/Users/me/.local/bin/node";

    fn row(pid: i32, ppid: i32, responsible: i32, exe: &str, args: &str) -> Row {
        let args = args.split(if args.starts_with("npm exec") { '\n' } else { ' ' }).map(|a| a.as_bytes().to_vec()).collect();
        let proc = Proc { pid, ppid, start: 1000 + pid as u64, exe: exe.into(), args };
        Row {
            proc,
            responsible,
            used: Usage { footprint: 100 << 20, resident: 50 << 20, cpu_ns: 0, own_cpu_ns: 0 },
            cpu_pct: 1.5,
            gpu_pct: 0.5,
        }
    }

    fn table() -> Vec<Row> {
        vec![
            row(10, 1, 10, CHROME, ""),
            row(11, 10, 10, HELPER, ""),
            row(12, 10, 10, HELPER, ""),
            row(13, 1, 10, "/System/Library/Frameworks/Metal.framework/XPCServices/MTL.xpc/Contents/MacOS/MTL", ""),
            row(20, 1, 20, T3, ""),
            row(21, 20, 20, T3, ""),
            row(30, 21, 20, CLAUDE, "claude --output-format json --token s3cret"),
            row(31, 30, 20, NODE, "npm exec @acme/mail-mcp@1.2 --api-key s3cret"),
            row(32, 31, 20, NODE, "node --api-key s3cret /x/node_modules/@acme/mail-mcp/dist/index.js"),
            row(33, 30, 20, "/bin/zsh", "/bin/zsh -c grep mcp"),
            row(34, 33, 20, CLAUDE, "claude -p hi"),
            row(40, 21, 20, "/bin/zsh", "-zsh"),
            row(41, 40, 20, NODE, "node /Users/me/shop/node_modules/.bin/vite"),
            row(42, 1, 20, "/x/.venv/bin/python3.13", "python -m uvicorn app:app --key s3cret"),
            row(50, 1, 50, OBSIDIAN, ""),
            row(60, 1, 60, "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder", ""),
            row(61, 1, 61, "/usr/libexec/secd", ""),
            row(62, 1, 62, "/System/Applications/Stocks.app/Contents/PlugIns/W.appex/Contents/MacOS/W", ""),
            row(63, 1, 63, "/System/Volumes/Preboot/Cryptexes/App/System/Applications/Safari.app/Contents/MacOS/Safari", ""),
            row(64, 1, 64, "/Applications/Cloud.app/Contents/PlugIns/F.appex/Contents/MacOS/F", ""),
            row(70, 1, 70, "/Applications/OrbStack.app/Contents/Frameworks/OrbStack Helper.app/Contents/MacOS/OrbStack Helper", ""),
            row(79, 1, 79, "/Applications/Raycast.app/Contents/MacOS/Raycast", ""),
            row(80, 79, 79, "/Users/me/Library/Application Support/raycast/node", "node /x/backend.js"),
            row(90, 1, 90, "/opt/homebrew/bin/postgres", "postgres -D /x"),
        ]
    }

    fn grouped(own: &[i32]) -> HashMap<String, Group> {
        let own = own.iter().copied().collect();
        let folder = |pid| PathBuf::from(if pid == 41 { "/Users/me/shop" } else { "/Users/me/repos/game\u{202e}" });
        group(&table(), &own, &folder).into_iter().map(|g| (g.name.clone(), g)).collect()
    }

    #[test]
    fn helpers_belong_to_their_app_and_sessions_win_over_the_app_that_hosts_them() {
        let g = grouped(&[]);
        let pids = |n: &str| g.get(n).unwrap_or_else(|| panic!("{n} missing in {:?}", g.keys())).pids.clone();
        assert_eq!(pids("Google Chrome"), [10, 11, 12, 13]);
        assert_eq!(pids("T3 Code (Beta)"), [20, 21, 40]);
        assert_eq!(pids("Claude Code: game\u{fffd}"), [30, 31, 32, 33, 34]);
        assert_eq!(pids("vite in shop"), [41]);
        assert_eq!(pids("Obsidian"), [50]);
        assert_eq!(pids("OrbStack (Docker)"), [70]);
        assert_eq!(pids("Raycast"), [79, 80]);
        assert_eq!(pids(SYSTEM), [60, 61, 62]);
        assert_eq!(pids("uvicorn in game\u{fffd}"), [42], "T3 did not write it, and cannot be stopped");
        assert_eq!(pids("postgres"), [90]);
        assert_eq!(g["Google Chrome"].footprint_kb, 400 << 10);
        assert_eq!(g["Google Chrome"].id, "app-google-chrome");
        assert_eq!(g.values().map(|g| g.procs).sum::<usize>(), table().len(), "every process is in one group");
    }

    #[test]
    fn only_what_is_safe_to_stop_can_be_stopped() {
        let g = grouped(&[]);
        let stop = |n: &str| (g[n].kind, g[n].stop);
        assert_eq!(stop("Google Chrome"), (Kind::App, Stop::Quit));
        assert_eq!(stop("Claude Code: game\u{fffd}"), (Kind::Agent, Stop::Terminate));
        assert_eq!(stop("vite in shop"), (Kind::Server, Stop::Terminate));
        assert_eq!(stop("T3 Code (Beta)"), (Kind::App, Stop::None));
        assert_eq!(stop(SYSTEM), (Kind::System, Stop::None));
        assert_eq!(stop("Safari"), (Kind::App, Stop::Quit));
        assert_eq!(stop("OrbStack (Docker)"), (Kind::App, Stop::Quit));
        assert_eq!(stop("Cloud"), (Kind::App, Stop::None), "only an extension runs");
        assert_eq!(stop("postgres"), (Kind::Other, Stop::None));
        assert_eq!(grouped(&[34, 30])["Claude Code: game\u{fffd}"].stop, Stop::None, "the session diskwiz runs in");
    }

    #[test]
    fn advice_counts_servers_and_nothing_prints_an_argument() {
        let g = &grouped(&[])["Claude Code: game\u{fffd}"];
        assert_eq!(g.advice.as_deref(), Some("1 MCP server uses 0.1 GB of it; closing this session gives back 0.4 GB."));
        assert!(g.parts.iter().any(|p| p.name == "@acme/mail-mcp" && p.procs == 2), "{:?}", g.parts);
        assert!(!serde_json::to_string(g).unwrap().contains("s3cret"));
    }

    #[test]
    fn cpu_follows_a_process_into_its_parent_when_it_ends() {
        let at = |pid, parent, ns, id: &str| (pid, Spent { start: pid as u64, parent, ns, id: id.into() });
        let before = HashMap::from([
            at(10, 1, 5, "t3"),
            at(20, 10, 900, "claude"),
            at(21, 20, 400, "claude"),
            at(30, 1, 7, "x"),
            at(31, 1, 800, "x"),
        ]);
        let now = HashMap::from([at(10, 1, 5 + 900 + 400 + 50, "t3"), at(30, 1, 9, "x"), at(40, 10, 30, "t3")]);
        let spent = spent(&before, &now);
        assert_eq!(spent["t3"], 50 + 30, "only what was used since the last look, not a whole session");
        assert_eq!(spent["x"], 2, "launchd takes in an orphan, so nobody here pays for it");
    }

    #[test]
    fn a_closed_terminal_tab_is_not_charged_again_through_a_login_nobody_may_read() {
        let p = |start, parent, ns, id: &str| Spent { start, parent, ns, id: id.into() };
        let before = HashMap::from([(10, p(9, 1, 5, "terminal")), (11, p(0, 10, 0, "")), (12, p(9, 11, 3_600, "terminal"))]);
        let now = HashMap::from([(10, p(9, 1, 5 + 3_600 + 7, "terminal"))]);
        assert_eq!(spent(&before, &now)["terminal"], 7);
    }

    #[test]
    fn an_ended_process_its_parent_has_not_asked_about_is_counted_once() {
        let p = |parent, ns| Spent { start: 9, parent, ns, id: "a".into() };
        let first = HashMap::from([(10, p(1, 5)), (11, p(10, 600))]);
        let mut second = HashMap::from([(10, p(1, 5))]);
        keep_unreaped(&first, &mut second, &[10, 11], &HashSet::from([10]));
        assert_eq!(spent(&first, &second)["a"], 0);
        assert_eq!(spent(&second, &HashMap::from([(10, p(1, 5 + 600 + 3))]))["a"], 3);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn stop_ends_a_server_started_here_and_only_when_applied() {
        use std::os::unix::process::ExitStatusExt;
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as i32;
        let start = live::proc(pid).unwrap().start;
        assert!(!end(pid, start + 1, Stop::Terminate), "another process that got the same pid");
        assert!(child.try_wait().unwrap().is_none());
        assert!(!end(pid, start, Stop::Quit), "a program without a window cannot be asked");
        assert!(end(pid, start, Stop::Terminate));
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert!(stop("system", true).is_err());
        assert!(stop("no-such-group", true).is_err());
    }
}

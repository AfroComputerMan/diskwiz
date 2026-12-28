use crate::allowed;
use crate::index::{self, Index, Totals};
use crate::list::{self, Mercy};
use crate::live::{Live, Proc, plain};
use crate::special;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const DAY: u64 = 86_400;

const SYNCED: [&str; 11] = [
    "nextcloud",
    "owncloud",
    "dropbox",
    "onedrive",
    "google drive",
    "icloud drive",
    "syncthing",
    "sync",
    "box",
    "pcloud drive",
    "proton drive",
];
const NEVER: [&str; 15] = [
    "Cookies",
    "Login Data",
    "Local Storage",
    "IndexedDB",
    "Session Storage",
    "databases",
    "blob_storage",
    "Keychains",
    "CloudStorage",
    "Mobile Documents",
    ".ssh",
    ".gnupg",
    ".aws",
    ".password-store",
    ".git",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Safe,
    Review,
    Manual,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cost {
    None,
    Automatic,
    Download,
    Compile,
    Lost,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    #[default]
    Delete,
    Compress,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub title: String,
    pub tier: Tier,
    pub lost: String,
    pub rebuilt: String,
    pub cost: Cost,
    #[serde(default)]
    pub action: Action,
    pub kind: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub files: bool,
    #[serde(default)]
    pub except: Vec<String>,
    #[serde(default)]
    pub beside: Vec<String>,
    #[serde(default)]
    pub procs: Vec<String>,
    #[serde(default)]
    pub pids: Vec<String>,
    #[serde(default)]
    pub newest: bool,
    #[serde(default)]
    pub pinned: Vec<String>,
    #[serde(default)]
    pub linked: Vec<String>,
    #[serde(default)]
    pub run: Vec<String>,
    #[serde(default)]
    pub idle: u64,
    #[serde(default)]
    pub checkouts: bool,
    #[serde(default)]
    pub profiles: bool,
    #[serde(default = "one")]
    pub floor_mb: u64,
}

fn one() -> u64 {
    1
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Entry {
    pub path: PathBuf,
    pub label: String,
    pub kb: u64,
    pub size_kb: u64,
    pub idle_days: Option<u64>,
    pub held: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<String>,
    #[serde(skip)]
    pub ino: u64,
    #[serde(skip)]
    pub scope: PathBuf,
    #[serde(skip)]
    pub parts: Vec<PathBuf>,
}

impl Entry {
    pub fn targets(&self) -> &[PathBuf] {
        if self.parts.is_empty() { std::slice::from_ref(&self.path) } else { &self.parts }
    }
}

#[derive(Serialize)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub tier: Tier,
    pub kb: u64,
    pub size_kb: u64,
    pub held_kb: u64,
    pub action: Action,
    pub lost: String,
    pub rebuilt_by: String,
    pub cost: Cost,
    pub actionable: bool,
    pub entries: Vec<Entry>,
    #[serde(skip)]
    pub rule: Rule,
}

fn clock() -> u64 {
    let ahead = std::env::var("DISKWIZ_DAYS_AHEAD").ok().filter(|_| cfg!(debug_assertions));
    u64::from(index::now()) + ahead.and_then(|d| d.parse::<u64>().ok()).unwrap_or(0) * DAY
}

pub fn catalogue() -> Vec<Rule> {
    #[derive(Deserialize)]
    struct File {
        rule: Vec<Rule>,
    }
    toml::from_str::<File>(include_str!("../rules.toml")).expect("rules.toml is checked by a test").rule
}

pub fn tilde(p: &Path) -> String {
    let home = home();
    p.strip_prefix(&home).map_or_else(|_| p.display().to_string(), |r| Path::new("~").join(r).display().to_string())
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME is set"))
}

fn braces(p: &str) -> Vec<String> {
    let Some(open) = p.find('{') else {
        return vec![p.into()];
    };
    let close = open + p[open..].find('}').expect("a brace closes");
    p[open + 1..close].split(',').flat_map(|alt| braces(&format!("{}{alt}{}", &p[..open], &p[close + 1..]))).collect()
}

pub fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some(b'*') => (0..=name.len()).any(|i| matches(&pattern[1..], &name[i..])),
        Some(b'?') => !name.is_empty() && matches(&pattern[1..], &name[1..]),
        Some(b'[') => {
            let end = pattern.iter().position(|&c| c == b']').expect("a bracket closes");
            let (not, set) = match &pattern[1..end] {
                [b'!', rest @ ..] => (true, rest),
                set => (false, set),
            };
            let Some(&c) = name.first() else { return false };
            let hit = set.contains(&c) || set.windows(3).any(|w| w[1] == b'-' && (w[0]..=w[2]).contains(&c));
            hit != not && matches(&pattern[end + 1..], &name[1..])
        }
        Some(c) => name.first() == Some(c) && matches(&pattern[1..], &name[1..]),
    }
}

pub fn version(name: &str) -> Vec<u64> {
    let start = name.find(|c: char| c.is_ascii_digit()).unwrap_or(name.len());
    name[start..].split(|c: char| !c.is_ascii_digit()).map_while(|n| n.parse().ok()).collect()
}

fn synced(name: &str) -> bool {
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit()).to_lowercase();
    SYNCED.iter().any(|s| name.strip_prefix(s).is_some_and(|rest| rest.is_empty() || rest.starts_with(' ')))
}

pub fn forbidden(p: &Path) -> Option<&'static str> {
    let p = plain(p);
    let home = home();
    if p.strip_prefix(&home).ok().and_then(|p| p.iter().next()).is_some_and(|n| synced(&n.to_string_lossy())) {
        return Some("synced with your other devices");
    }
    if !p.is_absolute() || p.components().any(|c| c.as_os_str() == "..") {
        return Some("not an absolute path");
    }
    if home.starts_with(&p) || p.components().count() < 4 {
        return Some("too close to the top of the disk");
    }
    if p.components().any(|c| NEVER.iter().any(|n| c.as_os_str().eq_ignore_ascii_case(n))) {
        return Some("holds logins or your own data");
    }
    None
}

pub struct Disk {
    pub ix: Index,
    pub totals: Vec<Totals>,
    pub live: io::Result<Live>,
    pub home: PathBuf,
    pub now: u64,
    pub cache: PathBuf,
    pub fresh: bool,
}

struct Hit {
    path: PathBuf,
    dir: Option<u32>,
    scope: PathBuf,
}

pub fn owner(p: &Proc) -> String {
    p.exe.components().find_map(|c| c.as_os_str().to_str()?.strip_suffix(".app").map(str::to_owned)).unwrap_or_else(|| p.name())
}

impl Disk {
    pub fn open(cache: &Path, rebuild: bool) -> io::Result<Disk> {
        let now = clock();
        let (ix, _) = Index::open(cache, &index::data_root(), rebuild)?;
        let totals = ix.totals();
        Ok(Disk { ix, totals, live: Live::look(), home: home(), now, cache: cache.into(), fresh: false })
    }

    pub fn days(&self, since: u64) -> u64 {
        self.now.saturating_sub(since) / DAY
    }

    pub fn remember<T: Serialize + serde::de::DeserializeOwned>(&self, name: &str, ask: impl FnOnce() -> Option<T>) -> Option<T> {
        let file = self.cache.join(name);
        let today = fs::metadata(&file).is_ok_and(|m| self.days(m.mtime().max(0) as u64) == 0);
        if today
            && !self.fresh
            && let Some(old) = fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok())
        {
            return Some(old);
        }
        let answer = ask()?;
        let _ = fs::write(&file, serde_json::to_vec(&answer).unwrap_or_default());
        Some(answer)
    }

    fn resolve(&self, pattern: &str, files: bool) -> Vec<Hit> {
        braces(pattern).iter().flat_map(|p| self.resolve_one(p, files)).collect()
    }

    fn resolve_one(&self, pattern: &str, files: bool) -> Vec<Hit> {
        let (above, below) = pattern.split_once("//").unwrap_or((pattern, ""));
        let depth = above.split('/').filter(|s| !s.is_empty()).count();
        let full = format!("{above}/{below}");
        let parts: Vec<&str> = full.split('/').filter(|s| !s.is_empty()).collect();
        let (mut at, parts, depth) = match (parts[0], self.ix.find(&self.home)) {
            ("~", Some(h)) => (vec![(h, h)], &parts[1..], depth - 1),
            ("~", None) => return vec![],
            _ => (vec![(0, 0)], &parts[..], depth),
        };
        let mut out = vec![];
        for (n, part) in parts.iter().enumerate() {
            let last = n + 1 == parts.len();
            if last && files {
                for &(dir, scope) in &at {
                    out.extend(self.files_in(dir, part).into_iter().map(|path| Hit {
                        scope: if n >= depth { self.ix.path(scope) } else { path.clone() },
                        path,
                        dir: None,
                    }));
                }
            }
            let wild = part.contains(['*', '?', '[']);
            at = at
                .iter()
                .flat_map(|&(dir, scope)| -> Vec<(u32, u32)> {
                    let kids: Vec<u32> = if wild {
                        self.ix.children(dir).filter(|&c| matches(part.as_bytes(), self.ix.name(c).as_bytes())).collect()
                    } else {
                        self.ix.child(dir, OsStr::new(part)).into_iter().collect()
                    };
                    kids.into_iter().map(|k| (k, if n < depth { k } else { scope })).collect()
                })
                .collect();
        }
        out.extend(at.into_iter().map(|(d, s)| Hit { path: self.ix.path(d), dir: Some(d), scope: self.ix.path(s) }));
        out
    }

    fn files_in(&self, dir: u32, part: &str) -> Vec<PathBuf> {
        let at = self.ix.path(dir);
        if !part.contains(['*', '?', '[']) {
            let p = at.join(part);
            return fs::symlink_metadata(&p).is_ok_and(|m| m.is_file()).then_some(p).into_iter().collect();
        }
        if allowed::is_shut(&at) {
            return vec![];
        }
        let entries = fs::read_dir(&at).into_iter().flatten().flatten();
        entries
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && matches(part.as_bytes(), e.file_name().as_bytes()))
            .map(|e| e.path())
            .collect()
    }

    pub fn glob(&self, patterns: &[String]) -> Vec<PathBuf> {
        patterns.iter().flat_map(|p| self.resolve(p, true)).map(|h| h.path).collect()
    }

    pub fn entry(&self, path: PathBuf, dir: Option<u32>, scope: &Path, rule: &Rule) -> Entry {
        let meta = fs::symlink_metadata(&path);
        let born = meta.as_ref().map_or(0, |m| {
            let made = m.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
            (m.ctime().max(0) as u64).max(made.map_or(0, |d| d.as_secs()))
        });
        let (size, frees, newest, trouble) = match dir {
            Some(d) => {
                let t = &self.totals[d as usize];
                let read = if rule.kind.as_deref() == Some("temp") { t.read } else { 0 };
                let trouble = if t.stuck > 0 && rule.run.is_empty() {
                    Some("needs an administrator")
                } else if t.hidden {
                    Some("macOS hides part of it")
                } else {
                    None
                };
                (t.bytes, t.frees, u64::from(t.newest.max(read)), trouble)
            }
            None => meta.as_ref().map_or((0, 0, 0, None), |m| {
                let read = if rule.kind.as_deref() == Some("temp") { m.atime() } else { 0 };
                let bytes = m.blocks() * 512;
                (bytes, if m.nlink() > 1 { 0 } else { bytes }, m.mtime().max(read).max(0) as u64, None)
            }),
        };
        let idle = self.days(newest.max(born));
        let mut entry = Entry {
            label: tilde(&path),
            kb: frees >> 10,
            size_kb: size >> 10,
            idle_days: Some(idle),
            ino: meta.map_or(0, |m| m.ino()),
            scope: scope.into(),
            path,
            ..Entry::default()
        };
        entry.held = trouble
            .map(str::to_owned)
            .or_else(|| self.held(&entry.path, scope, rule))
            .or_else(|| (idle < rule.idle).then(|| format!("used {}", ago(idle))));
        entry
    }

    pub fn held(&self, path: &Path, scope: &Path, rule: &Rule) -> Option<String> {
        if let Some(why) = forbidden(path) {
            return Some(why.into());
        }
        if allowed::is_shut(path) {
            return Some("macOS has not let diskwiz in here, see diskwiz allow".into());
        }
        if !path.parent().is_some_and(writable) {
            return Some("needs an administrator".into());
        }
        let Ok(live) = &self.live else {
            return Some("could not check what is running".into());
        };
        if let Some(p) = live.holder(scope).or_else(|| rule.procs.iter().find_map(|n| live.running(n))) {
            return Some(format!("in use by {}", owner(p)));
        }
        let alive = |f: &String| {
            let text = fs::read_to_string(path.join(f)).ok()?;
            let pid = text.split(|c: char| !c.is_ascii_digit()).find_map(|n| n.parse().ok());
            pid.is_none_or(|p| live.alive(p)).then(|| "its process still runs".to_owned())
        };
        rule.pids.iter().find_map(alive)
    }

    fn mercy(&self, rule: &Rule) -> Mercy {
        Mercy {
            idle_since: if rule.idle > 0 { self.now.saturating_sub(rule.idle * DAY) } else { u64::MAX },
            checkouts: rule.checkouts,
            edits: rule.cost == Cost::Lost,
            profiles: rule.profiles,
            shared_place: rule.kind.as_deref() == Some("temp"),
        }
    }

    pub fn changed(&self, e: &Entry, rule: &Rule) -> Option<String> {
        if !fs::symlink_metadata(&e.path).is_ok_and(|m| m.ino() == e.ino) {
            return Some("was replaced or removed since the scan".into());
        }
        let keep = self.mercy(rule);
        self.held(&e.path, &e.scope, rule).or_else(|| e.targets().iter().find_map(|t| list::still_needed(t, &keep)).map(str::to_owned))
    }

    pub fn offered_now(&self, rule: &Rule) -> HashMap<PathBuf, Option<String>> {
        self.plan(rule, &HashSet::new()).into_iter().map(|e| (e.path, e.held)).collect()
    }

    fn keep_current(&self, rule: &Rule, entries: &mut [Entry]) {
        let pins: String = self.glob(&rule.pinned).iter().filter_map(|p| fs::read_to_string(p).ok()).collect();
        let links: Vec<PathBuf> = rule
            .linked
            .iter()
            .flat_map(|l| {
                let l = l.replacen('~', &self.home.to_string_lossy(), 1);
                let (dir, name) = l.rsplit_once('/').expect("an absolute pattern");
                let names = fs::read_dir(dir).into_iter().flatten().flatten();
                let hits: Vec<_> = names.filter(|e| matches(name.as_bytes(), e.file_name().as_bytes())).collect();
                hits.into_iter().filter_map(|e| e.path().canonicalize().ok())
            })
            .collect();
        let mut groups: HashMap<PathBuf, Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            groups.entry(e.path.parent().unwrap_or(Path::new("/")).into()).or_default().push(i);
        }
        for group in groups.values() {
            let name = |i: usize| entries[i].path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let top = group.iter().map(|&i| version(&name(i))).max().unwrap_or_default();
            let keep: Vec<usize> = group
                .iter()
                .copied()
                .filter(|&i| {
                    let n = name(i);
                    let number = &n[n.find(|c: char| c.is_ascii_digit()).unwrap_or(0)..];
                    (rule.newest && version(&n) == top) || pins.contains(number) || links.iter().any(|l| l.starts_with(&entries[i].path))
                })
                .collect();
            for &i in group {
                if keep.is_empty() || keep.contains(&i) {
                    let why = if keep.is_empty() { "cannot tell which version is in use" } else { "the version in use" };
                    entries[i].held = Some(why.into());
                }
            }
        }
    }

    pub fn matched(&self, rule: &Rule, claimed: &HashSet<u32>) -> Vec<Entry> {
        let excepted = |h: &Hit| {
            let name = h.path.file_name().unwrap_or_default().as_bytes();
            rule.except.iter().any(|x| matches(x.as_bytes(), name))
        };
        let hits = rule.paths.iter().flat_map(|p| self.resolve(p, rule.files));
        hits.filter(|h| !excepted(h))
            .filter(|h| rule.beside.is_empty() || rule.beside.iter().any(|b| h.path.with_file_name(b).exists()))
            .filter(|h| rule.tier == Tier::Manual || !h.dir.is_some_and(|d| self.overlaps(d, claimed)))
            .map(|h| self.entry(h.path, h.dir, &h.scope, rule))
            .collect()
    }

    fn plan(&self, rule: &Rule, claimed: &HashSet<u32>) -> Vec<Entry> {
        let mut entries: Vec<Entry> = match rule.kind.as_deref() {
            Some(kind) if kind != "temp" => special::find(self, rule, kind),
            _ => self.matched(rule, claimed),
        };
        if rule.newest || !rule.pinned.is_empty() || !rule.linked.is_empty() {
            self.keep_current(rule, &mut entries);
        }
        if rule.kind.as_deref() == Some("temp") {
            entries.retain(|e| !e.path.file_name().is_some_and(|n| n.as_bytes().starts_with(b"claude-")));
            let keep = self.mercy(rule);
            for e in entries.iter_mut().filter(|e| e.held.is_none()) {
                e.held = list::still_needed(&e.path, &keep).map(str::to_owned);
            }
        }
        if rule.tier == Tier::Manual {
            entries.retain(|e| e.idle_days.is_none_or(|d| d >= rule.idle));
            entries.iter_mut().for_each(|e| e.held = None);
        }
        entries
    }

    fn overlaps(&self, dir: u32, claimed: &HashSet<u32>) -> bool {
        let above = std::iter::successors(Some(dir), |&d| (d != 0).then(|| self.ix.dir(d).parent));
        let within = |c: &u32| std::iter::successors(Some(*c), |&d| (d != 0).then(|| self.ix.dir(d).parent)).any(|d| d == dir);
        above.into_iter().any(|d| claimed.contains(&d)) || claimed.iter().any(within)
    }

    pub fn scan(&self, only: &[String]) -> Vec<Item> {
        let rules = catalogue();
        let mut slow: HashMap<String, Vec<Entry>> = std::thread::scope(|s| {
            let jobs: Vec<_> = rules
                .iter()
                .filter(|r| r.kind.as_deref().is_some_and(|k| k != "temp") && (only.is_empty() || only.contains(&r.id)))
                .map(|r| (r.id.clone(), s.spawn(|| self.plan(r, &HashSet::new()))))
                .collect();
            jobs.into_iter().map(|(id, j)| (id, j.join().unwrap_or_default())).collect()
        });
        let (mut claimed, mut items) = (HashSet::new(), vec![]);
        for rule in rules {
            let mut entries = slow.remove(&rule.id).unwrap_or_default();
            if rule.kind.is_none() || rule.kind.as_deref() == Some("temp") {
                entries = self.plan(&rule, &claimed);
            }
            if rule.tier != Tier::Manual && rule.action == Action::Delete {
                claimed.extend(entries.iter().flat_map(Entry::targets).filter_map(|p| self.ix.find(p)));
            }
            entries.retain(|e| e.size_kb >= rule.floor_mb << 10 || (rule.floor_mb == 1 && e.kb > 0));
            entries.sort_by_key(|e| (e.held.is_some(), std::cmp::Reverse(e.kb)));
            let sum = |held: bool, f: fn(&Entry) -> u64| -> u64 { entries.iter().filter(|e| e.held.is_some() == held).map(f).sum() };
            let (kb, held_kb) = (sum(false, |e| e.kb), sum(true, |e| e.kb));
            if (kb + held_kb) >> 10 < rule.floor_mb || !(only.is_empty() || only.contains(&rule.id)) {
                continue;
            }
            items.push(Item {
                kb,
                held_kb,
                size_kb: sum(false, |e| e.size_kb),
                actionable: rule.tier != Tier::Manual && kb > 0,
                id: rule.id.clone(),
                title: rule.title.clone(),
                tier: rule.tier,
                action: rule.action,
                lost: rule.lost.clone(),
                rebuilt_by: rule.rebuilt.clone(),
                cost: rule.cost,
                entries,
                rule,
            });
        }
        items.sort_by_key(|i| (i.tier, std::cmp::Reverse(i.kb)));
        items
    }

    pub fn projects(&self) -> Vec<u32> {
        let Some(home) = self.ix.find(&self.home) else {
            return vec![];
        };
        let visible = |c: &u32| {
            let n = self.ix.name(*c);
            !n.as_bytes().starts_with(b".") && !["Library", "Applications"].iter().any(|x| n == *x) && !synced(&n.to_string_lossy())
        };
        let trees = self.ix.find(&self.home.join(".t3/worktrees"));
        self.ix.children(home).filter(visible).chain(trees).collect()
    }
}

pub fn writable(p: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

pub fn ago(days: u64) -> String {
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        n => format!("{n} days ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_is_sound() {
        let rules = catalogue();
        let ids: HashSet<&str> = rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids.len(), rules.len(), "every id is unique");
        for r in &rules {
            for p in r.paths.iter().flat_map(|p| braces(p)) {
                let full = p.replace("//", "/").replacen('~', "/Users/someone", 1);
                assert!(full.starts_with('/'), "{}: {p}", r.id);
                assert!(r.tier == Tier::Manual || forbidden(Path::new(&full)).is_none(), "{}: {p}", r.id);
            }
            let one = r.paths.len() == 1 && !r.paths[0].contains(['*', '{']);
            assert!(r.run.is_empty() || one || r.run.iter().any(|w| w.contains('{')), "{}: its command must name the entry", r.id);
            assert!(r.cost != Cost::Lost || r.tier != Tier::Safe, "{}: nothing safe is lost for good", r.id);
        }
    }

    #[test]
    fn a_cache_folder_another_rule_cleans_in_part_is_never_offered_whole() {
        let rules = catalogue();
        let whole = rules.iter().find(|r| r.id == "library-caches").unwrap();
        for p in rules.iter().flat_map(|r| &r.paths).flat_map(|p| braces(p)) {
            let inside = p.strip_prefix("~/Library/Caches/").map(|p| p.replace("//", "/"));
            if let Some((app, _)) = inside.as_deref().and_then(|p| p.split_once('/')).filter(|(app, _)| !app.contains('*')) {
                assert!(whole.except.iter().any(|x| matches(x.as_bytes(), app.as_bytes())), "library-caches needs except {app}");
            }
        }
    }

    #[test]
    fn patterns_match_names_exactly() {
        assert_eq!(braces("a{b,c{d,e}}f").len(), 3);
        assert!(matches(b"mac_arm-*[0-9]", b"mac_arm-159.0.8154.112"));
        assert!(!matches(b"mac_arm-*[0-9]", b"mac_arm-159.0.8154.112.install.lock"));
        assert!(matches(b"[!.]*", b"Slack") && !matches(b"[!.]*", b".hidden"));
        assert!(!matches(b"Cache", b"cache"));
        assert!(version("mac_arm-159.0.9") < version("mac_arm-159.0.10"));
    }
}

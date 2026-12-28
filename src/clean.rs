use crate::list::{self, Kind, WORKERS, together};
use crate::live::Live;
use crate::rules::{Action, Cost, Disk, Entry, Item, Tier, forbidden, home};
use crate::{docker, index, special};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEEP_BELOW: [&str; 7] = ["CloudStorage", "Mobile Documents", "Keychains", ".ssh", ".gnupg", ".aws", ".password-store"];

const AGENTS: [&str; 8] =
    ["CLAUDECODE", "AI_AGENT", "T3CODE_THREAD_ID", "OMPCODE", "CODEX_THREAD_ID", "CODEX_CI", "GEMINI_CLI", "CURSOR_AGENT"];

#[derive(Serialize)]
pub struct Done {
    pub id: String,
    pub kb: u64,
    pub measured: bool,
    pub kept: Vec<String>,
    pub secs: f64,
    pub error: Option<String>,
}

pub fn is_agent() -> bool {
    let set = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
    let hosted = AGENTS.iter().any(|k| std::env::var_os(k).is_some());
    set("DISKWIZ_AGENT") || hosted || (!set("DISKWIZ_APP") && unsafe { libc::isatty(0) } == 0)
}

pub fn refusal(item: &Item, named: &[String], agent: bool) -> Option<&'static str> {
    match item.tier {
        Tier::Manual => Some("diskwiz never deletes this, it only shows where the space is"),
        Tier::Review if !named.contains(&item.id) => Some("needs its name after --only"),
        _ if agent && item.cost == Cost::Lost => Some("nothing brings it back, so only a person may delete it"),
        _ => None,
    }
}

struct Folder {
    path: PathBuf,
    ino: u64,
    dev: i32,
    up: Option<Arc<Folder>>,
    left: AtomicUsize,
}

#[derive(Default)]
struct Tally {
    freed: AtomicUsize,
    failed: Mutex<Option<String>>,
    links: Mutex<HashMap<u64, u32>>,
}

impl Tally {
    fn fail(&self, path: &Path) {
        self.refuse(path, &std::io::Error::last_os_error().to_string());
    }

    fn refuse(&self, path: &Path, why: &str) {
        self.failed.lock().unwrap().get_or_insert(format!("{}: {why}", path.display()));
    }

    fn gone(&self, e: &list::Entry) {
        let bytes = if e.nlink > 1 {
            let mut links = self.links.lock().unwrap();
            let seen = links.entry(e.ino).or_insert(0);
            *seen += 1;
            if *seen < e.nlink { 0 } else { e.alloc }
        } else {
            e.private
        };
        self.freed.fetch_add(bytes as usize, Ordering::Relaxed);
    }
}

fn in_temp_dir(path: &Path) -> bool {
    path.is_absolute()
        && !path.components().any(|c| c == std::path::Component::ParentDir)
        && path.parent().is_some_and(|p| p.components().any(|c| c.as_os_str().as_bytes().starts_with(b".tmp")))
}

fn remove(paths: &[PathBuf], since: u64, tally: &Tally) {
    let mut start = vec![];
    for path in paths {
        assert!(
            !cfg!(any(test, debug_assertions)) || in_temp_dir(path),
            "a test build only deletes inside a temp dir, not {}",
            path.display()
        );
        if let Some(why) = forbidden(path) {
            tally.refuse(path, why);
            continue;
        }
        let up = path.parent().and_then(|p| Some((list::open_dir(p).ok()?, fs::metadata(p).ok()?.dev())));
        let Some(dev) = up.filter(|(fd, _)| !list::in_cloud(fd)).map(|u| u.1) else {
            tally.refuse(path, "cloud storage, or a folder that cannot be checked");
            continue;
        };
        match fs::symlink_metadata(path) {
            Ok(m) if m.dev() != dev => tally.refuse(path, "another disk is mounted here"),
            Ok(m) if m.is_dir() => {
                start.push(Arc::new(Folder { path: path.clone(), ino: m.ino(), dev: m.dev() as i32, up: None, left: AtomicUsize::new(1) }))
            }
            Ok(m) if list::touched(&m) > since => tally.refuse(path, "was written while cleaning"),
            Ok(m) => match fs::remove_file(path) {
                Ok(()) if m.nlink() == 1 => drop(tally.freed.fetch_add(m.blocks() as usize * 512, Ordering::Relaxed)),
                Ok(()) => {}
                Err(_) => tally.fail(path),
            },
            Err(_) => {}
        }
    }
    together(start, |dir, buf, more| empty(&dir, since, tally, more, buf));
}

fn empty(dir: &Arc<Folder>, since: u64, tally: &Tally, more: &dyn Fn(Arc<Folder>), buf: &mut Vec<u8>) {
    match list::list(&dir.path, buf) {
        Ok(l) if list::in_cloud(&l.fd) => tally.refuse(&dir.path, "cloud storage"),
        Ok(l) if l.ino == dir.ino && l.dev == dir.dev => {
            for e in l.entries {
                let path = dir.path.join(&e.name);
                if e.mount {
                    tally.refuse(&path, "another disk is mounted here");
                } else if KEEP_BELOW.iter().any(|k| e.name.eq_ignore_ascii_case(k)) {
                    tally.refuse(&path, "holds logins or your own data");
                } else if u64::from(e.touched()) > since {
                    tally.refuse(&path, "was written while cleaning");
                } else if e.kind == Kind::Dir {
                    dir.left.fetch_add(1, Ordering::Relaxed);
                    let below = Folder { path, ino: e.ino, dev: dir.dev, up: Some(dir.clone()), left: AtomicUsize::new(1) };
                    more(Arc::new(below));
                } else {
                    let name = CString::new(e.name.as_bytes()).expect("a file name holds no zero byte");
                    if unsafe { libc::unlinkat(l.fd.as_raw_fd(), name.as_ptr(), 0) } == 0 {
                        tally.gone(&e);
                    } else {
                        tally.fail(&path);
                    }
                }
            }
        }
        Ok(_) => tally.refuse(&dir.path, "changed while cleaning"),
        Err(_) => tally.fail(&dir.path),
    }
    let mut at = Some(dir);
    while let Some(d) = at.filter(|d| d.left.fetch_sub(1, Ordering::AcqRel) == 1) {
        if fs::remove_dir(&d.path).is_err() {
            tally.fail(&d.path);
        }
        at = d.up.as_ref();
    }
}

#[cfg(target_os = "macos")]
fn is_compressed(m: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt as _;
    m.st_flags() & 0x20 != 0
}

#[cfg(not(target_os = "macos"))]
fn is_compressed(_: &fs::Metadata) -> bool {
    true
}

fn save(original: &Path, path: &Path) -> std::io::Result<PathBuf> {
    let names = std::iter::once(path.to_path_buf()).chain((1..).map(|n| path.with_extension(format!("before-compressing-{n}.jsonl"))));
    for name in names {
        match fs::hard_link(original, &name) {
            Ok(()) => return fs::remove_file(original).map(|()| name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    unreachable!("the names never end")
}

#[cfg(target_os = "macos")]
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let [a, b] = [a, b].map(|p| CString::new(p.as_os_str().as_bytes()));
    let done = unsafe { libc::renamex_np(a?.as_ptr(), b?.as_ptr(), libc::RENAME_SWAP) };
    if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(target_os = "macos"))]
fn exchange(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn read_while_same(a: &Path, b: &Path) -> std::io::Result<(bool, bool)> {
    let open = |p: &Path| fs::File::open(p).map(|f| BufReader::with_capacity(1 << 20, f));
    let (mut a, mut b) = (open(a)?, open(b)?);
    loop {
        let (x, y) = (a.fill_buf()?, b.fill_buf()?);
        let n = x.len().min(y.len());
        if n == 0 || x[..n] != y[..n] {
            return Ok((x.is_empty(), y.is_empty()));
        }
        a.consume(n);
        b.consume(n);
    }
}

fn settle_one(staged: &Path, path: &Path, live: &Live, kept: &mut Vec<String>) -> std::io::Result<u64> {
    let before = fs::symlink_metadata(staged)?;
    if let Ok(now) = fs::symlink_metadata(path) {
        let closed = |m: &fs::Metadata| !live.open.contains(&m.ino());
        let (old_read, new_read) = if now.ino() == before.ino() { (true, true) } else { read_while_same(staged, path)? };
        if now.ino() == before.ino() || (old_read && closed(&before)) {
            fs::remove_file(staged)?;
            let last_name = before.nlink() == 1;
            return Ok(if last_name { before.blocks().saturating_sub(now.blocks()) * 512 } else { 0 });
        }
        if new_read && closed(&now) {
            exchange(staged, path)?;
            return settle_one(staged, path, &Live::look()?, kept);
        }
    }
    let at = save(staged, path)?;
    kept.push(format!("{}: changed while it was compressed, one version is {}", path.display(), at.display()));
    Ok(0)
}

fn settle(stage: &Path, kept: &mut Vec<String>) -> Result<u64, String> {
    if !stage.exists() {
        return Ok(0);
    }
    let live = Live::look().map_err(|e| format!("could not check what is running: {e}"))?;
    let mut won = 0;
    for dir in ["new", "in"].map(|d| stage.join(d)) {
        for link in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let staged = link.path();
            let done = fs::read_link(stage.join("at").join(link.file_name())).and_then(|path| settle_one(&staged, &path, &live, kept));
            won += done.map_err(|e| format!("a version of a transcript waits in {}: {e}", staged.display()))?;
        }
        if dir.exists() {
            fs::remove_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    fs::remove_dir_all(stage).map(|()| won).map_err(|e| format!("{}: {e}", stage.display()))
}

fn swap(files: &[(PathBuf, fs::Metadata)], stage: &Path, live: &Live) {
    for (n, (path, before)) in files.iter().enumerate().filter(|(_, (p, _))| live.holder(p).is_none()) {
        let copy = stage.join("new").join(n.to_string());
        let same = |m: fs::Metadata| {
            m.ino() == before.ino() && m.len() == before.len() && m.mtime_nsec() == before.mtime_nsec() && m.mtime() == before.mtime()
        };
        let ready = fs::rename(stage.join("out").join(n.to_string()), &copy).is_ok()
            && fs::symlink_metadata(&copy).is_ok_and(|after| after.blocks() < before.blocks())
            && fs::File::open(&copy).and_then(|f| f.sync_all()).is_ok()
            && read_while_same(path, &copy).is_ok_and(|ended| ended == (true, true))
            && fs::symlink_metadata(path).is_ok_and(same);
        if ready && exchange(&copy, path).is_ok() && fs::symlink_metadata(&copy).is_ok_and(|m| m.ino() != before.ino()) {
            let _ = exchange(&copy, path);
        }
    }
}

fn compress(dirs: &[PathBuf], idle: u64, disk: &Disk, kept: &mut Vec<String>) -> (u64, Option<String>) {
    let stage = disk.cache.join("compressing");
    let (mut won, mut failed, mut buf) = (0, None, Vec::new());
    let old = |m: &fs::Metadata| disk.days(m.mtime().max(0) as u64) >= idle;
    let look = || Live::look().map_err(|e| format!("could not check what is running: {e}"));
    let mut batch = |some: &[PathBuf]| -> Result<(), String> {
        let live = look()?;
        won += settle(&stage, kept)?;
        let files: Vec<(PathBuf, fs::Metadata)> = some
            .iter()
            .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && live.holder(p).is_none())
            .filter_map(|p| fs::symlink_metadata(&p).ok().map(|m| (p, m)))
            .filter(|(_, m)| m.is_file() && m.nlink() == 1 && m.len() >= 32 << 10 && old(m) && !is_compressed(m))
            .collect();
        let [from, at, new, to] = ["in", "at", "new", "out"].map(|d| stage.join(d));
        let staged = [&from, &at, &new].iter().try_for_each(fs::create_dir_all).and_then(|()| {
            files.iter().enumerate().try_for_each(|(n, (p, _))| {
                std::os::unix::fs::symlink(p, at.join(n.to_string()))?;
                fs::hard_link(p, from.join(n.to_string()))
            })
        });
        let copied =
            Command::new("/usr/bin/ditto").args(["--noclone", "--hfsCompression"]).args([&from, &to]).stderr(Stdio::null()).status();
        if staged.is_err() || !copied.is_ok_and(|s| s.success()) {
            failed.get_or_insert("macOS could not compress a batch, the files are unchanged".to_owned());
        }
        swap(&files, &stage, &look()?);
        won += settle(&stage, kept)?;
        let log = fs::OpenOptions::new().create(true).append(true).open(special::compressed_list(&disk.cache));
        if let Ok(mut log) = log {
            for d in some {
                let own: u64 =
                    list::list(d, &mut buf).map_or(0, |l| l.entries.iter().filter(|e| e.kind == Kind::File).map(list::Entry::share).sum());
                let _ = writeln!(log, "{own} {}", d.display());
            }
        }
        Ok(())
    };
    let stopped = dirs.chunks(32).try_for_each(&mut batch).err();
    (won, stopped.or(failed))
}

const CHECKED: [(&str, &str); 7] = [
    ("GOMODCACHE", "go/pkg/mod"),
    ("GOCACHE", "Library/Caches/go-build"),
    ("MISE_DATA_DIR", ".local/share/mise"),
    ("MISE_INSTALLS_DIR", ".local/share/mise/installs"),
    ("RUSTUP_HOME", ".rustup"),
    ("npm_config_store_dir", "Library/pnpm/store"),
    ("pnpm_config_store_dir", "Library/pnpm/store"),
];

fn run(words: &[String]) -> Option<String> {
    let home = home();
    let extra = [".local/bin", ".cargo/bin", ".local/share/mise/shims", "Library/pnpm"].map(|d| home.join(d).display().to_string());
    let path = format!("{}:{}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin", std::env::var("PATH").unwrap_or_default(), extra.join(":"));
    let found = std::env::split_paths(&path).map(|d| d.join(&words[0])).find(|p| p.is_file());
    let Some(program) = found else {
        return Some(format!("{} is not installed", words[0]));
    };
    let checked = CHECKED.map(|(name, at)| (name, home.join(at)));
    let child = Command::new(program)
        .args(&words[1..])
        .env("PATH", path)
        .envs(checked)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return Some(format!("{} did not start", words[0]));
    };
    let end = Instant::now() + Duration::from_secs(900);
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return None,
            Ok(Some(s)) => return Some(format!("{} failed ({s})", words.join(" "))),
            _ if Instant::now() > end => {
                let _ = child.kill();
                return Some(format!("{} took over 15 minutes", words[0]));
            }
            _ => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn fill(word: &str, path: &Path) -> String {
    let part = |p: Option<&Path>| p.and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
    let name = part(Some(path));
    let toolchain = part(path.ancestors().nth(2));
    word.replace("{toolchain}", &toolchain).replace("{tool}", &format!("{}@{name}", part(path.parent()))).replace("{name}", &name)
}

fn docker_clean(kind: &str, e: &Entry, idle: u64) -> Option<String> {
    let home = home();
    let call = |method: &str, path: String| docker::call(&home, method, &path, 900).map(drop);
    let name = e.path.to_string_lossy();
    let done = match kind {
        "docker-build-cache" => call("POST", format!("/build/prune?all=true&filters=%7B%22until%22:%5B%22{}h%22%5D%7D", idle * 24)),
        "docker-volumes" => call("DELETE", format!("/volumes/{name}")),
        _ => call("DELETE", format!("/images/{name}")),
    };
    done.err()
}

fn already_held(item: &Item, only: &[PathBuf]) -> Vec<String> {
    let asked = |e: &&Entry| if only.is_empty() { item.kb == 0 } else { only.contains(&e.path) };
    item.entries.iter().filter(asked).filter_map(|e| Some(format!("{}: {}", e.path.display(), e.held.as_ref()?))).collect()
}

pub fn staying(disk: &Disk, item: &Item, only: &[PathBuf]) -> Vec<(u64, String)> {
    let direct = item.action == Action::Delete && !item.rule.kind.as_ref().is_some_and(|k| k.starts_with("docker-"));
    let next = AtomicUsize::new(0);
    let kept = Mutex::new(already_held(item, only).into_iter().map(|why| (0, why)).collect::<Vec<_>>());
    std::thread::scope(|s| {
        for _ in 0..WORKERS {
            s.spawn(|| {
                while let Some(e) = item.entries.get(next.fetch_add(1, Ordering::Relaxed)).filter(|_| direct) {
                    if wanted(e, only)
                        && let Some(why) = disk.changed(e, &item.rule)
                    {
                        kept.lock().unwrap().push((e.kb, format!("{}: {why}", e.path.display())));
                    }
                }
            });
        }
    });
    kept.into_inner().unwrap()
}

pub fn wanted(e: &Entry, only: &[PathBuf]) -> bool {
    e.held.is_none() && (only.is_empty() || only.contains(&e.path))
}

fn clean(disk: &mut Disk, item: &Item, only: &[PathBuf]) -> Done {
    let rule = &item.rule;
    let start = Instant::now();
    let mut looked = start;
    disk.live = Live::look();
    let entries: Vec<&Entry> = item.entries.iter().filter(|e| wanted(e, only)).collect();
    let mut kept = already_held(item, only);
    let targets = |some: &[&Entry]| -> Vec<PathBuf> { some.iter().flat_map(|e| e.targets()).cloned().collect() };
    let paths = targets(&entries);
    log(disk, item, &paths, None);
    let tally = Tally::default();
    let docker = rule.kind.as_deref().filter(|k| k.starts_with("docker-"));
    let offered = disk.offered_now(rule);
    let (mut go, mut gone, mut kb, mut error) = (vec![], vec![], 0, None);
    for &e in &entries {
        if looked.elapsed() > Duration::from_secs(1) {
            disk.live = Live::look();
            looked = Instant::now();
        }
        let why = match offered.get(&e.path) {
            None => Some("is not offered any more".into()),
            Some(held) if docker.is_some() || item.action == Action::Compress => held.clone(),
            Some(held) => held.clone().or_else(|| disk.changed(e, rule)),
        };
        if let Some(why) = why {
            kept.push(format!("{}: {why}", e.path.display()));
        } else if let Some(kind) = docker {
            match docker_clean(kind, e, rule.idle) {
                Some(why) => drop(error.get_or_insert(why)),
                None => {
                    kb += e.kb;
                    gone.push(e.path.clone());
                }
            }
        } else if item.action == Action::Compress {
            go.push(e);
        } else if rule.run.is_empty() {
            remove(e.targets(), disk.now, &tally);
        } else {
            error = error.or(run(&rule.run.iter().map(|w| fill(w, &e.path)).collect::<Vec<_>>()));
            kb += e.kb.saturating_sub(list::frees(&e.path) >> 10);
        }
    }
    if item.action == Action::Compress {
        let (won, why) = compress(&targets(&go), rule.idle, disk, &mut kept);
        (kb, error) = (won >> 10, why);
        gone = targets(&go);
    }
    if docker.is_none() {
        gone.extend(paths.into_iter().filter(|p| item.action == Action::Delete && fs::symlink_metadata(p).is_err()));
    }
    kb += tally.freed.into_inner() as u64 >> 10;
    let error = error
        .or(tally.failed.into_inner().unwrap())
        .or_else(|| kept.first().filter(|_| gone.is_empty()).map(|why| format!("all of it stays: {why}")));
    let done = Done { id: item.id.clone(), kb, measured: docker.is_none(), kept, secs: start.elapsed().as_secs_f64(), error };
    log(disk, item, &gone, Some(&done));
    done
}

pub fn apply(disk: &mut Disk, items: &[Item], only: &[PathBuf], tell: impl Fn(&Done)) -> Vec<Done> {
    let mut kept = vec![];
    let left = settle(&disk.cache.join("compressing"), &mut kept);
    let (kb, error) = left.map_or_else(|e| (0, Some(e)), |won| (won >> 10, None));
    let recovered = Done { id: "transcripts".into(), kb, measured: true, kept, secs: 0.0, error };
    let first = Some(recovered).filter(|d| d.error.is_some() || !d.kept.is_empty());
    let all = first.into_iter().chain(items.iter().map(|item| clean(disk, item, only)));
    all.inspect(tell).collect()
}

fn log(disk: &Disk, item: &Item, paths: &[PathBuf], done: Option<&Done>) {
    let row: Value = json!({
        "ts": index::now(), "run": std::process::id(), "mode": if is_agent() { "agent" } else { "human" },
        "id": item.id, "title": item.title, "state": if done.is_some() { "done" } else { "started" }, "paths": paths,
        "kept": done.map(|d| &d.kept), "kb": done.map_or(0, |d| d.kb), "error": done.and_then(|d| d.error.as_ref()), "rebuilt_by": item.rebuilt_by, "cost": item.cost,
    });
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(disk.cache.join("ops.log")) {
        let _ = writeln!(f, "{row}");
    }
}

pub fn lock(cache: &Path) -> Option<fs::File> {
    let f = fs::File::create(cache.join("clean.lock")).ok()?;
    (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn remove(paths: &[PathBuf], since: u64) -> (u64, Option<String>) {
        let tally = Tally::default();
        super::remove(paths, since, &tally);
        (tally.freed.into_inner() as u64, tally.failed.into_inner().unwrap())
    }

    fn secs() -> u64 {
        u64::from(index::now())
    }

    fn age(p: &Path, days: u64) {
        let then = std::time::SystemTime::now() - Duration::from_secs(days * 86_400);
        fs::File::options().write(true).open(p).unwrap().set_modified(then).unwrap();
    }

    fn disk_at(root: &Path, now: u64) -> Disk {
        let cache = root.join("cache-ix");
        fs::create_dir_all(&cache).unwrap();
        let (ix, _) = index::Index::open(&cache, root, true).unwrap();
        Disk { totals: ix.totals(), ix, live: Live::look(), home: root.join("Users/me"), now, cache, fresh: false }
    }

    fn tree() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir_in(home().join(".cache")).unwrap();
        let root = t.path().canonicalize().unwrap();
        for d in ["gone/a/b", "gone/c", "keep"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["gone/x", "gone/a/b/y", "gone/c/z", "keep/precious"] {
            fs::write(root.join(f), vec![1; 8192]).unwrap();
        }
        (t, root)
    }

    #[test]
    fn removing_a_tree_leaves_everything_a_link_points_to() {
        let (_t, root) = tree();
        symlink(root.join("keep"), root.join("gone/a/link")).unwrap();
        symlink(root.join("keep/precious"), root.join("gone/file-link")).unwrap();
        let (freed, error) = remove(&[root.join("gone")], u64::MAX);
        assert_eq!((freed, error), (3 * 8192, None));
        assert!(!root.join("gone").exists());
        assert!(root.join("keep/precious").exists());
        symlink(root.join("keep"), root.join("top")).unwrap();
        remove(&[root.join("top")], u64::MAX);
        assert!(root.join("keep/precious").exists() && !root.join("top").is_symlink());
    }

    #[test]
    fn what_arrives_after_the_scan_stays_whatever_its_date() {
        let (_t, root) = tree();
        ["gone/x", "gone/a/b/y", "gone/c/z", "keep/precious"].iter().for_each(|f| age(&root.join(f), 20));
        fs::create_dir(root.join("keep/dir")).unwrap();
        fs::write(root.join("keep/dir/old"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(2100));
        let scan = secs() - 1;
        assert!(Command::new("cp").arg("-p").args([root.join("keep/precious"), root.join("gone/c/copy")]).status().unwrap().success());
        fs::rename(root.join("keep/dir"), root.join("gone/c/moved")).unwrap();
        fs::write(root.join("keep/precious"), "rewritten").unwrap();
        assert!(remove(&[root.join("gone"), root.join("keep/precious")], scan).1.is_some());
        for f in ["gone/c/copy", "gone/c/moved/old", "keep/precious"] {
            assert!(root.join(f).exists(), "{f}");
        }
        assert!(!root.join("gone/a").exists());
    }

    #[test]
    fn the_disk_is_asked_again_right_before_a_folder_goes() {
        let (_t, root) = tree();
        let scratch = root.join("Users/me/.cache/agent-scratch");
        for task in ["late", "swapped", "old"] {
            fs::create_dir_all(scratch.join(task).join("out")).unwrap();
            fs::write(scratch.join(task).join("log"), vec![1; 2 << 20]).unwrap();
        }
        let mut d = disk_at(&root, secs() + 30 * 86_400);
        let items = d.scan(&["agent-scratch".into()]);
        let late = scratch.join("late/out/result");
        fs::write(&late, "written while the index was read").unwrap();
        let when = std::time::SystemTime::now() + Duration::from_secs(30 * 86_400 - 60);
        fs::File::options().write(true).open(&late).unwrap().set_modified(when).unwrap();
        fs::rename(scratch.join("swapped"), root.join("first")).unwrap();
        fs::create_dir(scratch.join("swapped")).unwrap();
        let done = apply(&mut d, &items, &[], |_| {});
        assert!(late.exists() && scratch.join("late/log").exists() && scratch.join("swapped").exists() && !scratch.join("old").exists());
        assert_eq!((done[0].kept.len(), &done[0].error), (2, &None), "{:?}", done[0].kept);
    }

    #[test]
    fn data_moved_in_with_an_old_date_counts_as_new() {
        let (_t, root) = tree();
        let task = root.join("Users/me/.cache/agent-scratch/task");
        fs::create_dir_all(task.join("out/deep")).unwrap();
        fs::write(task.join("log"), vec![1; 2 << 20]).unwrap();
        age(&root.join("keep/precious"), 20);
        let made = secs();
        std::thread::sleep(Duration::from_millis(3100));
        fs::rename(root.join("keep"), task.join("out/deep/keep")).unwrap();
        let items = disk_at(&root, made + 1 + 3 * 86_400).scan(&["agent-scratch".into()]);
        assert!(items[0].entries[0].held.is_some());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_session_opened_while_its_transcript_is_compressed_loses_nothing() {
        let (_t, root) = tree();
        let text = "{\"role\":\"user\",\"text\":\"the same words again and again\"}\n".repeat(60_000);
        let dir = root.join("talks");
        fs::create_dir_all(&dir).unwrap();
        for n in 0..200 {
            let p = dir.join(format!("{n:03}.jsonl"));
            fs::write(&p, &text).unwrap();
            age(&p, 20);
        }
        let d = disk_at(&root, secs());
        let (error, talk) = std::thread::scope(|s| {
            let session = s.spawn(|| {
                loop {
                    let all: Vec<PathBuf> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
                    let (done, left): (Vec<_>, Vec<_>) =
                        all.into_iter().partition(|p| fs::symlink_metadata(p).is_ok_and(|m| is_compressed(&m)));
                    if !done.is_empty() && !left.is_empty() {
                        let p = left[left.len() / 2].clone();
                        let tail = Command::new("sh").arg("-c").arg("exec 3>>\"$0\"; sleep 4; echo resumed >&3").arg(&p).spawn();
                        return (p, tail.unwrap());
                    }
                }
            });
            let error = compress(std::slice::from_ref(&dir), 7, &d, &mut vec![]).1;
            let (p, mut writer) = session.join().unwrap();
            writer.wait().unwrap();
            (error, p)
        });
        assert_eq!(error, None);
        assert!(fs::read_to_string(&talk).unwrap().ends_with("resumed\n"));
        assert!(!dir.read_dir().unwrap().flatten().any(|e| e.path().to_string_lossy().contains("before-compressing")));
    }

    #[test]
    fn originals_left_by_a_crash_while_compressing_are_put_back() {
        let (_t, root) = tree();
        let d = disk_at(&root, secs());
        let (stage, talks) = (d.cache.join("compressing"), root.join("talks"));
        for dir in [&stage.join("in"), &stage.join("at"), &stage.join("out"), &stage.join("new"), &talks] {
            fs::create_dir_all(dir).unwrap();
        }
        let cases = [
            ("same", "a", Some("a")),
            ("resumed", "ab", Some("a")),
            ("both", "ab", Some("ac")),
            ("gone", "a", None),
            ("later", "a", Some("ab")),
        ];
        for (n, (name, original, now)) in cases.iter().enumerate() {
            let path = talks.join(format!("{name}.jsonl"));
            fs::write(stage.join("in").join(n.to_string()), original).unwrap();
            symlink(&path, stage.join("at").join(n.to_string())).unwrap();
            now.iter().for_each(|text| fs::write(&path, text).unwrap());
        }
        fs::write(talks.join("both.before-compressing-1.jsonl"), "from an earlier run").unwrap();
        let mut kept = vec![];
        assert_eq!(compress(std::slice::from_ref(&talks), 7, &d, &mut kept).1, None);
        let read = |f: &str| fs::read_to_string(talks.join(f)).unwrap();
        assert_eq!(["same", "resumed", "both", "gone", "later"].map(|f| read(&format!("{f}.jsonl"))), ["a", "ab", "ac", "a", "ab"]);
        assert_eq!(read("both.before-compressing-1.jsonl"), "from an earlier run");
        assert_eq!(read("both.before-compressing-2.jsonl"), "ab");
        assert!(kept.len() == 2 && kept.iter().any(|k| k.contains("both.before-compressing-2")) && !stage.exists(), "{kept:?}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn transcripts_rewritten_and_reopened_during_the_run_lose_nothing() {
        let (_t, root) = tree();
        let d = disk_at(&root, secs());
        let talks = root.join("talks");
        fs::create_dir_all(&talks).unwrap();
        let text = "{\"role\":\"user\",\"text\":\"the same words again and again\"}\n".repeat(6000);
        let talk = |n: usize| talks.join(format!("{n:03}.jsonl"));
        for n in 0..240 {
            fs::write(talk(n), &text).unwrap();
            age(&talk(n), 20);
        }
        let order: Vec<PathBuf> = fs::read_dir(&talks).unwrap().flatten().map(|e| e.path()).collect();
        let talk = |n: usize| order[n].clone();
        let compressed = |n: usize| fs::symlink_metadata(talk(n)).is_ok_and(|m| is_compressed(&m));
        let mut kept = vec![];
        std::thread::scope(|s| {
            s.spawn(|| {
                for n in (1..240).step_by(12) {
                    let end = Instant::now() + Duration::from_secs(5);
                    while !compressed(n - 1) && !compressed(n) && Instant::now() < end {}
                    if n % 24 == 1 {
                        fs::write(talks.join("draft.tmp"), format!("{text}said {n}\n")).unwrap();
                        fs::rename(talks.join("draft.tmp"), talk(n)).unwrap();
                    } else {
                        fs::OpenOptions::new().append(true).open(talk(n)).unwrap().write_all(format!("said {n}\n").as_bytes()).unwrap();
                    }
                }
            });
            assert_eq!(compress(std::slice::from_ref(&talks), 7, &d, &mut kept).1, None);
        });
        let all: String = fs::read_dir(&talks).unwrap().flatten().map(|e| fs::read_to_string(e.path()).unwrap()).collect();
        for n in (1..240).step_by(12) {
            assert!(all.contains(&format!("said {n}\n")), "{n} of {kept:?}");
        }
        assert!((0..240).all(|n| fs::read_to_string(talk(n)).unwrap().starts_with(&text)) && !d.cache.join("compressing").exists());
    }

    #[test]
    fn a_leftover_is_put_back_even_when_there_is_nothing_to_compress() {
        let (_t, root) = tree();
        let mut d = disk_at(&root, secs());
        let stage = d.cache.join("compressing");
        ["in", "at"].iter().for_each(|dir| fs::create_dir_all(stage.join(dir)).unwrap());
        fs::write(stage.join("in/0"), "the last words").unwrap();
        symlink(root.join("keep/talk.jsonl"), stage.join("at/0")).unwrap();
        assert_eq!(apply(&mut d, &[], &[], |_| {})[0].kept.len(), 1);
        assert_eq!(fs::read_to_string(root.join("keep/talk.jsonl")).unwrap(), "the last words");
    }

    #[test]
    fn an_original_that_cannot_be_put_back_stops_the_run_and_stays() {
        let (_t, root) = tree();
        let d = disk_at(&root, secs());
        let stage = d.cache.join("compressing");
        fs::create_dir_all(stage.join("in")).unwrap();
        fs::write(stage.join("in/0"), "only copy").unwrap();
        assert!(compress(&[root.join("keep")], 7, &d, &mut vec![]).1.unwrap().contains("in/0"));
        assert!(stage.join("in/0").exists());
    }

    #[test]
    fn a_session_opened_after_the_scan_keeps_its_scratch_folder() {
        let (_t, root) = tree();
        let id = "0a1b2c3d-1111-2222-3333-444455556666";
        let scratch = root.join("private/tmp/claude-501/-Users-me").join(id);
        fs::create_dir_all(&scratch).unwrap();
        fs::write(scratch.join("notes"), vec![1; 2 << 20]).unwrap();
        let sessions = root.join("Users/me/.claude/sessions");
        fs::create_dir_all(&sessions).unwrap();
        let mut d = disk_at(&root, secs() + 30 * 86_400);
        let items = d.scan(&["claude-scratch".into()]);
        assert_eq!(items[0].entries[0].held, None);
        let mut session = Command::new("sleep").arg("30").spawn().unwrap();
        fs::write(sessions.join("1.json"), json!({ "sessionId": id, "pid": session.id() }).to_string()).unwrap();
        let done = apply(&mut d, &items, &[], |_| {});
        session.kill().and_then(|()| session.wait()).unwrap();
        assert!(scratch.join("notes").exists() && done[0].kept[0].contains("session is open"), "{:?}", done[0].kept);
    }

    #[test]
    fn a_hard_link_elsewhere_keeps_its_bytes() {
        let (_t, root) = tree();
        fs::hard_link(root.join("gone/x"), root.join("keep/x")).unwrap();
        fs::hard_link(root.join("gone/c/z"), root.join("gone/a/z")).unwrap();
        assert_eq!(remove(&[root.join("gone")], u64::MAX), (2 * 8192, None));
        assert!(root.join("keep/x").exists());
    }

    #[test]
    fn what_cannot_go_is_reported_and_the_rest_goes() {
        let (_t, root) = tree();
        let locked = root.join("gone/a/b");
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o500)).unwrap();
        let (freed, error) = remove(&[root.join("gone")], u64::MAX);
        fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(freed, 2 * 8192);
        assert!(error.is_some() && locked.join("y").exists());
    }

    #[test]
    fn some_places_are_never_deleted() {
        let h = home();
        let bad = [
            PathBuf::from("/"),
            "/Users".into(),
            h.clone(),
            "relative".into(),
            h.join("x/../.."),
            h.join(".ssh/id"),
            h.join("Library/Application Support/Slack/Cookies"),
            h.join("Library/CloudStorage/x"),
            h.join("work/repo/.git"),
            h.join("Dropbox/site/node_modules"),
            h.join("OneDrive - Company/site/dist"),
            h.join("Nextcloud2/site/dist"),
        ];
        for p in bad {
            assert!(forbidden(&p).is_some(), "{}", p.display());
        }
        for p in [".npm/_cacache", "boxes/dist", "work/dropbox/dist"] {
            assert!(forbidden(&h.join(p)).is_none(), "{p}");
        }
        let (_t, root) = tree();
        fs::create_dir_all(root.join("CloudStorage/files")).unwrap();
        assert!(remove(&[root.join("CloudStorage")], u64::MAX).1.is_some());
        assert!(root.join("CloudStorage/files").exists());
    }

    #[test]
    #[should_panic(expected = "a test build only deletes inside a temp dir")]
    fn a_test_build_cannot_delete_outside_a_temp_dir() {
        remove(&[PathBuf::from("/nonexistent-diskwiz-test/x")], u64::MAX);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_compressed_transcript_reads_the_same_and_a_fresh_one_is_left_alone() {
        let (_t, root) = tree();
        let text = "{\"role\":\"user\",\"text\":\"the same words again and again\"}\n".repeat(8000);
        let (old, new) = (root.join("keep/old.jsonl"), root.join("keep/new.jsonl"));
        fs::write(&old, &text).unwrap();
        fs::write(&new, &text).unwrap();
        age(&old, 20);
        let disk = disk_at(&root, secs());
        let before = fs::metadata(&old).unwrap().blocks();
        let (won, error) = compress(&[root.join("keep")], 7, &disk, &mut vec![]);
        assert_eq!(error, None);
        assert_eq!(won, (before - fs::metadata(&old).unwrap().blocks()) * 512, "each file counts once");
        assert_eq!(fs::read_to_string(&old).unwrap(), text);
        let m = fs::metadata(&old).unwrap();
        assert!(is_compressed(&m) && disk.days(m.mtime() as u64) == 20, "keeps its date");
        assert!(!is_compressed(&fs::metadata(&new).unwrap()));
        let counted = list::list(&root.join("keep"), &mut Vec::new()).unwrap();
        let e = counted.entries.iter().find(|e| e.name == "old.jsonl").unwrap();
        assert_eq!(e.alloc, m.blocks() * 512, "the index sees the smaller size");
    }
}

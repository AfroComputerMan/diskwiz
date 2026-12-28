use crate::allowed;
use crate::docker;
use crate::list;
use crate::rules::{Disk, Entry, Rule, ago, tilde, version};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn find(disk: &Disk, rule: &Rule, kind: &str) -> Vec<Entry> {
    match kind {
        "deps" => deps(disk, rule),
        "builds" => builds(disk, rule, &CACHES),
        "outputs" => builds(disk, rule, &OUTPUTS),
        "pycache" => pycache(disk, rule),
        "npx" => installs(disk, rule, npx_installed),
        "uv" => installs(disk, rule, uv_installed),
        "daemons" => daemons(disk, rule),
        "nvm" => nvm(disk, rule),
        "mise" => mise(disk, rule),
        "installers" => installers(disk, rule),
        "claude-scratch" => claude_scratch(disk, rule),
        "transcripts" => transcripts(disk, rule),
        "docker-images" => images(disk, rule, false),
        "docker-dangling" => images(disk, rule, true),
        "docker-build-cache" => build_cache(disk, rule),
        "docker-volumes" => volumes(disk, true),
        "docker-data" => volumes(disk, false),
        other => unreachable!("rules.toml names an unknown kind {other}"),
    }
}

type Folders = [(&'static str, &'static [&'static str])];

const OUTPUTS: [(&str, &[&str]); 5] = [
    (".output", &["package.json"]),
    ("dist", &["package.json"]),
    ("build", &["package.json", "pubspec.yaml", "build.gradle", "build.gradle.kts", "CMakeLists.txt", "setup.py"]),
    ("coverage", &["package.json"]),
    ("target", &["pom.xml"]),
];

const CACHES: [(&str, &[&str]); 11] = [
    (".next", &["package.json"]),
    (".nuxt", &["package.json"]),
    (".svelte-kit", &["package.json"]),
    (".angular", &["package.json"]),
    (".turbo", &[]),
    (".parcel-cache", &[]),
    (".pytest_cache", &[]),
    (".mypy_cache", &[]),
    (".ruff_cache", &[]),
    (".gradle", &["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]),
    ("target", &["target/CACHEDIR.TAG"]),
];

#[derive(Clone)]
struct Checkout {
    root: PathBuf,
    moved: u64,
}

struct Checkouts<'a> {
    disk: &'a Disk,
    seen: HashMap<u32, Option<Checkout>>,
}

impl Checkouts<'_> {
    fn new(disk: &Disk) -> Checkouts<'_> {
        Checkouts { disk, seen: HashMap::new() }
    }

    fn of(&mut self, dir: u32) -> Option<Checkout> {
        let up = self.disk.ix.dir(dir).parent;
        if let Some(known) = self.seen.get(&up) {
            return known.clone();
        }
        let found = self.at(up);
        self.seen.insert(up, found.clone());
        found
    }

    fn at(&mut self, dir: u32) -> Option<Checkout> {
        let root = self.disk.ix.path(dir);
        if dir == 0 || root == self.disk.home {
            return None;
        }
        if allowed::is_shut(&root) {
            return None;
        }
        let git = root.join(".git");
        if self.disk.ix.child(dir, OsStr::new(".git")).is_some() {
            return Some(Checkout { moved: last_move(&git), root });
        }
        match fs::read_to_string(&git) {
            Ok(text) => {
                let linked = root.join(text.strip_prefix("gitdir:")?.trim());
                Some(Checkout { moved: last_move(&linked), root })
            }
            Err(_) => self.of(dir),
        }
    }
}

fn last_move(git: &Path) -> u64 {
    if allowed::is_shut(git) {
        return u64::from(crate::index::now());
    }
    let Ok(f) = fs::File::open(git.join("logs/HEAD")) else {
        return 0;
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let size = len.min(4096);
    let mut tail = vec![0; size as usize];
    let _ = f.read_exact_at(&mut tail, len - size);
    let text = String::from_utf8_lossy(&tail);
    let who = text.trim_end().lines().last().and_then(|l| l.split('\t').next()).unwrap_or("");
    who.rsplit(' ').nth(1).and_then(|t| t.parse().ok()).unwrap_or(0)
}

fn named(disk: &Disk, want: &[&str]) -> Vec<u32> {
    let all: Vec<&str> =
        CACHES.iter().chain(&OUTPUTS).map(|b| b.0).chain(["node_modules", ".venv", "venv", ".git", "__pycache__"]).collect();
    let set: HashSet<&OsStr> = all.iter().map(OsStr::new).collect();
    let mut found: Vec<u32> = disk.projects().into_iter().flat_map(|p| disk.ix.named(p, &set)).collect();
    found.retain(|&d| want.iter().any(|w| disk.ix.name(d) == *w));
    found
}

fn project_entry(disk: &Disk, dir: u32, rule: &Rule, home: &Option<Checkout>) -> Entry {
    let path = disk.ix.path(dir);
    let scope = home.as_ref().map_or_else(|| path.parent().unwrap_or(&path).to_path_buf(), |c| c.root.clone());
    let mut e = disk.entry(path, Some(dir), &scope, rule);
    let since = home.as_ref().map_or(0, |c| disk.days(c.moved));
    if home.is_some() && since < e.idle_days.unwrap_or(0) {
        e.idle_days = Some(since);
        if since < rule.idle && e.held.is_none() {
            e.held = Some(format!("project used {}", ago(since)));
        }
    }
    if e.held.is_none() && (e.path.join(".git").exists() || !disk.ix.named(dir, &[OsStr::new(".git")].into()).is_empty()) {
        e.held = Some("holds a git checkout".into());
    }
    e
}

fn reinstall(dir: &Path, root: Option<&Path>) -> Option<String> {
    let python = dir.file_name() != Some(OsStr::new("node_modules"));
    let table: &[(&str, &str)] = if python {
        &[
            ("uv.lock", "uv sync"),
            ("poetry.lock", "poetry install"),
            ("Pipfile.lock", "pipenv sync"),
            ("requirements.txt", "uv venv && uv pip install -r requirements.txt"),
            ("pyproject.toml", "uv venv && uv pip install -e ."),
        ]
    } else {
        &[
            ("pnpm-lock.yaml", "pnpm install"),
            ("yarn.lock", "yarn install"),
            ("bun.lock", "bun install"),
            ("bun.lockb", "bun install"),
            ("package-lock.json", "npm ci"),
            ("package.json", "npm install"),
        ]
    };
    let (locks, manifest) = table.split_at(table.len() - 1);
    let (near, root) = (dir.parent()?, root.filter(|_| !python));
    let places = [(Some(near), locks), (root, locks), (Some(near), manifest), (root, manifest)];
    places.into_iter().find_map(|(at, files)| {
        let (_, cmd) = files.iter().find(|(file, _)| at.is_some_and(|d| d.join(file).is_file()))?;
        let cmd = if dir.file_name() == Some(OsStr::new("venv")) {
            let cmd = cmd.replace("uv venv", "uv venv venv").replace("uv pip install", "uv pip install --python venv");
            cmd.replace("uv sync", "UV_PROJECT_ENVIRONMENT=venv uv sync")
        } else {
            (*cmd).to_owned()
        };
        Some(format!("cd {} && {cmd}", tilde(at?)))
    })
}

fn linked_from(dir: &Path, root: &Path) -> Option<PathBuf> {
    let rel = dir.strip_prefix(root).ok()?;
    let trees = fs::read_dir(root.join(".git/worktrees")).ok()?.flatten();
    let homes = trees.filter_map(|t| Some(Path::new(fs::read_to_string(t.path().join("gitdir")).ok()?.trim()).parent()?.to_owned()));
    homes.map(|h| h.join(rel)).find(|p| p.is_symlink() && p.canonicalize().is_ok_and(|p| p == dir))
}

fn deps(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let (mut out, mut repos) = (vec![], Checkouts::new(disk));
    for dir in named(disk, &["node_modules", ".venv", "venv"]) {
        let path = disk.ix.path(dir);
        if disk.ix.name(dir) != "node_modules" && !path.join("pyvenv.cfg").is_file() {
            continue;
        }
        let home = repos.of(dir);
        let mut e = project_entry(disk, dir, rule, &home);
        e.rebuild = reinstall(&path, home.as_ref().map(|c| c.root.as_path()));
        if e.rebuild.is_none() && e.held.is_none() {
            e.held = Some("no lockfile or manifest says how to rebuild it".into());
        }
        if e.held.is_none() {
            e.held = own_file(&path).map(|own| format!("holds {own}, which no installer puts there"));
        }
        if let Some(from) = home.as_ref().filter(|_| e.held.is_none()).and_then(|c| linked_from(&path, &c.root)) {
            e.held = Some(format!("{} links to it", tilde(&from)));
        }
        out.push((home.map(|c| c.root), e));
    }
    in_git(
        out,
        |root, rels| git(root, &["ls-files", "-z", "--"], rels),
        |answer, rel| answer.iter().any(|a| a.starts_with(rel)).then_some("committed to git"),
    )
}

fn own_file(dir: &Path) -> Option<String> {
    const PYTHON: [&str; 12] =
        ["bin", "include", "lib", "lib64", "share", "etc", "man", "pyvenv.cfg", ".gitignore", ".lock", ".DS_Store", "CACHEDIR.TAG"];
    const NODE: [&str; 17] = [
        ".package-lock.json",
        ".yarn-integrity",
        ".yarn-state.yml",
        ".modules.yaml",
        ".pnpm",
        ".pnpm-workspace-state.json",
        ".pnpm-workspace-state-v1.json",
        ".DS_Store",
        ".bin",
        ".cache",
        ".vite",
        ".vite-temp",
        ".mf",
        ".prisma",
        ".store",
        ".bun",
        ".deno",
    ];
    let stranger = |dir: &Path, known: &dyn Fn(&str, &fs::Metadata) -> bool| {
        let entries = fs::read_dir(dir).ok()?.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata()));
        entries.filter(|(name, meta)| !meta.as_ref().is_ok_and(|m| known(name, m))).map(|(name, _)| name).next()
    };
    if dir.file_name() == Some(OsStr::new("node_modules")) {
        return stranger(dir, &|name, meta| match name.chars().next() {
            Some('.') => NODE.contains(&name),
            Some('@') if meta.is_dir() => stranger(&dir.join(name), &|n, m| {
                m.is_symlink() || dir.join(name).join(n).join("package.json").is_file() || n == ".DS_Store"
            })
            .is_none(),
            _ => meta.is_symlink() || dir.join(name).join("package.json").is_file(),
        });
    }
    let script = |name: &str, meta: &fs::Metadata| {
        !meta.is_file() || meta.mode() & 0o111 != 0 || name.to_lowercase().contains("activate") || name.ends_with(".bat")
    };
    stranger(dir, &|name, _| PYTHON.contains(&name)).or_else(|| stranger(&dir.join("bin"), &script))
}

fn builds(disk: &Disk, rule: &Rule, folders: &Folders) -> Vec<Entry> {
    let (mut out, mut repos) = (vec![], Checkouts::new(disk));
    for dir in named(disk, &folders.iter().map(|b| b.0).collect::<Vec<_>>()) {
        let path = disk.ix.path(dir);
        let fits = |folders: &Folders| {
            let marked = |m: &[&str]| m.is_empty() || m.iter().any(|m| path.with_file_name(m).exists());
            folders.iter().any(|b| disk.ix.name(dir) == b.0 && marked(b.1))
        };
        if !fits(folders) || (folders != OUTPUTS && fits(&OUTPUTS)) {
            continue;
        }
        let home = repos.of(dir);
        let e = project_entry(disk, dir, rule, &home);
        if home.is_some() && e.size_kb >= 1024 {
            out.push((home.map(|h| h.root), e));
        }
    }
    let ignored = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--"];
    in_git(
        out,
        |root, rels| git(root, &ignored, rels),
        |answer, rel| (!answer.iter().any(|a| a.trim_end_matches('/') == rel)).then_some("not ignored by git, so it may be source"),
    )
}

fn in_git(
    rows: Vec<(Option<PathBuf>, Entry)>,
    ask: impl Fn(&Path, &[String]) -> Option<Vec<String>> + Sync,
    verdict: impl Fn(&[String], &str) -> Option<&'static str>,
) -> Vec<Entry> {
    let mut by_root: HashMap<PathBuf, Vec<String>> = HashMap::new();
    let rel = |root: &Path, e: &Entry| e.path.strip_prefix(root).ok().map(|p| p.to_string_lossy().into_owned());
    for (root, e) in rows.iter().filter(|(_, e)| e.held.is_none()) {
        if let Some(root) = root {
            by_root.entry(root.clone()).or_default().extend(rel(root, e));
        }
    }
    let jobs = std::sync::Mutex::new(by_root.into_iter());
    let answers = std::sync::Mutex::new(HashMap::new());
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                while let Some((root, rels)) = { jobs.lock().unwrap().next() } {
                    let answer = ask(&root, &rels);
                    answers.lock().unwrap().insert(root, answer);
                }
            });
        }
    });
    let answers = answers.into_inner().unwrap();
    rows.into_iter()
        .map(|(root, mut e)| {
            if let (None, Some(root)) = (&e.held, root) {
                e.held = match (answers.get(&root).and_then(Option::as_ref), rel(&root, &e)) {
                    (Some(a), Some(r)) => verdict(a, &r).map(str::to_owned),
                    _ => Some("git could not say whether it is committed".into()),
                };
            }
            e
        })
        .collect()
}

pub fn edited(checkout: &Path) -> bool {
    let link = fs::read_to_string(checkout.join(".git")).unwrap_or_default();
    let store = checkout.join(link.strip_prefix("gitdir: ").map_or(".git", str::trim));
    let log = fs::read(store.join("logs/HEAD")).unwrap_or_default();
    let committed = String::from_utf8_lossy(&log).contains("\tcommit");
    if committed
        || store.join("logs/refs/stash").exists()
        || store.join("worktrees").exists()
        || store.parent().is_some_and(|p| p.ends_with("worktrees"))
    {
        return true;
    }
    let changes = git(checkout, &["status", "--porcelain", "-z", "--untracked-files=all"], &[]);
    changes.is_none_or(|all| all.iter().any(|line| line != "?? .cargo-ok"))
}

fn git(root: &Path, args: &[&str], rels: &[String]) -> Option<Vec<String>> {
    let real = "/Library/Developer/CommandLineTools/usr/bin/git";
    let out = Command::new(if Path::new(real).exists() { real } else { "git" })
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "core.fsmonitor=false", "--literal-pathspecs", "-C"])
        .arg(root)
        .args(args)
        .args(rels)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    out.status.success().then(|| text.split('\0').filter(|l| !l.is_empty()).map(str::to_owned).collect())
}

fn pycache(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let (mut by_root, mut repos): (HashMap<PathBuf, Vec<u32>>, _) = (HashMap::new(), Checkouts::new(disk));
    for dir in named(disk, &["__pycache__"]) {
        if let Some(c) = repos.of(dir) {
            by_root.entry(c.root).or_default().push(dir);
        }
    }
    let sum = |dirs: &[u32], f: fn(&crate::index::Totals) -> u64| dirs.iter().map(|&d| f(&disk.totals[d as usize])).sum::<u64>() >> 10;
    by_root
        .into_iter()
        .filter_map(|(root, mut dirs)| {
            dirs.retain(|&d| only_bytecode(&disk.ix.path(d)));
            let mut e = project_entry(disk, *dirs.first()?, rule, &repos.of(dirs[0]));
            let newest = dirs.iter().map(|&d| u64::from(disk.totals[d as usize].newest)).max().unwrap_or(0);
            let idle = disk.days(newest);
            if e.held.is_none() && idle < rule.idle {
                e.held = Some(format!("used {}", ago(idle)));
            }
            e.label = format!("{} ({} folders)", tilde(&root), dirs.len());
            e.kb = sum(&dirs, |t| t.frees);
            e.size_kb = sum(&dirs, |t| t.bytes);
            e.idle_days = Some(idle);
            e.parts = dirs.iter().map(|&d| disk.ix.path(d)).collect();
            e.ino = fs::symlink_metadata(&root).map_or(0, |m| m.ino());
            e.path = root;
            Some(e)
        })
        .collect()
}

fn only_bytecode(dir: &Path) -> bool {
    let compiled = |n: &[u8]| [&b".pyc"[..], b".pyo", b".nbi", b".nbc"].iter().any(|end| n.ends_with(end));
    fs::read_dir(dir).is_ok_and(|mut all| {
        all.all(|e| e.is_ok_and(|e| e.file_type().is_ok_and(|t| t.is_file()) && compiled(e.file_name().as_encoded_bytes())))
    })
}

fn nvm_resolve(nvm: &Path, spec: &str, installed: &[String], depth: u8) -> Option<String> {
    let spec = spec.trim();
    if spec.is_empty() || depth > 5 || spec.contains("..") {
        return None;
    }
    if matches!(spec, "node" | "stable" | "current") {
        return installed.iter().max_by_key(|v| version(v)).cloned();
    }
    if let Ok(next) = fs::read_to_string(nvm.join("alias").join(spec)) {
        return nvm_resolve(nvm, &next, installed, depth + 1);
    }
    let want = spec.trim_start_matches('v');
    installed.iter().filter(|v| &v[1..] == want || v[1..].starts_with(&format!("{want}."))).max_by_key(|v| version(v)).cloned()
}

fn installs(disk: &Disk, rule: &Rule, installed: impl Fn(&Path) -> Option<u64>) -> Vec<Entry> {
    let mut entries = disk.matched(rule, &HashSet::new());
    for e in entries.iter_mut().filter(|e| e.held.is_none()) {
        e.held = match installed(&e.path) {
            Some(at) => list::written_after(&e.path, at).then(|| "a tool wrote files in it after it was installed".into()),
            None => Some("cannot tell what a tool wrote in it".into()),
        };
    }
    entries
}

fn npx_installed(dir: &Path) -> Option<u64> {
    fs::metadata(dir.join("node_modules/.package-lock.json")).ok().map(|m| m.mtime().max(0) as u64 + 5)
}

fn uv_installed(dir: &Path) -> Option<u64> {
    let made = fs::metadata(dir).ok()?.created().ok()?;
    made.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() + 60)
}

fn daemons(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let mut entries = disk.matched(rule, &HashSet::new());
    for e in entries.iter_mut().filter(|e| e.held.is_none() && e.path.join("omp.browser.headed.profile").exists()) {
        e.held = Some("holds a browser you may have signed in to".into());
    }
    entries
}

fn nvm(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let nvm = disk.home.join(".nvm");
    let mut entries = disk.matched(rule, &HashSet::new());
    let name = |e: &Entry| e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let installed: Vec<String> = entries.iter().map(name).filter(|n| n.starts_with('v')).collect();
    let pins = disk.projects().into_iter().flat_map(|p| {
        let below: Vec<u32> = disk.ix.children(p).collect();
        let deeper: Vec<u32> = below.iter().flat_map(|&c| disk.ix.children(c)).collect();
        [vec![p], below, deeper].concat()
    });
    let checkouts = named(disk, &[".git"]).into_iter().map(|d| disk.ix.dir(d).parent);
    let folders: HashSet<u32> = pins.chain(checkouts).collect();
    let files = folders.into_iter().flat_map(|d| [".nvmrc", ".node-version"].map(|f| disk.ix.path(d).join(f)));
    let (unread, files): (Vec<PathBuf>, Vec<PathBuf>) = files.partition(|f| allowed::is_shut(f));
    let pins: HashSet<String> = files.iter().filter_map(|f| fs::read_to_string(f).ok()).collect();
    let mut keep: HashSet<String> = pins.iter().filter_map(|p| nvm_resolve(&nvm, p, &installed, 0)).collect();
    let default = nvm_resolve(&nvm, "default", &installed, 0);
    let sure = default.is_some();
    keep.extend(default);
    for e in &mut entries {
        if !sure {
            e.held = Some("cannot tell which version is the default".into());
        } else if keep.contains(&name(e)) {
            e.held = Some("the default, or asked for by a project".into());
        } else if !unread.is_empty() {
            e.held = Some("macOS has not let diskwiz read what your projects ask for, see diskwiz allow".into());
        }
    }
    entries
}

fn mise(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let mut entries = disk.matched(rule, &HashSet::new());
    let tool = |e: &Entry| e.path.parent().map(Path::to_path_buf);
    let several = entries.iter().any(|a| entries.iter().any(|b| a.path != b.path && tool(a) == tool(b)));
    if !several {
        return vec![];
    }
    let ask = || serde_json::from_slice(&Command::new("mise").args(["ls", "--prunable", "--json"]).output().ok()?.stdout).ok();
    let answer: Value = disk.remember("mise.json", ask).unwrap_or_default();
    let spare: HashSet<&str> = answer
        .as_object()
        .into_iter()
        .flat_map(|tools| tools.values().filter_map(Value::as_array).flatten())
        .filter_map(|v| v["install_path"].as_str())
        .collect();
    entries.retain(|e| spare.contains(&*e.path.to_string_lossy()));
    entries
}

fn plist_version(app: &Path) -> String {
    let out = Command::new("plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist"))
        .output();
    out.ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).trim().into()).unwrap_or_default()
}

fn installer_name(stem: &str) -> (String, Vec<u64>) {
    const NOISE: [&str; 20] = [
        "arm64",
        "x64",
        "x86",
        "amd64",
        "aarch64",
        "universal",
        "darwin",
        "mac",
        "macos",
        "osx",
        "intel",
        "apple",
        "installer",
        "setup",
        "latest",
        "stable",
        "release",
        "beta",
        "silicon",
        "signed",
    ];
    let words: Vec<&str> = stem.split(['-', '_', ' ']).filter(|w| !w.is_empty()).collect();
    let versioned = |w: &str| {
        let digits = w.trim_start_matches(['v', 'V']);
        digits.starts_with(|c: char| c.is_ascii_digit()) && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    let noise = |w: &&str| versioned(w) || NOISE.contains(&w.to_lowercase().as_str());
    let end = words.iter().position(noise).unwrap_or(words.len());
    let version = words.iter().find(|w| versioned(w)).map_or(vec![], |w| numbers(w));
    let name = if words[end..].iter().all(noise) { letters(&words[..end].concat()) } else { String::new() };
    (name, version)
}

fn letters(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

fn numbers(s: &str) -> Vec<u64> {
    let mut v: Vec<u64> = s.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect();
    while v.last() == Some(&0) {
        v.pop();
    }
    v
}

fn installers(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let apps = disk.glob(&["/Applications/*.app".into(), "~/Applications/*.app".into()]);
    let mut entries = disk.matched(rule, &HashSet::new());
    for e in entries.iter_mut().filter(|e| e.held.is_none()) {
        let (name, version) = installer_name(&e.path.file_stem().unwrap_or_default().to_string_lossy());
        let app = apps.iter().find(|a| !name.is_empty() && letters(&a.file_stem().unwrap_or_default().to_string_lossy()) == name);
        e.held = match app {
            Some(app) if numbers(&plist_version(app)) < version => Some("newer than the installed app".into()),
            None => Some("no such app is installed".into()),
            Some(_) if !downloaded(&e.path) => Some("nothing says it was downloaded".into()),
            _ => None,
        };
    }
    entries
}

#[cfg(target_os = "macos")]
fn downloaded(file: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(file.as_os_str().as_encoded_bytes()) else { return false };
    let mark = c"com.apple.quarantine".as_ptr();
    file.is_file() && unsafe { libc::getxattr(path.as_ptr(), mark, std::ptr::null_mut(), 0, 0, libc::XATTR_NOFOLLOW) } > 0
}

#[cfg(not(target_os = "macos"))]
fn downloaded(_: &Path) -> bool {
    false
}

fn claude_scratch(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let sessions: Vec<Value> =
        disk.glob(&["~/.claude/sessions/*.json".into()]).iter().filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok()).collect();
    let mut entries = disk.matched(rule, &HashSet::new());
    for e in &mut entries {
        let id = e.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let project = e.path.parent().and_then(Path::file_name).unwrap_or_default().to_owned();
        let live = disk.live.as_ref().ok();
        let running = live.is_none_or(|l| {
            let pid = sessions.iter().find(|s| s["sessionId"] == *id).and_then(|s| s["pid"].as_i64());
            l.mentions(&id).is_some() || pid.is_some_and(|p| l.alive(p as i32))
        });
        let talk = disk.home.join(".claude/projects").join(&project).join(format!("{id}.jsonl"));
        let last = fs::metadata(talk).map_or(0, |m| m.mtime().max(0) as u64);
        if running {
            e.held = Some("its session is open".into());
        } else if disk.days(last) < rule.idle && e.held.is_none() {
            e.held = Some("its session was used today".into());
        }
        let repos = disk.ix.find(&e.path).map_or(0, |d| disk.ix.named(d, &[OsStr::new(".git")].into()).len());
        e.label = match repos {
            0 => project.to_string_lossy().into_owned(),
            n => format!("{} (holds {n} git checkouts)", project.to_string_lossy()),
        };
    }
    entries
}

const SHRINKS_TO: f64 = 0.42;

pub fn compressed_list(cache: &Path) -> PathBuf {
    cache.join("compressed")
}

fn transcripts(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let text = fs::read_to_string(compressed_list(&disk.cache)).unwrap_or_default();
    let done: HashSet<&str> = text.lines().collect();
    let mut entries = disk.matched(&Rule { idle: 0, ..rule.clone() }, &HashSet::new());
    for e in &mut entries {
        e.held = None;
        let Some(top) = disk.ix.find(&e.path) else {
            continue;
        };
        let (mut stack, mut bytes) = (vec![top], 0);
        while let Some(d) = stack.pop() {
            let dir = disk.ix.dir(d);
            let own = dir.alloc;
            if own > 64 << 10 && disk.days(u64::from(dir.mtime)) >= rule.idle {
                let path = disk.ix.path(d);
                if !done.contains(format!("{own} {}", path.display()).as_str()) {
                    bytes += own;
                    e.parts.push(path);
                }
            }
            stack.extend(disk.ix.children(d).filter(|&c| disk.ix.name(c) != "memory"));
        }
        e.size_kb = bytes >> 10;
        e.kb = (e.size_kb as f64 * (1.0 - SHRINKS_TO)) as u64;
    }
    entries.retain(|e| !e.parts.is_empty());
    entries
}

fn docker_entry(name: &str, label: String, bytes: u64) -> Entry {
    Entry { path: name.into(), label, kb: bytes >> 10, size_kb: bytes >> 10, ..Entry::default() }
}

fn images(disk: &Disk, rule: &Rule, dangling: bool) -> Vec<Entry> {
    let answer = docker::call(&disk.home, "GET", "/system/df?type=image", 20).unwrap_or_default();
    let mut out = vec![];
    for i in answer["Images"].as_array().into_iter().flatten() {
        let tags: Vec<&str> =
            i["RepoTags"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|t| *t != "<none>:<none>").collect();
        if i["Containers"].as_i64() != Some(0) || tags.is_empty() != dangling {
            continue;
        }
        let bytes = i["Size"].as_u64().unwrap_or(0).saturating_sub(i["SharedSize"].as_u64().unwrap_or(0));
        let days = disk.days(i["Created"].as_u64().unwrap_or(0));
        let id = i["Id"].as_str().unwrap_or_default();
        let digest = i["RepoDigests"].as_array().and_then(|d| d.first()?.as_str());
        let name = if dangling { digest.unwrap_or(&id[..id.len().min(19)]).into() } else { tags.join(", ") };
        let mut e = docker_entry(id, format!("{name}, built {}, last use unknown", ago(days)), bytes);
        e.rebuild = Some(match digest {
            Some(d) => format!("docker pull {d}"),
            None => "build it again, no registry has it".into(),
        });
        if days < rule.idle {
            e.held = Some(format!("built {}", ago(days)));
        } else if digest.is_none() && !dangling {
            e.held = Some("made on this Mac, no registry has it".into());
        } else if digest.is_none() && !built(disk, id) {
            e.held = Some("not made by a build, so nothing brings it back".into());
        }
        out.push(e);
    }
    out
}

fn built(disk: &Disk, image: &str) -> bool {
    let steps = docker::call(&disk.home, "GET", &format!("/images/{image}/history"), 20).unwrap_or_default();
    let last = |k: &str| steps[0][k].as_str().unwrap_or_default().to_owned();
    last("Comment").starts_with("buildkit") || last("CreatedBy").contains("#(nop)")
}

fn build_cache(disk: &Disk, rule: &Rule) -> Vec<Entry> {
    let answer = docker::call(&disk.home, "GET", "/system/df?type=build-cache", 20).unwrap_or_default();
    let steps = answer["BuildCache"].as_array().into_iter().flatten().filter(|s| s["InUse"] != true && s["Shared"] != true);
    let old = |s: &&Value| disk.days(s["LastUsedAt"].as_str().map_or(0, docker::seconds)) >= rule.idle;
    let (old, new): (Vec<&Value>, Vec<&Value>) = steps.partition(old);
    let entry = |name: &str, steps: Vec<&Value>| docker_entry(name, name.into(), steps.iter().filter_map(|s| s["Size"].as_u64()).sum());
    let recent = Entry { held: Some("a build used it recently".into()), ..entry("build cache still in use", new) };
    [entry("build cache", old), recent].into_iter().filter(|e| e.kb > 0).collect()
}

fn volume_sizes(disk: &Disk) -> HashMap<String, u64> {
    let ask = || {
        let answer = docker::call(&disk.home, "GET", "/system/df?type=volume", 60).ok()?;
        let rows = answer["Volumes"].as_array()?.iter();
        Some(rows.filter_map(|v| Some((v["Name"].as_str()?.to_owned(), v["UsageData"]["Size"].as_i64()?.max(0) as u64))).collect())
    };
    disk.remember("volumes.json", ask).unwrap_or_default()
}

fn volumes(disk: &Disk, packages: bool) -> Vec<Entry> {
    let Ok(list) = docker::call(&disk.home, "GET", "/volumes", 20) else {
        return vec![];
    };
    let Ok(containers) = docker::call(&disk.home, "GET", "/containers/json?all=true", 20) else {
        return vec![];
    };
    let names: Vec<String> = list["Volumes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["Name"].as_str().map(str::to_owned))
        .filter(|n| docker::holds_packages(n) == packages)
        .collect();
    if names.is_empty() {
        return vec![];
    }
    let sizes = volume_sizes(disk);
    names
        .iter()
        .map(|n| {
            let mounts = |c: &&Value| c["Mounts"].as_array().into_iter().flatten().any(|m| m["Name"] == **n);
            let users = containers.as_array().into_iter().flatten().filter(mounts).count();
            let mut e = docker_entry(n, format!("{n} ({users} containers)"), sizes.get(n).copied().unwrap_or(0));
            e.held = (users > 0).then(|| "a container uses it, remove that one first if you do not need it".into());
            e
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installers_are_matched_to_apps_by_name_and_version() {
        assert_eq!(installer_name("Bionic-1.1.5-1-arm64"), ("bionic".into(), vec![1, 1, 5]));
        assert_eq!(installer_name("Grok_Bot_0.58.0"), ("grokbot".into(), vec![0, 58]));
        assert_eq!(installer_name("Docker"), ("docker".into(), vec![]));
        assert_eq!(installer_name("Notes-mac-backup").0, "", "a backup is no installer");
        assert_eq!(installer_name("Notes-1backup"), ("notes1backup".into(), vec![]));
        assert!(numbers("1.10") > numbers("1.9.3"));
        assert_eq!(numbers("4.0"), numbers("4"));
    }

    #[test]
    fn a_pin_resolves_to_the_highest_installed_match() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("alias/lts")).unwrap();
        fs::write(dir.path().join("alias/default"), "lts/jod\n").unwrap();
        fs::write(dir.path().join("alias/lts/jod"), "v22.23.5\n").unwrap();
        let have: Vec<String> = ["v18.12.1", "v22.9.0", "v22.23.5"].map(String::from).into();
        let r = |s: &str| nvm_resolve(dir.path(), s, &have, 0);
        assert_eq!(r("default").as_deref(), Some("v22.23.5"));
        assert_eq!(r("22").as_deref(), Some("v22.23.5"));
        assert_eq!(r("v18.12.1").as_deref(), Some("v18.12.1"));
        assert_eq!(r("20"), None);
    }

    #[test]
    fn the_rebuild_command_comes_from_the_lockfile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("packages/a")).unwrap();
        for f in ["pnpm-lock.yaml", "package.json", "packages/a/package.json"] {
            fs::write(root.join(f), "").unwrap();
        }
        assert!(reinstall(&root.join("node_modules"), Some(root)).unwrap().ends_with("&& pnpm install"));
        assert!(reinstall(&root.join("packages/a/node_modules"), Some(root)).unwrap().ends_with("&& pnpm install"));
        assert_eq!(reinstall(&root.join(".venv"), Some(root)), None);
        fs::write(root.join("packages/a/package-lock.json"), "").unwrap();
        fs::write(root.join("uv.lock"), "").unwrap();
        assert!(reinstall(&root.join("packages/a/node_modules"), Some(root)).unwrap().ends_with("packages/a && npm ci"));
        assert_eq!(reinstall(&root.join("packages/a/.venv"), Some(root)), None, "the root lockfile describes another environment");
    }
}

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use memmap2::MmapMut;

use crate::list::{self, Entry, Kind, OPENED};
use crate::{allowed, events};

const MAGIC: u64 = u64::from_le_bytes(*b"dskwiz04");
const REC: usize = 64;
const NONE: u32 = u32::MAX;
const WORKERS: usize = 16;
pub const BIG: u64 = 5 << 20;
const NEVER_WALK: &str = "CloudStorage";
const MAX_GAP: u64 = 6_000_000;
const CROWD: u32 = 5_000;
const CROWD_WAIT: u32 = 600;
const PATIENCE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 8 } else { 60 });

const DEAD: u16 = 1;
pub const PRIVATE: u16 = 2;
pub const FOREIGN: u16 = 4;
pub const READONLY: u16 = 8;
pub const LOCKED: u16 = 16;
pub const SKIPPED: u16 = 32;
const HAS_BIG: u16 = 64;
const STALE: u16 = 128;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Dir {
    pub parent: u32,
    first_child: u32,
    next: u32,
    name_off: u32,
    name_len: u16,
    pub flags: u16,
    hash: u32,
    pub alloc: u64,
    private: u64,
    ino: u64,
    files: u32,
    pub mtime: u32,
    atime: u32,
    listed: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Big {
    dir: u32,
    name_off: u32,
    name_len: u16,
    dead: u16,
    mtime: u32,
    atime: u32,
    nlink: u32,
    alloc: u64,
    private: u64,
    _pad: [u64; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Header {
    magic: u64,
    event: u64,
    log_uuid: [u8; 16],
    walked: u64,
    len: u32,
    dead: u32,
    dirty: u32,
    _pad: u32,
}

struct Table<T> {
    file: File,
    map: MmapMut,
    len: usize,
    _t: std::marker::PhantomData<T>,
}

impl<T: Copy> Table<T> {
    fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        if (file.metadata()?.len() as usize) < REC * 2 {
            file.set_len((REC * 1024) as u64)?;
        }
        let map = unsafe { MmapMut::map_mut(&file)? };
        Ok(Table { file, map, len: 0, _t: std::marker::PhantomData })
    }
    fn cap(&self) -> usize {
        self.map.len() / size_of::<T>()
    }
    fn all(&self) -> &[T] {
        unsafe { std::slice::from_raw_parts(self.map.as_ptr().cast(), self.len) }
    }
    fn all_mut(&mut self) -> &mut [T] {
        unsafe { std::slice::from_raw_parts_mut(self.map.as_mut_ptr().cast(), self.len) }
    }
    fn reserve(&mut self, extra: usize) -> io::Result<()> {
        if self.len + extra > self.cap() {
            let size = ((self.len + extra) * size_of::<T>()).next_power_of_two().max(1 << 16);
            self.file.set_len(size as u64)?;
            self.map = unsafe { MmapMut::map_mut(&self.file)? };
        }
        Ok(())
    }
    fn push(&mut self, items: &[T]) -> io::Result<usize> {
        self.reserve(items.len())?;
        let at = self.len;
        self.len += items.len();
        self.all_mut()[at..].copy_from_slice(items);
        Ok(at)
    }
}

pub struct Index {
    head: Table<Header>,
    dirs: Table<Dir>,
    names: Table<u8>,
    bigs: Table<Big>,
    root: PathBuf,
    lock: File,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Totals {
    pub bytes: u64,
    pub frees: u64,
    pub stuck: u64,
    pub newest: u32,
    pub read: u32,
    pub hidden: bool,
}

#[derive(Debug)]
pub struct BigFile {
    pub path: PathBuf,
    pub bytes: u64,
    pub frees: u64,
    pub mtime: u32,
    pub atime: u32,
}

pub fn now() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as u32)
}

fn hash(name: &[u8]) -> u32 {
    name.iter().fold(0x811c_9dc5, |h, b| (h ^ u32::from(*b)).wrapping_mul(0x0100_0193))
}

pub fn data_root() -> PathBuf {
    if let Some(p) = std::env::var_os("DISKWIZ_ROOT") {
        if !cfg!(debug_assertions) {
            panic!("DISKWIZ_ROOT is for tests, and this release build would clean the real disk");
        }
        return p.into();
    }
    let mac = Path::new("/System/Volumes/Data");
    if mac.is_dir() { mac.into() } else { "/".into() }
}

struct Listed {
    alloc: u64,
    private: u64,
    files: u32,
    mtime: u32,
    atime: u32,
    flags: u16,
    ino: u64,
    subs: Vec<Entry>,
    bigs: Vec<Entry>,
}

fn read_dir(path: &Path, dev: i32, buf: &mut Vec<u8>) -> io::Result<Listed> {
    let l = list::list(path, buf)?;
    let mut out = Listed { alloc: 0, private: 0, files: 0, mtime: 0, atime: 0, flags: 0, ino: l.ino, subs: vec![], bigs: vec![] };
    if l.dev != dev {
        out.flags = SKIPPED;
        return Ok(out);
    }
    for e in l.entries {
        out.mtime = out.mtime.max(e.touched());
        if e.kind == Kind::Dir {
            out.subs.push(e);
            continue;
        }
        out.alloc += e.share();
        out.private += e.frees();
        out.files += 1;
        out.atime = out.atime.max(e.atime);
        if e.locked {
            out.flags |= LOCKED;
        }
        if e.alloc >= BIG {
            out.bigs.push(e);
        }
    }
    Ok(out)
}

fn give_up_when_stuck<T>(work: impl FnOnce() -> T) -> T {
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let guard = s.spawn(|| {
            let (mut seen, mut since) = (0, Instant::now());
            while !done.load(Ordering::Acquire) {
                let opened = OPENED.load(Ordering::Relaxed);
                if opened != seen {
                    (seen, since) = (opened, Instant::now());
                } else if since.elapsed() > PATIENCE {
                    eprintln!("diskwiz: a folder does not open, macOS may be asking for permission in a dialog");
                    std::process::exit(1);
                }
                std::thread::park_timeout(Duration::from_secs(1));
            }
        });
        let out = work();
        done.store(true, Ordering::Release);
        guard.thread().unpark();
        out
    })
}

fn denied(e: &io::Error) -> u16 {
    match e.raw_os_error() {
        Some(libc::EPERM) => PRIVATE,
        Some(libc::EACCES) => FOREIGN,
        _ => SKIPPED,
    }
}

impl Index {
    pub fn open(dir: &Path, root: &Path, rebuild: bool) -> io::Result<(Index, bool)> {
        let lock = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("index.lock"))?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut ix = Index {
            head: Table::open(&dir.join("index.head"))?,
            dirs: Table::open(&dir.join("index.dirs"))?,
            names: Table::open(&dir.join("index.names"))?,
            bigs: Table::open(&dir.join("index.bigs"))?,
            root: root.into(),
            lock,
        };
        ix.head.len = 1;
        let h = ix.header();
        let uuid = events::log_uuid(root);
        let names = std::fs::metadata(dir.join("index.names"))?.len();
        let usable =
            h.magic == MAGIC && h.dirty == 0 && h.log_uuid == uuid && h.len as usize <= ix.dirs.cap() && h.len > 0 && h.dead < h.len / 3;
        if usable {
            ix.dirs.len = h.len as usize;
            ix.names.len = names as usize;
            ix.bigs.len = ix.bigs.all_len();
        }
        allowed::look();
        let walk = give_up_when_stuck(|| {
            let walk = !usable || rebuild || !ix.refresh()?;
            if walk {
                ix.walk_all(uuid)?;
            }
            io::Result::Ok(walk)
        })?;
        unsafe { libc::flock(ix.lock.as_raw_fd(), libc::LOCK_SH) };
        Ok((ix, walk))
    }

    fn header(&self) -> Header {
        self.head.all()[0]
    }

    fn walk_all(&mut self, log_uuid: [u8; 16]) -> io::Result<()> {
        let event = events::current();
        self.head.all_mut()[0] = Header { magic: MAGIC, event, log_uuid, walked: u64::from(now()), len: 0, dead: 0, dirty: 1, _pad: 0 };
        self.dirs.len = 0;
        self.names.len = 0;
        self.bigs.len = 0;
        let ino = std::fs::metadata(&self.root)?.ino();
        self.append(NONE, OsStr::new(""), ino)?;
        self.walk(vec![(0, self.root.clone())])?;
        self.seal(event)
    }

    fn seal(&mut self, event: u64) -> io::Result<()> {
        self.names.file.set_len(self.names.len as u64)?;
        self.names.map = unsafe { MmapMut::map_mut(&self.names.file)? };
        self.bigs.seal();
        let len = self.dirs.len as u32;
        self.dirs.map.flush_async()?;
        let h = &mut self.head.all_mut()[0];
        h.len = len;
        h.event = event;
        h.dirty = 0;
        Ok(())
    }

    fn append(&mut self, parent: u32, name: &OsStr, ino: u64) -> io::Result<u32> {
        let name = name.as_bytes();
        let name_off = self.names.push(name)? as u32;
        let next = if parent == NONE { NONE } else { self.dirs.all()[parent as usize].first_child };
        let dir = Dir { parent, first_child: NONE, next, name_off, name_len: name.len() as u16, hash: hash(name), ino, ..Dir::default() };
        let id = self.dirs.push(&[dir])? as u32;
        if parent != NONE {
            self.dirs.all_mut()[parent as usize].first_child = id;
        }
        Ok(id)
    }

    fn walk(&mut self, seed: Vec<(u32, PathBuf)>) -> io::Result<()> {
        struct Queue {
            stack: Vec<(u32, PathBuf)>,
            live: usize,
            error: Option<io::Error>,
        }
        let dev = std::fs::metadata(&self.root)?.dev() as i32;
        let live = seed.len();
        let q = Mutex::new((Queue { stack: seed, live, error: None }, self));
        let wake = Condvar::new();
        std::thread::scope(|s| {
            for _ in 0..WORKERS {
                s.spawn(|| {
                    let mut buf = Vec::new();
                    loop {
                        let (id, path) = {
                            let mut g = q.lock().unwrap();
                            loop {
                                if g.0.live == 0 {
                                    return;
                                }
                                if let Some(j) = g.0.stack.pop() {
                                    break j;
                                }
                                g = wake.wait(g).unwrap();
                            }
                        };
                        let got = read_dir(&path, dev, &mut buf);
                        let mut g = q.lock().unwrap();
                        let (queue, ix) = &mut *g;
                        let store = || -> io::Result<()> {
                            for (sub, e) in ix.store(id, got)? {
                                queue.stack.push((sub, path.join(&e)));
                                queue.live += 1;
                            }
                            Ok(())
                        };
                        if let Err(e) = store() {
                            queue.error = Some(e);
                            queue.live -= queue.stack.len();
                            queue.stack.clear();
                        }
                        queue.live -= 1;
                        wake.notify_all();
                    }
                });
            }
        });
        q.into_inner().unwrap().0.error.map_or(Ok(()), Err)
    }

    fn store(&mut self, id: u32, got: io::Result<Listed>) -> io::Result<Vec<(u32, std::ffi::OsString)>> {
        let l = match got {
            Ok(l) => l,
            Err(e) => {
                let d = &mut self.dirs.all_mut()[id as usize];
                if e.kind() == io::ErrorKind::WouldBlock {
                    d.flags |= if d.listed == 0 { STALE | PRIVATE } else { STALE };
                    return Ok(vec![]);
                }
                d.flags = d.flags & READONLY | denied(&e);
                (d.alloc, d.private, d.files) = (0, 0, 0);
                return Ok(vec![]);
            }
        };
        let d = &mut self.dirs.all_mut()[id as usize];
        let had_big = d.flags & HAS_BIG != 0;
        d.flags = d.flags & READONLY | l.flags;
        d.listed = now();
        (d.alloc, d.private, d.files, d.mtime, d.atime, d.ino) = (l.alloc, l.private, l.files, l.mtime, l.atime, l.ino);
        if had_big {
            self.bigs.forget(id);
        }
        if !l.bigs.is_empty() {
            self.dirs.all_mut()[id as usize].flags |= HAS_BIG;
            self.bigs.add(id, &l.bigs, &mut self.names)?;
        }

        let mut known: Vec<u32> = self.children(id).collect();
        let mut fresh = vec![];
        for e in l.subs {
            let h = hash(e.name.as_bytes());
            let at = known.iter().position(|&c| {
                let k = &self.dirs.all()[c as usize];
                k.hash == h && k.ino == e.ino && self.name(c) == e.name
            });
            let sub = match at {
                Some(i) => known.swap_remove(i),
                None => {
                    let sub = self.append(id, &e.name, e.ino)?;
                    if e.mount || e.name == NEVER_WALK {
                        self.dirs.all_mut()[sub as usize].flags = SKIPPED;
                    } else {
                        fresh.push((sub, e.name));
                    }
                    sub
                }
            };
            let s = &mut self.dirs.all_mut()[sub as usize];
            s.flags = if e.writable { s.flags & !READONLY } else { s.flags | READONLY };
        }
        for gone in known {
            self.kill(gone);
        }
        Ok(fresh)
    }

    fn kill(&mut self, id: u32) {
        let mut stack = vec![id];
        let mut n = 0;
        while let Some(i) = stack.pop() {
            stack.extend(self.children(i));
            let d = &mut self.dirs.all_mut()[i as usize];
            let had_big = d.flags & HAS_BIG != 0;
            d.flags |= DEAD;
            (d.alloc, d.private, d.files) = (0, 0, 0);
            n += 1;
            if had_big {
                self.bigs.forget(i);
            }
        }
        self.head.all_mut()[0].dead += n;
    }

    fn refresh(&mut self) -> io::Result<bool> {
        let since = self.header().event;
        let Some(log) = events::since(&self.root, since, MAX_GAP) else {
            return Ok(false);
        };
        self.head.all_mut()[0].dirty = 1;
        let dev = std::fs::metadata(&self.root)?.dev() as i32;
        let mut seen = HashSet::new();
        let mut known: Vec<(u32, PathBuf)> = vec![];
        for (p, deep) in log.dirs {
            let Some(id) = self.find(&p) else { continue };
            let mut stack = vec![(id, self.root.join(self.relative(&p)))];
            while let Some((id, path)) = stack.pop() {
                if self.dir(id).flags & SKIPPED != 0 {
                    continue;
                }
                if deep {
                    stack.extend(self.children(id).map(|c| (c, path.join(self.name(c)))));
                }
                if seen.insert(id) {
                    known.push((id, path));
                }
            }
        }
        let time = now();
        let waiting = |d: &Dir| d.files >= CROWD && time.saturating_sub(d.listed) < CROWD_WAIT;
        for id in 0..self.dirs.len as u32 {
            let d = self.dir(id);
            if d.flags & (STALE | DEAD) == STALE && !waiting(d) && seen.insert(id) {
                known.push((id, self.root.join(self.relative(&self.path(id)))));
            }
        }
        known.retain(|&(id, _)| {
            let wait = waiting(&self.dirs.all()[id as usize]);
            if wait {
                self.dirs.all_mut()[id as usize].flags |= STALE;
            }
            !wait
        });
        if known.len() > 1_000 + self.dirs.len / 4 {
            return Ok(false);
        }
        known.sort_by_key(|k| k.0);
        let next = AtomicUsize::new(0);
        let got: Mutex<Vec<(usize, io::Result<Listed>)>> = Mutex::new(vec![]);
        std::thread::scope(|s| {
            for _ in 0..WORKERS.min(known.len()) {
                s.spawn(|| {
                    let mut buf = Vec::new();
                    while let Some((i, k)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|i| Some((i, known.get(i)?))) {
                        let l = read_dir(&k.1, dev, &mut buf);
                        got.lock().unwrap().push((i, l));
                    }
                });
            }
        });
        let mut got = got.into_inner().unwrap();
        got.sort_by_key(|g| g.0);
        let mut todo = vec![];
        for (i, l) in got {
            let (id, path) = &known[i];
            if self.dirs.all()[*id as usize].flags & DEAD != 0 {
                continue;
            }
            if matches!(&l, Err(e) if e.kind() == io::ErrorKind::NotFound) {
                continue;
            }
            for (sub, name) in self.store(*id, l)? {
                todo.push((sub, path.join(name)));
            }
        }
        self.walk(todo)?;
        self.seal(log.last)?;
        Ok(true)
    }

    pub fn age(&self) -> u32 {
        now().saturating_sub(self.header().walked as u32)
    }

    pub fn dir(&self, id: u32) -> &Dir {
        &self.dirs.all()[id as usize]
    }

    pub fn name(&self, id: u32) -> &OsStr {
        let d = &self.dirs.all()[id as usize];
        OsStr::from_bytes(&self.names.all()[d.name_off as usize..][..d.name_len as usize])
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let dirs = self.dirs.all();
        let mut at = dirs[id as usize].first_child;
        std::iter::from_fn(move || {
            while at != NONE {
                let c = at;
                at = dirs[c as usize].next;
                if dirs[c as usize].flags & DEAD == 0 {
                    return Some(c);
                }
            }
            None
        })
    }

    pub fn child(&self, id: u32, name: &OsStr) -> Option<u32> {
        let h = hash(name.as_bytes());
        self.children(id).find(|&c| self.dirs.all()[c as usize].hash == h && self.name(c) == name)
    }

    fn relative<'a>(&self, p: &'a Path) -> &'a Path {
        p.strip_prefix(&self.root).or_else(|_| p.strip_prefix("/")).unwrap_or(p)
    }

    pub fn find(&self, p: &Path) -> Option<u32> {
        self.relative(p).components().try_fold(0, |id, c| match c {
            std::path::Component::Normal(n) => self.child(id, n),
            _ => None,
        })
    }

    pub fn path(&self, id: u32) -> PathBuf {
        let mut parts = vec![];
        let mut at = id;
        while at != 0 {
            parts.push(self.name(at));
            at = self.dirs.all()[at as usize].parent;
        }
        let base = if self.root == Path::new("/System/Volumes/Data") { Path::new("/") } else { &self.root };
        parts.iter().rev().fold(base.to_path_buf(), |p, n| p.join(n))
    }

    pub fn totals(&self) -> Vec<Totals> {
        let dirs = self.dirs.all();
        let mut t = vec![Totals::default(); dirs.len()];
        for i in (0..dirs.len()).rev() {
            let d = &dirs[i];
            if d.flags & DEAD != 0 {
                continue;
            }
            let own = &mut t[i];
            own.bytes += d.alloc;
            own.frees += d.private;
            own.newest = own.newest.max(if d.flags & STALE == 0 { d.mtime } else { now() });
            own.read = own.read.max(d.atime);
            own.hidden |= d.flags & (PRIVATE | FOREIGN) != 0;
            if d.flags & (READONLY | LOCKED) != 0 {
                own.stuck += d.alloc;
            }
            let own = *own;
            if d.parent != NONE {
                let p = &mut t[d.parent as usize];
                p.bytes += own.bytes;
                p.frees += own.frees;
                p.stuck += own.stuck;
                p.newest = p.newest.max(own.newest);
                p.read = p.read.max(own.read);
                p.hidden |= own.hidden;
            }
        }
        t
    }

    pub fn big_files(&self) -> Vec<BigFile> {
        self.bigs
            .all()
            .iter()
            .filter(|b| b.dead == 0)
            .map(|b| BigFile {
                path: self.path(b.dir).join(OsStr::from_bytes(&self.names.all()[b.name_off as usize..][..b.name_len as usize])),
                bytes: b.alloc / u64::from(b.nlink.max(1)),
                frees: b.private,
                mtime: b.mtime,
                atime: b.atime,
            })
            .collect()
    }

    pub fn named(&self, under: u32, names: &HashSet<&OsStr>) -> Vec<u32> {
        let hashes: HashSet<u32> = names.iter().map(|n| hash(n.as_bytes())).collect();
        let (mut out, mut stack) = (vec![], vec![under]);
        while let Some(id) = stack.pop() {
            for c in self.children(id) {
                if hashes.contains(&self.dir(c).hash) && names.contains(self.name(c)) {
                    out.push(c);
                } else {
                    stack.push(c);
                }
            }
        }
        out
    }
}

impl Table<Big> {
    fn all_len(&self) -> usize {
        let whole = unsafe { std::slice::from_raw_parts(self.map.as_ptr().cast::<Big>(), self.cap()) };
        whole.iter().position(|b| b.dir == NONE).unwrap_or(0)
    }
    fn seal(&mut self) {
        let end = Big { dir: NONE, name_off: 0, name_len: 0, dead: 1, mtime: 0, atime: 0, nlink: 0, alloc: 0, private: 0, _pad: [0; 3] };
        if self.push(&[end]).is_ok() {
            self.len -= 1;
        }
    }
    fn forget(&mut self, dir: u32) {
        for b in self.all_mut().iter_mut().filter(|b| b.dir == dir) {
            b.dead = 1;
        }
    }
    fn add(&mut self, dir: u32, files: &[Entry], names: &mut Table<u8>) -> io::Result<()> {
        for e in files {
            let name = e.name.as_bytes();
            let rec = Big {
                dir,
                name_off: names.push(name)? as u32,
                name_len: name.len() as u16,
                dead: 0,
                mtime: e.mtime,
                atime: e.atime,
                nlink: e.nlink,
                alloc: e.alloc,
                private: e.frees(),
                _pad: [0; 3],
            };
            match self.all().iter().position(|b| b.dead == 1) {
                Some(i) => self.all_mut()[i] = rec,
                None => {
                    self.push(&[rec])?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(p: &Path, kb: usize) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, vec![7u8; kb << 10]).unwrap();
    }

    fn shape(ix: &Index) -> Vec<(PathBuf, u32, u64)> {
        let mut out: Vec<_> = (0..ix.dirs.len as u32)
            .filter(|&i| ix.dir(i).flags & DEAD == 0)
            .map(|i| (ix.path(i), ix.dir(i).files, ix.dir(i).alloc))
            .collect();
        out.sort();
        out
    }

    fn walked(root: &Path) -> Index {
        let d = tempfile::tempdir().unwrap();
        Index::open(d.path(), root, true).unwrap().0
    }

    fn settle(cache: &Path, root: &Path) -> Index {
        for _ in 0..40 {
            let (ix, _) = Index::open(cache, root, false).unwrap();
            if shape(&ix) == shape(&walked(root)) {
                return ix;
            }
            drop(ix);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let (ix, _) = Index::open(cache, root, false).unwrap();
        assert_eq!(shape(&ix), shape(&walked(root)), "index drifted from the disk");
        ix
    }

    fn fixture() -> (tempfile::TempDir, PathBuf, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().canonicalize().unwrap();
        write(&real.join("app/node_modules/a/index.js"), 40);
        write(&real.join("app/src/main.rs"), 8);
        write(&real.join("cache/big.bin"), 6 << 10);
        (root, real, tempfile::tempdir().unwrap())
    }

    #[test]
    fn a_refresh_equals_a_fresh_walk_after_every_kind_of_change() {
        let (_keep, root, cache) = fixture();
        let (ix, first) = Index::open(cache.path(), &root, false).unwrap();
        assert!(first);
        assert_eq!(ix.big_files().len(), 1);
        drop(ix);

        write(&root.join("app/new/deep/er/x"), 12);
        settle(cache.path(), &root);
        fs::remove_dir_all(root.join("app/node_modules")).unwrap();
        settle(cache.path(), &root);
        fs::rename(root.join("app"), root.join("moved")).unwrap();
        settle(cache.path(), &root);
        fs::remove_dir_all(root.join("moved")).unwrap();
        write(&root.join("moved/other/y"), 4);
        settle(cache.path(), &root);
        let outside = tempfile::tempdir_in(root.parent().unwrap()).unwrap();
        write(&outside.path().join("tree/one/two/z"), 20);
        fs::rename(outside.path().join("tree"), root.join("arrived")).unwrap();
        settle(cache.path(), &root);
        fs::remove_file(root.join("cache/big.bin")).unwrap();
        let ix = settle(cache.path(), &root);
        assert!(ix.big_files().is_empty());
    }

    #[test]
    fn totals_roll_up_and_hard_links_count_once() {
        let (_keep, root, cache) = fixture();
        fs::hard_link(root.join("cache/big.bin"), root.join("app/src/link.bin")).unwrap();
        let (ix, _) = Index::open(cache.path(), &root, false).unwrap();
        let t = ix.totals();
        assert_eq!(t[0].bytes, ((40 + 8 + (6 << 10)) << 10) as u64);
        assert_eq!(t[ix.find(&root.join("cache")).unwrap() as usize].frees, 0, "the other name still holds it");
        assert_eq!(t[ix.find(&root.join("app/node_modules")).unwrap() as usize].bytes, 40 << 10);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_clone_frees_nothing_until_its_twin_goes() {
        let (_keep, root, cache) = fixture();
        let (a, b) = (root.join("cache/big.bin"), root.join("app/clone.bin"));
        let ok = std::process::Command::new("cp").arg("-c").args([&a, &b]).status().unwrap().success();
        assert!(ok);
        let (ix, _) = Index::open(cache.path(), &root, false).unwrap();
        assert_eq!(ix.totals()[ix.find(&root.join("cache")).unwrap() as usize].frees, 0);
    }

    #[test]
    fn an_interrupted_update_forces_a_rebuild() {
        let (_keep, root, cache) = fixture();
        let (mut ix, _) = Index::open(cache.path(), &root, false).unwrap();
        ix.head.all_mut()[0].dirty = 1;
        drop(ix);
        assert!(Index::open(cache.path(), &root, false).unwrap().1);
    }

    #[test]
    fn a_shut_folder_keeps_its_sizes_and_is_read_once_it_opens() {
        let (_keep, root, cache) = fixture();
        let bytes = |ix: &Index| ix.totals()[ix.find(&root.join("app/node_modules")).unwrap() as usize].bytes;
        let ix = settle(cache.path(), &root);
        assert_eq!(bytes(&ix), 40 << 10);
        drop(ix);
        allowed::SHUT.write().unwrap().push(root.join("app"));
        write(&root.join("app/node_modules/new"), 8);
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(bytes(&Index::open(cache.path(), &root, false).unwrap().0), 40 << 10, "not read, not forgotten");
        allowed::SHUT.write().unwrap().retain(|p| *p != root.join("app"));
        assert_eq!(bytes(&Index::open(cache.path(), &root, false).unwrap().0), 48 << 10);
        allowed::SHUT.write().unwrap().push(root.join("app"));
        assert!(Index::open(cache.path(), &root, true).unwrap().0.find(&root.join("app/node_modules")).is_none());
        allowed::SHUT.write().unwrap().retain(|p| *p != root.join("app"));
        assert_eq!(bytes(&Index::open(cache.path(), &root, false).unwrap().0), 48 << 10, "a first look works later too");
    }

    #[test]
    fn unreadable_and_read_only_directories_are_reported_not_hidden() {
        use std::os::unix::fs::PermissionsExt;
        let (_keep, root, cache) = fixture();
        write(&root.join("sealed/x"), 4);
        write(&root.join("shut/x"), 4);
        fs::set_permissions(root.join("sealed"), fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(root.join("shut"), fs::Permissions::from_mode(0o000)).unwrap();
        let (ix, _) = Index::open(cache.path(), &root, false).unwrap();
        let t = ix.totals();
        let at = |p: &str| ix.find(&root.join(p)).unwrap() as usize;
        assert_eq!(t[at("sealed")].stuck, 4 << 10);
        assert!(t[at("shut")].hidden && t[0].hidden);
        for d in ["sealed", "shut"] {
            fs::set_permissions(root.join(d), fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
}

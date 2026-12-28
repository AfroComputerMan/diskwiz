use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::{allowed, special};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    File,
    Dir,
    Link,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    pub ino: u64,
    pub nlink: u32,
    pub alloc: u64,
    pub private: u64,
    pub mtime: u32,
    pub ctime: u32,
    pub atime: u32,
    pub mine: bool,
    pub writable: bool,
    pub locked: bool,
    pub mount: bool,
}

impl Entry {
    pub fn share(&self) -> u64 {
        self.alloc / u64::from(self.nlink.max(1))
    }

    pub fn touched(&self) -> u32 {
        if self.kind != Kind::Dir && self.nlink > 1 { self.mtime } else { self.ctime.max(self.mtime) }
    }

    pub fn frees(&self) -> u64 {
        if self.nlink > 1 { 0 } else { self.private }
    }
}

pub struct Listing {
    pub entries: Vec<Entry>,
    pub dev: i32,
    pub ino: u64,
    pub fd: OwnedFd,
}

pub static OPENED: AtomicU64 = AtomicU64::new(0);

pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    if allowed::is_shut(path) {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    if cfg!(debug_assertions) && std::env::var_os("DISKWIZ_STUCK").is_some_and(|name| path.ends_with(name)) {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
    OPENED.fetch_add(1, Ordering::Relaxed);
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = unsafe { libc::open(c.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

pub fn list(path: &Path, buf: &mut Vec<u8>) -> io::Result<Listing> {
    let fd = open_dir(path)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut entries = Vec::new();
    imp::entries(&fd, path, st.st_dev, buf, &mut entries)?;
    #[allow(clippy::unnecessary_cast)]
    Ok(Listing { entries, dev: st.st_dev as i32, ino: st.st_ino as u64, fd })
}

pub fn touched(m: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let linked = !m.is_dir() && m.nlink() > 1;
    if linked { m.mtime() } else { m.ctime().max(m.mtime()) }.max(0) as u64
}

pub struct Mercy {
    pub idle_since: u64,
    pub checkouts: bool,
    pub edits: bool,
    pub profiles: bool,
    pub shared_place: bool,
}

pub const WORKERS: usize = 8;
const WORTH_THREADS: usize = 32;

const CHECKOUT: [&str; 4] = [".git", ".hg", ".jj", ".svn"];
const CLONED_BY_XCODE: [&str; 2] = ["SourcePackages/checkouts", "SourcePackages/repositories"];
const SIGNED_IN: [&str; 6] = ["Cookies", "Login Data", "Local Storage", "cookies.sqlite", "logins.json", "key4.db"];

pub fn still_needed(path: &Path, keep: &Mercy) -> Option<&'static str> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return (e.kind() != io::ErrorKind::NotFound).then_some("could not be read"),
    };
    if touched(&meta) > keep.idle_since {
        return Some("got files recently");
    }
    if !meta.is_dir() {
        return (keep.shared_place && !meta.is_file()).then_some("holds a live connection");
    }
    let found = OnceLock::new();
    together(vec![path.to_path_buf()], |dir, buf, more| {
        if found.get().is_none()
            && let Some(why) = needed_in(&dir, keep, buf, more)
        {
            let _ = found.set(why);
        }
    });
    found.into_inner()
}

fn needed_in(dir: &Path, keep: &Mercy, buf: &mut Vec<u8>, more: &dyn Fn(PathBuf)) -> Option<&'static str> {
    let Ok(l) = list(dir, buf) else {
        return Some("could not be read");
    };
    let has = |names: &[&str]| l.entries.iter().any(|e| names.iter().any(|n| e.name == *n));
    let checkout = has(&CHECKOUT) || (has(&["HEAD"]) && has(&["objects"]));
    let by_a_tool = keep.checkouts || dir.ancestors().any(|a| CLONED_BY_XCODE.iter().any(|x| a.ends_with(x)));
    if checkout && !by_a_tool {
        return Some("holds a git checkout");
    }
    if by_a_tool && !keep.edits && (dir.join(".git/HEAD").exists() || dir.join(".git").is_file()) && special::edited(dir) {
        return Some("holds a git checkout with your changes in it");
    }
    if !keep.profiles && has(&SIGNED_IN) {
        return Some("holds a browser you may have signed in to");
    }
    for e in l.entries {
        match e.kind {
            Kind::Other if keep.shared_place => return Some("holds a live connection"),
            _ if keep.shared_place && (!e.mine || e.mount) => return Some("belongs to another user or disk"),
            _ if u64::from(e.touched()) > keep.idle_since => return Some("got files recently"),
            Kind::Dir => more(dir.join(&e.name)),
            _ => {}
        }
    }
    None
}

pub fn together<T: Send>(start: Vec<T>, work: impl Fn(T, &mut Vec<u8>, &dyn Fn(T)) + Sync) {
    let busy = AtomicUsize::new(start.len());
    let queue = Mutex::new(start);
    let more = |job| {
        busy.fetch_add(1, Ordering::Relaxed);
        queue.lock().unwrap().push(job);
    };
    let run = |enough: usize| {
        let mut buf = Vec::new();
        while busy.load(Ordering::Acquire) > 0 {
            let (job, waiting) = {
                let mut q = queue.lock().unwrap();
                (q.pop(), q.len())
            };
            match job {
                Some(job) => {
                    work(job, &mut buf, &more);
                    busy.fetch_sub(1, Ordering::Release);
                }
                None => std::thread::sleep(Duration::from_micros(200)),
            }
            if waiting >= enough {
                return;
            }
        }
    };
    run(WORTH_THREADS);
    if busy.load(Ordering::Acquire) > 0 {
        std::thread::scope(|s| (0..WORKERS).for_each(|_| drop(s.spawn(|| run(usize::MAX)))));
    }
}

fn files(path: &Path, mut each: impl FnMut(&Entry)) {
    let (mut stack, mut buf) = (vec![path.to_path_buf()], Vec::new());
    while let Some(dir) = stack.pop() {
        for e in list(&dir, &mut buf).map_or(vec![], |l| l.entries) {
            match e.kind {
                Kind::Dir if e.name != "__pycache__" => stack.push(dir.join(&e.name)),
                Kind::Dir => {}
                _ => each(&e),
            }
        }
    }
}

pub fn written_after(path: &Path, installed: u64) -> bool {
    let mut late = false;
    files(path, |e| late |= u64::from(e.touched()) > installed && !e.name.as_bytes().ends_with(b".lock"));
    late
}

pub fn frees(path: &Path) -> u64 {
    let mut sum = 0;
    files(path, |e| sum += e.frees());
    sum
}

#[cfg(target_os = "macos")]
pub fn in_cloud(fd: &OwnedFd) -> bool {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } != 0 {
        return true;
    }
    let path = &buf[..buf.iter().position(|&b| b == 0).unwrap_or(buf.len())];
    path.split(|&b| b == b'/').any(|c| c.eq_ignore_ascii_case(b"CloudStorage") || c.eq_ignore_ascii_case(b"Mobile Documents"))
}

#[cfg(not(target_os = "macos"))]
pub fn in_cloud(_: &OwnedFd) -> bool {
    false
}

fn stat_entries(path: &Path, dev: libc::dev_t, out: &mut Vec<Entry>) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::getuid() };
    for e in std::fs::read_dir(path)? {
        let e = e?;
        let Ok(m) = e.metadata() else { continue };
        let kind = if m.is_dir() {
            Kind::Dir
        } else if m.is_file() {
            Kind::File
        } else if m.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        };
        let bit = if m.uid() == uid { 0o200 } else { 0o002 };
        #[allow(clippy::unnecessary_cast)]
        out.push(Entry {
            name: e.file_name(),
            kind,
            ino: m.ino(),
            nlink: m.nlink() as u32,
            alloc: m.blocks() * 512,
            private: m.blocks() * 512,
            mtime: m.mtime().max(0) as u32,
            ctime: m.ctime().max(0) as u32,
            atime: m.atime().max(0) as u32,
            mine: m.uid() == uid,
            writable: uid == 0 || m.mode() & bit != 0,
            locked: false,
            mount: m.dev() != dev as u64,
        });
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    pub fn entries(_: &OwnedFd, path: &Path, dev: libc::dev_t, _: &mut Vec<u8>, out: &mut Vec<Entry>) -> io::Result<()> {
        stat_entries(path, dev, out)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    const RETURNED: u32 = 0x8000_0000;
    const NAME: u32 = 0x1;
    const OBJTYPE: u32 = 0x8;
    const MODTIME: u32 = 0x400;
    const CHGTIME: u32 = 0x800;
    const ACCTIME: u32 = 0x1000;
    const OWNER: u32 = 0x8000;
    const FLAGS: u32 = 0x4_0000;
    const USERACCESS: u32 = 0x20_0000;
    const FILEID: u32 = 0x200_0000;
    const DIR_MOUNTSTATUS: u32 = 0x4;
    const FILE_LINKS: u32 = 0x1;
    const FILE_ALLOC: u32 = 0x4;
    const EXT_PRIVATE: u32 = 0x8;
    const OPT_NOFOLLOW: u64 = 0x1;
    const OPT_EXTENDED: u64 = 0x20;

    const UF_IMMUTABLE: u32 = 0x2;
    const SF_IMMUTABLE: u32 = 0x2_0000;
    const SF_RESTRICTED: u32 = 0x8_0000;
    const SF_NOUNLINK: u32 = 0x10_0000;
    const UNDELETABLE: u32 = UF_IMMUTABLE | SF_IMMUTABLE | SF_RESTRICTED | SF_NOUNLINK;

    struct Cursor<'a> {
        b: &'a [u8],
        p: usize,
    }
    impl Cursor<'_> {
        fn u32(&mut self) -> u32 {
            let v = u32::from_ne_bytes(self.b[self.p..self.p + 4].try_into().unwrap());
            self.p += 4;
            v
        }
        fn u64(&mut self) -> u64 {
            let v = u64::from_ne_bytes(self.b[self.p..self.p + 8].try_into().unwrap());
            self.p += 8;
            v
        }
        fn secs(&mut self) -> u32 {
            let s = self.u64() as i64;
            self.p += 8;
            s.clamp(0, i64::from(u32::MAX)) as u32
        }
    }

    pub fn entries(fd: &OwnedFd, path: &Path, dev: libc::dev_t, buf: &mut Vec<u8>, out: &mut Vec<Entry>) -> io::Result<()> {
        let mut al = libc::attrlist {
            bitmapcount: 5,
            reserved: 0,
            commonattr: RETURNED | NAME | OBJTYPE | MODTIME | CHGTIME | ACCTIME | OWNER | FLAGS | USERACCESS | FILEID,
            volattr: 0,
            dirattr: DIR_MOUNTSTATUS,
            fileattr: FILE_LINKS | FILE_ALLOC,
            forkattr: EXT_PRIVATE,
        };
        buf.resize(128 << 10, 0);
        let uid = unsafe { libc::getuid() };
        loop {
            let n = unsafe {
                libc::getattrlistbulk(fd.as_raw_fd(), (&raw mut al).cast(), buf.as_mut_ptr().cast(), buf.len(), OPT_NOFOLLOW | OPT_EXTENDED)
            };
            if n < 0 {
                let e = io::Error::last_os_error();
                let unsupported = matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL));
                if unsupported && out.is_empty() {
                    return stat_entries(path, dev, out);
                }
                return Err(e);
            }
            if n == 0 {
                return Ok(());
            }
            let mut at = 0;
            for _ in 0..n {
                let mut c = Cursor { b: buf, p: at };
                let len = c.u32() as usize;
                let (common, _, dir, file, ext) = (c.u32(), c.u32(), c.u32(), c.u32(), c.u32());
                let mut e = Entry { nlink: 1, ..Entry::default() };
                if common & NAME != 0 {
                    let base = c.p;
                    let start = base + c.u32() as usize;
                    let size = c.u32() as usize;
                    e.name = OsString::from_vec(buf[start..start + size - 1].to_vec());
                    c = Cursor { b: buf, p: base + 8 };
                }
                if common & OBJTYPE != 0 {
                    e.kind = match c.u32() {
                        1 => Kind::File,
                        2 => Kind::Dir,
                        5 => Kind::Link,
                        _ => Kind::Other,
                    };
                }
                if common & MODTIME != 0 {
                    e.mtime = c.secs();
                }
                if common & CHGTIME != 0 {
                    e.ctime = c.secs();
                }
                if common & ACCTIME != 0 {
                    e.atime = c.secs();
                }
                if common & OWNER != 0 {
                    e.mine = c.u32() == uid;
                }
                if common & FLAGS != 0 {
                    e.locked = c.u32() & UNDELETABLE != 0;
                }
                if common & USERACCESS != 0 {
                    e.writable = c.u32() & libc::W_OK as u32 != 0;
                }
                if common & FILEID != 0 {
                    e.ino = c.u64();
                }
                if dir & DIR_MOUNTSTATUS != 0 {
                    e.mount = c.u32() & 1 != 0;
                }
                if file & FILE_LINKS != 0 {
                    e.nlink = c.u32();
                }
                if file & FILE_ALLOC != 0 {
                    e.alloc = c.u64();
                }
                if ext & EXT_PRIVATE != 0 {
                    e.private = c.u64();
                } else {
                    e.private = e.alloc;
                }
                out.push(e);
                at += len;
            }
        }
    }
}

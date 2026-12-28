use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub start: u64,
    pub exe: PathBuf,
    pub args: Vec<Vec<u8>>,
}

impl Proc {
    pub fn name(&self) -> String {
        self.exe.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

pub use imp::{cwd, pids, proc};

const WATCHER: &[u8] = b"fsmonitor--daemon";

pub struct Live {
    pub procs: Vec<Proc>,
    paths: Vec<(PathBuf, u32)>,
    pub open: HashSet<u64>,
}

pub fn plain(p: &Path) -> PathBuf {
    let p = p.strip_prefix("/System/Volumes/Data").map_or(p.into(), |r| Path::new("/").join(r));
    ["tmp", "var", "etc"]
        .iter()
        .find_map(|d| Some(Path::new("/private").join(d).join(p.strip_prefix(Path::new("/").join(d)).ok()?)))
        .filter(|_| cfg!(target_os = "macos"))
        .unwrap_or(p)
}

fn argued<'a>(arg: &'a [u8], cwd: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
    let rooted = arg
        .iter()
        .enumerate()
        .filter(move |&(i, &c)| c == b'/' && (i == 0 || matches!(arg[i - 1], b'=' | b':' | b',' | b'"' | b'\'' | b' ')))
        .map(move |(i, _)| {
            let end = arg[i..].iter().position(|c| matches!(c, b':' | b',' | b'"' | b'\'')).map_or(arg.len(), |n| i + n);
            PathBuf::from(OsStr::from_bytes(&arg[i..end]))
        });
    let relative = (!arg.starts_with(b"/") && !arg.starts_with(b"-") && arg.contains(&b'/') && arg.len() < 1024)
        .then(|| cwd.join(OsStr::from_bytes(arg)));
    rooted.chain(relative)
}

impl Live {
    pub fn look() -> io::Result<Live> {
        let me = std::process::id() as i32;
        let (mut procs, mut paths, mut open) = (Vec::new(), Vec::new(), HashSet::new());
        let mut real: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        for pid in imp::pids()? {
            if pid == me {
                continue;
            }
            let Some((proc, cwd, files, inodes)) = imp::read(pid) else {
                continue;
            };
            let n = procs.len() as u32;
            if proc.args.iter().any(|a| a == WATCHER) {
                procs.push(proc);
                continue;
            }
            open.extend(inodes);
            for arg in &proc.args {
                for p in argued(arg, &cwd) {
                    let target = real.entry(p.clone()).or_insert_with(|| p.canonicalize().ok());
                    paths.extend(target.clone().filter(|t| *t != p).map(|t| (plain(&t), n)));
                    paths.push((plain(&p), n));
                }
            }
            paths.push((plain(&proc.exe), n));
            paths.push((plain(&cwd), n));
            paths.extend(files.iter().map(|f| (plain(f), n)));
            procs.push(proc);
        }
        if procs.is_empty() {
            return Err(io::Error::other("no process could be read"));
        }
        paths.retain(|(p, _)| p.as_os_str().len() > 1);
        paths.sort_unstable();
        paths.dedup();
        Ok(Live { procs, paths, open })
    }

    pub fn holder(&self, path: &Path) -> Option<&Proc> {
        self.holders(path).into_iter().next()
    }

    pub fn holders(&self, path: &Path) -> Vec<&Proc> {
        let path = plain(path);
        let at = self.paths.partition_point(|(p, _)| p.as_path() < path.as_path());
        self.paths[at..].iter().take_while(|(p, _)| p.starts_with(&path)).map(|&(_, n)| &self.procs[n as usize]).collect()
    }

    pub fn running(&self, phrase: &str) -> Option<&Proc> {
        let base = |a: &[u8]| String::from_utf8_lossy(a.rsplit(|&c| c == b'/').next().unwrap_or(a)).into_owned();
        let starts = |words: &[String]| {
            let line = words.join(" ");
            line.strip_prefix(phrase).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        };
        self.procs.iter().find(|p| {
            let words: Vec<String> = p.args.iter().filter(|a| !a.starts_with(b"-")).take(4).map(|a| base(a)).collect();
            p.name() == phrase || starts(&words) || (words.len() > 1 && starts(&words[1..]))
        })
    }

    pub fn mentions(&self, word: &str) -> Option<&Proc> {
        let w = word.as_bytes();
        self.procs.iter().find(|p| p.args.iter().any(|a| a.windows(w.len()).any(|x| x == w)))
    }

    pub fn alive(&self, pid: i32) -> bool {
        self.procs.iter().any(|p| p.pid == pid)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use libc::{c_int, c_void};
    use std::mem::{size_of, zeroed};

    const PROC_UID_ONLY: u32 = 4;
    const PROC_PIDLISTFDS: c_int = 1;
    const PROC_PIDFDVNODEPATHINFO: c_int = 2;
    const PROC_PIDREGIONPATHINFO2: c_int = 22;
    const PROX_FDTYPE_VNODE: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Fd {
        fd: i32,
        kind: u32,
    }

    #[repr(C)]
    struct FdPath {
        file: [u64; 3],
        vnode: libc::vnode_info_path,
    }

    #[repr(C)]
    struct Region {
        info: [u64; 10],
        address: u64,
        size: u64,
        vnode: libc::vnode_info_path,
    }

    unsafe extern "C" {
        fn proc_pidfdinfo(pid: c_int, fd: c_int, flavor: c_int, buf: *mut c_void, size: c_int) -> c_int;
    }

    pub fn pids() -> io::Result<Vec<i32>> {
        let mut out = vec![0i32; 8192];
        let n = unsafe { libc::proc_listpids(PROC_UID_ONLY, libc::getuid(), out.as_mut_ptr().cast(), (out.len() * 4) as c_int) };
        if n <= 0 {
            return Err(io::Error::last_os_error());
        }
        out.truncate(n as usize / 4);
        out.retain(|&p| p > 0);
        Ok(out)
    }

    fn info<T>(pid: i32, flavor: c_int) -> Option<T> {
        let mut v: T = unsafe { zeroed() };
        let size = size_of::<T>() as c_int;
        (unsafe { libc::proc_pidinfo(pid, flavor, 0, (&raw mut v).cast(), size) } == size).then_some(v)
    }

    fn vnode(v: &libc::vnode_info_path) -> PathBuf {
        let bytes: &[u8] = unsafe { std::slice::from_raw_parts((&raw const v.vip_path).cast(), libc::MAXPATHLEN as usize) };
        PathBuf::from(OsStr::from_bytes(&bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(0)]))
    }

    fn args(pid: i32) -> Vec<Vec<u8>> {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut buf = vec![0u8; 1 << 20];
        let mut len = buf.len();
        if unsafe { libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) } != 0 || len < 4 {
            return Vec::new();
        }
        let count = i32::from_ne_bytes(buf[..4].try_into().unwrap()).max(0) as usize;
        let rest = &buf[4..len];
        let exe = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let start = exe + rest[exe..].iter().position(|&b| b != 0).unwrap_or(0);
        rest[start..].split(|&b| b == 0).take(count).map(<[u8]>::to_vec).collect()
    }

    pub fn proc(pid: i32) -> Option<Proc> {
        let bsd: libc::proc_bsdinfo = info(pid, libc::PROC_PIDTBSDINFO)?;
        let mut exe = vec![0u8; 4 * libc::MAXPATHLEN as usize];
        let n = unsafe { libc::proc_pidpath(pid, exe.as_mut_ptr().cast(), exe.len() as u32) }.max(0);
        exe.truncate(n as usize);
        Some(Proc {
            pid,
            ppid: bsd.pbi_ppid as i32,
            start: bsd.pbi_start_tvsec,
            exe: PathBuf::from(std::ffi::OsString::from(String::from_utf8_lossy(&exe).into_owned())),
            args: args(pid),
        })
    }

    pub fn cwd(pid: i32) -> PathBuf {
        info::<libc::proc_vnodepathinfo>(pid, libc::PROC_PIDVNODEPATHINFO).map(|v| vnode(&v.pvi_cdir)).unwrap_or_default()
    }

    fn loaded(pid: i32) -> Vec<PathBuf> {
        let (mut out, mut at): (Vec<PathBuf>, u64) = (vec![], 0);
        let size = size_of::<Region>() as c_int;
        loop {
            let mut r: Region = unsafe { zeroed() };
            if unsafe { libc::proc_pidinfo(pid, PROC_PIDREGIONPATHINFO2, at, (&raw mut r).cast(), size) } != size {
                return out;
            }
            let path = vnode(&r.vnode);
            if out.last() != Some(&path) {
                out.push(path);
            }
            at = r.address + r.size;
        }
    }

    pub fn read(pid: i32) -> Option<(Proc, PathBuf, Vec<PathBuf>, Vec<u64>)> {
        let bsd: libc::proc_bsdinfo = info(pid, libc::PROC_PIDTBSDINFO)?;
        let mut fds = vec![Fd { fd: 0, kind: 0 }; bsd.pbi_nfiles as usize + 64];
        let got = unsafe { libc::proc_pidinfo(pid, PROC_PIDLISTFDS, 0, fds.as_mut_ptr().cast(), (fds.len() * size_of::<Fd>()) as c_int) };
        fds.truncate(got.max(0) as usize / size_of::<Fd>());
        let (mut files, inodes): (Vec<PathBuf>, Vec<u64>) = fds
            .iter()
            .filter(|f| f.kind == PROX_FDTYPE_VNODE)
            .filter_map(|f| {
                let mut v: FdPath = unsafe { zeroed() };
                let n = unsafe { proc_pidfdinfo(pid, f.fd, PROC_PIDFDVNODEPATHINFO, (&raw mut v).cast(), size_of::<FdPath>() as c_int) };
                (n > 0).then(|| (vnode(&v.vnode), v.vnode.vip_vi.vi_stat.vst_ino))
            })
            .unzip();
        files.extend(loaded(pid));
        Some((proc(pid)?, cwd(pid), files, inodes))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    pub fn pids() -> io::Result<Vec<i32>> {
        let uid = unsafe { libc::getuid() };
        Ok(fs::read_dir("/proc")?
            .flatten()
            .filter(|e| e.metadata().is_ok_and(|m| m.uid() == uid))
            .filter_map(|e| e.file_name().to_str()?.parse().ok())
            .collect())
    }

    pub fn proc(pid: i32) -> Option<Proc> {
        let at = PathBuf::from(format!("/proc/{pid}"));
        let stat = fs::read_to_string(at.join("stat")).ok()?;
        let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        let args = fs::read(at.join("cmdline")).ok()?;
        Some(Proc {
            pid,
            ppid: fields.get(1)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
            exe: fs::read_link(at.join("exe")).unwrap_or_default(),
            args: args.split(|&b| b == 0).map(<[u8]>::to_vec).collect(),
        })
    }

    pub fn cwd(pid: i32) -> PathBuf {
        fs::read_link(format!("/proc/{pid}/cwd")).unwrap_or_default()
    }

    pub fn read(pid: i32) -> Option<(Proc, PathBuf, Vec<PathBuf>, Vec<u64>)> {
        let files = fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten();
        let open = files.filter_map(|e| Some((fs::read_link(e.path()).ok()?, fs::metadata(e.path()).ok()?.ino())));
        let (mut files, inodes): (Vec<PathBuf>, Vec<u64>) = open.filter(|(p, _)| p.is_absolute()).unzip();
        let maps = fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
        files.extend(maps.lines().filter_map(|l| Some(PathBuf::from(&l[l.find('/')?..]))));
        Some((proc(pid)?, cwd(pid), files, inodes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn held_by(cmd: &mut Command, path: &Path) -> bool {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        let pid = child.id() as i32;
        let held = (0..15).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            Live::look().unwrap().holder(path).is_some_and(|p| p.pid == pid)
        });
        child.kill().unwrap();
        child.wait().unwrap();
        held
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_loaded_library_is_in_use() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let lib = root.join("venv/mod.dylib");
        std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
        std::fs::write(root.join("m.c"), "int x(void){return 1;}").unwrap();
        std::fs::write(root.join("h.c"), "#include <dlfcn.h>\n#include <unistd.h>\nint main(int n,char**a){return dlopen(\"venv/mod.dylib\",2)?(chdir(\"/\"),pause()):1;}").unwrap();
        let cc = |a: &[&str]| assert!(Command::new("cc").args(a).current_dir(&root).status().unwrap().success());
        cc(&["-shared", "-o", "venv/mod.dylib", "m.c"]);
        cc(&["-o", "host", "h.c"]);
        assert!(held_by(Command::new(root.join("host")).current_dir(&root), &root.join("venv")));
    }

    #[test]
    fn a_process_holds_what_it_runs_in_opens_and_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dir = root.join("pkg-1");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/f"), "x").unwrap();
        assert!(held_by(Command::new("sleep").arg("30").current_dir(dir.join("sub")), &dir), "working directory");
        assert!(held_by(Command::new("tail").arg("-f").arg(dir.join("sub/f")), &dir), "open file");
        assert!(held_by(Command::new("sh").args(["-c", "read x", "--"]).arg(format!("--home={}", dir.display())), &dir), "argument");
        assert!(held_by(Command::new("sh").args(["-c", "read x", "--", "pkg-1/sub"]).current_dir(&root), &dir), "relative argument");
        assert!(!held_by(Command::new("sleep").arg("30").current_dir(&dir), &root.join("pkg")), "a sibling with the same prefix");
    }
}

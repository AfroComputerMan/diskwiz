use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Memory {
    pub total_kb: u64,
    pub pressure: Pressure,
    pub free_pct: u64,
    pub compressed_kb: u64,
    pub swap_used_kb: u64,
    #[serde(skip)]
    pub swapins: u64,
}

#[derive(Serialize)]
pub struct Cpu {
    pub busy_pct: f64,
    pub cores: usize,
}

#[derive(Clone, Copy, Default)]
pub struct Ticks([u32; 4]);

impl Ticks {
    pub fn busy_pct(self, before: Ticks) -> f64 {
        let d: [f64; 4] = std::array::from_fn(|i| f64::from(self.0[i].wrapping_sub(before.0[i])));
        let all: f64 = d.iter().sum();
        if all > 0.0 { tenth(100.0 * (all - d[2]) / all) } else { 0.0 }
    }
}

pub fn tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, usize::from)
}

pub fn cpu(over: Duration) -> Cpu {
    let before = ticks();
    std::thread::sleep(over);
    Cpu { busy_pct: ticks().busy_pct(before), cores: cores() }
}

#[allow(clippy::unnecessary_cast)]
pub fn disk() -> (u64, u64) {
    let path = if cfg!(target_os = "macos") { c"/System/Volumes/Data" } else { c"/" };
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    unsafe { libc::statfs(path.as_ptr(), &mut s) };
    let kb = |blocks: u64| blocks * s.f_bsize as u64 / 1024;
    (kb(s.f_blocks as u64), kb(s.f_bavail as u64))
}

pub struct Seen {
    pub pid: i32,
    pub ppid: i32,
    pub resident_kb: u64,
    pub cpu_ns: u64,
    pub exe: String,
}

fn seen(line: &str) -> Option<Seen> {
    let mut rest = line;
    let mut word = || {
        let (word, after) = rest.trim_start().split_once(' ')?;
        rest = after;
        Some(word)
    };
    let (pid, ppid) = (word()?.parse().ok()?, word()?.parse().ok()?);
    let (resident_kb, time) = (word()?.parse().ok()?, word()?);
    let secs = time.split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok()?))?;
    Some(Seen { pid, ppid, resident_kb, cpu_ns: (secs * 1e9_f64).round() as u64, exe: rest.trim().trim_matches(['(', ')']).into() })
}

pub fn everyone() -> Vec<Seen> {
    let ps = std::process::Command::new("/bin/ps").args(["-axo", "pid=,ppid=,rss=,time=,comm="]).output();
    ps.map(|o| String::from_utf8_lossy(&o.stdout).lines().filter_map(seen).collect()).unwrap_or_default()
}

pub use imp::{booted, memory, ticks, usage};

pub struct Usage {
    pub footprint: u64,
    pub resident: u64,
    pub cpu_ns: u64,
    pub own_cpu_ns: u64,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::CStr;
    use std::mem::{size_of, zeroed};
    use std::sync::OnceLock;

    fn sysctl<T>(name: &CStr) -> T {
        let mut v: T = unsafe { zeroed() };
        let mut len = size_of::<T>();
        unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut v).cast(), &mut len, std::ptr::null_mut(), 0) };
        v
    }

    #[allow(deprecated)]
    fn host() -> libc::mach_port_t {
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
    }

    pub fn booted() -> u64 {
        sysctl::<libc::timeval>(c"kern.boottime").tv_sec as u64
    }

    pub fn memory() -> Memory {
        let mut vm: libc::vm_statistics64 = unsafe { zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        unsafe { libc::host_statistics64(host(), libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut count) };
        let swap: libc::xsw_usage = sysctl(c"vm.swapusage");
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        Memory {
            total_kb: sysctl::<u64>(c"hw.memsize") / 1024,
            pressure: match sysctl::<i32>(c"kern.memorystatus_vm_pressure_level") {
                4 => Pressure::Critical,
                2 => Pressure::Warn,
                _ => Pressure::Normal,
            },
            free_pct: sysctl::<i32>(c"kern.memorystatus_level").max(0) as u64,
            compressed_kb: u64::from(vm.compressor_page_count) * page / 1024,
            swap_used_kb: swap.xsu_used / 1024,
            swapins: vm.swapins,
        }
    }

    #[allow(deprecated)]
    pub fn ticks() -> Ticks {
        let (mut cores, mut len, mut info) = (0, 0, std::ptr::null_mut());
        let mut sum = Ticks::default();
        unsafe {
            if libc::host_processor_info(host(), libc::PROCESSOR_CPU_LOAD_INFO, &mut cores, &mut info, &mut len) != 0 {
                return sum;
            }
            for (i, t) in std::slice::from_raw_parts(info, len as usize).iter().enumerate() {
                sum.0[i % 4] = sum.0[i % 4].wrapping_add(*t as u32);
            }
            libc::vm_deallocate(libc::mach_task_self(), info as usize, len as usize * size_of::<i32>());
        }
        sum
    }

    #[allow(deprecated)]
    fn nanos(mach: u64) -> u64 {
        static BASE: OnceLock<(u64, u64)> = OnceLock::new();
        let (n, d) = *BASE.get_or_init(|| {
            let mut b = libc::mach_timebase_info { numer: 0, denom: 0 };
            unsafe { libc::mach_timebase_info(&mut b) };
            (u64::from(b.numer), u64::from(b.denom.max(1)))
        });
        mach * n / d
    }

    pub fn usage(pid: i32) -> Option<Usage> {
        let mut r: libc::rusage_info_v4 = unsafe { zeroed() };
        if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut r).cast()) } != 0 {
            return None;
        }
        Some(Usage {
            footprint: r.ri_phys_footprint,
            resident: r.ri_resident_size,
            own_cpu_ns: nanos(r.ri_user_time + r.ri_system_time),
            cpu_ns: nanos(r.ri_user_time + r.ri_system_time + r.ri_child_user_time + r.ri_child_system_time),
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    use std::fs::read_to_string;

    pub fn booted() -> u64 {
        let text = read_to_string("/proc/stat").unwrap_or_default();
        text.lines().find_map(|l| l.strip_prefix("btime ")?.trim().parse().ok()).unwrap_or(0)
    }

    pub fn memory() -> Memory {
        let text = read_to_string("/proc/meminfo").unwrap_or_default();
        let kb = |k: &str| -> u64 { text.lines().find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse().ok()).unwrap_or(0) };
        let total_kb = kb("MemTotal:");
        Memory {
            total_kb,
            free_pct: 100 * kb("MemAvailable:") / total_kb.max(1),
            swap_used_kb: kb("SwapTotal:") - kb("SwapFree:"),
            ..Memory::default()
        }
    }

    pub fn ticks() -> Ticks {
        let text = read_to_string("/proc/stat").unwrap_or_default();
        let v: Vec<u64> = text.lines().next().unwrap_or("").split_whitespace().skip(1).flat_map(str::parse).collect();
        let at = |i: usize| v.get(i).copied().unwrap_or(0) as u32;
        Ticks([at(0), at(2), at(3).wrapping_add(at(4)), at(1)])
    }

    pub fn usage(pid: i32) -> Option<Usage> {
        let stat = read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let v: Vec<u64> = stat.rsplit_once(')')?.1.split_whitespace().map(|f| f.parse().unwrap_or(0)).collect();
        let (hz, page) = unsafe { (libc::sysconf(libc::_SC_CLK_TCK) as u64, libc::sysconf(libc::_SC_PAGESIZE) as u64) };
        let resident = v.get(21)? * page;
        let ns = |fields: std::ops::Range<usize>| v[fields].iter().sum::<u64>() * (1_000_000_000 / hz);
        Some(Usage { footprint: resident, resident, cpu_ns: ns(11..15), own_cpu_ns: ns(11..13) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_ps_gives_time_memory_and_a_name_with_spaces() {
        let s = seen("  562  1 70128 140:05.96 /Library/A B/com.mosyle.macos").unwrap();
        assert_eq!((s.pid, s.resident_kb, s.cpu_ns, s.exe.as_str()), (562, 70128, 8_405_960_000_000, "/Library/A B/com.mosyle.macos"));
        assert_eq!(seen("7 3 1 01:02:03 (mdworker)").unwrap().cpu_ns, 3_723_000_000_000);
        assert!(seen("  PID  PPID    RSS      TIME COMM").is_none());
    }

    #[test]
    fn ps_sees_processes_of_other_users() {
        assert!(everyone().iter().any(|p| p.pid == 1 && p.cpu_ns > 0));
    }
}

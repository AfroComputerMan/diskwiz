use crate::sample::tenth;
use serde::Serialize;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Gpu {
    pub busy_pct: f64,
    pub memory_kb: u64,
    pub cores: u64,
}

pub type Spending = HashMap<u64, (i32, u64)>;

pub fn spent(before: &Spending, now: &Spending) -> HashMap<i32, u64> {
    let mut out = HashMap::new();
    for (client, (pid, ns)) in now {
        *out.entry(*pid).or_default() += ns.saturating_sub(before.get(client).map_or(0, |b| b.1));
    }
    out
}

pub fn busy_pct(drawn: &HashMap<i32, u64>, over: Duration) -> f64 {
    tenth(100.0 * drawn.values().sum::<u64>() as f64 / over.as_nanos().max(1) as f64).min(100.0)
}

pub use imp::{look, spending};

#[cfg(not(target_os = "macos"))]
mod imp {
    pub fn look() -> Option<super::Gpu> {
        None
    }
    pub fn spending() -> super::Spending {
        super::Spending::new()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::cf::{Owned, Ref, field, list, number, string};
    use std::ffi::{CStr, c_char};

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(class: *const c_char) -> Ref;
        fn IOServiceGetMatchingServices(port: u32, matching: Ref, found: *mut u32) -> i32;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IOObjectRelease(object: u32) -> i32;
        fn IORegistryEntryCreateCFProperty(entry: u32, key: Ref, allocator: Ref, options: u32) -> Ref;
        fn IORegistryEntryGetChildIterator(entry: u32, plane: *const c_char, children: *mut u32) -> i32;
        fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
    }

    struct Object(u32);

    impl Drop for Object {
        fn drop(&mut self) {
            unsafe { IOObjectRelease(self.0) };
        }
    }

    impl Iterator for Object {
        type Item = Object;
        fn next(&mut self) -> Option<Object> {
            Some(unsafe { IOIteratorNext(self.0) }).filter(|&o| o != 0).map(Object)
        }
    }

    impl Object {
        fn property(&self, key: &CStr) -> Option<Owned> {
            Owned::new(unsafe { IORegistryEntryCreateCFProperty(self.0, Owned::text(key).get(), std::ptr::null(), 0) })
        }

        fn children(&self) -> Option<Object> {
            let mut found = 0;
            (unsafe { IORegistryEntryGetChildIterator(self.0, c"IOService".as_ptr(), &mut found) } == 0).then(|| Object(found))
        }
    }

    fn chips() -> impl Iterator<Item = Object> {
        let mut found = 0;
        let ok = unsafe { IOServiceGetMatchingServices(0, IOServiceMatching(c"IOAccelerator".as_ptr()), &mut found) } == 0;
        ok.then(|| Object(found)).into_iter().flatten()
    }

    pub fn look() -> Option<Gpu> {
        chips().find_map(|chip| {
            let stats = chip.property(c"PerformanceStatistics")?;
            let stat = |key| field(stats.get(), key).and_then(number);
            Some(Gpu {
                busy_pct: 0.0,
                memory_kb: stat(c"In use system memory")? >> 10,
                cores: chip.property(c"gpu-core-count").and_then(|n| number(n.get())).unwrap_or(0),
            })
        })
    }

    fn owner(client: &Object) -> Option<i32> {
        let creator = string(client.property(c"IOUserClientCreator")?.get())?;
        creator.strip_prefix("pid ")?.split(',').next()?.parse().ok()
    }

    pub fn spending() -> Spending {
        let mut out = Spending::new();
        for client in chips().filter_map(|c| c.children()).flatten() {
            let Some((pid, queues)) = owner(&client).zip(client.property(c"AppUsage")) else { continue };
            let mut id = 0;
            if unsafe { IORegistryEntryGetRegistryEntryID(client.0, &mut id) } != 0 {
                continue;
            }
            let ns = list(queues.get()).filter_map(|q| field(q, c"accumulatedGPUTime").and_then(number)).sum();
            out.insert(id, (pid, ns));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn the_graphics_chip_of_this_mac_can_be_read() {
        let gpu = look().expect("a Mac has a graphics chip");
        assert!(gpu.memory_kb > 0 && gpu.cores > 0);
        assert!(spending().values().any(|(pid, ns)| *pid > 0 && *ns > 0));
    }

    #[test]
    fn only_new_gpu_time_counts_and_a_closed_queue_takes_nothing_back() {
        let before = Spending::from([(1, (10, 500)), (2, (20, 7_000)), (4, (10, 900))]);
        let now = Spending::from([(1, (10, 560)), (3, (10, 40)), (2, (20, 6_400)), (4, (10, 900))]);
        let drawn = spent(&before, &now);
        assert_eq!(drawn, HashMap::from([(10, 100), (20, 0)]));
        assert_eq!(busy_pct(&drawn, Duration::from_nanos(400)), 25.0);
    }
}

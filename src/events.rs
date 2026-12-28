use std::path::{Path, PathBuf};

pub struct Log {
    pub dirs: Vec<(PathBuf, bool)>,
    pub last: u64,
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::*;
    pub fn current() -> u64 {
        0
    }
    pub fn log_uuid(_: &Path) -> [u8; 16] {
        [0; 16]
    }
    pub fn since(_: &Path, _: u64, _: u64) -> Option<Log> {
        None
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::{CStr, OsStr, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    type Ref = *mut c_void;
    #[repr(C)]
    struct Context {
        version: isize,
        info: Ref,
        retain: Ref,
        release: Ref,
        describe: Ref,
    }
    #[repr(C)]
    struct Uuid([u8; 16]);
    type Callback = extern "C" fn(Ref, Ref, usize, *const *const c_char, *const u32, *const u64);

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventsGetCurrentEventId() -> u64;
        fn FSEventsCopyUUIDForDevice(dev: i32) -> Ref;
        fn FSEventStreamCreate(a: Ref, cb: Callback, cx: *const Context, paths: Ref, since: u64, latency: f64, flags: u32) -> Ref;
        fn FSEventStreamSetDispatchQueue(s: Ref, q: Ref);
        fn FSEventStreamStart(s: Ref) -> u8;
        fn FSEventStreamStop(s: Ref);
        fn FSEventStreamInvalidate(s: Ref);
        fn FSEventStreamRelease(s: Ref);
        fn CFUUIDGetUUIDBytes(u: Ref) -> Uuid;
        fn CFRelease(r: *const c_void);
        fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: isize, enc: u32, ext: u8) -> Ref;
        fn CFArrayCreate(a: Ref, v: *const Ref, n: isize, cb: *const c_void) -> Ref;
        static kCFTypeArrayCallBacks: c_void;
        fn dispatch_queue_create(label: *const c_char, attr: Ref) -> Ref;
        fn dispatch_sync_f(q: Ref, cx: Ref, f: extern "C" fn(Ref));
        fn dispatch_release(q: Ref);
    }

    const MUST_SCAN: u32 = 0x1;
    const LIVE_DROPPED: u32 = 0x2;
    const IDS_WRAPPED: u32 = 0x8;
    const HISTORY_DONE: u32 = 0x10;
    const NO_DEFER: u32 = 0x2;
    const UTF8: u32 = 0x0800_0100;
    const PATIENCE: Duration = Duration::from_secs(30);

    const OVERLAP: u64 = 2_000;
    const OVERLAP_WHEN_DROPPED: u64 = 200_000;

    #[derive(Default)]
    struct Got {
        dirs: HashMap<PathBuf, bool>,
        done: bool,
        useless: bool,
        dropped: bool,
        newest: u64,
    }
    impl Got {
        fn log(self, event: u64, now: u64) -> Log {
            let last = if self.dropped { event.max(now.saturating_sub(OVERLAP_WHEN_DROPPED)) } else { self.newest.max(event) };
            Log { last, dirs: self.dirs.into_iter().collect() }
        }
    }
    struct Shared {
        got: Mutex<Got>,
        wake: Condvar,
    }

    extern "C" fn on_events(_: Ref, info: Ref, n: usize, paths: *const *const c_char, flags: *const u32, ids: *const u64) {
        let sh = unsafe { &*(info as *const Shared) };
        let mut g = sh.got.lock().unwrap();
        for i in 0..n {
            let (path, flag) = unsafe { (CStr::from_ptr(*paths.add(i)), *flags.add(i)) };
            if flag & HISTORY_DONE != 0 {
                g.done = true;
                continue;
            }
            if flag & LIVE_DROPPED != 0 {
                g.dropped = true;
                continue;
            }
            if flag & IDS_WRAPPED != 0 {
                g.useless = true;
            }
            g.newest = g.newest.max(unsafe { *ids.add(i) });
            let deep = flag & MUST_SCAN != 0;
            let path = PathBuf::from(OsStr::from_bytes(path.to_bytes()));
            *g.dirs.entry(path).or_default() |= deep;
        }
        sh.wake.notify_all();
    }

    extern "C" fn nothing(_: Ref) {}

    pub fn current() -> u64 {
        unsafe { FSEventsGetCurrentEventId() }
    }

    pub fn log_uuid(root: &Path) -> [u8; 16] {
        let Ok(m) = std::fs::metadata(root) else {
            return [0; 16];
        };
        unsafe {
            let u = FSEventsCopyUUIDForDevice(m.dev() as i32);
            if u.is_null() {
                return [0; 16];
            }
            let Uuid(b) = CFUUIDGetUUIDBytes(u);
            CFRelease(u);
            b
        }
    }

    pub fn since(root: &Path, event: u64, max_gap: u64) -> Option<Log> {
        let now = current();
        if event == 0 || now < event || now - event > max_gap {
            return None;
        }
        let sh = Shared { got: Mutex::default(), wake: Condvar::new() };
        let bytes = root.as_os_str().as_bytes();
        let ok = unsafe {
            let s = CFStringCreateWithBytes(std::ptr::null_mut(), bytes.as_ptr(), bytes.len() as isize, UTF8, 0);
            let paths = CFArrayCreate(std::ptr::null_mut(), &s, 1, &raw const kCFTypeArrayCallBacks);
            let null = std::ptr::null_mut();
            let cx = Context { version: 0, info: (&raw const sh) as Ref, retain: null, release: null, describe: null };
            let from = event.saturating_sub(OVERLAP).max(1);
            let stream = FSEventStreamCreate(null, on_events, &cx, paths, from, 0.0, NO_DEFER);
            CFRelease(paths);
            CFRelease(s);
            if stream.is_null() {
                return None;
            }
            let q = dispatch_queue_create(c"diskwiz.fsevents".as_ptr(), null);
            FSEventStreamSetDispatchQueue(stream, q);
            let started = FSEventStreamStart(stream) != 0;
            let g = sh.got.lock().unwrap();
            let (g, late) = sh.wake.wait_timeout_while(g, PATIENCE, |g| started && !g.done).unwrap();
            let ok = started && !late.timed_out() && !g.useless;
            drop(g);
            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            dispatch_sync_f(q, null, nothing);
            FSEventStreamRelease(stream);
            dispatch_release(q);
            ok
        };
        ok.then(|| sh.got.into_inner().unwrap().log(event, now))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::fs;
        use std::sync::atomic::{AtomicBool, Ordering};

        #[test]
        fn heavy_traffic_neither_forces_a_full_walk_nor_loses_a_change() {
            let keep = tempfile::tempdir().unwrap();
            let root = keep.path().canonicalize().unwrap();
            let stop = AtomicBool::new(false);
            let busy = std::thread::scope(|s| {
                s.spawn(|| {
                    for i in (0..4_000).cycle().take_while(|_| !stop.load(Ordering::Relaxed)) {
                        let d = root.join(format!("busy/{i}"));
                        fs::create_dir_all(&d).unwrap();
                        fs::write(d.join("f"), "").unwrap();
                        fs::remove_file(d.join("f")).unwrap();
                    }
                });
                std::thread::sleep(std::time::Duration::from_secs(1));
                let before = current();
                for i in 0..500 {
                    let d = root.join(format!("changed{i}"));
                    fs::create_dir(&d).unwrap();
                    fs::write(d.join("f"), "").unwrap();
                }
                let log = since(&root, before, u64::MAX);
                stop.store(true, Ordering::Relaxed);
                log.expect("the history arrives in time")
            });
            assert!(busy.dirs.iter().all(|d| !d.1));
            let calm = since(&root, busy.last, u64::MAX).unwrap();
            let seen: Vec<_> = busy.dirs.iter().chain(&calm.dirs).map(|d| d.0.file_name()).collect();
            for i in 0..500 {
                assert!(seen.contains(&Some(format!("changed{i}").as_ref())), "changed{i}");
            }
        }

        #[test]
        fn after_dropped_events_the_same_stretch_is_read_again() {
            let last = |flag, event| {
                let sh = Shared { got: Mutex::default(), wake: Condvar::new() };
                let path = c"/busy".as_ptr();
                on_events(std::ptr::null_mut(), (&raw const sh) as Ref, 1, &path, &flag, &1_000_500);
                sh.got.into_inner().unwrap().log(event, 1_000_000).last
            };
            assert_eq!(last(0, 999_000), 1_000_500);
            assert_eq!(last(MUST_SCAN | LIVE_DROPPED, 999_000), 999_000);
            assert_eq!(last(MUST_SCAN | LIVE_DROPPED, 5), 800_000, "but a long flood cannot make it re-read forever");
        }
    }
}

pub use imp::{current, log_uuid, since};

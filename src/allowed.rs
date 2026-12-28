use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const GUARDED: [(&str, &str); 8] = [
    ("Desktop", "SystemPolicyDesktopFolder"),
    ("Documents", "SystemPolicyDocumentsFolder"),
    ("Downloads", "SystemPolicyDownloadsFolder"),
    ("Music", "MediaLibrary"),
    ("Library/Containers", "SystemPolicyAppData"),
    ("Library/Daemon Containers", "SystemPolicyAppData"),
    ("Library/Group Containers", "SystemPolicyAppData"),
    ("Library/Mobile Documents", "FileProviderDomain"),
];
const SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders";

pub static SHUT: RwLock<Vec<PathBuf>> = RwLock::new(vec![]);

pub fn look() {
    let home = crate::rules::home();
    let shut = |open: &dyn Fn(&str) -> bool| GUARDED.iter().filter(|g| !open(g.1)).map(|g| home.join(g.0)).collect();
    if cfg!(debug_assertions) {
        if let Ok(names) = std::env::var("DISKWIZ_SHUT") {
            *SHUT.write().unwrap() = shut(&|service| !names.split(',').any(|n| n == service));
        }
        return;
    }
    let everything = answer("SystemPolicyAllFiles") == Answer::Allowed;
    *SHUT.write().unwrap() = shut(&|service| everything || answer(service) == Answer::Allowed);
}

pub fn is_shut(path: &Path) -> bool {
    let path = plain(path);
    SHUT.read().unwrap().iter().any(|s| path.starts_with(plain(s)))
}

fn plain(p: &Path) -> &Path {
    p.strip_prefix("/System/Volumes/Data").or(p.strip_prefix("/")).unwrap_or(p)
}

pub fn ask() {
    let home = crate::rules::home();
    for (place, service) in GUARDED {
        let mut depth = vec![home.join(place)];
        for _ in 0..3 {
            let folders = depth.iter().take_while(|_| answer(service) == Answer::NotAsked).filter_map(|d| fs::read_dir(d).ok());
            depth = folders.flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
        }
    }
    look();
    if !SHUT.read().unwrap().is_empty() {
        let _ = std::process::Command::new("/usr/bin/open").arg(SETTINGS).status();
    }
}

#[derive(PartialEq)]
enum Answer {
    Allowed,
    Refused,
    NotAsked,
}

#[cfg(target_os = "macos")]
fn answer(service: &str) -> Answer {
    use crate::cf::{Owned, Ref};
    use std::ffi::CString;
    let name = CString::new(format!("kTCCService{service}")).expect("no zero byte");
    unsafe {
        let tcc = libc::dlopen(c"/System/Library/PrivateFrameworks/TCC.framework/TCC".as_ptr(), libc::RTLD_LAZY);
        let preflight = if tcc.is_null() { tcc } else { libc::dlsym(tcc, c"TCCAccessPreflight".as_ptr()) };
        if preflight.is_null() {
            return Answer::Allowed;
        }
        let preflight: extern "C" fn(Ref, Ref) -> i32 = std::mem::transmute(preflight);
        match preflight(Owned::text(&name).get(), std::ptr::null()) {
            0 => Answer::Allowed,
            1 => Answer::Refused,
            _ => Answer::NotAsked,
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn answer(_: &str) -> Answer {
    Answer::Allowed
}

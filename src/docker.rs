use serde_json::Value;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn socket(home: &Path) -> Option<PathBuf> {
    let shared = std::env::var_os("DISKWIZ_ROOT").is_none().then(|| "/var/run/docker.sock".into());
    [home.join(".orbstack/run/docker.sock"), home.join(".docker/run/docker.sock")].into_iter().chain(shared).find(|p| p.exists())
}

pub fn call(home: &Path, method: &str, path: &str, wait: u64) -> Result<Value, String> {
    let ask = || -> std::io::Result<(bool, Vec<u8>)> {
        let mut s = UnixStream::connect(socket(home).ok_or(std::io::ErrorKind::NotFound)?)?;
        s.set_read_timeout(Some(Duration::from_secs(wait)))?;
        s.write_all(format!("{method} {path} HTTP/1.1\r\nHost: docker\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())?;
        let (mut out, mut part) = (Vec::new(), [0; 1 << 16]);
        loop {
            if let Some(answer) = parse(&out) {
                return Ok(answer);
            }
            match s.read(&mut part)? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                n => out.extend_from_slice(&part[..n]),
            }
        }
    };
    let (ok, body) = ask().map_err(|e| format!("Docker does not answer: {e}"))?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    if ok { Ok(body) } else { Err(body["message"].as_str().unwrap_or("Docker refused").to_owned()) }
}

fn parse(raw: &[u8]) -> Option<(bool, Vec<u8>)> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..end]).to_lowercase();
    let mut rest = &raw[end + 4..];
    let ok = raw.get(9) == Some(&b'2');
    if !head.contains("transfer-encoding: chunked") {
        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
        return rest.get(..length).map(|b| (ok, b.to_vec()));
    }
    let mut body = Vec::new();
    loop {
        let line = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..line]).ok()?.trim(), 16).ok()?;
        if size == 0 {
            return Some((ok, body));
        }
        body.extend_from_slice(rest.get(line + 2..line + 2 + size)?);
        rest = rest.get(line + 4 + size..)?;
    }
}

pub fn seconds(utc: &str) -> u64 {
    let n = |r: std::ops::Range<usize>| utc.get(r).and_then(|p| p.parse::<u64>().ok()).unwrap_or(0);
    let (year, month) = if n(5..7) > 2 { (n(0..4), n(5..7) - 3) } else { (n(0..4).saturating_sub(1), n(5..7) + 9) };
    let days = year * 365 + year / 4 - year / 100 + year / 400 + (month * 153 + 2) / 5 + n(8..10);
    days.saturating_sub(719_469) * 86400 + n(11..13) * 3600 + n(14..16) * 60 + n(17..19)
}

const PACKAGES: [&str; 7] = ["npm-cache", "pnpm-store", "yarn-cache", "pip-cache", "uv-cache", "node-modules", "venv"];

pub fn holds_packages(volume: &str) -> bool {
    PACKAGES.iter().any(|p| volume.strip_suffix(p).is_some_and(|rest| rest.ends_with(['-', '_'])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_package_volumes_are_ever_offered() {
        for v in ["web_node-modules", "shop-stack_api-npm-cache", "api-venv"] {
            assert!(holds_packages(v), "{v}");
        }
        let id = "a".repeat(64);
        for v in ["mongodb_data", "postgres", "node-modules", "x_node-modules_data", "venv", "redis-cache", id.as_str()] {
            assert!(!holds_packages(v), "{v}");
        }
    }

    #[test]
    fn an_answer_ends_where_it_says() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(parse(chunked), Some((true, b"{\"a\":1}".to_vec())));
        assert_eq!(parse(&chunked[..chunked.len() - 8]), None);
        assert_eq!(parse(b"HTTP/1.1 409 Conflict\r\nContent-Length: 2\r\n\r\n{}"), Some((false, b"{}".to_vec())));
        assert_eq!(parse(b"HTTP/1.1 204 No Content\r\n\r\n"), Some((true, vec![])));
    }

    #[test]
    fn dates_become_seconds() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), 0);
        assert_eq!(seconds("2000-02-29T23:59:59.9Z"), 951_868_799);
        assert_eq!(seconds("2026-12-28T00:45:11.611817Z"), 1_798_418_711);
        assert_eq!(seconds(""), 0);
    }
}

use crate::index::{FOREIGN, PRIVATE, READONLY};
use crate::rules::{Action, Cost, Disk, Item, Tier, forbidden, tilde};
use crate::watch::{Grew, Reclaim, Top};
use crate::{sample, watch};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SHOWN: usize = 12;
const TRACKED: u64 = 200 << 20;
const GROWN: u64 = 500 << 20;

pub fn sum(items: &[Item], tier: Tier) -> u64 {
    items.iter().filter(|i| i.tier == tier).map(|i| i.kb).sum()
}

pub fn scan(items: &[Item], all: bool) -> Value {
    let rows: Vec<Value> = items
        .iter()
        .map(|i| {
            let mut v = json!(i);
            v["entries_total"] = i.entries.len().into();
            if !all {
                v["entries"] = json!(i.entries.iter().take(SHOWN).collect::<Vec<_>>());
            }
            v
        })
        .collect();
    json!({ "free_kb": sample::disk().1, "items": rows })
}

fn snapshots(cache: &Path) -> Vec<(u64, PathBuf)> {
    let files = fs::read_dir(cache).into_iter().flatten().flatten().map(|e| e.path());
    let mut out: Vec<(u64, PathBuf)> =
        files.filter_map(|p| Some((p.file_name()?.to_str()?.strip_prefix("sizes-")?.strip_suffix(".json")?.parse().ok()?, p))).collect();
    out.sort();
    out
}

pub fn snapshot(disk: &Disk) {
    let today = disk.now / 86_400;
    let all = snapshots(&disk.cache);
    if all.last().is_some_and(|s| s.0 == today) {
        return;
    }
    let big: HashMap<String, u64> = (0..disk.totals.len() as u32)
        .filter(|&d| disk.totals[d as usize].bytes >= TRACKED)
        .map(|d| (disk.ix.path(d).display().to_string(), disk.totals[d as usize].bytes >> 10))
        .collect();
    let _ = fs::write(disk.cache.join(format!("sizes-{today}.json")), json!(big).to_string());
    for (_, old) in all.iter().rev().skip(6) {
        let _ = fs::remove_file(old);
    }
}

pub fn grew(disk: &Disk) -> Vec<Grew> {
    let today = disk.now / 86_400;
    let Some((day, file)) = snapshots(&disk.cache).into_iter().rfind(|s| s.0 < today) else {
        return vec![];
    };
    let old: HashMap<String, u64> = fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let by = |d: u32| {
        let bytes = disk.totals[d as usize].bytes;
        if bytes < TRACKED { 0 } else { bytes.saturating_sub(old.get(&disk.ix.path(d).display().to_string()).copied().unwrap_or(0) << 10) }
    };
    let (mut out, mut stack) = (vec![], vec![0]);
    while let Some(d) = stack.pop() {
        let grown = by(d);
        let below: Vec<u32> = disk.ix.children(d).filter(|&c| by(c) >= GROWN).collect();
        if below.iter().map(|&c| by(c)).sum::<u64>() < grown / 5 * 4 && grown >= GROWN {
            out.push(Grew { path: disk.ix.path(d).display().to_string(), kb: grown >> 10, since: day * 86_400 });
        } else {
            stack.extend(below);
        }
    }
    out.sort_by_key(|g| std::cmp::Reverse(g.kb));
    out.truncate(5);
    out
}

pub fn reclaim(disk: &Disk, items: &[Item]) -> Reclaim {
    let top = items.iter().filter(|i| i.actionable).take(24);
    Reclaim {
        safe_kb: sum(items, Tier::Safe),
        review_kb: sum(items, Tier::Review),
        manual_kb: sum(items, Tier::Manual),
        top: top.map(|i| Top { id: i.id.clone(), title: i.title.clone(), tier: i.tier, cost: i.cost, kb: i.kb }).collect(),
        grew: grew(disk),
    }
}

pub fn status(disk: &Disk, items: &[Item]) -> Value {
    let (total, free) = sample::disk();
    let indexed = disk.totals[0].bytes >> 10;
    let r = reclaim(disk, items);
    json!({
        "disk": { "total_kb": total, "free_kb": free, "used_kb": total - free, "indexed_kb": indexed, "hidden_kb": (total - free).saturating_sub(indexed) },
        "memory": sample::memory(), "cpu": sample::cpu(Duration::from_millis(100)),
        "reclaim": { "safe_kb": r.safe_kb, "review_kb": r.review_kb, "manual_kb": r.manual_kb },
        "grew": r.grew, "alerts": watch::raised(&disk.cache),
        "shut": *crate::allowed::SHUT.read().unwrap(),
        "index": { "dirs": disk.totals.len(), "age_s": disk.ix.age() },
    })
}

pub fn within(disk: &Disk, path: &Path) -> Option<Value> {
    let dir = disk.ix.find(path)?;
    let row = |name: &str, path: PathBuf, bytes: u64, frees: u64, is_dir: bool, hidden: bool, locked: bool| json!({ "name": name, "path": path, "kb": bytes >> 10, "frees_kb": frees >> 10, "dir": is_dir, "hidden": hidden, "locked": locked });
    let mut rows: Vec<Value> = disk
        .ix
        .children(dir)
        .map(|c| {
            let (t, flags) = (&disk.totals[c as usize], disk.ix.dir(c).flags);
            let locked = flags & (FOREIGN | READONLY) != 0 || (t.bytes > 0 && t.stuck == t.bytes);
            row(&disk.ix.name(c).to_string_lossy(), disk.ix.path(c), t.bytes, t.frees, true, flags & PRIVATE != 0, locked)
        })
        .collect();
    let here = disk.ix.path(dir);
    let files = disk.ix.big_files().into_iter().filter(|f| f.path.parent() == Some(&here));
    rows.extend(
        files
            .map(|f| row(&f.path.file_name().unwrap_or_default().to_string_lossy(), f.path.clone(), f.bytes, f.frees, false, false, false)),
    );
    rows.sort_by_key(|r| std::cmp::Reverse(r["kb"].as_u64()));
    let t = &disk.totals[dir as usize];
    Some(json!({ "path": here, "kb": t.bytes >> 10, "frees_kb": t.frees >> 10, "children": rows }))
}

pub fn explain(disk: &Disk, items: &[Item], path: &Path) -> Value {
    let dir = disk.ix.find(path);
    let meta = fs::symlink_metadata(path).ok();
    let (bytes, frees) = match (dir, &meta) {
        (Some(d), _) => (disk.totals[d as usize].bytes, disk.totals[d as usize].frees),
        (None, Some(m)) => (std::os::unix::fs::MetadataExt::blocks(m) * 512, std::os::unix::fs::MetadataExt::blocks(m) * 512),
        (None, None) => {
            return json!({ "path": path, "can_delete": "no", "why": "nothing is there, or macOS hides it" });
        }
    };
    let all = || items.iter().flat_map(|i| i.entries.iter().map(move |e| (i, e)));
    let covers = all().find(|(i, e)| i.tier != Tier::Manual && e.targets().iter().any(|t| path.starts_with(t)));
    let manual = all().find(|(i, e)| i.tier == Tier::Manual && path.starts_with(&e.path));
    let inside: Vec<_> = all().filter(|(i, e)| i.tier != Tier::Manual && e.held.is_none() && e.path.starts_with(path)).collect();
    let kept = all().filter(|(i, e)| i.tier != Tier::Manual && e.held.is_some() && e.path.starts_with(path)).max_by_key(|(_, e)| e.kb);
    let live = disk.live.as_ref().ok();
    let mut users: Vec<String> = live.map_or(vec![], |l| l.holders(path).into_iter().map(crate::rules::owner).collect());
    users.sort();
    users.dedup();
    let stuck = dir.is_some_and(|d| disk.totals[d as usize].stuck == bytes && bytes > 0);
    let (can, why) = match (&covers, &manual) {
        (Some((_, e)), _) if e.held.is_some() => {
            ("no", format!("a rule covers it, but it is kept for now: {}", e.held.clone().unwrap_or_default()))
        }
        (Some((i, _)), _) if i.action == Action::Compress => ("no", "it can be stored smaller, but never deleted".into()),
        (Some((i, _)), _) if i.tier == Tier::Safe => ("yes", "safe: nothing you made is lost".into()),
        (Some((i, _)), _) if i.cost == Cost::Lost => ("yes", format!("only a person may run --only {}, nothing brings it back", i.id)),
        (Some((i, _)), _) => ("yes", format!("after the user agrees to --only {}", i.id)),
        (None, _) if !inside.is_empty() => {
            let kb: u64 = inside.iter().map(|(_, e)| e.kb).sum();
            ("partly", format!("{} inside can go, the rest is not covered by any rule", crate::hogs::size(kb)))
        }
        (None, Some((i, _))) => ("no", format!("only the user can decide: {}", i.lost)),
        (None, None) if stuck => ("no", "it belongs to macOS or another user and needs an administrator".into()),
        (None, None) => match forbidden(path) {
            Some(why) => ("no", why.into()),
            None if kept.is_some() => {
                let why = kept.and_then(|(_, e)| e.held.clone()).unwrap_or_default();
                ("no", format!("what the rules cover in here is kept for now: {why}"))
            }
            None => ("no", "no rule knows it, so it may be the only copy. Ask the user.".into()),
        },
    };
    let item = covers.or(manual).map(|x| x.0).or_else(|| inside.first().map(|x| x.0)).or(kept.map(|x| x.0));
    json!({
        "path": path, "kb": bytes >> 10, "frees_kb": frees >> 10, "can_delete": can, "why": why, "in_use_by": users,
        "item": item.map(|i| &i.id), "tier": item.map(|i| i.tier), "lost": item.map(|i| &i.lost),
        "rebuilt_by": item.map(|i| &i.rebuilt_by), "cost": item.map(|i| i.cost),
        "rebuild": covers.and_then(|(_, e)| e.rebuild.clone()),
    })
}

pub fn history(disk: &Disk) -> Value {
    let Ok(f) = fs::File::open(disk.cache.join("ops.log")) else {
        return json!([]);
    };
    let rows = BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(&l).ok());
    let mut out: Vec<Value> = rows
        .filter(|r| r["ts"].is_u64() && r["kb"].as_u64() > Some(0))
        .map(|r| {
            let paths = r["paths"].as_array().into_iter().flatten().filter_map(Value::as_str);
            let back: u64 = paths.filter_map(|p| disk.ix.find(Path::new(p))).map(|d| disk.totals[d as usize].bytes >> 10).sum();
            let same = r["cost"] == json!(Cost::None);
            json!({ "ts": r["ts"], "id": r["id"], "title": r["title"], "kb": r["kb"], "rebuilt_by": r["rebuilt_by"], "cost": r["cost"], "came_back_kb": if same { 0 } else { back } })
        })
        .collect();
    out.reverse();
    json!(out)
}

pub fn plain_scan(items: &[Item]) {
    let gb = |kb: u64| crate::hogs::size(kb);
    let (_, free) = sample::disk();
    println!("{} free\n", gb(free));
    for (tier, name) in [
        (Tier::Safe, "SAFE    nothing you made is lost"),
        (Tier::Review, "REVIEW  comes back at a cost, name it with --only"),
        (Tier::Manual, "MANUAL  yours to decide"),
    ] {
        println!("{name}: {}", gb(sum(items, tier)));
        for i in items.iter().filter(|i| i.tier == tier && (i.kb >= 1 << 10 || i.held_kb > 100 << 10)) {
            println!("  {:>8}  {:<22} {}", gb(i.kb), i.id, i.title);
            if i.held_kb > 100 << 10 {
                let mut why: HashMap<&str, u64> = HashMap::new();
                for e in &i.entries {
                    *why.entry(e.held.as_deref().unwrap_or("")).or_default() += e.held.as_ref().map_or(0, |_| e.kb);
                }
                let top = why.into_iter().max_by_key(|w| w.1).map_or("", |w| w.0);
                println!("  {:>8}  {:<22} kept: {top}", gb(i.held_kb), "");
            }
        }
        println!();
    }
}

pub fn plain_item(i: &Item) {
    println!("{} ({:?})\n  lost:    {}\n  back by: {}", i.title, i.tier, i.lost, i.rebuilt_by);
    for e in &i.entries {
        let why = e.held.as_ref().map(|h| format!("kept: {h}")).or_else(|| e.rebuild.clone()).unwrap_or_default();
        println!("  {:>8}  {}  {why}", crate::hogs::size(e.kb), e.label);
    }
}

pub fn absolute(p: &str) -> PathBuf {
    let p = p.strip_prefix("~/").map_or_else(|| PathBuf::from(p), |r| crate::rules::home().join(r));
    crate::live::plain(&std::path::absolute(&p).unwrap_or(p))
}

pub fn short(p: &Value) -> String {
    tilde(Path::new(p.as_str().unwrap_or_default()))
}

mod allowed;
mod ask;
#[cfg(target_os = "macos")]
mod cf;
mod clean;
mod docker;
mod events;
mod gpu;
mod hogs;
mod index;
mod list;
mod live;
mod report;
mod rules;
mod sample;
mod sensors;
mod special;
mod startup;
mod timeline;
mod watch;

use rules::{Disk, Item, Tier};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::time::Duration;

const HELP: &str = "\
diskwiz: what fills this Mac, what can go, and what is slowing it down

  status                        disk, memory, CPU and open alerts
  scan [ID ...]                 what can go, by risk; an id lists every entry
  clean --tier safe             preview; add --apply to do it
  clean --only ID,ID [--path P] the named items, or only some of their entries
  where [PATH]                  biggest folders
  big [--min MB]                biggest files
  explain PATH                  may this go, and what brings it back
  allow                         let macOS ask you for the folders diskwiz may not read
  history                       past cleans and what grew back
  hogs [--live]                 memory, CPU and GPU by app and agent session; --live keeps printing JSON
  stop GROUP [--apply]          quit one of them
  startup [--apps]              what starts with the Mac; --apps also reads the login apps, macOS asks first
  startup on|off ID             switch one of them from the next login on
  issue ID                      everything about an alert
  ask ID [--print]              hand an alert to T3 Code or Claude
  timeline [--hours N] [--until T]   what ran, what it used and what happened, from the notes of the app
  watch [--interval S]          run in the background and report alerts; --record also keeps the timeline
  any other word                goes to a program called diskwiz-tools, if you have one

--json works everywhere. --rebuild walks the whole disk again.
An agent (DISKWIZ_AGENT=1, or no terminal) may apply safe items and review items the user named,
never one that costs \"lost\".";

const COMMANDS: [&str; 16] = [
    "status", "scan", "clean", "where", "big", "explain", "allow", "history", "hogs", "stop", "startup", "issue", "ask", "timeline",
    "watch", "help",
];

struct Args {
    words: Vec<String>,
    json: bool,
    apply: bool,
    raw: Vec<String>,
}

impl Args {
    fn has(&self, flag: &str) -> bool {
        self.raw.iter().any(|a| a == flag)
    }

    fn values(&self, flag: &str) -> Vec<String> {
        let pairs = self.raw.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone());
        pairs.chain(self.raw.iter().filter_map(|a| a.strip_prefix(flag)?.strip_prefix('=').map(str::to_owned))).collect()
    }
}

const TAKE_VALUE: [&str; 7] = ["--tier", "--only", "--path", "--min", "--interval", "--hours", "--until"];
const FLAGS: [&str; 7] = ["--json", "--apply", "--rebuild", "--print", "--live", "--apps", "--record"];

fn parse(raw: Vec<String>) -> Result<Args, String> {
    let (mut words, mut skip) = (vec![], false);
    for a in &raw {
        let name = a.split('=').next().unwrap_or(a);
        if std::mem::take(&mut skip) {
            continue;
        } else if TAKE_VALUE.contains(&name) {
            skip = !a.contains('=');
        } else if FLAGS.contains(&a.as_str()) {
        } else if a.starts_with('-') {
            return Err(format!("unknown option {a}"));
        } else {
            words.push(a.clone());
        }
    }
    let empty = |w: &[String]| TAKE_VALUE.contains(&w[0].as_str()) && w[1].starts_with('-');
    let bare = raw.iter().find(|a| TAKE_VALUE.iter().any(|f| **a == format!("{f}="))).or(raw.last().filter(|_| skip));
    if let Some(flag) = bare.or_else(|| raw.windows(2).find(|w| empty(w)).map(|w| &w[0])) {
        return Err(format!("{flag} needs a value"));
    }
    let has = |f: &str| raw.iter().any(|a| a == f);
    Ok(Args { words, json: has("--json"), apply: has("--apply"), raw })
}

fn cache() -> PathBuf {
    let dir = rules::home().join(".cache/diskwiz");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn open(rebuild: bool) -> Disk {
    let disk = Disk::open(&cache(), rebuild).unwrap_or_else(|e| {
        eprintln!("diskwiz: cannot read the disk: {e}");
        std::process::exit(1)
    });
    report::snapshot(&disk);
    disk
}

fn show(json: bool, value: &Value, plain: impl FnOnce(&Value)) -> u8 {
    if json {
        println!("{value}")
    } else {
        plain(value)
    }
    0
}

fn size(v: &Value) -> String {
    hogs::size(v.as_u64().unwrap_or(0))
}

fn unknown(ids: &[String]) -> Option<&String> {
    let all = rules::catalogue();
    ids.iter().find(|i| !all.iter().any(|r| r.id == **i))
}

fn clean_command(args: &Args) -> u8 {
    let only: Vec<String> = args.values("--only").iter().flat_map(|v| v.split(',').map(str::to_owned)).collect();
    let tier = args.values("--tier");
    let paths: Vec<PathBuf> = args.values("--path").iter().map(|p| report::absolute(p)).collect();
    if only.is_empty() && tier.first().map(String::as_str) != Some("safe") {
        eprintln!("diskwiz: say what to clean: --tier safe, or --only ID,ID");
        return 2;
    }
    if let Some(word) = args.words.get(1) {
        eprintln!("diskwiz: clean takes no plain words, use --only {word}");
        return 2;
    }
    if let Some(bad) = unknown(&only) {
        eprintln!("diskwiz: no item is called {bad}");
        return 2;
    }
    let mut disk = open(args.has("--rebuild"));
    disk.fresh = args.apply;
    let agent = clean::is_agent();
    let mut items: Vec<Item> = disk.scan(&only);
    if only.is_empty() {
        items.retain(|i| i.tier == Tier::Safe);
    }
    if let Some((id, why)) = items.iter().find_map(|i| Some((&i.id, clean::refusal(i, &only, agent)?))) {
        eprintln!("diskwiz: {id}: {why}");
        return 2;
    }
    items.retain(|i| i.kb > 0 || !only.is_empty());
    if let Some(p) = paths.iter().find(|p| !items.iter().any(|i| i.entries.iter().any(|e| e.path == **p))) {
        eprintln!("diskwiz: {} is not an entry of these items, see diskwiz scan ID", p.display());
        return 2;
    }
    if !paths.is_empty() {
        items.retain(|i| i.entries.iter().any(|e| paths.contains(&e.path)));
    }
    let picked = |i: &Item| -> u64 { i.entries.iter().filter(|e| clean::wanted(e, &paths)).map(|e| e.kb).sum() };
    let stays: Vec<Vec<(u64, String)>> = items.iter().map(|i| if args.apply { vec![] } else { clean::staying(&disk, i, &paths) }).collect();
    let goes = |n: usize| picked(&items[n]).saturating_sub(stays[n].iter().map(|s| s.0).sum());
    let estimate: u64 = (0..items.len()).map(goes).sum();
    let before = sample::disk().1;
    let results: Vec<Value> = if args.apply {
        let Some(_lock) = clean::lock(&cache()) else {
            eprintln!("diskwiz: another clean is running");
            return 1;
        };
        let tell = |d: &clean::Done| {
            if args.json {
                eprintln!("{}", json!({ "id": d.id, "kb": d.kb, "kept": d.kept, "error": d.error }));
            } else {
                println!("  {:>8}  {:<22} {}", hogs::size(d.kb), d.id, d.error.as_deref().unwrap_or(""));
                d.kept.iter().for_each(|why| println!("  {:>8}  {:<22} stays, {why}", "", ""));
            }
        };
        clean::apply(&mut disk, &items, &paths, tell).iter().map(|d| json!(d)).collect()
    } else {
        let kept = |n: usize| stays[n].iter().map(|s| &s.1).collect::<Vec<_>>();
        (0..items.len()).map(|n| json!({ "id": items[n].id, "kb": goes(n), "kept": kept(n), "secs": 0, "error": null })).collect()
    };
    let free = sample::disk().1;
    let freed: u64 = results.iter().filter(|_| args.apply).filter_map(|r| r["kb"].as_u64()).sum();
    let failed = results.iter().any(|r| !r["error"].is_null());
    let answer = json!({
        "dry": !args.apply, "estimate_kb": estimate, "freed_kb": freed, "df_delta_kb": free as i64 - before as i64,
        "free_kb": free, "results": results,
    });
    show(args.json, &answer, |_| {
        if args.apply {
            println!("Freed {}. {} free now, {} before.", hogs::size(freed), hogs::size(free), hogs::size(before));
        } else {
            for (n, i) in items.iter().enumerate() {
                println!("  {:>8}  {:<22} {}", hogs::size(goes(n)), i.id, i.lost);
                stays[n].iter().for_each(|(kb, why)| println!("  {:>8}  {:<22} stays, {why}", hogs::size(*kb), ""));
            }
            println!("Would free {}. Nothing changed; add --apply.", hogs::size(estimate));
        }
    });
    u8::from(failed)
}

fn own_tools(args: &[String]) -> Option<u8> {
    let done = Command::new(rules::home().join(".local/bin/diskwiz-tools")).args(args).status().ok()?;
    Some(done.code().unwrap_or(1) as u8)
}

fn run(raw: Vec<String>) -> Result<u8, String> {
    let first = raw.first().cloned().unwrap_or_else(|| "status".into());
    if ["help", "--help", "-h"].contains(&first.as_str()) {
        println!("{HELP}");
        return Ok(0);
    }
    if !first.starts_with('-')
        && !COMMANDS.contains(&first.as_str())
        && let Some(code) = own_tools(&raw)
    {
        return Ok(code);
    }
    let args = parse(raw)?;
    let interval = |usual: u64| -> Result<Duration, String> {
        let secs = args.values("--interval").first().map_or(Ok(usual), |v| v.parse()).map_err(|_| "--interval takes seconds")?;
        Ok(Duration::from_secs(secs.max(1)))
    };
    let word = |n: usize, what: &str| args.words.get(n).cloned().ok_or(format!("which {what}?"));
    let rebuild = args.has("--rebuild");
    Ok(match args.words.first().map_or("status", String::as_str) {
        "status" => {
            let disk = open(rebuild);
            let items = disk.scan(&[]);
            show(args.json, &report::status(&disk, &items), |v| {
                println!("Disk    {} free of {}", size(&v["disk"]["free_kb"]), size(&v["disk"]["total_kb"]));
                println!(
                    "        {} can go with nothing lost, {} more comes back at a cost",
                    size(&v["reclaim"]["safe_kb"]),
                    size(&v["reclaim"]["review_kb"])
                );
                println!(
                    "Memory  pressure {}, swap {}",
                    v["memory"]["pressure"].as_str().unwrap_or(""),
                    size(&v["memory"]["swap_used_kb"])
                );
                println!("CPU     {}% busy", v["cpu"]["busy_pct"]);
                for g in v["grew"].as_array().into_iter().flatten() {
                    println!("Grew    {} in {}", size(&g["kb"]), report::short(&g["path"]));
                }
                for a in v["alerts"].as_array().into_iter().flatten() {
                    println!(
                        "Alert   {}: {} ({})",
                        a["title"].as_str().unwrap_or(""),
                        a["body"].as_str().unwrap_or(""),
                        a["id"].as_str().unwrap_or("")
                    );
                }
                let shut: Vec<String> = v["shut"].as_array().into_iter().flatten().map(report::short).collect();
                if !shut.is_empty() {
                    println!("Closed  {} (macOS asks first: diskwiz allow)", shut.join(", "));
                }
                println!("\ndiskwiz help lists the commands");
            })
        }
        "scan" => {
            let disk = open(rebuild);
            let ids = &args.words[1..];
            if let Some(bad) = unknown(ids) {
                eprintln!("diskwiz: no item is called {bad}");
                return Ok(2);
            }
            let items = disk.scan(ids);
            show(args.json, &report::scan(&items, !ids.is_empty()), |_| {
                if ids.is_empty() { report::plain_scan(&items) } else { items.iter().for_each(report::plain_item) }
            })
        }
        "clean" => clean_command(&args),
        "where" => {
            let disk = open(rebuild);
            let path = report::absolute(args.words.get(1).map_or("/", String::as_str));
            let v = report::within(&disk, &path).ok_or(format!("{} is not a folder diskwiz can see", path.display()))?;
            show(args.json, &v, |v| {
                println!("{} in {}", size(&v["kb"]), report::short(&v["path"]));
                for c in v["children"].as_array().into_iter().flatten().take(25) {
                    let mark = if c["hidden"] == true {
                        "  hidden by macOS"
                    } else if c["locked"] == true {
                        "  needs an administrator"
                    } else {
                        ""
                    };
                    println!("  {:>8}  {}{mark}", size(&c["kb"]), c["name"].as_str().unwrap_or(""));
                }
            })
        }
        "big" => {
            let disk = open(rebuild);
            let min = args.values("--min").first().map_or(Ok(500), |v| v.parse()).map_err(|_| "--min takes a number of MB")? << 20;
            let mut files = disk.ix.big_files();
            files.retain(|f| f.bytes >= min);
            files.sort_by_key(|f| std::cmp::Reverse(f.bytes));
            let rows: Vec<Value> = files
                .iter()
                .map(|f| json!({ "path": f.path, "kb": f.bytes >> 10, "frees_kb": f.frees >> 10, "idle_days": disk.days(f.mtime.into()), "read_days": disk.days(f.atime.into()) }))
                .collect();
            show(args.json, &json!(rows), |_| {
                rows.iter().for_each(|r| println!("  {:>8}  {:>4}d  {}", size(&r["kb"]), r["idle_days"], report::short(&r["path"])))
            })
        }
        "explain" => {
            let disk = open(rebuild);
            let path = report::absolute(&word(1, "path")?);
            show(args.json, &report::explain(&disk, &disk.scan(&[]), &path), |v| {
                println!(
                    "{}  {}\n  may it go:  {}, {}",
                    size(&v["kb"]),
                    report::short(&v["path"]),
                    v["can_delete"].as_str().unwrap_or(""),
                    v["why"].as_str().unwrap_or("")
                );
                for (k, name) in [("lost", "lost"), ("rebuilt_by", "back by"), ("rebuild", "command")] {
                    if let Some(t) = v[k].as_str() {
                        println!("  {name:<11} {t}");
                    }
                }
            })
        }
        "history" => show(args.json, &report::history(&open(rebuild)), |v| {
            for r in v.as_array().into_iter().flatten().take(40) {
                println!("  {:>8}  {:<22} {} grew back", size(&r["kb"]), r["id"].as_str().unwrap_or(""), size(&r["came_back_kb"]));
            }
        }),
        "hogs" if args.has("--live") => {
            watch::stream(interval(2)?);
            0
        }
        "hogs" => {
            let look = hogs::look(Duration::from_millis(500));
            show(args.json, &json!(look), |_| {
                look.groups.iter().take(20).for_each(|g| {
                    println!(
                        "  {:>8}  CPU {:>5.1}%  GPU {:>5.1}%  {:<28} {}",
                        hogs::size(g.footprint_kb),
                        g.cpu_pct,
                        g.gpu_pct,
                        g.name,
                        g.advice.as_deref().unwrap_or("")
                    )
                })
            })
        }
        "stop" => {
            if args.apply && clean::is_agent() {
                eprintln!("diskwiz: only a person may stop a program");
                return Ok(2);
            }
            let done = hogs::stop(&word(1, "group")?, args.apply)?;
            show(args.json, &done, |v| println!("{v}"))
        }
        "startup" => {
            if clean::is_agent() && (args.words.len() > 1 || args.has("--apps")) {
                eprintln!("diskwiz: only a person may change what starts with the Mac, or answer what macOS asks for --apps");
                return Ok(2);
            }
            let mut turned = None;
            if let Some(word) = args.words.get(1) {
                let on = match word.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err("say startup on ID or startup off ID".into()),
                };
                turned = Some(startup::turn(&args.words.get(2).cloned().ok_or("which item?")?, on)?);
            }
            let mut items = startup::list(args.has("--apps"))?;
            items.extend(turned.filter(|t| !items.iter().any(|i| i.id == t.id)));
            show(args.json, &json!(items), |_| {
                for i in &items {
                    println!("  {:<4} {:<34} {:<32} {}", if i.on { "on" } else { "off" }, i.name, i.when, i.id);
                }
            })
        }
        "timeline" => {
            let number = |flag: &str, usual: u64| -> Result<u64, String> {
                args.values(flag).first().map_or(Ok(usual), |v| v.parse()).map_err(|_| format!("{flag} takes a number"))
            };
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
            let to = number("--until", now)?;
            let v = timeline::show(&cache(), to.saturating_sub(number("--hours", 6)?.clamp(1, 14 * 24) * 3600), to);
            show(args.json, &v, |v| {
                for e in v["events"].as_array().into_iter().flatten() {
                    let ago = now.saturating_sub(e["t"].as_u64().unwrap_or(0)) / 60;
                    println!(
                        "  {ago:>5} min ago  {:<11} {:<32} {}",
                        e["kind"].as_str().unwrap_or(""),
                        e["name"].as_str().unwrap_or(""),
                        e["detail"].as_str().unwrap_or("")
                    );
                }
            })
        }
        "allow" => {
            if clean::is_agent() {
                eprintln!("diskwiz: only a person can answer what macOS asks, run diskwiz allow in a terminal or press Allow in the app");
                return Ok(2);
            }
            allowed::look();
            allowed::ask();
            let shut = allowed::SHUT.read().unwrap();
            show(args.json, &json!({ "shut": *shut }), |_| println!("{} folders are still closed", shut.len()))
        }
        "issue" => {
            let disk = open(rebuild);
            let (id, items) = (word(1, "alert")?, disk.scan(&[]));
            let v = ask::issue(&disk.cache, &id, &report::reclaim(&disk, &items)).ok_or(format!("no alert is called {id}"))?;
            show(true, &v, |_| {})
        }
        "ask" => {
            let id = word(1, "alert")?;
            if args.has("--print") {
                println!("{}", ask::link(&id)?)
            } else {
                ask::open(&id)?
            }
            0
        }
        "watch" => {
            watch::run(&cache(), args.json, args.has("--record"), interval(5)?, &|| {
                let disk = open(false);
                report::reclaim(&disk, &disk.scan(&[]))
            });
            0
        }
        other => return Err(format!("no command is called {other}, see diskwiz help")),
    })
}

fn main() -> ExitCode {
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    ExitCode::from(run(std::env::args().skip(1).collect()).unwrap_or_else(|e| {
        eprintln!("diskwiz: {e}");
        1
    }))
}

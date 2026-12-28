use crate::rules::home;
use crate::sample;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    App,
    Agent,
    Daemon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    Free,
    Admin,
    Never,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub when: String,
    pub at_login: bool,
    pub program: String,
    pub on: bool,
    pub switch: Switch,
    pub running: bool,
    pub memory_kb: u64,
}

const DAYS: [&str; 8] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn said(command: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(command).args(args).output().map_err(|e| format!("{command}: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
}

fn overrides(text: &str) -> HashMap<&str, bool> {
    let on = |state: &str| !["disabled", "true"].contains(&state.trim());
    text.lines().filter_map(|l| l.split_once(" => ")).map(|(label, state)| (label.trim().trim_matches('"'), on(state))).collect()
}

fn when(p: &Value) -> (String, bool) {
    let keeps = &p["KeepAlive"];
    let stays = keeps == true || keeps.is_object();
    if p["RunAtLoad"] == true || stays {
        return (if stays { "At login, and again if it stops" } else { "At login" }.into(), true);
    }
    if let Some(secs) = p["StartInterval"].as_u64().filter(|s| *s > 0) {
        let every = match secs {
            s if s >= 2 * 86_400 => format!("{} days", s / 86_400),
            s if s >= 86_400 => "day".into(),
            s if s >= 7200 => format!("{} hours", s / 3600),
            s if s >= 3600 => "hour".into(),
            s => format!("{} minutes", (s / 60).max(1)),
        };
        return (format!("Every {every}"), false);
    }
    let at = &p["StartCalendarInterval"];
    let text = match at {
        Value::Array(times) if times.len() > 1 => format!("At {} set times", times.len()),
        Value::Array(times) => calendar(times.first().unwrap_or(&Value::Null)),
        Value::Object(_) => calendar(at),
        _ => "When something needs it".into(),
    };
    (text, false)
}

fn calendar(at: &Value) -> String {
    let part = |k: &str| at[k].as_u64();
    let clock = part("Hour").map(|h| format!(" at {h:02}:{:02}", part("Minute").unwrap_or(0))).unwrap_or_default();
    match (part("Weekday").and_then(|d| DAYS.get(d as usize)), part("Day"), part("Hour")) {
        (Some(day), ..) => format!("Every {day}{clock}"),
        (_, Some(day), _) => format!("Monthly on day {day}{clock}"),
        (_, _, Some(_)) => format!("Every day{clock}"),
        _ => "Every hour".into(),
    }
}

fn app_in(path: &str) -> Option<&str> {
    path.rsplit('/').find_map(|part| part.strip_suffix(".app"))
}

fn name(args: &[String], label: &str) -> String {
    let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
    if let Some(app) = args.iter().find_map(|a| app_in(a)) {
        return app.into();
    }
    if let Some(n) = args.iter().position(|a| a == "-a").filter(|_| args[0].ends_with("/open")) {
        return args.get(n + 1).map_or(label.into(), |a| base(a));
    }
    let by_hand = |p: &String| {
        let tool = base(p);
        let tool = tool.trim_end_matches(|c: char| c == '.' || c.is_ascii_digit());
        ["python", "node", "bun", "ruby", "bash", "zsh", "sh"].contains(&tool) || tool.ends_with(".sh") || tool.ends_with(".py")
    };
    let own = |label: &str| label.rsplit('.').next().unwrap_or(label).to_string();
    args.first().map_or_else(|| own(label), |p| if by_hand(p) { own(label) } else { base(p) })
}

fn good(label: &str) -> bool {
    !label.is_empty() && !label.starts_with('-') && label.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

fn plist(path: &Path) -> Value {
    said("/usr/bin/plutil", &["-convert", "json", "-o", "-", &path.to_string_lossy()])
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

fn within(dir: &Path, end: &str) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.retain(|p| p.extension().is_some_and(|e| e == end));
    all.sort();
    all
}

fn args(p: &Value) -> Vec<String> {
    let listed = p["ProgramArguments"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect::<Vec<_>>());
    listed.filter(|a| !a.is_empty()).or_else(|| Some(vec![p["Program"].as_str()?.to_string()])).unwrap_or_default()
}

pub fn list(apps: bool) -> Result<Vec<Item>, String> {
    let (user, system) = (format!("gui/{}", unsafe { libc::getuid() }), "system");
    let read = |domain: &str| said("launchctl", &["print-disabled", domain]).unwrap_or_default();
    let (mine, all) = (read(&user), read(system));
    let (mine, all) = (overrides(&mine), overrides(&all));
    let jobs = said("launchctl", &["list"]).unwrap_or_default();
    let jobs: HashMap<&str, i32> = jobs
        .lines()
        .filter_map(|l| l.split('\t').next_back().zip(l.split('\t').next()))
        .map(|(l, p)| (l, p.parse().unwrap_or(0)))
        .collect();
    let live = sample::everyone();
    let memory = |is: &dyn Fn(&sample::Seen) -> bool| -> u64 {
        let parents: HashMap<i32, &sample::Seen> = live.iter().map(|p| (p.pid, p)).collect();
        let line = |p| std::iter::successors(Some(p), |p: &&sample::Seen| parents.get(&p.ppid).copied()).take(32);
        let own = live.iter().filter(|p| line(p).any(is));
        own.map(|p| sample::usage(p.pid).map_or(p.resident_kb, |u| u.footprint >> 10)).sum()
    };

    let item = |kind: Kind, p: &Value, label: &str, name: String, program: String| {
        let when = when(p);
        let states = if kind == Kind::Daemon { &all } else { &mine };
        let pid = jobs.get(label).copied().filter(|p| *p > 0 && kind != Kind::Daemon);
        let own =
            live.iter().find(|p| Some(p.pid) == pid || (kind == Kind::Daemon && !program.is_empty() && p.exe == program && p.ppid == 1));
        Item {
            id: format!("{}:{label}", if kind == Kind::Daemon { "daemon" } else { "agent" }),
            name,
            kind,
            when: when.0,
            at_login: when.1,
            on: states.get(label).copied().unwrap_or(p["Disabled"] != true),
            switch: match kind {
                _ if label.starts_with("com.mosyle.") || !good(label) => Switch::Never,
                Kind::Daemon => Switch::Admin,
                _ => Switch::Free,
            },
            running: own.is_some(),
            memory_kb: own.map_or(0, |own| memory(&|p| p.pid == own.pid)),
            program,
        }
    };

    let mut out = Vec::new();
    for (dir, kind) in [
        (home().join("Library/LaunchAgents"), Kind::Agent),
        ("/Library/LaunchAgents".into(), Kind::Agent),
        ("/Library/LaunchDaemons".into(), Kind::Daemon),
    ] {
        for p in within(&dir, "plist").iter().map(|f| plist(f)) {
            if let Some(label) = p["Label"].as_str().filter(|l| *l != OWN) {
                let args = args(&p);
                out.push(item(kind, &p, label, name(&args, label), args.first().cloned().unwrap_or_default()));
            }
        }
    }
    for app in ["/Applications".into(), home().join("Applications")].iter().flat_map(|d| within(d, "app")) {
        let host = app.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let inside = app.join("Contents/Library");
        let agents = within(&inside.join("LaunchAgents"), "plist").into_iter().map(|f| (plist(&f), f));
        let helpers = within(&inside.join("LoginItems"), "app").into_iter().map(|f| {
            let id = plist(&f.join("Contents/Info.plist"))["CFBundleIdentifier"].clone();
            (serde_json::json!({ "Label": id, "RunAtLoad": true }), f)
        });
        for (p, file) in agents.chain(helpers) {
            let Some(label) = p["Label"].as_str().filter(|l| mine.get(l) == Some(&false) || jobs.contains_key(l)) else { continue };
            let helper = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let own = label.rsplit('.').next().unwrap_or(label);
            let starts_host =
                ["login", "launch", "startup"].iter().any(|w| helper.to_lowercase().contains(w)) || own.eq_ignore_ascii_case(&host);
            let helper = if helper == label { own } else { &helper };
            out.push(item(
                Kind::Agent,
                &p,
                label,
                if starts_host { host.clone() } else { format!("{host}: {helper}") },
                file.to_string_lossy().into_owned(),
            ));
        }
    }
    if apps {
        let known = login_apps()?;
        let off = turned_off().into_iter().filter(|p| !known.contains(p)).map(|p| (p, false));
        for (path, on) in known.iter().cloned().map(|p| (p, true)).chain(off) {
            let inside = format!("{path}/");
            let used = memory(&|p| p.exe.starts_with(&inside));
            out.push(Item {
                id: format!("app:{path}"),
                name: app_in(&path).unwrap_or(&path).into(),
                kind: Kind::App,
                when: "At login".into(),
                at_login: true,
                on,
                switch: Switch::Free,
                running: used > 0,
                memory_kb: used,
                program: path,
            });
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|i| seen.insert(i.id.clone()));
    out.sort_by_key(|i| (!i.at_login, i.name.to_lowercase(), i.id.clone()));
    Ok(out)
}

const OWN: &str = "com.afrocomputerman.diskwiz";
const EVENTS: &str = "Application('System Events')";

fn script(js: &str) -> Result<String, String> {
    said("/usr/bin/osascript", &["-l", "JavaScript", "-e", js]).map_err(|e| {
        if e.contains("-1743") {
            "macOS did not let DiskWiz read the list. Turn on System Events for DiskWiz in Privacy & Security, Automation.".into()
        } else {
            e
        }
    })
}

fn login_apps() -> Result<Vec<String>, String> {
    let paths = script(&format!("JSON.stringify({EVENTS}.loginItems().map(i => i.path()))"))?;
    let paths: Vec<Option<String>> = serde_json::from_str(&paths).map_err(|e| e.to_string())?;
    Ok(paths.into_iter().flatten().map(|p| p.trim_end_matches('/').to_string()).collect())
}

fn memory_of_off() -> PathBuf {
    home().join(".local/share/diskwiz/startup-off.json")
}

fn turned_off() -> Vec<String> {
    fs::read(memory_of_off()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn remember(off: &[String]) -> Result<(), String> {
    let file = memory_of_off();
    let new = file.with_extension("tmp");
    fs::create_dir_all(file.parent().expect("has a folder"))
        .and_then(|()| fs::write(&new, serde_json::json!(off).to_string()))
        .and_then(|()| fs::rename(&new, &file))
        .map_err(|e| format!("cannot write {}: {e}", file.display()))
}

pub fn turn(id: &str, on: bool) -> Result<Item, String> {
    let (kind, what) = id.split_once(':').ok_or("which item?")?;
    let item = list(kind == "app")?.into_iter().find(|i| i.id == id).ok_or(format!("no startup item is called {id}"))?;
    let verb = if on { "enable" } else { "disable" };
    let done = match (item.kind, item.switch) {
        (_, Switch::Never) => Err(format!("{} is managed by your company", item.name)),
        (Kind::Agent, _) => said("launchctl", &[verb, &format!("gui/{}/{what}", unsafe { libc::getuid() })]).map(|_| ()),
        (Kind::Daemon, _) => {
            let command = format!("/bin/launchctl {verb} system/{what}");
            said("/usr/bin/osascript", &["-e", &format!("do shell script \"{command}\" with administrator privileges")]).map(|_| ())
        }
        (Kind::App, _) => {
            let path = serde_json::json!(what);
            let mut off = turned_off();
            off.retain(|p| p != what);
            if on {
                script(&format!("{EVENTS}.loginItems.push({EVENTS}.LoginItem({{ path: {path}, hidden: false }}))"))?;
                remember(&off)?;
                return Ok(Item { on, ..item });
            }
            off.push(what.into());
            remember(&off)?;
            script(&format!("{EVENTS}.loginItems().filter(i => (i.path() || '').replace(/\\/$/, '') === {path}).forEach(i => i.delete())"))
                .map(|_| ())
        }
    };
    done.map(|()| Item { on, ..item })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plist_says_when_it_starts() {
        let said = |p: Value| when(&p);
        assert_eq!(said(json!({ "RunAtLoad": true })), ("At login".into(), true));
        assert_eq!(said(json!({ "KeepAlive": { "SuccessfulExit": false } })), ("At login, and again if it stops".into(), true));
        assert_eq!(said(json!({ "RunAtLoad": false, "StartInterval": 7200 })), ("Every 2 hours".into(), false));
        assert_eq!(
            said(json!({ "StartCalendarInterval": { "Hour": 3, "Minute": 0, "Weekday": 0 } })),
            ("Every Sunday at 03:00".into(), false)
        );
        assert_eq!(said(json!({ "StartCalendarInterval": [{ "Hour": 9, "Minute": 1 }] })), ("Every day at 09:01".into(), false));
        assert_eq!(said(json!({ "MachServices": {} })), ("When something needs it".into(), false));
    }

    #[test]
    fn a_name_comes_from_the_app_or_the_script() {
        let named = |a: &[&str]| name(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "com.x.label");
        assert_eq!(named(&["/Library/Application Support/L/LogiRightSight.app/Contents/MacOS/L"]), "LogiRightSight");
        assert_eq!(named(&["/usr/bin/open", "-g", "-a", "Obsidian"]), "Obsidian");
        assert_eq!(named(&["/opt/bin/python3.13", "/Users/me/bin/run.py", "serve"]), "label");
        assert_eq!(named(&["/usr/sbin/ovpnagent"]), "ovpnagent");
        assert_eq!(named(&[]), "label");
    }

    #[test]
    fn both_spellings_of_disabled_are_read() {
        let text = "\tdisabled services = {\n\t\t\"a.b\" => disabled\n\t\t\"c\" => enabled\n\t\t\"d\" => true\n\t\t\"e\" => false\n\t}\n";
        assert_eq!(overrides(text), HashMap::from([("a.b", false), ("c", true), ("d", false), ("e", true)]));
    }

    #[test]
    fn a_label_that_could_carry_a_command_is_never_switched() {
        assert!(good("com.logi.options-plus_2") && good("sh.brew.postgresql@16"));
        assert!(!good("x\"; rm") && !good("-w") && !good("") && !good("a b"));
    }
}

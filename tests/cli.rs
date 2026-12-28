use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

struct Home {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    shut: &'static str,
}

impl Home {
    fn new() -> Home {
        Home::at(tempfile::tempdir().unwrap())
    }

    fn at(tmp: tempfile::TempDir) -> Home {
        let root = tmp.path().canonicalize().unwrap();
        let home = root.join("Users/me");
        fs::create_dir_all(&home).unwrap();
        Home { _tmp: tmp, root, home, shut: "" }
    }

    fn put(&self, path: &str) -> PathBuf {
        let p = self.home.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, vec![7; 2 << 20]).unwrap();
        p
    }

    fn touch(&self, path: &str, days: u64) {
        let when = SystemTime::now() + Duration::from_secs(days * 86_400);
        fs::File::options().write(true).open(self.home.join(path)).unwrap().set_modified(when).unwrap();
    }

    fn git(&self, repo: &str, args: &[&str]) {
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "maintenance.auto=false", "-C"])
            .arg(self.home.join(repo))
            .args(args)
            .env("HOME", &self.home)
            .stdout(Stdio::null())
            .status();
        assert!(ok.unwrap().success());
    }

    fn run(&self, person: bool, args: &[&str]) -> (i32, Value) {
        self.run_with(if person { "DISKWIZ_APP" } else { "DISKWIZ_AGENT" }, args)
    }

    fn run_with(&self, marker: &str, args: &[&str]) -> (i32, Value) {
        self.run_env(marker, args, &[])
    }

    fn run_env(&self, marker: &str, args: &[&str], env: &[(&str, &str)]) -> (i32, Value) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_diskwiz"));
        c.args(args).args(["--json", "--rebuild"]).env("HOME", &self.home).env("DISKWIZ_ROOT", &self.root);
        c.env("PATH", format!("{}:/usr/bin:/bin", self.root.join("bin").display()));
        c.env("DISKWIZ_SHUT", self.shut)
            .env("DISKWIZ_DAYS_AHEAD", "30")
            .env_remove("DISKWIZ_AGENT")
            .env_remove("DISKWIZ_APP")
            .stdin(Stdio::null());
        for agent in ["CLAUDECODE", "AI_AGENT", "T3CODE_THREAD_ID", "OMPCODE", "CODEX_THREAD_ID", "CODEX_CI", "GEMINI_CLI", "CURSOR_AGENT"]
        {
            c.env_remove(agent);
        }
        c.env("DISKWIZ_APP", "1").env(marker, "1");
        let out = c.envs(env.iter().copied()).output().unwrap();
        (out.status.code().unwrap(), serde_json::from_slice(&out.stdout).unwrap_or_default())
    }

    fn kept(&self, item: &str, path: &str) -> Option<String> {
        self.entry(item, path).unwrap_or_else(|| panic!("{item} does not list {path}"))["held"].as_str().map(str::to_owned)
    }

    fn entry(&self, item: &str, path: &str) -> Option<Value> {
        let (_, v) = self.run(true, &["scan", item]);
        let want = self.home.join(path);
        let entries = v["items"].as_array()?.first()?["entries"].as_array()?.clone();
        entries.into_iter().find(|e| Path::new(e["path"].as_str().unwrap()) == want)
    }

    fn has(&self, path: &str) -> bool {
        self.home.join(path).exists()
    }
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn reading(file: &Path) -> Running {
    let child = Command::new("tail").arg("-f").arg(file).stdout(Stdio::null()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(200));
    Running(child)
}

#[test]
fn a_safe_clean_takes_the_caches_and_leaves_the_logins() {
    let h = Home::new();
    let app = "Library/Application Support";
    h.put(".npm/_cacache/content/x");
    h.put(".npm/_cacache/tmp/git-clone1/.git/objects/x");
    for f in ["Preferences", "Cache/data", "Cookies", "Local Storage/db", "Session Storage/s"] {
        h.put(&format!("{app}/Closed/{f}"));
        h.put(&format!("{app}/Open/{f}"));
    }
    h.put(&format!("{app}/NotABrowser/Cache/mine"));
    h.put(&format!("{app}/Lowercase/cache/mine"));
    h.put(&format!("{app}/Lowercase/Preferences"));
    let _open = reading(&h.home.join(app).join("Open/Local Storage/db"));

    let (code, dry) = h.run(false, &["clean", "--tier", "safe"]);
    assert_eq!((code, dry["dry"].as_bool()), (0, Some(true)));
    assert!(h.has(".npm/_cacache/content/x"), "a preview changes nothing");

    let (code, done) = h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert_eq!(code, 0, "{done}");
    assert!(done["freed_kb"].as_u64() >= Some(4 << 10));
    assert!(!h.has(".npm/_cacache") && !h.has(&format!("{app}/Closed/Cache")));
    for f in ["Preferences", "Cookies", "Local Storage/db", "Session Storage/s"] {
        assert!(h.has(&format!("{app}/Closed/{f}")), "{f}");
    }
    assert!(h.has(&format!("{app}/Open/Cache/data")), "the app is running");
    assert!(h.has(&format!("{app}/NotABrowser/Cache/mine")), "nothing says it is a web cache");
    assert!(h.has(&format!("{app}/Lowercase/cache/mine")), "another folder on a disk that ignores case");
    let (_, past) = h.run(true, &["history"]);
    assert!(past.as_array().unwrap().iter().any(|r| r["id"] == "npm-cache"));
}

#[test]
fn only_a_named_review_item_is_applied_and_a_manual_one_never() {
    let h = Home::new();
    h.put(".cache/torch/hub/checkpoints/model.pt");
    h.put(".cache/huggingface/hub/x");
    h.put(".cache/huggingface/token");
    h.put(".claude/projects/p/talk.jsonl");
    assert_eq!(h.run(true, &["clean", "--only", "agent-history", "--apply"]).0, 2);
    assert_eq!(h.run(false, &["clean", "--only", "no-such-item", "--apply"]).0, 2);
    assert_eq!(h.run(false, &["clean", "--apply"]).0, 2);
    assert_eq!(h.run(false, &["clean", "--tier", "review", "--apply"]).0, 2);
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(h.has(".cache/torch/hub/checkpoints/model.pt"));
    let hub = h.home.join(".cache/huggingface/hub");
    assert_eq!(h.run(true, &["clean", "--only", "ml-models", "--path", hub.to_str().unwrap(), "--apply"]).0, 0);
    assert!(!h.has(".cache/huggingface/hub") && h.has(".cache/huggingface/token"));
    assert!(h.has(".cache/torch/hub/checkpoints/model.pt"), "only the chosen entry goes");
    assert_eq!(h.run(false, &["clean", "--only", "ml-models", "--apply"]).0, 0);
    assert!(!h.has(".cache/torch/hub/checkpoints") && h.has(".claude/projects/p/talk.jsonl"));
}

#[test]
fn versions_in_use_stay_and_an_unclear_answer_keeps_all() {
    let h = Home::new();
    for v in ["157.0.1", "159.0.10", "159.0.9"] {
        h.put(&format!(".omp/puppeteer/chrome/mac_arm-{v}/chrome"));
    }
    fs::write(h.home.join(".omp/puppeteer/chrome-stable.json"), r#"{"version":"157.0.1"}"#).unwrap();
    assert!(h.kept("omp-old-browsers", ".omp/puppeteer/chrome/mac_arm-157.0.1").is_some(), "pinned");
    assert!(h.kept("omp-old-browsers", ".omp/puppeteer/chrome/mac_arm-159.0.10").is_some(), "newest");
    assert_eq!(h.kept("omp-old-browsers", ".omp/puppeteer/chrome/mac_arm-159.0.9"), None);
    h.put(".rustup/toolchains/stable/bin/rustc");
    assert!(h.kept("rustup-toolchains", ".rustup/toolchains/stable").unwrap().contains("cannot tell"));
    h.put(".nvm/versions/node/v20.1.0/bin/node");
    assert!(h.kept("nvm-node-versions", ".nvm/versions/node/v20.1.0").unwrap().contains("cannot tell"));
}

#[test]
fn project_packages_go_only_when_idle_and_rebuildable() {
    let h = Home::new();
    for r in ["idle", "busy", "moved", "committed", "nolock"] {
        h.put(&format!("work/{r}/node_modules/pkg/package.json"));
        fs::write(h.home.join(format!("work/{r}/.gitignore")), if r == "committed" { "" } else { "node_modules\n" }).unwrap();
        if r != "nolock" {
            fs::write(h.home.join(format!("work/{r}/package-lock.json")), "{}").unwrap();
        }
        h.git(&format!("work/{r}"), &["init", "-q"]);
        h.git(&format!("work/{r}"), &["add", "-A"]);
        h.git(&format!("work/{r}"), &["commit", "-qm", "x"]);
    }
    let recent = (SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() + 29 * 86_400).to_string();
    let log = h.home.join("work/moved/.git/logs/HEAD");
    let line = fs::read_to_string(&log).unwrap();
    fs::write(&log, format!("{line}a b t <t@example.com> {recent} +0000\tcheckout: x\n")).unwrap();
    let _shell = Running(Command::new("sleep").arg("60").current_dir(h.home.join("work/busy")).spawn().unwrap());
    let kept = |r: &str| h.kept("deps-idle", &format!("work/{r}/node_modules"));
    assert_eq!(kept("idle"), None);
    assert!(kept("busy").unwrap().contains("in use by sleep"));
    assert!(kept("moved").unwrap().contains("project used yesterday"));
    assert!(kept("committed").unwrap().contains("committed to git"));
    assert!(kept("nolock").unwrap().contains("no lockfile"));
    let e = h.entry("deps-idle", "work/idle/node_modules").unwrap();
    assert_eq!(e["rebuild"], "cd ~/work/idle && npm ci");
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(!h.has("work/idle/node_modules") && h.has("work/idle/package-lock.json"));
    for r in ["busy", "moved", "committed", "nolock"] {
        assert!(h.has(&format!("work/{r}/node_modules/pkg/package.json")), "{r}");
    }
}

#[test]
fn build_output_goes_only_when_git_ignores_it() {
    let h = Home::new();
    fs::create_dir_all(h.home.join("work/a")).unwrap();
    for f in ["work/a/package.json", "work/a/sub/package.json"] {
        fs::create_dir_all(h.home.join(f).parent().unwrap()).unwrap();
        fs::write(h.home.join(f), "{}").unwrap();
    }
    fs::write(h.home.join("work/a/.gitignore"), "/dist\n").unwrap();
    h.put("work/a/dist/bundle.js");
    h.put("work/a/sub/dist/hand-written.js");
    h.put("work/a/target/not-rust.bin");
    h.git("work/a", &["init", "-q"]);
    h.git("work/a", &["add", "package.json"]);
    h.git("work/a", &["commit", "-qm", "x"]);
    assert_eq!(h.kept("build-folders", "work/a/dist"), None);
    assert!(h.kept("build-folders", "work/a/sub/dist").unwrap().contains("not ignored"));
    assert!(h.entry("build-artifacts", "work/a/target").is_none(), "Cargo did not make this one");
    assert_eq!(h.run(false, &["clean", "--only", "build-folders", "--apply"]).0, 2, "an agent cannot know what else is in there");
    assert!(h.has("work/a/dist/bundle.js"));
}

#[test]
fn a_tool_that_still_runs_keeps_its_files() {
    let h = Home::new();
    h.put(".npm/_npx/aaaa/node_modules/old/x");
    h.put(".npm/_npx/aaaa/node_modules/.package-lock.json");
    let server = h.put(".npm/_npx/bbbb/node_modules/server/x");
    h.put(".npm/_npx/cccc/node_modules/fresh/x");
    h.touch(".npm/_npx/cccc/node_modules/fresh/x", 29);
    let _server = reading(&server);
    assert_eq!(h.kept("npx-cache", ".npm/_npx/aaaa"), None);
    assert!(h.kept("npx-cache", ".npm/_npx/bbbb").unwrap().contains("in use by tail"));
    h.put(".omp/run/daemons/0123456789abcdef/log");
    h.put(".omp/run/daemons/global/log");
    fs::write(h.home.join(".omp/run/daemons/0123456789abcdef/broker.pid"), format!("{{\"pid\":{}}}", _server.0.id())).unwrap();
    assert!(h.kept("omp-dead-daemons", ".omp/run/daemons/0123456789abcdef").unwrap().contains("still runs"));
    assert!(h.entry("omp-dead-daemons", ".omp/run/daemons/global").is_none());
}

#[test]
fn a_link_to_a_folder_elsewhere_is_not_followed() {
    let h = Home::new();
    h.put("precious/photo");
    fs::create_dir_all(h.home.join(".npm")).unwrap();
    std::os::unix::fs::symlink(h.home.join("precious"), h.home.join(".npm/_cacache")).unwrap();
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(h.has("precious/photo"));
}

#[test]
fn explain_says_what_may_go_and_why() {
    let h = Home::new();
    h.put(".npm/_cacache/content/x");
    h.put("Documents/thesis.doc");
    let ask = |p: &str| h.run(true, &["explain", h.home.join(p).to_str().unwrap()]).1;
    assert_eq!(ask(".npm/_cacache/content/x")["can_delete"], "yes");
    assert_eq!(ask(".npm")["can_delete"], "partly");
    assert_eq!(ask("Documents/thesis.doc")["can_delete"], "no");
    assert_eq!(ask(".ssh")["can_delete"], "no");
    assert_eq!(ask(".npm/_cacache")["cost"], "download");
    h.put(".cache/uv/archive-v0/a/lib");
    let _server = reading(&h.home.join(".cache/uv/archive-v0/a/lib"));
    let all_kept = ask(".cache/uv");
    assert_eq!((&all_kept["can_delete"], &all_kept["item"]), (&"no".into(), &"uv-tools".into()));
    assert!(all_kept["why"].as_str().unwrap().contains("kept for now: in use by tail"), "{all_kept}");
}

#[test]
fn logins_and_cloud_files_inside_a_cache_survive_it() {
    let h = Home::new();
    let app = "Library/Caches/com.example.App";
    let keep = ["CloudStorage/photo", "deep/Mobile Documents/note", "deep/.ssh/id"].map(|f| format!("{app}/{f}"));
    keep.iter().for_each(|f| drop(h.put(f)));
    (0..30).for_each(|n| drop(h.put(&format!("{app}/blob/{n}"))));
    let (code, done) = h.run(true, &["clean", "--only", "library-caches", "--apply"]);
    assert_eq!(code, 1, "what stayed is reported: {done}");
    assert!(!h.has(&format!("{app}/blob")), "{done}");
    keep.iter().for_each(|f| assert!(h.has(f), "{f}"));
}

#[test]
fn a_temporary_folder_with_a_checkout_or_a_fresh_file_stays() {
    let h = Home::new();
    let tmp = "../../private/tmp";
    for f in ["old/junk", "clone/.git/objects/x", "clone/src/only-copy.rs", "busy/a/old", "busy/a/new"] {
        h.put(&format!("{tmp}/{f}"));
    }
    h.touch(&format!("{tmp}/busy/a/new"), 29);
    h.run(false, &["clean", "--only", "temp-user", "--apply"]);
    assert!(!h.has(&format!("{tmp}/old")));
    assert!(h.has(&format!("{tmp}/clone/src/only-copy.rs")) && h.has(&format!("{tmp}/busy/a/old")));
}

#[test]
fn data_that_tools_keep_next_to_their_downloads_stays() {
    let h = Home::new();
    h.put("Library/Caches/deno/npm/x");
    h.put("Library/Caches/deno/location_data/hash/kv.sqlite3");
    for t in ["memory", "plain"] {
        h.put(&format!(".npm/_npx/{t}/node_modules/server/index.js"));
        h.put(&format!(".npm/_npx/{t}/node_modules/.package-lock.json"));
    }
    h.put(".npm/_npx/memory/node_modules/server/memory.jsonl");
    let soon = SystemTime::now() + Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(h.home.join(".npm/_npx/memory/node_modules/server/memory.jsonl"))
        .unwrap()
        .set_modified(soon)
        .unwrap();
    h.put(".npm/_npx/unfinished/node_modules/server/memory.jsonl");
    h.put(".omp/run/daemons/0123456789abcdef/omp.browser.headed.profile/x");
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(!h.has("Library/Caches/deno/npm") && h.has("Library/Caches/deno/location_data/hash/kv.sqlite3"));
    assert!(!h.has(".npm/_npx/plain") && h.has(".npm/_npx/memory/node_modules/server/memory.jsonl"));
    assert!(h.has(".npm/_npx/unfinished/node_modules/server/memory.jsonl"));
    assert!(h.has(".omp/run/daemons/0123456789abcdef/omp.browser.headed.profile/x"));
}

#[test]
fn a_checkout_in_build_output_and_packages_another_worktree_uses_stay() {
    let h = Home::new();
    h.put("work/a/dist/.git/objects/x");
    h.put("work/a/dist/page.html");
    h.put("work/a/out/export.jsonl");
    h.put("work/a/node_modules/pkg/package.json");
    fs::write(h.home.join("work/a/package.json"), "{}").unwrap();
    fs::write(h.home.join("work/a/.gitignore"), "/dist\n/out\nnode_modules\n").unwrap();
    h.git("work/a", &["init", "-q"]);
    h.git("work/a", &["add", "package.json"]);
    h.git("work/a", &["commit", "-qm", "x"]);
    assert_eq!(h.kept("deps-idle", "work/a/node_modules"), None);
    assert!(h.kept("build-folders", "work/a/dist").unwrap().contains("git checkout"));
    assert!(h.entry("build-folders", "work/a/out").is_none(), "an export is not build output");
    h.git("work/a", &["worktree", "add", "-q", "../b"]);
    std::os::unix::fs::symlink(h.home.join("work/a/node_modules"), h.home.join("work/b/node_modules")).unwrap();
    assert!(h.kept("deps-idle", "work/a/node_modules").unwrap().contains("work/b/node_modules links to it"));
}

#[test]
fn an_unclear_command_changes_nothing_and_says_so() {
    let h = Home::new();
    h.put(".cache/huggingface/hub/x");
    h.put(".Trash/letter");
    assert_eq!(h.run(true, &["clean", "--only", "ml-models", "--apply", "--path"]).0, 1);
    assert_eq!(h.run(true, &["clean", "--only", "ml-models", "--apply", "--path", "~/typo"]).0, 2);
    assert_eq!(h.run(true, &["clean", "ml-models", "--tier", "safe", "--apply"]).0, 2);
    assert_eq!(h.run(true, &["scan", "no-such-item"]).0, 2);
    assert_eq!(h.run(false, &["clean", "--only", "trash", "--apply"]).0, 2, "an agent may not empty the Trash");
    assert!(h.has(".cache/huggingface/hub/x") && h.has(".Trash/letter"));
}

#[test]
fn a_worktree_inside_something_rebuildable_stays() {
    let h = Home::new();
    fs::create_dir_all(h.home.join("work/a")).unwrap();
    fs::write(h.home.join("work/a/Cargo.toml"), "").unwrap();
    fs::write(h.home.join("work/a/package.json"), "{}").unwrap();
    fs::write(h.home.join("work/a/.gitignore"), "/target\nnode_modules\n").unwrap();
    h.put("work/a/target/debug/out.bin");
    h.put("work/a/target/CACHEDIR.TAG");
    h.put("work/a/node_modules/p/package.json");
    h.git("work/a", &["init", "-q"]);
    h.git("work/a", &["add", "-A"]);
    h.git("work/a", &["commit", "-qm", "x"]);
    for tree in ["target/worktrees/fix", "node_modules/fork"] {
        h.git("work/a", &["worktree", "add", "-q", tree]);
        fs::write(h.home.join("work/a").join(tree).join("only-copy"), "uncommitted").unwrap();
    }
    let (_, done) = h.run(true, &["clean", "--only", "build-artifacts,deps-idle", "--apply"]);
    assert!(h.has("work/a/target/worktrees/fix/only-copy") && h.has("work/a/node_modules/fork/only-copy"), "{done}");
    assert!(done["results"][0]["error"].as_str().unwrap().contains("holds a git checkout"), "{done}");
}

#[test]
fn a_bare_repo_and_a_signed_in_browser_in_tmp_stay() {
    let h = Home::new();
    let tmp = h.root.join("private/tmp");
    fs::create_dir_all(tmp.join("job")).unwrap();
    h.git("", &["init", "-q", "--bare", tmp.join("job/repo.git").to_str().unwrap()]);
    for f in ["job/repo.git/objects/pack.bin", "browser/Default/Login Data", "plain/x"] {
        h.put(&format!("../../private/tmp/{f}"));
    }
    h.run(false, &["clean", "--only", "temp-user", "--apply"]);
    assert!(tmp.join("job/repo.git/HEAD").exists() && tmp.join("browser/Default/Login Data").exists() && !tmp.join("plain").exists());
}

#[test]
fn an_agent_may_not_take_what_nothing_brings_back() {
    let h = Home::new();
    let lost = [".cache/agent-scratch/task/only-copy", "Library/Application Support/Claude/vm_bundles/disk.img"];
    lost.iter().for_each(|f| drop(h.put(f)));
    let args = ["clean", "--only", "agent-scratch,claude-desktop-vm", "--apply"];
    assert_eq!(h.run(false, &args).0, 2);
    ["CODEX_THREAD_ID", "CODEX_CI", "GEMINI_CLI"].iter().for_each(|agent| assert_eq!(h.run_with(agent, &args).0, 2, "{agent}"));
    assert!(lost.iter().all(|f| h.has(f)));
    h.run(true, &args);
    assert!(!lost.iter().any(|f| h.has(f)));
}

#[test]
fn a_signed_in_browser_stays_in_every_kind_of_cache() {
    let h = Home::new();
    for f in ["chrome/Default/Login Data", "firefox/Profiles/x/key4.db", "plain/x"] {
        h.put(&format!("Library/Caches/{f}"));
        let app = f.split('/').next().unwrap();
        (0..6).for_each(|n| drop(h.put(&format!("Library/Caches/{app}/blob/{n}"))));
    }
    h.run(true, &["clean", "--only", "library-caches", "--apply"]);
    assert!(h.has("Library/Caches/chrome/Default/Login Data") && h.has("Library/Caches/firefox/Profiles/x/key4.db"));
    assert!(!h.has("Library/Caches/plain"));
}

#[test]
fn your_own_checkout_in_xcode_output_stays_and_xcodes_clones_go() {
    let h = Home::new();
    let builds = "Library/Developer/Xcode/DerivedData";
    h.put(&format!("{builds}/App/SourcePackages/checkouts/lib/.git/objects/x"));
    h.put(&format!("{builds}/Mine/fork/.git/objects/x"));
    h.put("Library/Developer/CoreSimulator/Devices/phone/data/Library/Cookies/x");
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(!h.has(&format!("{builds}/App")) && h.has(&format!("{builds}/Mine/fork/.git/objects/x")));
    assert_eq!(h.run(false, &["clean", "--only", "xcode-simulators", "--apply"]).0, 2, "an agent may not wipe a simulator");
    assert_eq!(h.run(true, &["clean", "--only", "xcode-simulators"]).1["results"][0]["kept"], serde_json::json!([]));
}

#[test]
fn a_named_entry_that_must_stay_is_reported_and_the_log_lists_only_what_went() {
    let h = Home::new();
    let (used, idle) = (h.put(".cache/uv/archive-v0/used/lib"), h.put(".cache/uv/archive-v0/idle/lib"));
    let _server = reading(&used);
    let used = used.parent().unwrap();
    let args = ["clean", "--only", "uv-tools", "--path", used.to_str().unwrap()];
    assert!(h.run(true, &args).1["results"][0]["kept"][0].as_str().unwrap().contains("in use by tail"));
    let (code, done) = h.run(true, &[&args[..], &["--apply"]].concat());
    assert_eq!(code, 1, "{done}");
    assert!(done["results"][0]["kept"][0].as_str().unwrap().contains("in use by tail"), "{done}");
    assert_eq!(h.run(true, &["clean", "--only", "uv-tools", "--apply"]).0, 0);
    assert_eq!(last(&h)["paths"], serde_json::json!([idle.parent().unwrap()]));
}

fn short() -> Home {
    Home::at(tempfile::tempdir_in(PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cache")).unwrap())
}

fn tool(h: &Home, name: &str, body: &str) {
    let bin = h.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join(name), format!("#!/bin/sh\nR={}\n{body}\n", h.root.display())).unwrap();
    fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
}

fn last(h: &Home) -> Value {
    let log = fs::read_to_string(h.home.join(".cache/diskwiz/ops.log")).unwrap();
    serde_json::from_str(log.lines().last().unwrap()).unwrap()
}

#[test]
fn a_tool_version_adopted_after_the_scan_stays() {
    let h = Home::new();
    h.put(".local/share/mise/installs/node/20.1.0/bin/node");
    h.put(".local/share/mise/installs/node/22.1.0/bin/node");
    let old = h.home.join(".local/share/mise/installs/node/20.1.0");
    tool(
        &h,
        "mise",
        &format!(
            "echo \"$@\" >> $R/calls\nif [ \"$1\" = ls ]; then if [ -e $R/asked ]; then echo '{{}}'; else touch $R/asked; echo '{{\"node\":[{{\"install_path\":\"{}\"}}]}}'; fi; fi",
            old.display()
        ),
    );
    h.run(false, &["clean", "--only", "tool-versions-old", "--apply"]);
    let calls = fs::read_to_string(h.root.join("calls")).unwrap();
    assert!(!calls.contains("uninstall"), "uninstalled a version mise no longer calls spare");
}

#[test]
fn a_tool_that_removed_nothing_is_not_reported_as_space() {
    let h = Home::new();
    h.put("Library/pnpm/store/v3/files/x");
    tool(&h, "pnpm", "exit 0");
    let r = h.run(false, &["clean", "--only", "pnpm-store", "--apply"]);
    assert!(h.has("Library/pnpm/store/v3/files/x"));
    assert_eq!(r.1["freed_kb"], 0, "nothing went");
}

#[test]
fn deno_data_stays_when_its_downloads_are_gone() {
    let h = Home::new();
    h.put("Library/Caches/deno/npm/x");
    for n in 0..6 {
        h.put(&format!("Library/Caches/deno/location_data/hash/kv.sqlite3-{n}"));
    }
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    h.run(false, &["clean", "--only", "library-caches", "--apply"]);
    assert!(!h.has("Library/Caches/deno/npm") && h.has("Library/Caches/deno/location_data/hash/kv.sqlite3-0"));
}

#[test]
fn the_undo_history_of_an_editor_stays() {
    let h = Home::new();
    for n in 0..6 {
        h.put(&format!("Library/Caches/JetBrains/IntelliJIdea2026.1/LocalHistory/changes.storageData{n}"));
    }
    h.run(false, &["clean", "--only", "library-caches", "--apply"]);
    assert!(h.has("Library/Caches/JetBrains/IntelliJIdea2026.1/LocalHistory/changes.storageData0"));
}

#[test]
fn data_a_uvx_tool_wrote_into_its_environment_stays() {
    let h = Home::new();
    h.put(".cache/uv/archive-v0/abc/lib/python3.13/site-packages/server/main.py");
    h.put(".cache/uv/archive-v0/abc/lib/python3.13/site-packages/server/memory.db");
    h.touch(".cache/uv/archive-v0/abc/lib/python3.13/site-packages/server/memory.db", 20);
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(h.has(".cache/uv/archive-v0/abc/lib/python3.13/site-packages/server/memory.db"));
}

type Calls = Arc<Mutex<Vec<String>>>;

fn docker(h: &Home, answer: impl Fn(&str, usize) -> (u16, String) + Send + 'static) -> Calls {
    let sock = h.home.join(".orbstack/run/docker.sock");
    fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let l = UnixListener::bind(&sock).unwrap();
    let calls: Calls = Default::default();
    let seen = calls.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let mut s = s.unwrap();
            let mut buf = [0; 4096];
            let n = s.read(&mut buf).unwrap();
            let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").trim_end_matches(" HTTP/1.1").to_owned();
            let before = {
                let mut c = seen.lock().unwrap();
                let b = c.iter().filter(|x| **x == line).count();
                c.push(line.clone());
                b
            };
            let (code, body) = answer(&line, before);
            let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
    });
    calls
}

#[test]
fn one_refused_image_does_not_hide_the_others() {
    let h = short();
    let calls = docker(&h, |line, _| {
        match line {
        l if l.starts_with("GET /system/df?type=image") => (200, serde_json::json!({"Images":[
            {"Id":"sha256:aaa","RepoTags":["a:1"],"RepoDigests":["a@sha256:1"],"Containers":0,"Size":900000000u64,"SharedSize":0,"Created":1},
            {"Id":"sha256:bbb","RepoTags":["b:1","b:latest"],"RepoDigests":["b@sha256:2"],"Containers":0,"Size":800000000u64,"SharedSize":0,"Created":1}]}).to_string()),
        "DELETE /images/sha256:bbb" => (409, r#"{"message":"conflict: unable to delete bbb (must be forced) - image is referenced in multiple repositories"}"#.into()),
        _ => (200, "[]".into()),
    }
    });
    h.run(false, &["clean", "--only", "docker-images-unused", "--apply"]);
    assert!(calls.lock().unwrap().iter().any(|c| c == "DELETE /images/sha256:aaa"));
    assert_eq!(last(&h)["paths"], serde_json::json!(["sha256:aaa"]));
}

#[test]
fn a_safe_clean_keeps_an_image_no_registry_has() {
    let h = short();
    let image = |id: &str, tags: Value, digests: Value| serde_json::json!({"Id":id,"RepoTags":tags,"RepoDigests":digests,"Containers":0,"Size":900000000u64,"SharedSize":0,"Created":1});
    let list = serde_json::json!({"Images":[
        image("sha256:pulled", serde_json::json!(["a:1"]), serde_json::json!(["a@sha256:1"])),
        image("sha256:mine", serde_json::json!(["mine:1"]), serde_json::json!([])),
        image("sha256:leftover", serde_json::json!([]), serde_json::json!([]))]})
    .to_string();
    let calls = docker(&h, move |line, _| match line {
        l if l.starts_with("GET /system/df?type=image") => (200, list.clone()),
        l if l.ends_with("/history") => (200, r#"[{"Comment":"buildkit.dockerfile.v0"}]"#.into()),
        _ => (200, "[]".into()),
    });
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    let mut gone: Vec<String> = calls.lock().unwrap().iter().filter_map(|c| c.strip_prefix("DELETE /images/").map(str::to_owned)).collect();
    gone.sort();
    assert_eq!(gone, ["sha256:leftover", "sha256:pulled"]);
}

#[test]
fn an_image_tagged_after_the_scan_stays() {
    let h = short();
    let calls = docker(&h, |line, before| {
        match line {
        l if l.starts_with("GET /system/df?type=image") => (200, serde_json::json!({"Images":[
            {"Id":"sha256:aaa","RepoTags":if before == 0 { vec![] } else { vec!["mine:keep"] },"RepoDigests":["a@sha256:1"],"Containers":0,"Size":900000000u64,"SharedSize":0,"Created":1}]}).to_string()),
        _ => (200, "[]".into()),
    }
    });
    h.run(false, &["clean", "--only", "docker-images", "--apply"]);
    assert!(!calls.lock().unwrap().iter().any(|c| c.starts_with("DELETE")), "never asked again");
}

#[test]
fn a_volume_goes_only_when_no_container_has_it_and_no_container_ever_goes() {
    let h = short();
    let calls = docker(&h, |line, _| match line {
        "GET /volumes" => (200, r#"{"Volumes":[{"Name":"web_node-modules"},{"Name":"old_node-modules"}]}"#.into()),
        l if l.starts_with("GET /system/df?type=volume") => {
            let volume = |name| serde_json::json!({"Name": name, "UsageData": {"Size": 900_000_000}});
            (200, serde_json::json!({"Volumes": [volume("web_node-modules"), volume("old_node-modules")]}).to_string())
        }
        l if l.starts_with("GET /containers/json") => {
            (200, r#"[{"Id":"c1","State":"exited","Status":"Exited (0) 9 weeks ago","Mounts":[{"Name":"web_node-modules"}]}]"#.into())
        }
        _ => (200, "{}".into()),
    });
    h.run(false, &["clean", "--only", "docker-dep-volumes", "--apply"]);
    let calls = calls.lock().unwrap();
    let gone: Vec<_> = calls.iter().filter(|c| c.starts_with("DELETE")).collect();
    assert_eq!(gone, ["DELETE /volumes/old_node-modules"], "{calls:?}");
}

#[test]
fn a_tool_only_cleans_the_folders_diskwiz_checked() {
    let h = Home::new();
    h.put("Library/Caches/go-build/00/x");
    h.put("elsewhere/pkg/mod/x");
    std::os::unix::fs::symlink(h.home.join("elsewhere"), h.home.join("go")).unwrap();
    tool(&h, "go", "echo \"$@ $GOMODCACHE $GOCACHE\" >> $R/calls");
    let args = ["clean", "--only", "go-modcache,go-build-cache", "--apply"];
    h.run_env("DISKWIZ_APP", &args, &[("GOMODCACHE", "/elsewhere"), ("GOCACHE", "/elsewhere")]);
    let want = format!("clean -cache {0}/go/pkg/mod {0}/Library/Caches/go-build\n", h.home.display());
    assert_eq!(fs::read_to_string(h.root.join("calls")).unwrap(), want, "the linked module folder is never cleaned");
}

#[test]
fn what_you_put_or_changed_in_a_folder_a_tool_made_stays() {
    let h = Home::new();
    h.put("work/lab/venv/bin/Activate.ps1");
    h.put("work/lab/venv/pyvenv.cfg");
    h.put("work/lab/requirements.txt");
    let venv = || h.entry("deps-idle", "work/lab/venv").unwrap();
    assert_eq!(venv()["rebuild"], "cd ~/work/lab && uv venv venv && uv pip install --python venv -r requirements.txt");
    assert_eq!(venv()["held"], Value::Null);
    for own in ["analysis.ipynb", "bin/notes.md"] {
        let own = h.put(&format!("work/lab/venv/{own}"));
        assert_eq!(venv()["held"], format!("holds {}, which no installer puts there", own.file_name().unwrap().to_str().unwrap()));
        fs::remove_file(own).unwrap();
    }

    h.put("work/web/package-lock.json");
    h.put("work/web/package.json");
    for f in [".bin/vite", ".package-lock.json", "@types/node/package.json", "vite/package.json", ".vite/deps/x.js"] {
        h.put(&format!("work/web/node_modules/{f}"));
    }
    let node = || h.entry("deps-idle", "work/web/node_modules").unwrap()["held"].clone();
    assert_eq!(node(), Value::Null);
    for (f, top) in [("notes/research.md", "notes"), (".env", ".env"), (".bin-backup/notes.md", ".bin-backup"), ("@me/notes.md", "@me")] {
        let f = h.put(&format!("work/web/node_modules/{f}"));
        assert_eq!(node(), format!("holds {top}, which no installer puts there"));
        fs::remove_file(&f).unwrap();
        let _ = fs::remove_dir(f.with_file_name(""));
    }

    h.put("lib/lib.rs");
    h.git("lib", &["init", "-q"]);
    h.git("lib", &["add", "-A"]);
    h.git("lib", &["commit", "-qm", "x"]);
    let clones = ["Library/Caches/Homebrew", "Library/Developer/Xcode/DerivedData/App/SourcePackages/checkouts"];
    for (at, item) in clones.iter().zip(["brew", "xcode-builds"]) {
        let clone = |lib: &str| h.git("lib", &["clone", "-q", ".", h.home.join(at).join(lib).to_str().unwrap()]);
        clone("same");
        h.put(&format!("{at}/same/.cargo-ok"));
        let (_, plan) = h.run(false, &["clean", "--only", item]);
        assert_eq!(plan["results"][0]["kept"], serde_json::json!([]), "{item}");
        let kept = |why: &str| {
            let (_, plan) = h.run(false, &["clean", "--only", item]);
            assert!(plan["results"][0]["kept"][0].as_str().unwrap().contains("your changes in it"), "{item}, {why}: {plan}");
        };
        clone("edited");
        h.put(&format!("{at}/edited/fix.rs"));
        kept("a new file");
        h.git(&format!("{at}/edited"), &["add", "-A"]);
        h.git(&format!("{at}/edited"), &["commit", "-qm", "fix"]);
        kept("a commit nobody else has");
        fs::remove_dir_all(h.home.join(at).join("edited")).unwrap();
        h.git("lib", &["worktree", "add", "-q", h.home.join(at).join("tree").to_str().unwrap()]);
        kept("a linked worktree");
        h.git("lib", &["worktree", "remove", h.home.join(at).join("tree").to_str().unwrap()]);
        h.git("lib", &["branch", "-D", "tree"]);
        clone("owner");
        h.git(&format!("{at}/owner"), &["worktree", "add", "-q", "--detach", h.home.join("elsewhere").join(item).to_str().unwrap()]);
        kept("a clone with a worktree elsewhere");
    }
}

#[test]
fn only_a_downloaded_file_named_like_its_app_is_an_installer() {
    let h = Home::new();
    fs::create_dir_all(h.home.join("Applications/Notes.app")).unwrap();
    for f in ["Notes-arm64.dmg", "Notes.dmg", "Notes-mac-backup.dmg"] {
        let f = h.put(&format!("Downloads/{f}"));
        if !f.ends_with("Notes.dmg") {
            assert!(Command::new("xattr").args(["-w", "com.apple.quarantine", "0081;0;x;"]).arg(f).status().unwrap().success());
        }
    }
    assert_eq!(h.kept("installers", "Downloads/Notes-arm64.dmg"), None);
    assert!(h.kept("installers", "Downloads/Notes.dmg").unwrap().contains("nothing says it was downloaded"));
    assert!(h.kept("installers", "Downloads/Notes-mac-backup.dmg").is_some());
}

#[test]
fn a_bytecode_folder_with_anything_else_in_it_stays() {
    let h = Home::new();
    let _ = h.put("work/a/.git/logs/HEAD");
    h.put("work/a/lib/__pycache__/x.cpython-313.pyc");
    h.put("work/a/app/__pycache__/y.cpython-313.pyc");
    h.put("work/a/app/__pycache__/notes.sqlite");
    h.run(false, &["clean", "--only", "pycache", "--apply"]);
    assert!(!h.has("work/a/lib/__pycache__"));
    assert!(h.has("work/a/app/__pycache__/notes.sqlite") && h.has("work/a/app/__pycache__/y.cpython-313.pyc"));
}

#[test]
fn your_own_repo_in_a_folder_called_source_packages_stays() {
    let h = Home::new();
    h.put("../../private/tmp/ios/SourcePackages/MyLib/.git/objects/x");
    h.put("../../private/tmp/ios/SourcePackages/MyLib/only-copy.swift");
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(h.root.join("private/tmp/ios/SourcePackages/MyLib/only-copy.swift").exists());
}

#[test]
fn an_image_that_no_build_made_stays() {
    let h = short();
    let calls = docker(&h, |line, _| match line {
        l if l.starts_with("GET /system/df?type=image") => (
            200,
            serde_json::json!({"Images":[
            {"Id":"sha256:committed","RepoTags":[],"RepoDigests":[],"Containers":0,"Size":900000000u64,"SharedSize":0,"Created":1}]})
            .to_string(),
        ),
        _ => (200, "{}".into()),
    });
    h.run(false, &["clean", "--tier", "safe", "--apply"]);
    assert!(!calls.lock().unwrap().iter().any(|c| c.starts_with("DELETE /images")));
}

#[test]
fn the_cache_of_a_build_from_today_stays() {
    let h = short();
    let calls = docker(&h, |line, _| match line {
        l if l.starts_with("GET /system/df?type=build-cache") => {
            let soon = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() + 30 * 86_400;
            let now = Command::new("date").args(["-u", "-r", &soon.to_string(), "+%Y-%m-%dT%H:%M:%S.123456Z"]).output().unwrap().stdout;
            let step = |used: &str| serde_json::json!({"InUse":false,"Shared":false,"Size":900000000u64,"LastUsedAt":used});
            let steps = [step(String::from_utf8_lossy(&now).trim()), step("2026-01-02T03:04:05.1Z")];
            (200, serde_json::json!({ "BuildCache": steps }).to_string())
        }
        _ => (200, "{}".into()),
    });
    let r = h.run(false, &["clean", "--only", "docker-buildcache", "--apply"]);
    assert_eq!(r.1["estimate_kb"], 900_000_000 >> 10, "only the old step");
    let (_, scan) = h.run(false, &["scan", "docker-buildcache"]);
    assert_eq!(scan["items"][0]["held_kb"], 900_000_000 >> 10, "the step from today is shown as kept");
    let prune = "POST /build/prune?all=true&filters=%7B%22until%22:%5B%2224h%22%5D%7D";
    assert_eq!(calls.lock().unwrap().iter().filter(|c| c.starts_with("POST")).collect::<Vec<_>>(), [prune]);
}

#[test]
fn a_folder_macos_guards_is_not_opened_until_a_person_allows_it() {
    let mut h = Home::new();
    h.put("Documents/shop/package-lock.json");
    h.put("Documents/shop/node_modules/x/package.json");
    h.put(".nvm/versions/node/v20.1.0/bin/node");
    h.put(".nvm/versions/node/v22.1.0/bin/node");
    fs::create_dir_all(h.home.join(".nvm/alias")).unwrap();
    fs::write(h.home.join(".nvm/alias/default"), "22\n").unwrap();
    assert_eq!(h.kept("deps-idle", "Documents/shop/node_modules"), None);
    assert_eq!(h.kept("nvm-node-versions", ".nvm/versions/node/v20.1.0"), None);

    h.shut = "SystemPolicyDocumentsFolder";
    let (_, status) = h.run(true, &["status"]);
    assert_eq!(status["shut"], serde_json::json!([h.home.join("Documents")]));
    assert!(h.kept("nvm-node-versions", ".nvm/versions/node/v20.1.0").unwrap().contains("macOS"), "a project in there may ask for it");
    h.run(true, &["clean", "--only", "deps-idle", "--apply"]);
    assert!(h.has("Documents/shop/node_modules/x/package.json"));
    assert_eq!(h.run(false, &["allow"]).0, 2, "an agent cannot answer for a person");
}

#[test]
fn a_folder_that_never_opens_ends_the_run() {
    let h = Home::new();
    h.put("Documents/x");
    let mut c = Command::new(env!("CARGO_BIN_EXE_diskwiz"));
    c.arg("status").env("HOME", &h.home).env("DISKWIZ_ROOT", &h.root).env("DISKWIZ_STUCK", "Documents").stdin(Stdio::null());
    let start = SystemTime::now();
    let out = c.output().unwrap();
    assert!(!out.status.success() && start.elapsed().unwrap() < Duration::from_secs(40));
    assert!(String::from_utf8_lossy(&out.stderr).contains("macOS may be asking"));
}

#[test]
fn the_live_view_ends_with_the_app_that_asked_for_it() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_diskwiz"));
    c.args(["hogs", "--live", "--interval", "1", "--json"]).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut live = Running(c.spawn().unwrap());
    let mut lines = BufReader::new(live.0.stdout.take().unwrap()).lines();
    for _ in 0..2 {
        let look: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert!(look["groups"].as_array().unwrap().iter().all(|g| g["cpu_pct"].is_number() && g["gpu_pct"].is_number()));
    }
    drop(live.0.stdin.take());
    assert!(lines.all(|l| l.is_ok()));
    assert!(live.0.wait().unwrap().success());
}

#[test]
fn words_diskwiz_does_not_know_go_to_your_own_tools() {
    let h = Home::new();
    assert_eq!(h.run(true, &["worktrees"]).0, 1, "without such a program it is an error");
    tool(&h, "diskwiz-tools", "echo \"$@\" >> $R/calls; exit 7");
    fs::create_dir_all(h.home.join(".local/bin")).unwrap();
    fs::rename(h.root.join("bin/diskwiz-tools"), h.home.join(".local/bin/diskwiz-tools")).unwrap();
    assert_eq!(h.run(true, &["worktrees", "--days", "3"]).0, 7);
    assert_eq!(h.run(true, &["help"]).0, 0);
    assert_eq!(fs::read_to_string(h.root.join("calls")).unwrap(), "worktrees --days 3 --json --rebuild\n");
}

#[test]
fn only_a_person_switches_what_starts_at_login() {
    let h = Home::new();
    let agents = h.home.join("Library/LaunchAgents");
    fs::create_dir_all(&agents).unwrap();
    for label in ["test.diskwiz.free", "com.mosyle.test-diskwiz"] {
        let plist =
            format!("<plist version=\"1.0\"><dict><key>Label</key><string>{label}</string><key>RunAtLoad</key><true/></dict></plist>");
        fs::write(agents.join(format!("{label}.plist")), plist).unwrap();
    }
    tool(&h, "launchctl", "echo \"$@\" >> $R/calls");
    let switched = || fs::read_to_string(h.root.join("calls")).unwrap_or_default().lines().filter(|l| l.contains("able gui/")).count();

    assert_eq!(h.run(false, &["startup", "off", "agent:test.diskwiz.free"]).0, 2, "an agent may not switch");
    assert_eq!(h.run(false, &["startup", "--apps"]).0, 2, "nor make macOS ask");
    assert_ne!(h.run(true, &["startup", "off", "agent:com.mosyle.test-diskwiz"]).0, 0, "the company's own items stay on");
    assert_ne!(h.run(true, &["startup", "off", "agent:test.diskwiz.unknown"]).0, 0);
    assert_eq!(switched(), 0);

    let (code, items) = h.run(true, &["startup", "off", "agent:test.diskwiz.free"]);
    assert_eq!(code, 0);
    assert!(items.as_array().unwrap().iter().any(|i| i["id"] == "agent:test.diskwiz.free" && i["at_login"] == true));
    let calls = fs::read_to_string(h.root.join("calls")).unwrap();
    assert!(calls.contains(&format!("disable gui/{}/test.diskwiz.free\n", unsafe { libc::getuid() })), "{calls}");
    assert_eq!(switched(), 1);
}

//! `clean` with exact ids against `LYSOSOME_FULL_SCAN=1`, on random trees.
//!
//! One difference is accepted: the full scan holds an item back because git
//! failed in *another* worktree of its repository. The test finds that cause
//! itself: git must fail in such a worktree, the item's own checks must pass
//! when the test runs them, and once the damage is repaired the full scan
//! must give the chosen-items answer. Anything else fails.
//!
//! Longer runs: `LYSOSOME_RANDOM_TREES=<first>..<end> LYSOSOME_RANDOM_PICKS=12
//! cargo test --test clean_random -- --nocapture`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{json, Value};

/// xorshift64*: the same trees everywhere.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
    fn pct(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

const NAMES: &[&str] = &[
    "a b", "ünï", "-dash", "q'uote", "dq\"x", "per%cent", ".hidden", "tab\tx", "[br]", "UPPER",
];
const GH: &[&str] = &[
    "--no-gh",
    "absent",
    "ok",
    "ok",
    "some fail",
    "refused",
    "slow",
    "garbage",
    "no pr list",
];
const BUILD: &[&str] = &["node_modules", "dist", "target", "sub/target", "sub/.venv"];

fn name(r: &mut Rng) -> &'static str {
    // An id with a glob character always gets the full scan: rare.
    if r.pct(3) {
        "st*r"
    } else {
        r.pick(NAMES)
    }
}

struct Wt {
    path: PathBuf,
    gitdir: PathBuf,
    /// How to undo the damage: the file and what was in it (`None`: no file).
    damage: Option<(PathBuf, Option<Vec<u8>>)>,
}

struct Tree {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    gh: &'static str,
    wts: Vec<Wt>,
    features: BTreeSet<String>,
    hard_links: bool,
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn put(path: &Path, body: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn script(path: &Path, body: &str) {
    put(path, format!("#!/bin/sh\n{body}\n"));
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn age(gitdir: &Path, when: SystemTime) {
    for f in ["index", "HEAD", "logs/HEAD"] {
        if let Ok(f) = fs::File::options().append(true).open(gitdir.join(f)) {
            f.set_modified(when).unwrap();
        }
    }
}

impl Tree {
    fn env(&self, cmd: &mut Command) {
        let home = self.root.join("home");
        // Nothing of this machine: no other home, tool or cache.
        cmd.env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root.join("bin").display()),
            )
            .env("HOME", &home)
            .env("LYSOSOME_SYSTEM_ROOT", &home)
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // The test's own `git status` must not make a worktree look used.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
            .env("NO_COLOR", "1")
            .env("LYSOSOME_TRASH_DIR", self.root.join("trash"));
    }

    fn try_git(&self, dir: &Path, args: &[&str]) -> Output {
        let mut cmd = Command::new("git");
        self.env(&mut cmd);
        cmd.arg("-C").arg(dir).args(args).output().unwrap()
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.try_git(dir, args);
        assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
        text(&out.stdout).trim().to_string()
    }

    fn commit(&self, dir: &Path, msg: &str) -> String {
        self.git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
        self.git(dir, &["rev-parse", "HEAD"])
    }

    fn new(seed: u64, session: u32) -> Tree {
        let r = &mut Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let code = root.join("code");
        for d in ["home", "bin", "prs"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fs::write(
            root.join("gitconfig"),
            "[user]\nname = F\nemail = f@example.com\n[init]\ndefaultBranch = main\n",
        )
        .unwrap();
        let mut t = Tree {
            _tmp: tmp,
            gh: r.pick(GH),
            root: root.clone(),
            wts: Vec::new(),
            features: BTreeSet::new(),
            hard_links: r.pct(30),
        };
        t.features.insert(format!("gh: {}", t.gh));
        let mut linked: Option<PathBuf> = None;
        let mut repos: Vec<PathBuf> = Vec::new();
        for n in 0..2 + r.below(3) {
            let mut name = format!("{}{n}", name(r));
            if !repos.is_empty() && r.pct(15) {
                let outer = r.pick(&repos).file_name().unwrap().to_str().unwrap();
                name = format!("{outer}/vendor/{name}");
                t.features.insert("nested repository".into());
            }
            let repo = code.join(name);
            fs::create_dir_all(&repo).unwrap();
            t.git(&repo, &["init", "-q"]);
            put(
                &repo.join(".gitignore"),
                "node_modules\ndist/\ntarget/\n.venv/\n.wt/\nvendor/\n",
            );
            t.git(&repo, &["add", "."]);
            t.commit(&repo, "one");
            if r.pct(80) {
                let host = if r.pct(80) {
                    "github.com"
                } else {
                    "ghe.example.com"
                };
                let url = format!("https://{host}/acme/r{n}.git");
                t.git(&repo, &["remote", "add", "origin", &url]);
                t.git(&repo, &["update-ref", "refs/remotes/origin/main", "main"]);
                if r.pct(60) {
                    let head = ["refs/remotes/origin/HEAD", "refs/remotes/origin/main"];
                    t.git(&repo, &["symbolic-ref", head[0], head[1]]);
                }
            }
            for _ in 0..r.below(5) {
                let k = t.wts.len();
                t.worktree(r, &code, &repo, n, k, session);
            }
            t.build_folders(r, &repo, &mut linked);
            if r.pct(15) {
                put(&repo.join("edited.txt"), "wip");
                t.features.insert("edited project".into());
            }
            age(
                &repo.join(".git"),
                UNIX_EPOCH + Duration::from_secs(1_577_880_000),
            );
            repos.push(repo);
        }
        for i in 0..t.wts.len() {
            let path = t.wts[i].path.clone();
            if path.is_dir() {
                t.build_folders(r, &path, &mut linked);
            }
        }
        let bin = root.join("bin/gh");
        let good = format!(
            "case \"$1\" in repo) echo '{}';; pr) f='{}'/$(basename \"$4\")-$6-$8; \
             if [ -f \"$f\" ]; then cat \"$f\"; else echo '[]'; fi;; esac",
            r#"{"defaultBranchRef":{"name":"main"},"owner":{"login":"acme"}}"#,
            root.join("prs").display()
        );
        match t.gh {
            "ok" | "--no-gh" => script(&bin, &good),
            "some fail" => script(
                &bin,
                &format!("case \"$3\" in *r0|*r2) exit 1;; esac\n{good}"),
            ),
            "refused" => script(&bin, "echo 'gh auth login' >&2; exit 4"),
            "slow" => script(&bin, &format!("sleep 0.3\n{good}")),
            "garbage" => script(&bin, "echo '<html>captive portal'"),
            "no pr list" => script(&bin, &format!("[ \"$1\" = pr ] && exit 1\n{good}")),
            _ => {}
        }
        t
    }

    fn worktree(
        &mut self,
        r: &mut Rng,
        code: &Path,
        repo: &Path,
        n: usize,
        k: usize,
        session: u32,
    ) {
        let name = format!("{}w{k}", name(r));
        let outer = self
            .wts
            .iter()
            .map(|w| w.path.clone())
            .filter(|p| p.is_dir());
        let outer: Vec<PathBuf> = outer.collect();
        let path = if !outer.is_empty() && r.pct(25) {
            self.features.insert("nested worktree".into());
            r.pick(&outer).join(".wt").join(name)
        } else if r.pct(20) {
            repo.join(".wt").join(name)
        } else {
            code.join(name)
        };
        let branch = format!("b{k}");
        let p = path.to_str().unwrap();
        self.git(repo, &["worktree", "add", "-q", "-b", &branch, "--", p]);
        let gitdir = PathBuf::from(self.git(&path, &["rev-parse", "--absolute-git-dir"]));
        let remote = self.git(repo, &["remote"]) == "origin";
        let state = *r.pick(&[
            "merged", "merged", "pushed", "squash", "after", "open", "own",
        ]);
        self.features.insert(format!("worktree: {state}"));
        if state != "merged" {
            let mut head = self.commit(&path, &branch);
            if state == "pushed" || state == "open" {
                let to = format!("refs/remotes/origin/{branch}");
                self.git(repo, &["update-ref", &to, &head]);
            }
            if state == "after" {
                self.commit(&path, "later");
            }
            let list = if state == "open" { "open" } else { "merged" };
            if remote && matches!(state, "squash" | "after" | "open") {
                if state == "open" {
                    head = String::new();
                }
                let pr = json!([{ "number": k, "headRefOid": head, "baseRefName": "main",
                    "mergedAt": "2026-01-01T00:00:00Z", "headRepositoryOwner": { "login": "acme" },
                    "url": format!("https://github.com/acme/r{n}/pull/{k}") }]);
                put(
                    &self.root.join(format!("prs/r{n}-{list}-{branch}")),
                    pr.to_string(),
                );
            }
        }
        let mut damage = None;
        let mut when = UNIX_EPOCH + Duration::from_secs(1_577_880_000);
        if r.pct(55) {
            let kinds = [
                "dirty",
                "untracked",
                "locked",
                "detached",
                "used now",
                "used last week",
                "orphan",
                "empty HEAD",
                "empty HEAD",
                "bad config",
                "bad config",
                "live session",
                "checkout inside",
            ];
            let kind = *r.pick(&kinds);
            self.features.insert(format!("worktree: {kind}"));
            match kind {
                "dirty" => put(&path.join(".gitignore"), "node_modules\n"),
                "untracked" => put(&path.join("new\n.txt"), "x"),
                "locked" => drop(self.git(repo, &["worktree", "lock", p])),
                "detached" => drop(self.git(&path, &["checkout", "-q", "--detach"])),
                "used now" => when = SystemTime::now(),
                "used last week" => when = SystemTime::now() - Duration::from_secs(5 * 86_400),
                "orphan" => fs::remove_dir_all(&gitdir).unwrap(),
                "empty HEAD" => {
                    let head = gitdir.join("HEAD");
                    damage = Some((head.clone(), Some(fs::read(&head).unwrap())));
                    fs::write(head, "").unwrap();
                }
                "bad config" => {
                    self.git(repo, &["config", "extensions.worktreeConfig", "true"]);
                    let config = gitdir.join("config.worktree");
                    fs::write(&config, "[broken\n").unwrap();
                    damage = Some((config, None));
                }
                "live session" => {
                    let body = json!({ "pid": session, "cwd": path });
                    let file = format!("home/.claude/sessions/{k}.json");
                    put(&self.root.join(file), body.to_string());
                }
                _ => {
                    let inside = path.join("vendor/lib");
                    fs::create_dir_all(&inside).unwrap();
                    self.git(&inside, &["init", "-q"]);
                    put(&inside.join("work.c"), "x");
                }
            }
        }
        age(&gitdir, when);
        self.wts.push(Wt {
            path,
            gitdir,
            damage,
        });
    }

    /// Ignored build folders, some hard-linked to an earlier one or a symlink.
    fn build_folders(&mut self, r: &mut Rng, dir: &Path, linked: &mut Option<PathBuf>) {
        for rel in BUILD {
            if !r.pct(30) {
                continue;
            }
            let folder = dir.join(rel);
            if r.pct(8) {
                fs::create_dir_all(folder.parent().unwrap()).unwrap();
                symlink(&self.root, &folder).unwrap();
                self.features.insert("symlinked folder".into());
                continue;
            }
            let file = folder.join("lib/a.bin");
            put(&file, vec![1u8; 1000 + r.below(60_000)]);
            if r.pct(20) {
                put(&folder.join("lib/node_modules/x"), "nested");
            }
            match linked {
                Some(from) if self.hard_links && r.pct(25) => {
                    fs::hard_link(from, folder.join("shared.bin")).unwrap();
                    self.features.insert("hard links".into());
                }
                _ => *linked = Some(file),
            }
        }
    }

    fn clean(&self, full: bool, args: &[&str]) -> Answer {
        let mut cmd = Command::cargo_bin("lysosome").unwrap();
        self.env(&mut cmd);
        let bin = self.root.join("bin");
        // The real git, but no gh of this machine.
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|d| d.join("git"))
            .find(|p| p.is_file())
            .unwrap();
        if !bin.join("git").exists() {
            let _ = symlink(git, bin.join("git"));
        }
        if self.gh == "absent" {
            let _ = fs::remove_file(bin.join("gh"));
        }
        if full {
            cmd.env("LYSOSOME_FULL_SCAN", "1");
        }
        cmd.args(["clean", self.root.join("code").to_str().unwrap()]);
        cmd.args(["--json", "--progress", "off"]).args(args);
        if self.gh == "--no-gh" {
            cmd.arg("--no-gh");
        }
        let out = cmd.output().unwrap();
        let mut doc: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}{}", text(&out.stdout), text(&out.stderr)));
        let excluded = doc.as_object_mut().unwrap().remove("excluded");
        Answer {
            narrowed: excluded.is_some_and(|x| x["not_counted"] == true),
            code: out.status.code(),
            doc,
            stderr: text(&out.stderr),
        }
    }

    /// Every worktree and artifact-named folder on disk, listed or not.
    fn ids(&self) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let name = e.file_name().into_string().unwrap();
                if BUILD.iter().any(|b| b.ends_with(&name)) {
                    out.push(format!("{name}:{}", e.path().display()));
                }
                if e.file_type().unwrap().is_dir() && name != ".git" {
                    walk(&e.path(), out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.root.join("code"), &mut out);
        out.extend(
            self.wts
                .iter()
                .map(|w| format!("worktree:{}", w.path.display())),
        );
        out.sort();
        out
    }

    /// The test's own word on a planned item, from git run right there: it
    /// and everything nested in it is clean, and its commits are safe.
    fn vouch(&self, path: &Path) -> Result<(), String> {
        for w in self.wts.iter().filter(|w| w.path.starts_with(path)) {
            let run = |args: &[&str]| {
                let out = self.try_git(&w.path, args);
                match out.status.code() {
                    Some(0 | 1) => Ok(out),
                    _ => Err(format!(
                        "{args:?} in {}: {}",
                        w.path.display(),
                        text(&out.stderr)
                    )),
                }
            };
            if !run(&["status", "--porcelain"])?.stdout.is_empty() {
                return Err(format!("{} is dirty", w.path.display()));
            }
            if w.gitdir.join("locked").exists() {
                return Err(format!("{} is locked", w.path.display()));
            }
            run(&["log", "-1"])?;
            let merged = ["origin/main", "main"].iter().any(|b| {
                run(&["merge-base", "--is-ancestor", "HEAD", b]).is_ok_and(|o| o.status.success())
            });
            let has_remote = !run(&["remote"])?.stdout.is_empty();
            let own = run(&["rev-list", "HEAD", "--not", "--remotes"])?.stdout;
            if !merged && !(has_remote && own.is_empty()) {
                return Err(format!("{} has its own commits", w.path.display()));
            }
        }
        Ok(())
    }

    /// Whether git fails in another worktree of the repository `path` (a
    /// worktree) belongs to, or of one nested in it.
    fn failing_sibling(&self, path: &Path) -> bool {
        let repo = |w: &Wt| w.gitdir.parent().unwrap().to_path_buf();
        let mine = self.wts.iter().filter(|w| w.path.starts_with(path));
        let mine: BTreeSet<PathBuf> = mine.map(repo).collect();
        self.wts
            .iter()
            .filter(|w| !w.path.starts_with(path) && w.path.is_dir() && w.gitdir.is_dir())
            .filter(|w| mine.contains(&repo(w)))
            .any(|w| !self.try_git(&w.path, &["remote"]).status.success())
    }
}

#[derive(Debug, PartialEq)]
struct Answer {
    narrowed: bool,
    code: Option<i32>,
    doc: Value,
    stderr: String,
}

impl Answer {
    fn same(&self, other: &Answer) -> bool {
        (self.code, &self.doc, &self.stderr) == (other.code, &other.doc, &other.stderr)
    }
    /// Planned items by path.
    fn items(&self) -> BTreeMap<PathBuf, &Value> {
        let items = self.doc["items"].as_array().into_iter().flatten();
        items
            .map(|i| (i["path"].as_str().unwrap().into(), i))
            .collect()
    }
}

type Counts = Mutex<BTreeMap<String, u64>>;

fn one_tree(seed: u64, picks: usize, session: u32, counts: &Counts) {
    let count = |what: &str, n: usize| {
        *counts.lock().unwrap().entry(what.into()).or_default() += n as u64;
    };
    let t = Tree::new(seed, session);
    let r = &mut Rng(seed.wrapping_add(77).wrapping_mul(0xD134_2543_DE82_EF95) | 1);
    for f in &t.features {
        count(&format!("trees with {f}"), 1);
    }
    let all = t.ids();
    let costly = t.clean(
        true,
        &[
            "--worktrees",
            "--artifacts",
            "--tier",
            "regenerable_expensive",
        ],
    );
    let mut good: Vec<String> = costly
        .items()
        .values()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect();
    // Also what this full scan held back although nothing is wrong with it.
    for w in t.wts.iter().filter(|w| w.path.is_dir()) {
        let id = format!("worktree:{}", w.path.display());
        if !good.contains(&id) && t.vouch(&w.path).is_ok() {
            good.push(id);
        }
    }
    let code = t.root.join("code").display().to_string();
    assert!(good.iter().all(|id| id.contains(&code)), "{good:?}");
    let (mut held_back, mut unstable) = (Vec::new(), Vec::new());
    for _ in 0..picks {
        let mut ids = BTreeSet::new();
        for _ in 0..1 + r.below(3) {
            let from = if good.is_empty() || r.pct(12) {
                &all
            } else {
                &good
            };
            if !from.is_empty() {
                ids.insert(r.pick(from).clone());
            }
        }
        let mut args: Vec<&str> = r
            .pick(&[
                &["--worktrees", "--artifacts"][..],
                &["--worktrees", "--artifacts"],
                &["--worktrees", "--artifacts"],
                &["--worktrees"],
                &["--artifacts"],
                &[],
            ])
            .to_vec();
        if r.pct(85) {
            args.extend(["--tier", "regenerable_expensive"]);
        }
        if r.pct(40) {
            args.push("--only-exact");
        }
        if r.pct(10) {
            args.push("--strip-artifacts");
        }
        for id in &ids {
            args.extend(["--only", id]);
        }
        let (full, chosen) = (t.clean(true, &args), t.clean(false, &args));
        count("comparisons", 1);
        if chosen.narrowed {
            count("answered by the narrow scan", 1);
            let items = chosen.items();
            count("items the narrow scan planned", items.len());
            // Its own checks prove every item safe.
            for path in items.keys() {
                if let Err(e) = t.vouch(path) {
                    panic!("seed {seed} {args:?}: planned but {e}");
                }
            }
        }
        let planned = full
            .items()
            .values()
            .map(|i| i["id"].clone())
            .collect::<Vec<_>>();
        if !chosen.narrowed && ids.iter().all(|id| planned.contains(&json!(id))) {
            count("planned, but by the full scan both ways", 1);
        }
        if full.same(&chosen) {
            continue;
        }
        if !chosen.narrowed {
            // Both answers are full scans: today's scan differs from itself.
            unstable.push(args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
            continue;
        }
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        held_back.push((args, full, chosen));
    }
    if held_back.is_empty() && unstable.is_empty() {
        return;
    }
    for (args, full, chosen) in &held_back {
        let (want, got) = (full.items(), chosen.items());
        let show = || format!("seed {seed} {args:?}:\nfull {full:#?}\nchosen {chosen:#?}");
        for (path, item) in &want {
            assert_eq!(got.get(path), Some(item), "{}", show());
        }
        let extra: Vec<&PathBuf> = got.keys().filter(|p| !want.contains_key(*p)).collect();
        assert!(!extra.is_empty(), "{}", show());
        // --only-exact plans nothing at all when one id is held back.
        let refused = full.doc["error"]["code"] == "not_planned";
        let caused = |p: &&PathBuf| t.failing_sibling(p);
        assert!(
            if refused {
                extra.iter().any(caused)
            } else {
                extra.iter().all(caused)
            },
            "no failing sibling: {}",
            show()
        );
    }
    for (file, before) in t.wts.iter().filter_map(|w| w.damage.as_ref()) {
        match before {
            Some(b) => fs::write(file, b).unwrap(),
            None => fs::remove_file(file).unwrap(),
        }
    }
    for w in t.wts.iter().filter(|w| w.damage.is_some()) {
        age(&w.gitdir, UNIX_EPOCH + Duration::from_secs(1_577_880_000));
    }
    for (args, _, chosen) in &held_back {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let repaired = t.clean(true, &args);
        assert!(
            repaired.same(chosen),
            "seed {seed} {args:?}: not explained by the damage:\nrepaired {repaired:#?}\nchosen {chosen:#?}"
        );
        count("different: git failed in another worktree (accepted)", 1);
    }
    for args in &unstable {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let (full, chosen) = (t.clean(true, &args), t.clean(false, &args));
        let cause = if t.gh == "some fail" {
            "gh fails for some repositories"
        } else {
            assert!(
                full.same(&chosen),
                "seed {seed} {args:?}: {full:#?}\n{chosen:#?}"
            );
            "git fails in a worktree"
        };
        count(
            &format!("full scans that differ from each other: {cause}"),
            1,
        );
    }
}

struct Session(Child);

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn chosen_items_get_the_full_scans_answer_on_random_trees() {
    let var = |k: &str| std::env::var(k).ok();
    let (first, end) = var("LYSOSOME_RANDOM_TREES")
        .and_then(|v| {
            let (a, b) = v.split_once("..")?;
            Some((a.parse().ok()?, b.parse().ok()?))
        })
        .unwrap_or((0, 10));
    let picks = var("LYSOSOME_RANDOM_PICKS").and_then(|v| v.parse().ok());
    let picks = picks.unwrap_or(5);
    let session = Session(Command::new("sleep").arg("3600").spawn().unwrap());
    let counts = Counts::default();
    let next = AtomicU64::new(first);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, Ordering::Relaxed);
                if seed >= end {
                    break;
                }
                one_tree(seed, picks, session.0.id(), &counts);
            });
        }
    });
    let counts = counts.into_inner().unwrap();
    println!("{counts:#?}");
    assert_eq!(counts["comparisons"], (end - first) * picks as u64);
    assert!(counts["answered by the narrow scan"] > 0);
}

//! `clean` with exact ids looks at only those items
//! (`ScanOptions::only_paths`). This proves the shortcut changes nothing: for
//! every id a full scan knows, and every artifact-named folder it refuses,
//! the narrow scan reports the same findings and plans the same items, down
//! to the conditions the executor re-checks (`PlanItem` equality covers its
//! private guard), or says it can't and leaves the answer to a full scan.
//!
//! One `#[test]` runs the scenarios in sequence because it sets process-wide
//! environment (isolated HOME / GIT_CONFIG_GLOBAL for every git call).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use lysosome_core::artifacts;
use lysosome_core::clean::{self, Plan, PlanOptions, Scope, Selection};
use lysosome_core::detector::ScanContext;
use lysosome_core::detectors::{self, ScanRun};
use lysosome_core::model::{Category, Finding, Tier};

fn fixture(tmp: &Path, script: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out = Command::new("bash")
        .arg(root.join("tests/fixtures").join(script))
        .arg(tmp.join(script.trim_end_matches(".sh")))
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dest = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    std::env::set_var("HOME", dest.join("home"));
    std::env::set_var("GIT_CONFIG_GLOBAL", dest.join("gitconfig"));
    std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    std::env::remove_var("GIT_DIR");
    std::env::remove_var("GIT_WORK_TREE");
    dest
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", "2020-01-01T12:00:00+0000")
        .env("GIT_COMMITTER_DATE", "2020-01-01T12:00:00+0000")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: PathBuf, bytes: usize) -> PathBuf {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, vec![7u8; bytes]).unwrap();
    path
}

/// Make `gitdir` look untouched since 2020.
fn backdate(gitdir: &Path) {
    for f in ["index", "HEAD", "logs/HEAD"] {
        let p = gitdir.join(f);
        if p.exists() {
            let ok = Command::new("touch")
                .args(["-t", "202001011200"])
                .arg(&p)
                .status()
                .unwrap();
            assert!(ok.success());
        }
    }
}

struct Tree {
    code: PathBuf,
    home: PathBuf,
    now: SystemTime,
    depth: usize,
}

impl Tree {
    fn new(dest: &Path) -> Tree {
        Tree {
            code: dest.join("code"),
            home: dest.join("home"),
            now: SystemTime::now(),
            depth: 8,
        }
    }

    fn scan(&self, only: Option<Vec<PathBuf>>) -> ScanRun {
        let mut ctx = ScanContext::new(vec![self.code.clone()], self.home.clone());
        ctx.now = self.now;
        ctx.max_depth = self.depth;
        ctx.only_paths = only;
        let run = detectors::run(&detectors::project_detectors(), &ctx);
        assert!(run.runs.iter().all(|r| r.error.is_none()));
        run
    }

    fn plan(&self, run: &ScanRun, sel: &Selection) -> Plan {
        let opts = PlanOptions {
            now: Some(self.now),
            ..PlanOptions::default()
        };
        clean::plan(&run.report.findings, sel, opts)
    }

    /// Plan `ids` both ways and compare. Returns whether the narrow scan
    /// could answer on its own.
    fn check(&self, full: &ScanRun, ids: &[String], strip: bool) -> bool {
        let sel = Selection {
            scopes: [Scope::Worktrees, Scope::Artifacts].into_iter().collect(),
            tiers: [Tier::Regenerable, Tier::RegenerableExpensive]
                .into_iter()
                .collect(),
            only: ids.to_vec(),
            strip_artifacts: strip,
            ..Selection::default()
        };
        let Some(only) = clean::chosen_paths(&sel) else {
            assert!(strip, "{ids:?} are exact ids");
            return false;
        };
        let narrow = self.scan(Some(only));
        let linked = narrow.projects.as_ref().unwrap().sizes_need_full_scan;
        // A folder inside two active worktrees is listed once for each.
        let with_id = |run: &ScanRun, id: &str| -> Vec<Finding> {
            let found = run.report.findings.iter().filter(|f| f.id == id);
            found.cloned().collect()
        };
        for f in narrow.report.findings.iter().filter(|_| !linked) {
            assert_eq!(
                with_id(&narrow, &f.id),
                with_id(full, &f.id),
                "finding differs when asked for {ids:?}"
            );
        }
        let (want, got) = (self.plan(full, &sel), self.plan(&narrow, &sel));
        let complete = clean::plans_every_id(&got, &sel);
        assert_eq!(
            complete,
            clean::plans_every_id(&want, &sel),
            "{ids:?} strip={strip}:\nfull {:#?}\nnarrow {:#?}",
            want.items,
            got.items
        );
        if !complete || linked {
            return false;
        }
        assert_eq!(want.items, got.items, "{ids:?} strip={strip}");
        assert_eq!(want.total_bytes, got.total_bytes);
        true
    }
}

fn id_of(path: &Path) -> String {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    format!("{name}:{}", path.display())
}

/// Every artifact-named folder on disk, whether a scan lists it or not.
fn artifact_dirs(dir: &Path, out: &mut Vec<String>) {
    for e in fs::read_dir(dir).unwrap().flatten() {
        if !e.file_type().unwrap().is_dir() || e.file_name() == ".git" {
            continue;
        }
        if artifacts::is_artifact_dir(&e.file_name()) {
            out.push(id_of(&e.path()));
        }
        artifact_dirs(&e.path(), out);
    }
}

/// Every id alone, then every pair where one is inside the other, then all.
/// Returns how many the narrow scan answered on its own.
fn check_tree(t: &Tree) -> usize {
    let full = t.scan(None);
    let findings: &Vec<Finding> = &full.report.findings;
    let mut ids: Vec<String> = findings.iter().map(|f| f.id.clone()).collect();
    artifact_dirs(&t.code, &mut ids);
    let ids: Vec<String> = ids
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert!(ids.len() > 2, "{ids:?}");
    let mut narrow = 0;
    for strip in [false, true] {
        for id in &ids {
            narrow += usize::from(t.check(&full, std::slice::from_ref(id), strip));
        }
        let path = |id: &str| PathBuf::from(id.split_once(':').unwrap().1);
        for a in &ids {
            for b in &ids {
                if a != b && path(b).starts_with(path(a)) {
                    t.check(&full, &[a.clone(), b.clone()], strip);
                }
            }
        }
        // All that can go at once: the biggest selection.
        let sel = Selection {
            tiers: [Tier::Regenerable, Tier::RegenerableExpensive]
                .into_iter()
                .collect(),
            strip_artifacts: strip,
            ..Selection::default()
        };
        let all: Vec<String> = t
            .plan(&full, &sel)
            .items
            .iter()
            .map(|i| i.id.clone())
            .collect();
        if !all.is_empty() {
            assert!(t.check(&full, &all, strip), "{all:?}");
        }
    }
    narrow
}

#[test]
fn a_scan_of_chosen_items_answers_like_a_full_one() {
    let dir = tempfile::tempdir().unwrap();
    let tmp = &dir.path().canonicalize().unwrap();
    projects_and_worktrees(tmp);
    nested_worktrees(tmp);
    live_sessions(tmp);
    hard_links(tmp);
    only_the_chosen_repository_is_analyzed(tmp);
}

fn projects_and_worktrees(tmp: &Path) {
    for script in ["make_projects.sh", "make_worktrees.sh"] {
        let mut t = Tree::new(&fixture(tmp, script));
        assert!(check_tree(&t) > 0, "{script}: nothing was answered");
        t.depth = 2;
        check_tree(&t);
    }
}

/// A worktree's verdict depends on the worktrees inside it, and the status
/// shown for a build folder is its worktree's.
fn nested_worktrees(tmp: &Path) {
    let dest = fixture(tmp, "make_workspace.sh");
    let ws = dest.join("code/ws");
    for repo in [&ws, &ws.join("cli")] {
        write(repo.join(".git/info/exclude"), 0);
        fs::write(repo.join(".git/info/exclude"), "node_modules/\n").unwrap();
    }
    for wt in ["done", "busy"] {
        let wt = ws.join(".claude/worktrees").join(wt);
        write(wt.join("node_modules/a/x.js"), 9000);
        write(wt.join("cli/node_modules/b/y.js"), 5000);
    }
    let t = Tree::new(&dest);
    assert!(check_tree(&t) > 0);

    // The outer folder alone, chosen in the workspace that must be reviewed.
    let outer = ws.join(".claude/worktrees/busy/node_modules");
    let run = t.scan(Some(vec![outer.clone()]));
    let busy = run
        .report
        .findings
        .iter()
        .find(|f| f.path == outer.parent().unwrap())
        .unwrap();
    assert_eq!(busy.reason, "holds worktree cli, which is REVIEW");
}

fn live_sessions(tmp: &Path) {
    let dest = tmp.join("make_workspace");
    let mut session = Command::new("sleep").arg("300").spawn().unwrap();
    let dir = dest.join("home/.claude/sessions");
    fs::create_dir_all(&dir).unwrap();
    let done = dest.join("code/ws/.claude/worktrees/done");
    for cwd in [
        done.clone(),
        done.join("cli"),
        done.join("cli/node_modules/b"),
        dest.join("code/ws/cli"),
    ] {
        let body = serde_json::json!({ "pid": session.id(), "cwd": cwd });
        fs::write(dir.join("s.json"), body.to_string()).unwrap();
        let t = Tree::new(&dest);
        let full = t.scan(None);
        let busy = full
            .report
            .findings
            .iter()
            .any(|f| f.details["live_session"]["pid"] == session.id());
        assert_eq!(busy, cwd.starts_with(&done), "{}", cwd.display());
        check_tree(&t);
    }
    session.kill().unwrap();
    session.wait().unwrap();
}

/// Files hard-linked between two projects count for the first one only, so
/// the second one's size takes a full scan.
fn hard_links(tmp: &Path) {
    let dest = tmp.join("links");
    let code = dest.join("code");
    fs::create_dir_all(dest.join("home")).unwrap();
    for name in ["a", "b", "c", "d"] {
        let repo = code.join(name);
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        git(&repo, &["add", ".gitignore"]);
        git(&repo, &["commit", "-qm", "initial"]);
        write(repo.join("target/own.bin"), 10_000);
        backdate(&repo.join(".git"));
    }
    let target = |n: &str| code.join(n).join("target");
    let shared = write(target("a").join("shared.bin"), 50_000);
    fs::hard_link(&shared, target("b").join("shared.bin")).unwrap();
    // Linked only within itself, as cargo does.
    let inner = write(target("c").join("deps/app-1234"), 30_000);
    fs::hard_link(&inner, target("c").join("app")).unwrap();
    // The other name is no artifact at all.
    let outside = write(dest.join("store/pkg"), 20_000);
    fs::hard_link(&outside, target("d").join("pkg")).unwrap();

    let t = Tree::new(&dest);
    let full = t.scan(None);
    let ids = |names: &[&str]| -> Vec<String> { names.iter().map(|n| id_of(&target(n))).collect() };
    let answered = |names: &[&str]| t.check(&full, &ids(names), false);
    assert!(!answered(&["b"]), "a is credited with the shared file");
    assert!(!answered(&["a"]));
    assert!(answered(&["a", "b"]), "every name of the file was seen");
    assert!(answered(&["c"]), "links inside the folder are harmless");
    assert!(!answered(&["d"]));
    assert!(!answered(&["c", "d"]));
    // Everything at once can be answered when no file is linked from outside.
    fs::remove_dir_all(code.join("d")).unwrap();
    check_tree(&t);
}

/// The point of it all. Deterministic: counts git processes, not time.
fn only_the_chosen_repository_is_analyzed(tmp: &Path) {
    let t = Tree::new(&tmp.join("make_worktrees"));
    std::env::set_var("GIT_CONFIG_GLOBAL", tmp.join("make_worktrees/gitconfig"));
    let calls = |only| t.scan(only).projects.as_ref().unwrap().stats.git_calls;
    let full = calls(None);
    let one = calls(Some(vec![t.code.join("app-merged")]));
    assert!(one <= 8, "one worktree took {one} git processes");
    assert!(full > 4 * one, "full {full}, one {one}");

    let t = Tree::new(&tmp.join("make_projects"));
    let only = t.code.join("old-rust/target");
    let run = t.scan(Some(vec![only.clone()]));
    let p = run.projects.as_ref().unwrap();
    assert!(p.stats.git_calls <= 3, "{} git calls", p.stats.git_calls);
    let found = &run.report.findings;
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].path, only);
    assert_eq!(found[0].category, Category::Artifacts);
}

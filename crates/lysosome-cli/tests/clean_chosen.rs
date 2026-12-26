//! `lysosome clean` with exact ids looks at only those items. These tests run
//! the binary both ways (`LYSOSOME_FULL_SCAN=1` is the full scan) and compare
//! everything a caller sees: exit status, stdout, stderr, the saved plan, and
//! after a confirmed clean the files left on disk. Every test builds its own
//! fixtures, with an isolated HOME and a fake Trash (LYSOSOME_TRASH_DIR).

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{json, Value};

struct Fixture {
    _tmp: tempfile::TempDir,
    dest: PathBuf,
}

impl Fixture {
    fn new(script: &str) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let out = Command::new("bash")
            .arg(root.join("tests/fixtures").join(script))
            .arg(tmp.path().join("fx"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("run fixture script");
        assert!(
            out.status.success(),
            "fixture script failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let dest = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let fx = Fixture { _tmp: tmp, dest };
        // Logs every git call, then runs the real git.
        let git = which_git();
        fx.script(
            "git",
            &format!(
                "echo \"$*\" >> '{}'\nexec '{}' \"$@\"",
                fx.p("git.log").display(),
                git.display()
            ),
        );
        fx
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.dest.join(rel)
    }

    /// The id of the worktree or build folder at `rel`.
    fn id(&self, rel: &str) -> String {
        let p = self.p(rel);
        let name = p.file_name().unwrap().to_str().unwrap();
        let kind = if lysosome_core::artifacts::is_artifact_dir(name.as_ref()) {
            name
        } else {
            "worktree"
        };
        format!("{kind}:{}", p.display())
    }

    fn script(&self, name: &str, body: &str) {
        let path = self.p("bin").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn cmd(&self, full: bool) -> Command {
        let mut cmd = Command::cargo_bin("lysosome").unwrap();
        // No other tool of this machine (docker, pnpm, gh...) is on PATH.
        cmd.env("PATH", format!("{}:/usr/bin:/bin", self.p("bin").display()))
            .env("HOME", self.p("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.p("home"))
            .env("GIT_CONFIG_GLOBAL", self.p("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_COLOR", "1")
            .env("LYSOSOME_TRASH_DIR", self.p("fake-trash"))
            .env_remove("LYSOSOME_ACTOR")
            .env_remove("LYSOSOME_FULL_SCAN")
            .env_remove("XDG_STATE_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .current_dir(&self.dest);
        if full {
            cmd.env("LYSOSOME_FULL_SCAN", "1");
        }
        cmd
    }

    /// Run `clean code <args>`; also the number of git processes.
    fn clean(&self, full: bool, args: &[&str]) -> (Output, usize) {
        let log = self.p("git.log");
        let _ = fs::remove_file(&log);
        let out = self
            .cmd(full)
            .args(["clean", self.p("code").to_str().unwrap()])
            .args(args)
            .output()
            .unwrap();
        let calls = fs::read_to_string(&log).unwrap_or_default();
        (out, calls.lines().count())
    }

    /// Dry-run `ids` both ways: same answer. Returns the narrow document and
    /// whether the narrow scan gave it.
    fn same_plan(&self, ids: &[String], args: &[&str]) -> (Value, bool) {
        let mut argv = vec!["--json"];
        argv.extend(args);
        for id in ids {
            argv.extend(["--only", id]);
        }
        let (want, _) = self.clean(true, &argv);
        let (got, _) = self.clean(false, &argv);
        assert_eq!(want.status.code(), got.status.code(), "{argv:?}");
        assert_eq!(text(&want.stderr), text(&got.stderr), "{argv:?}");
        let (w, _) = doc(&want);
        let (g, narrowed) = doc(&got);
        assert_eq!(w, g, "{argv:?}");
        (g, narrowed)
    }

    /// Everything under `code/` (git's own files left out).
    fn files(&self) -> BTreeSet<PathBuf> {
        fn walk(d: &Path, root: &Path, out: &mut BTreeSet<PathBuf>) {
            for e in fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                out.insert(p.strip_prefix(root).unwrap().to_path_buf());
                if e.file_type().unwrap().is_dir() && e.file_name() != ".git" {
                    walk(&p, root, out);
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&self.p("code"), &self.p("code"), &mut out);
        out
    }
}

fn which_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git on PATH")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The JSON document without `excluded` (a narrow run says it didn't count
/// what else there is), and whether it came from a narrow run.
fn doc(out: &Output) -> (Value, bool) {
    let mut v: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}{}", text(&out.stdout), text(&out.stderr)));
    let excluded = v.as_object_mut().unwrap().remove("excluded");
    let narrowed = excluded.is_some_and(|mut x| {
        let narrowed = x.as_object_mut().unwrap().remove("not_counted").is_some();
        if narrowed {
            let zero = json!({ "items": 0, "bytes": 0 });
            assert!(x.as_object().unwrap().values().all(|c| *c == zero), "{x}");
        }
        narrowed
    });
    (v, narrowed)
}

const BOTH: &[&str] = &["--worktrees", "--artifacts", "--no-gh"];
const COSTLY: &[&str] = &["--tier", "regenerable_expensive", "--no-gh"];

#[test]
fn one_chosen_item_leaves_other_repositories_alone() {
    let fx = Fixture::new("make_worktrees.sh");
    let id = fx.id("code/app-merged");
    let args = ["--json", "--no-gh", "--only", &id];
    let (_, full) = fx.clean(true, &args);
    let (out, narrow) = fx.clean(false, &args);
    assert!(doc(&out).1, "{}", text(&out.stdout));
    assert!(narrow <= 8, "one worktree took {narrow} git processes");
    assert!(full > 4 * narrow, "full {full}, narrow {narrow}");
    let log = fs::read_to_string(fx.p("git.log")).unwrap();
    for l in log.lines().filter(|l| *l != "--version") {
        let merged = fx.p("code/app-merged");
        assert!(l.contains(&format!("-C {} ", merged.display())), "{l}");
    }
}

#[test]
fn schema_holds_and_people_are_told_what_was_not_counted() {
    let fx = Fixture::new("make_projects.sh");
    let id = fx.id("code/old-rust/target");
    let (out, _) = fx.clean(false, &["--json", "--no-gh", "--only", &id]);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let schema = include_str!("../../../schema/clean.schema.json");
    let schema: Value = serde_json::from_str(schema).unwrap();
    jsonschema::validate(&schema, &v).unwrap();
    assert_eq!(v["excluded"]["not_counted"], true);
    let (out, _) = fx.clean(false, &["--no-gh", "--only", &id]);
    let t = text(&out.stdout);
    assert!(t.contains("Held back: not counted"), "{t}");
}

#[test]
fn every_selection_gets_the_full_scans_answer() {
    let fx = Fixture::new("make_projects.sh");
    let one = |rel: &str| vec![fx.id(rel)];
    let cases: &[(&str, bool)] = &[
        ("code/old-web/node_modules", true),
        ("code/old-web/dist", true),
        ("code/old-web/packages/inner/target", true),
        ("code/mono-old-wt", true),
        // Never planned: the full scan says so.
        ("code/old-web/node_modules/pkg/dist", false),
        ("code/old-web/build", false),
        ("code/old-web/.venv", false),
        ("code/old-edited/node_modules", false),
        ("code/old-go/target", false),
        ("code/mono-old-wt/node_modules", false),
        ("code/mono-active-wt", false),
        ("code/nowhere/target", false),
    ];
    for (rel, narrow) in cases {
        for exact in [&[][..], &["--only-exact"]] {
            for scope in [BOTH, &["--no-gh"], &["--artifacts", "--no-gh"]] {
                let args = [scope, COSTLY, exact].concat();
                let args: Vec<&str> = args[..]
                    .iter()
                    .enumerate()
                    .filter(|(n, a)| **a != "--no-gh" || *n == scope.len() - 1)
                    .map(|(_, a)| *a)
                    .collect();
                let (d, narrowed) = fx.same_plan(&one(rel), &args);
                let expect = *narrow && !(rel.ends_with("-wt") && scope[0] == "--artifacts");
                assert_eq!(narrowed, expect, "{rel} {args:?}: {d:#}");
            }
        }
    }
    // Options that change what is found or planned.
    let id = one("code/old-web/packages/inner/target");
    let skip = fx.p("code/old-web/packages");
    for (args, narrow) in [
        (vec!["--depth", "1"], true),
        (vec!["--depth", "0"], false),
        (vec!["--days", "100000"], false),
        (vec!["--older-than", "90d"], true),
        (vec!["--older-than", "99y"], false),
        (vec!["--skip", skip.to_str().unwrap()], false),
    ] {
        let (d, narrowed) = fx.same_plan(&id, &args);
        assert_eq!(narrowed, narrow, "{args:?}: {d:#}");
    }
    // Several at once; one that can't be planned sends all to the full scan.
    let two = [fx.id("code/old-web/dist"), fx.id("code/old-rust/target")];
    assert!(fx.same_plan(&two, BOTH).1);
    let bad = [two[0].clone(), fx.id("code/old-go/target")];
    assert!(!fx.same_plan(&bad, BOTH).1);
}

#[test]
fn anything_but_exact_ids_scans_everything() {
    let fx = Fixture::new("make_projects.sh");
    let id = fx.id("code/old-rust/target");
    let path = fx.p("code/old-rust/target").display().to_string();
    let cache = format!("npm-cache:{}", fx.p("home/.npm/_cacache").display());
    for only in [
        vec!["target".to_string()],
        vec![path],
        vec!["target:*".to_string()],
        vec![id.replace("old-rust", "old-rus?")],
        vec![id.clone(), "dist".to_string()],
        vec![id.clone(), cache],
    ] {
        let (d, narrowed) = fx.same_plan(&only, &["--no-gh"]);
        assert!(!narrowed, "{only:?}: {d:#}");
        assert!(!d["items"].as_array().unwrap().is_empty(), "{only:?}");
    }
}

/// Ids carry the real path. One spelled through a symlink (`/var` for
/// `/private/var` on macOS, a linked code folder) is no item's id: the full
/// scan answers, as it always did. A linked root with real ids is fine.
#[test]
fn ids_through_a_symlink_get_the_full_scan() {
    let fx = Fixture::new("make_projects.sh");
    std::os::unix::fs::symlink(fx.p("code"), fx.p("link")).unwrap();
    for rel in ["old-rust/target", "mono-old-wt"] {
        let real = fx.id(&format!("code/{rel}"));
        let linked = fx.id(&format!("link/{rel}"));
        let mut ids = vec![vec![linked.clone()], vec![real.clone(), linked.clone()]];
        ids.push(vec![format!("{real}/")]);
        ids.push(vec![real.replace("/code/", "/code/../code/")]);
        for ids in ids {
            for exact in [&["--no-gh"][..], &["--no-gh", "--only-exact"]] {
                let (d, narrowed) = fx.same_plan(&ids, exact);
                assert!(!narrowed, "{ids:?}: {d:#}");
                if exact.len() == 2 {
                    assert_eq!(d["error"]["code"], "not_planned", "{d:#}");
                }
            }
        }
        // The same project through a linked root.
        let run = |full: bool| {
            let mut cmd = fx.cmd(full);
            cmd.arg("clean").arg(fx.p("link"));
            cmd.args(["--no-gh", "--json", "--only", &real]);
            doc(&cmd.output().unwrap())
        };
        let ((want, _), (got, narrowed)) = (run(true), run(false));
        assert_eq!(want, got);
        assert!(narrowed && got["items"][0]["id"] == *real, "{got:#}");
        // Nothing goes by the linked name, even when confirmed.
        let args = ["--no-gh", "--json", "--yes", "--only-exact", "--only"];
        fx.clean(false, &[&args[..], &[&linked]].concat());
        assert!(fx.p("code").join(rel).is_dir());
    }
}

#[test]
fn caches_and_exact_ids_together_are_both_planned() {
    let fx = Fixture::new("make_projects.sh");
    let cache = fx.p("home/Library/Caches/pip");
    let cache = if cfg!(target_os = "macos") {
        cache
    } else {
        fx.p("home/.cache/pip")
    };
    fs::create_dir_all(cache.join("http")).unwrap();
    fs::write(cache.join("http/x"), vec![1u8; 200_000]).unwrap();
    let (out, _) = fx.clean(false, &["--caches", "--json"]);
    let all: Value = serde_json::from_slice(&out.stdout).unwrap();
    let pip = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == cache.to_str().unwrap())
        .unwrap_or_else(|| panic!("no pip cache in {all:#}"));
    let ids = [
        pip["id"].as_str().unwrap().to_string(),
        fx.id("code/old-rust/target"),
    ];
    for exact in [&["--no-gh"][..], &["--no-gh", "--only-exact"]] {
        let (d, narrowed) = fx.same_plan(&ids, exact);
        assert!(!narrowed);
        assert_eq!(d["items"].as_array().unwrap().len(), 2, "{d:#}");
    }
}

#[test]
fn a_worktree_and_the_one_inside_it() {
    let fx = Fixture::new("make_workspace.sh");
    let outer = fx.id("code/ws/.claude/worktrees/done");
    let inner = fx.id("code/ws/.claude/worktrees/done/cli");
    let (d, narrowed) = fx.same_plan(std::slice::from_ref(&outer), BOTH);
    assert!(narrowed);
    let reason = d["items"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("1 removable nested worktree"), "{reason}");
    assert!(fx.same_plan(std::slice::from_ref(&inner), BOTH).1);
    // Both: the inner one goes with the outer one, or is reported missing.
    let both = [outer, inner];
    let (d, _) = fx.same_plan(&both, BOTH);
    assert_eq!(d["items"].as_array().unwrap().len(), 1, "{d:#}");
    let (d, _) = fx.same_plan(&both, &["--no-gh", "--only-exact"]);
    assert_eq!(d["error"]["code"], "not_planned", "{d:#}");
    // Held back by the worktree inside it.
    let busy = fx.id("code/ws/.claude/worktrees/busy");
    let (d, narrowed) = fx.same_plan(&[busy], BOTH);
    assert!(!narrowed && d["items"].as_array().unwrap().is_empty());
}

#[test]
fn a_live_session_keeps_a_chosen_worktree() {
    let fx = Fixture::new("make_worktrees.sh");
    let id = [fx.id("code/app-merged")];
    let mut session = Command::new("sleep").arg("300").spawn().unwrap();
    let dir = fx.p("home/.claude/sessions");
    fs::create_dir_all(&dir).unwrap();
    let record = |cwd: PathBuf| {
        let body = json!({ "pid": session.id(), "cwd": cwd });
        fs::write(dir.join("s.json"), body.to_string()).unwrap();
    };
    record(fx.p("code/app-merged/node_modules"));
    let inside = fx.same_plan(&id, BOTH);
    let (out, _) = fx.clean(false, &["--yes", "--json", "--no-gh", "--only", &id[0]]);
    record(fx.p("code/app-pushed"));
    let elsewhere = fx.same_plan(&id, BOTH);
    session.kill().unwrap();
    session.wait().unwrap();
    assert!(!inside.1 && inside.0["items"].as_array().unwrap().is_empty());
    assert!(doc(&out).0["items"].as_array().unwrap().is_empty());
    assert!(fx.p("code/app-merged").is_dir());
    assert!(elsewhere.1);
}

/// `git <args>` in `dir`, everything dated 2020.
fn git_2020(fx: &Fixture, dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("HOME", fx.p("home"))
        .env("GIT_CONFIG_GLOBAL", fx.p("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", text(&out.stderr));
    text(&out.stdout).trim().to_string()
}

/// Make `dir`'s worktree metadata look unused since 2020.
fn age(gitdir: &Path) {
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_577_880_000);
    for f in ["index", "HEAD", "logs/HEAD"] {
        if let Ok(f) = fs::File::options().append(true).open(gitdir.join(f)) {
            f.set_modified(old).unwrap();
        }
    }
}

/// `app-unpushed` is squash-merged in PR 42, as far as `gh` can tell.
fn squash_merged() -> (Fixture, String) {
    let fx = Fixture::new("make_worktrees.sh");
    let url = "https://github.com/acme/app.git";
    let app = fx.p("code/app");
    git_2020(&fx, &app, &["remote", "set-url", "origin", url]);
    let head = git_2020(&fx, &fx.p("code/app-unpushed"), &["rev-parse", "HEAD"]);
    let pr = json!([{ "number": 42, "headRefOid": head, "mergedAt": "2026-01-01T00:00:00Z",
        "url": "https://github.com/acme/app/pull/42", "baseRefName": "main",
        "headRepositoryOwner": { "login": "acme" } }]);
    let repo = r#"{"defaultBranchRef":{"name":"main"},"owner":{"login":"acme"}}"#;
    let body = format!(
        "case \"$1 $3\" in repo*acme/app) echo '{repo}';; pr*) echo '{pr}';; *) exit 1;; esac"
    );
    (fx, body)
}

/// Whether GitHub's word is had for one worktree can depend on the other
/// repositories, so a chosen worktree that needs it gets the full scan.
#[test]
fn a_worktree_that_needs_github_gets_the_full_scan() {
    let (fx, gh) = squash_merged();
    let id = [fx.id("code/app-unpushed")];
    fx.script("gh", &gh);
    let (d, narrowed) = fx.same_plan(&id, &["--worktrees"]);
    assert!(!narrowed);
    assert_eq!(d["items"][0]["reason"], "clean, squash-merged in PR #42");
    // A worktree that doesn't need it is still looked at alone.
    let merged = [fx.id("code/app-merged")];
    assert!(fx.same_plan(&merged, &["--worktrees"]).1);

    fx.script("gh", "echo 'error connecting' >&2; exit 1");
    let (d, narrowed) = fx.same_plan(&id, &["--worktrees"]);
    assert!(!narrowed && d["items"].as_array().unwrap().is_empty());
    assert!(fx.same_plan(&merged, &["--worktrees"]).1);
}

/// Repositories `gh` can't open stop the lookups for the whole host. The full
/// scan then holds the squash-merged worktree back, and so must a clean of
/// only that worktree.
#[test]
fn unrelated_repositories_gh_cannot_open_hold_a_chosen_worktree_back() {
    let (fx, gh) = squash_merged();
    for i in 0..12 {
        let repo = fx.p(&format!("code/aa{i}"));
        let wt = fx.p(&format!("code/aa{i}-wt"));
        fs::create_dir_all(&repo).unwrap();
        let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
        git_2020(&fx, &repo, &["init", "-q"]);
        git_2020(&fx, &repo, &commit);
        let url = format!("https://github.com/acme/deleted{i}.git");
        git_2020(&fx, &repo, &["remote", "add", "origin", &url]);
        let wt_arg = wt.to_str().unwrap();
        git_2020(&fx, &repo, &["worktree", "add", "-q", "-b", "w", wt_arg]);
        git_2020(&fx, &wt, &commit);
        age(&repo.join(format!(".git/worktrees/aa{i}-wt")));
    }
    fx.script("gh", &gh);
    // The squash-merged worktree's own lookup always comes last.
    let id = fx.id("code/app-unpushed");
    let wt = fx.p("code/app-unpushed");
    let git = fs::read_to_string(fx.p("bin/git")).unwrap();
    let wait = format!(
        "case \"$*\" in *'{} rev-parse --verify --quiet HEAD') sleep 3;; esac",
        wt.display()
    );
    fx.script("git", &format!("{wait}\n{git}"));
    let (d, narrowed) = fx.same_plan(&[id], &["--worktrees"]);
    assert!(!narrowed);
    assert!(d["items"].as_array().unwrap().is_empty(), "{d:#}");
}

/// Break the worktree whose metadata is `gitdir`, so git fails in it.
const DAMAGE: &[fn(&Fixture, &Path)] = &[
    |_, gitdir| fs::write(gitdir.join("HEAD"), "").unwrap(),
    |fx, gitdir| {
        let config = ["config", "extensions.worktreeConfig", "true"];
        git_2020(fx, gitdir.ancestors().nth(3).unwrap(), &config);
        fs::write(gitdir.join("config.worktree"), "[broken\n").unwrap();
    },
];

/// The chosen worktree, or one inside it, is damaged: held back.
#[test]
fn a_damaged_chosen_worktree_is_held_back() {
    for damage in DAMAGE {
        let fx = Fixture::new("make_worktrees.sh");
        for name in ["app-merged", "app-pushed"] {
            damage(&fx, &fx.p("code/app/.git/worktrees").join(name));
            let id = [fx.id(&format!("code/{name}"))];
            let (d, narrowed) = fx.same_plan(&id, &["--worktrees", "--no-gh"]);
            assert!(!narrowed && d["items"].as_array().unwrap().is_empty());
        }
        let fx = Fixture::new("make_workspace.sh");
        let outer = [fx.id("code/ws/.claude/worktrees/done")];
        assert!(fx.same_plan(&outer, BOTH).1);
        let inner = fs::read_to_string(fx.p("code/ws/.claude/worktrees/done/cli/.git")).unwrap();
        let inner = inner.trim().strip_prefix("gitdir: ").unwrap();
        damage(&fx, Path::new(inner));
        let (d, narrowed) = fx.same_plan(&outer, BOTH);
        assert!(!narrowed && d["items"].as_array().unwrap().is_empty());
    }
}

/// Every single git call about the chosen item must have answered: with any
/// one failing, the narrow scan plans nothing itself.
#[test]
fn any_failed_check_on_the_chosen_item_ends_the_narrow_scan() {
    let fx = Fixture::new("make_worktrees.sh");
    let id = fx.id("code/app-merged");
    let args = ["--json", "--no-gh", "--only", &id];
    assert!(doc(&fx.clean(false, &args).0).1);
    let log = fs::read_to_string(fx.p("git.log")).unwrap();
    let real = fs::read_to_string(fx.p("bin/git")).unwrap();
    let dir = format!("{} ", fx.p("code/app-merged").display());
    let checks: BTreeSet<&str> = log
        .lines()
        .filter_map(|l| l.split_once(&dir)?.1.split(' ').next())
        .collect();
    // The default branch, the remote, and whether the work is safe.
    for c in ["symbolic-ref", "remote", "status", "merge-base", "rev-list"] {
        assert!(checks.contains(c), "{c} not in {checks:?}");
    }
    for check in checks {
        for fail in ["exit 128", "kill -9 $$"] {
            let when = format!("case \"$*\" in *'{dir}{check}'*) {fail};; esac");
            fx.script("git", &format!("{when}\n{real}"));
            let (d, narrowed) = doc(&fx.clean(false, &args).0);
            assert!(!narrowed, "{check} {fail}: {d:#}");
        }
    }
}

/// Git failing in *another* worktree of the repository is no word about the
/// chosen one. The full scan may then hold it back (see issue 130); the
/// narrow scan gives the answer the full scan gives once that is repaired.
#[test]
fn a_damaged_sibling_does_not_matter() {
    for damage in DAMAGE {
        let fx = Fixture::new("make_worktrees.sh");
        let gitdir = fx.p("code/app/.git/worktrees/app-dirty");
        let head = fs::read(gitdir.join("HEAD")).unwrap();
        damage(&fx, &gitdir);
        for name in ["app-merged", "app-pushed"] {
            let id = fx.id(&format!("code/{name}"));
            let args = ["--json", "--no-gh", "--only", &id];
            let (d, narrowed) = doc(&fx.clean(false, &args).0);
            assert!(narrowed && d["items"][0]["id"] == *id, "{d:#}");
            let broken = fs::read(gitdir.join("HEAD")).unwrap();
            let config = fs::read(gitdir.join("config.worktree"));
            fs::write(gitdir.join("HEAD"), &head).unwrap();
            let _ = fs::remove_file(gitdir.join("config.worktree"));
            assert_eq!(doc(&fx.clean(true, &args).0).0, d);
            fs::write(gitdir.join("HEAD"), broken).unwrap();
            if let Ok(c) = config {
                fs::write(gitdir.join("config.worktree"), c).unwrap();
            }
        }
    }
}

/// Work that appears after the narrow scan, right before the worktree would
/// go: the re-check sees it.
#[test]
fn work_that_appears_between_the_narrow_scan_and_removal_is_kept() {
    let fx = Fixture::new("make_worktrees.sh");
    let real = fs::read_to_string(fx.p("bin/git")).unwrap();
    let wt = fx.p("code/app-merged");
    let id = fx.id("code/app-merged");
    // The scan's `git status` is the first one, the re-check's the second.
    let late = format!(
        "case \"$*\" in *'{} status'*) if [ -e '{seen}' ]; then echo wip > '{}'; fi; : > '{seen}';; esac",
        wt.display(),
        wt.join("wip.txt").display(),
        seen = fx.p("seen").display(),
    );
    fx.script("git", &format!("{late}\n{real}"));
    let (out, _) = fx.clean(false, &["--yes", "--json", "--no-gh", "--only", &id]);
    let (d, narrowed) = doc(&out);
    assert!(narrowed, "{d:#}");
    let result = &d["items"][0]["result"];
    assert_eq!(result["outcome"], "skipped", "{d:#}");
    let message = result["message"].as_str().unwrap();
    assert!(message.contains("untracked file"), "{message}");
    assert!(wt.join("wip.txt").is_file());
}

/// A saved plan, changed or not before it is confirmed. Two copies of one
/// tree: each is cleaned one way, and both must end up the same.
#[test]
fn confirmed_cleans_do_the_same_and_so_do_plans_gone_stale() {
    type Change = fn(&Fixture);
    let cases: &[(&str, Change, &str)] = &[
        ("nothing", |_| {}, "done"),
        (
            "a file appears",
            |fx| fs::write(fx.p("code/mono-old-wt/new.txt"), "wip").unwrap(),
            "not_planned",
        ),
        (
            "the folder goes",
            |fx| fs::remove_dir_all(fx.p("code/old-rust/target")).unwrap(),
            "not_planned",
        ),
        (
            "the project is edited",
            |fx| fs::write(fx.p("code/old-rust/main.rs"), "fn main() { }").unwrap(),
            "not_planned",
        ),
        (
            "another project is edited",
            |fx| fs::write(fx.p("code/old-web/README.md"), "wip").unwrap(),
            "done",
        ),
    ];
    for (what, change, expect) in cases {
        let run = |full: bool| {
            let fx = Fixture::new("make_projects.sh");
            // clean keeps a worktree with a git checkout inside.
            fs::remove_dir_all(fx.p("code/mono-old-wt/vendor")).unwrap();
            let ids = [fx.id("code/old-rust/target"), fx.id("code/mono-old-wt")];
            let args = ["--json", "--no-gh", "--plan-token", "--only", &ids[0]];
            let (out, _) = fx.clean(full, &[&args[..], &["--only", &ids[1]]].concat());
            let mut plan = doc(&out).0;
            let token = plan["plan_token"].as_str().expect("a token").to_string();
            plan["plan_token"] = Value::Null;
            let mut saved: Value = {
                let state = if cfg!(target_os = "macos") {
                    "home/Library/Logs/lysosome"
                } else {
                    "home/.local/state/lysosome"
                };
                let f = fx.p(state).join(format!("plans/{token}.json"));
                serde_json::from_str(&fs::read_to_string(f).unwrap()).unwrap()
            };
            saved["token"] = Value::Null;
            saved["created"] = Value::Null;
            change(&fx);
            let mut cmd = fx.cmd(full);
            cmd.args(["clean", "--plan", &token, "--yes", "--json"]);
            let out = cmd.output().unwrap();
            let done = doc(&out);
            assert_eq!(done.1, !full && *expect == "done", "{what}: {:#}", done.0);
            let docs = json!([plan, saved, done.0]).to_string();
            let docs = docs.replace(fx.dest.to_str().unwrap(), "<fx>");
            let docs: Value = serde_json::from_str(&docs).unwrap();
            (docs, out.status.code(), text(&out.stderr), fx.files())
        };
        let (full, narrow) = (run(true), run(false));
        assert_eq!(full, narrow, "{what}");
        let done = &narrow.0[2];
        if *expect == "done" {
            for i in done["items"].as_array().unwrap() {
                assert_eq!(i["result"]["outcome"], "done", "{what}: {i:#}");
            }
            assert!(!narrow.3.contains(Path::new("old-rust/target")));
            assert!(!narrow.3.contains(Path::new("mono-old-wt")));
            assert!(narrow.3.contains(Path::new("old-web/dist")));
        } else {
            assert_eq!(done["error"]["code"], *expect, "{what}: {done:#}");
            assert!(narrow.3.contains(Path::new("mono-old-wt")), "{what}");
        }
    }
}

/// `lysosome mcp` lives for many calls: none may see an earlier one's ids.
#[test]
fn mcp_calls_in_a_row_each_get_their_own_items() {
    let fx = Fixture::new("make_projects.sh");
    fs::remove_dir_all(fx.p("code/mono-old-wt/vendor")).unwrap();
    let rust = fx.id("code/old-rust/target");
    let dist = fx.id("code/old-web/dist");
    let wt = fx.id("code/mono-old-wt");
    let base = json!({ "roots": [fx.p("code")], "offline": true });
    let with = |extra: Value| {
        let mut v = base.clone();
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        v
    };
    let calls = [
        ("clean", with(json!({ "only": [rust] }))),
        ("clean", with(json!({ "only": [dist] }))),
        ("scan", with(json!({ "all": true, "no_system": true }))),
        ("clean", with(json!({ "only": [wt], "confirm": true }))),
        ("clean", with(json!({ "only": [dist], "confirm": true }))),
        ("clean", with(json!({ "artifacts": true }))),
    ];
    let mut child = fx
        .cmd(false)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (n, (tool, args)) in calls.iter().enumerate() {
        let call = json!({ "jsonrpc": "2.0", "id": n, "method": "tools/call",
            "params": { "name": tool, "arguments": args } });
        writeln!(stdin, "{call}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let docs: Vec<Value> = text(&out.stdout)
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            let t = v["result"]["content"][0]["text"].as_str().unwrap();
            serde_json::from_str(t).unwrap()
        })
        .collect();
    assert_eq!(docs.len(), calls.len());
    let ids = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap_or_else(|| panic!("{v:#}"))
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(ids(&docs[0]), std::slice::from_ref(&rust));
    assert_eq!(ids(&docs[1]), std::slice::from_ref(&dist));
    assert!(docs[2]["findings"].as_array().unwrap().len() > 5);
    assert_eq!(ids(&docs[3]), [wt]);
    assert_eq!(ids(&docs[4]), std::slice::from_ref(&dist));
    for d in &docs[3..5] {
        assert_eq!(d["items"][0]["result"]["outcome"], "done", "{d:#}");
        assert_eq!(d["excluded"]["not_counted"], true);
    }
    let left = ids(&docs[5]);
    assert!(left.contains(&rust) && !left.contains(&dist), "{left:?}");
    assert!(docs[5]["excluded"]["not_counted"].is_null());
    assert!(fx.p("code/old-rust/target").is_dir());
    assert!(!fx.p("code/old-web/dist").exists() && !fx.p("code/mono-old-wt").exists());
}

use std::sync::Mutex;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::model::Cleanup;

fn finding(id: &str, cat: Category, status: Status, tier: Tier, size: u64) -> Finding {
    Finding {
        id: id.into(),
        category: cat,
        kind: id.split(':').next().unwrap_or("x").into(),
        path: PathBuf::from(id.split_once(':').map_or("/x", |x| x.1)),
        size_bytes: size,
        tier,
        status,
        reason: "r".into(),
        last_activity: None,
        details: json!({}),
        cleanup: None,
    }
}

fn worktree(path: &str, status: Status, artifacts: &[(&str, u64)]) -> Finding {
    let mut f = finding(
        &format!("worktree:{path}"),
        Category::Worktrees,
        status,
        if status == Status::Removable {
            Tier::Regenerable
        } else {
            Tier::Review
        },
        1000,
    );
    f.details = json!({
        "main_repo": "/c/app",
        "gitdir": "/c/app/.git/worktrees/x",
        "idle_days": 100,
        "artifacts": artifacts.iter().map(|(p, s)| json!({"path": p, "size_bytes": s})).collect::<Vec<_>>(),
    });
    if status == Status::Removable {
        f.cleanup = Some(Cleanup::command(worktree_remove_argv(
            Path::new("/c/app"),
            Path::new(path),
        )));
    }
    f
}

fn artifact(path: &str, status: Status, tier: Tier, size: u64) -> Finding {
    let name = Path::new(path).file_name().unwrap().to_string_lossy();
    let mut f = finding(
        &format!("{name}:{path}"),
        Category::Artifacts,
        status,
        tier,
        size,
    );
    f.details = json!({"project": "/c/old", "project_kind": "repo", "idle_days": 400});
    if status == Status::Removable {
        f.cleanup = Some(Cleanup::trash(vec![path.into()]));
    }
    f
}

fn cache_cmd(kind: &str, tier: Tier, size: u64) -> Finding {
    let mut f = finding(
        &format!("{kind}:/h/.{kind}"),
        Category::PackageCaches,
        Status::Removable,
        tier,
        size,
    );
    f.details = json!({"name": format!("{kind} cache")});
    f.cleanup = Some(Cleanup::command(vec![kind.into(), "clean".into()]));
    f
}

fn all_tiers() -> Selection {
    Selection {
        tiers: [Tier::Regenerable, Tier::RegenerableExpensive, Tier::Review]
            .into_iter()
            .collect(),
        ..Selection::default()
    }
}

#[test]
fn only_removable_findings_with_a_cleanup_are_planned() {
    let mut review_cmd = cache_cmd("x", Tier::Review, 5);
    review_cmd.status = Status::Removable; // a REMOVABLE finding in tier review: still never
    let findings = vec![
        worktree("/c/app-merged", Status::Removable, &[]),
        worktree(
            "/c/app-dirty",
            Status::Review,
            &[("/c/app-dirty/node_modules", 7)],
        ),
        {
            let mut o = worktree("/c/doomed", Status::Orphan, &[]);
            o.tier = Tier::Review;
            o
        },
        worktree("/c/app-active", Status::Active, &[]),
        artifact("/c/old/target", Status::Removable, Tier::Regenerable, 30),
        artifact("/c/old/.venv", Status::Review, Tier::Review, 40),
        cache_cmd("npm", Tier::Regenerable, 50),
        review_cmd,
    ];
    let p = plan(&findings, &all_tiers(), PlanOptions::default());
    let ids: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "worktree:/c/app-merged",
            "target:/c/old/target",
            "npm:/h/.npm"
        ]
    );
    assert_eq!(p.total_bytes, 1080);
    assert_eq!(
        p.excluded.review.items, 3,
        "dirty worktree, .venv, tier-review cache"
    );
    assert_eq!(p.excluded.orphan.items, 1);
    let wt = &p.items[0];
    assert_eq!(wt.action, ActionKind::WorktreeRemove);
    assert_eq!(
        wt.command,
        ["git", "-C", "/c/app", "worktree", "remove", "/c/app-merged"]
    );
    assert!(!wt.command.iter().any(|a| a.contains("force")));
    assert_eq!(p.items[1].action, ActionKind::Trash);
    assert_eq!(p.items[2].action, ActionKind::Command);
}

#[test]
fn default_selection_is_regenerable_only() {
    let findings = vec![
        artifact(
            "/c/old/node_modules",
            Status::Removable,
            Tier::RegenerableExpensive,
            100,
        ),
        artifact("/c/old/dist", Status::Removable, Tier::Regenerable, 10),
    ];
    let p = plan(&findings, &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].kind, "dist");
    assert_eq!(
        p.excluded.tier,
        Count {
            items: 1,
            bytes: 100
        }
    );
}

#[test]
fn scopes_age_and_only_filters() {
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000 * 86_400);
    let mut young = cache_cmd("go", Tier::Regenerable, 1);
    young.last_activity = Some(now - Duration::from_secs(10 * 86_400));
    let mut unknown = cache_cmd("brew", Tier::Regenerable, 1);
    unknown.last_activity = None;
    let mut old = cache_cmd("npm", Tier::Regenerable, 1);
    old.last_activity = Some(now - Duration::from_secs(200 * 86_400));
    let findings = vec![
        young,
        unknown,
        old,
        artifact("/c/old/dist", Status::Removable, Tier::Regenerable, 10),
    ];
    let opts = PlanOptions {
        now: Some(now),
        ..PlanOptions::default()
    };

    let sel = Selection {
        older_than_days: Some(90),
        ..Selection::default()
    };
    let ids: Vec<String> = plan(&findings, &sel, opts)
        .items
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(
        ids,
        ["dist:/c/old/dist", "npm:/h/.npm"],
        "unknown age is excluded"
    );

    let sel = Selection {
        scopes: [Scope::Caches].into_iter().collect(),
        only: vec!["npm*".into(), "brew cache".into()],
        ..Selection::default()
    };
    let p = plan(&findings, &sel, opts);
    let ids: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["brew:/h/.brew", "npm:/h/.npm"]);
    assert_eq!(p.excluded.only.items, 1);
}

#[test]
fn strip_artifacts_keeps_worktrees_and_includes_review_and_idle_active_ones() {
    let findings = vec![
        worktree(
            "/c/app-dirty",
            Status::Review,
            &[("/c/app-dirty/node_modules", 7), ("/c/app-dirty/target", 3)],
        ),
        worktree(
            "/c/app-merged",
            Status::Removable,
            &[("/c/app-merged/dist", 2)],
        ),
        worktree(
            "/c/app-active",
            Status::Active,
            &[("/c/app-active/dist", 2)],
        ),
        {
            let mut o = worktree("/c/doomed", Status::Orphan, &[("/c/doomed/dist", 9)]);
            o.tier = Tier::Review;
            o
        },
        worktree("/c/app-bare", Status::Removable, &[]),
    ];
    let sel = Selection {
        strip_artifacts: true,
        ..Selection::default()
    };
    let p = plan(
        &findings,
        &sel,
        PlanOptions {
            permanent: true,
            ..PlanOptions::default()
        },
    );
    let paths: Vec<&Path> = p.items.iter().map(|i| i.path.as_path()).collect();
    assert_eq!(
        paths,
        [
            Path::new("/c/app-dirty/target"),
            Path::new("/c/app-active/dist"),
            Path::new("/c/app-merged/dist"),
        ]
    );
    let active = p.items.iter().find(|i| i.path.starts_with("/c/app-active"));
    assert_eq!(active.map(|i| i.status), Some(Status::Active));
    assert!(p.items.iter().all(|i| i.action == ActionKind::Delete));
    assert!(!p
        .items
        .iter()
        .any(|i| i.action == ActionKind::WorktreeRemove));
    assert_eq!(
        p.excluded.tier.bytes, 7,
        "node_modules is regenerable_expensive"
    );
    assert_eq!(p.excluded.orphan.items, 1);
    assert_eq!(p.excluded.nothing_to_do.items, 1);
    assert_eq!(
        p.items[0].project.as_deref(),
        Some(Path::new("/c/app-dirty"))
    );
}

#[test]
fn strip_artifacts_skips_active_worktrees_in_use() {
    let with = |path: &str, idle: Option<u64>, live: bool| {
        let mut f = worktree(path, Status::Active, &[(&format!("{path}/dist"), 5)]);
        f.details["idle_days"] = json!(idle);
        if live {
            f.details["live_session"] = json!({"pid": 42, "agent": "claude-code"});
        }
        f
    };
    let findings = vec![
        with("/c/idle", Some(STRIP_ACTIVE_MIN_IDLE_DAYS), false),
        with("/c/today", Some(0), false),
        with("/c/unknown-age", None, false),
        with("/c/live", Some(9), true),
    ];
    let sel = Selection {
        strip_artifacts: true,
        ..Selection::default()
    };
    let p = plan(&findings, &sel, PlanOptions::default());
    let paths: Vec<&Path> = p.items.iter().map(|i| i.path.as_path()).collect();
    assert_eq!(paths, [Path::new("/c/idle/dist")]);
    // Without --strip-artifacts an ACTIVE worktree is never planned.
    let p = plan(&findings, &Selection::default(), PlanOptions::default());
    assert!(p.items.is_empty());
}

#[test]
fn malformed_findings_are_not_planned() {
    // A worktree without main_repo / gitdir details can't be re-checked.
    let mut wt = worktree("/c/app-merged", Status::Removable, &[]);
    wt.details = json!({});
    // An artifact whose cleanup targets something other than its own path.
    let mut art = artifact("/c/old/dist", Status::Removable, Tier::Regenerable, 1);
    art.cleanup = Some(Cleanup::trash(vec!["/c/old".into()]));
    // A relative trash path.
    let mut rel = cache_cmd("x", Tier::Regenerable, 1);
    rel.cleanup = Some(Cleanup::trash(vec!["relative/x".into()]));
    let p = plan(&[wt, art, rel], &all_tiers(), PlanOptions::default());
    assert!(p.items.is_empty());
    assert_eq!(p.excluded.nothing_to_do.items, 3);
}

#[test]
fn nested_targets_are_planned_once() {
    let mut outer = cache_cmd("a", Tier::Regenerable, 10);
    outer.cleanup = Some(Cleanup::trash(vec!["/h/cache".into()]));
    let mut inner = cache_cmd("b", Tier::Regenerable, 5);
    inner.cleanup = Some(Cleanup::trash(vec!["/h/cache/sub".into()]));
    let p = plan(&[outer, inner], &all_tiers(), PlanOptions::default());
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].paths, [PathBuf::from("/h/cache")]);
}

#[test]
fn globs_and_ages() {
    assert!(glob_match("npm*", "npm-cache"));
    assert!(glob_match("*node_modules", "/c/a/node_modules"));
    assert!(glob_match(
        "worktree:*/app-?erged",
        "worktree:/c/app-merged"
    ));
    assert!(!glob_match("npm", "npm-cache"));
    assert!(glob_match("*", ""));
    assert!(!glob_match("a*b", "acd"));
    assert_eq!(parse_age_days("90d"), Some(90));
    assert_eq!(parse_age_days("90"), Some(90));
    assert_eq!(parse_age_days("2w"), Some(14));
    assert_eq!(parse_age_days("6mo"), Some(180));
    assert_eq!(parse_age_days("1y"), Some(365));
    assert_eq!(parse_age_days("5m"), None, "ambiguous");
    assert_eq!(parse_age_days("x"), None);
}

/// Records what it was asked to trash and moves it into a folder.
struct FakeTrash {
    inner: DirTrash,
    seen: Mutex<Vec<PathBuf>>,
}

impl Trasher for FakeTrash {
    fn trash(&self, path: &Path) -> Result<String, String> {
        self.seen.lock().unwrap().push(path.to_path_buf());
        self.inner.trash(path)
    }
}

fn cache_trash(path: &Path, size: u64) -> Finding {
    let mut f = finding(
        &format!("deriveddata:{}", path.display()),
        Category::Xcode,
        Status::Removable,
        Tier::Regenerable,
        size,
    );
    f.path = path.to_path_buf();
    f.cleanup = Some(Cleanup::trash(vec![path.to_path_buf()]));
    f
}

#[test]
fn trash_items_move_to_the_trasher_and_are_logged() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let home = base.join("home");
    let dd = home.join("Library/Developer/Xcode/DerivedData");
    std::fs::create_dir_all(dd.join("App-1")).unwrap();
    std::fs::write(dd.join("App-1/blob"), vec![1u8; 10_000]).unwrap();
    let gone = home.join("gone-cache");
    std::fs::create_dir_all(&gone).unwrap();

    let findings = vec![cache_trash(&dd, 10_000), cache_trash(&gone, 1)];
    let p = plan(&findings, &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 2);
    std::fs::remove_dir(&gone).unwrap(); // vanished between plan and act

    let trash = FakeTrash {
        inner: DirTrash::new(base.join("fake-trash")),
        seen: Mutex::new(Vec::new()),
    };
    let log_path = default_log_path(&home, None);
    let log = ActionLog::open(&log_path).unwrap();
    let ex = Executor::new(&trash, home.clone(), Some(&log));
    let mut calls = 0;
    let results = ex.execute(&p, &mut |_, _, _| calls += 1).unwrap();
    assert_eq!(calls, 2);
    let by_path: Vec<(&Path, Outcome)> = p
        .items
        .iter()
        .zip(&results)
        .map(|(i, r)| (i.path.as_path(), r.outcome))
        .collect();
    assert!(by_path.contains(&(dd.as_path(), Outcome::Done)));
    assert!(by_path.contains(&(gone.as_path(), Outcome::Skipped)));
    // Recoverable: it's in the fake trash, contents intact.
    assert!(!dd.exists());
    assert_eq!(
        std::fs::read(base.join("fake-trash/DerivedData/App-1/blob"))
            .unwrap()
            .len(),
        10_000
    );
    assert_eq!(*trash.seen.lock().unwrap(), vec![dd.clone()]);

    let lines: Vec<serde_json::Value> = std::fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .collect();
    assert_eq!(
        lines.len(),
        4,
        "an attempt line and an outcome line per item"
    );
    assert_eq!(
        lines.iter().filter(|l| l["outcome"] == "attempt").count(),
        2
    );
    let done = lines.iter().find(|l| l["outcome"] == "done").unwrap();
    assert_eq!(done["action"], "trash");
    assert_eq!(done["target"], dd.to_string_lossy().as_ref());
    assert!(done["destination"].as_str().unwrap().contains("fake-trash"));
    assert!(done["freed_bytes"].as_u64().unwrap() >= 10_000);
    let skipped = lines.iter().find(|l| l["outcome"] == "skipped").unwrap();
    assert_eq!(skipped["message"], "already gone");
}

#[test]
fn symlink_swaps_and_protected_paths_are_skipped() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let home = base.join("home");
    let real = home.join("real/cache");
    std::fs::create_dir_all(&real).unwrap();
    let other = base.join("precious");
    std::fs::create_dir_all(other.join("cache")).unwrap();
    std::fs::write(other.join("cache/keep"), b"keep").unwrap();

    let p = plan(
        &[cache_trash(&real, 1), cache_trash(&home, 1)],
        &Selection::default(),
        PlanOptions::default(),
    );
    // After planning, `home/real` becomes a symlink to somewhere precious.
    std::fs::remove_dir_all(home.join("real")).unwrap();
    std::os::unix::fs::symlink(&other, home.join("real")).unwrap();

    let trash = DirTrash::new(base.join("fake-trash"));
    let ex = Executor::new(&trash, home.clone(), None);
    let results = ex.execute(&p, &mut |_, _, _| {}).unwrap();
    assert!(
        results.iter().all(|r| r.outcome == Outcome::Skipped),
        "{results:?}"
    );
    assert!(other.join("cache/keep").exists());
    assert!(home.exists());
}

#[test]
fn permanent_delete_never_follows_symlinks() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let keep = base.join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("f"), b"x").unwrap();
    let doomed = base.join("doomed");
    std::fs::create_dir_all(&doomed).unwrap();
    std::os::unix::fs::symlink(&keep, doomed.join("link")).unwrap();
    std::os::unix::fs::symlink(&keep, base.join("toplink")).unwrap();

    assert!(delete_permanently(&base.join("toplink")).is_err());
    delete_permanently(&doomed).unwrap();
    assert!(!doomed.exists());
    assert!(keep.join("f").exists(), "symlink target untouched");
}

#[test]
fn commands_run_without_a_shell_and_failures_are_reported() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = base.join("ran");
    let ok = bin.join("okclean");
    std::fs::write(
        &ok,
        format!(
            "#!/bin/sh\necho \"$@\" > '{}'\necho cleaned\n",
            marker.display()
        ),
    )
    .unwrap();
    let bad = bin.join("badclean");
    std::fs::write(&bad, "#!/bin/sh\necho 'disk on fire' >&2\nexit 4\n").unwrap();
    for f in [&ok, &bad] {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut a = cache_cmd("okclean", Tier::Regenerable, 9);
    a.cleanup = Some(Cleanup::command(vec![
        "okclean".into(),
        "--all".into(),
        "$(touch /tmp/pwned)".into(),
    ]));
    let b = cache_cmd("badclean", Tier::Regenerable, 9);
    let c = cache_cmd("missingtool", Tier::Regenerable, 9);
    let p = plan(&[a, b, c], &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 3);

    let trash = DirTrash::new(base.join("t"));
    let mut ex = Executor::new(&trash, base.join("home"), None);
    ex.path_env = Some(bin.as_os_str().to_owned());
    let results = ex.execute(&p, &mut |_, _, _| {}).unwrap();
    let get = |kind: &str| {
        let i = p.items.iter().position(|i| i.kind == kind).unwrap();
        results[i].clone()
    };
    let ok = get("okclean");
    assert_eq!(ok.outcome, Outcome::Done);
    assert_eq!(ok.message, "cleaned");
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap().trim(),
        "--all $(touch /tmp/pwned)",
        "arguments are passed verbatim, never through a shell"
    );
    let bad = get("badclean");
    assert_eq!(bad.outcome, Outcome::Failed);
    assert_eq!(bad.message, "exit 4: disk on fire");
    let missing = get("missingtool");
    assert_eq!(missing.outcome, Outcome::Skipped);
    assert!(missing.message.contains("no longer on PATH"));
}

/// A cleanup command that hangs (a `pnpm store prune` once ran out the
/// whole 900s timeout) fails with a message the user can act on, and what
/// it freed before it was stopped is still counted.
#[test]
fn a_command_stopped_at_the_timeout_says_why_and_counts_what_it_freed() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let store = base.join("home/store");
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("unused"), vec![7u8; 64 * 1024]).unwrap();
    std::fs::write(store.join("used"), vec![7u8; 64 * 1024]).unwrap();
    let planned = crate::size::allocated_size(&store.join("unused"))
        + crate::size::allocated_size(&store.join("used"));
    let ready = base.join("ready");
    let tool = bin.join("hangclean");
    std::fs::write(
        &tool,
        format!(
            "#!/bin/sh\nrm '{}'\necho 'Removed 1 package'\n: > '{}'\nexec sleep 120\n",
            store.join("unused").display(),
            ready.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut f = cache_cmd("hangclean", Tier::Regenerable, planned);
    f.id = format!("hangclean:{}", store.display());
    f.path = store.clone();
    let p = plan(&[f], &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 1);

    let trash = DirTrash::new(base.join("t"));
    let mut ex = Executor::new(&trash, base.join("home"), None);
    ex.path_env = Some(bin.as_os_str().to_owned());
    // A busy machine can take seconds to start a new script. If the limit hit
    // before the script got as far as hanging, try again with a longer one.
    let mut limits = [1, 5, 20, 60].into_iter();
    let (secs, r) = loop {
        let secs = limits
            .next()
            .expect("the script never got as far as hanging");
        std::fs::write(store.join("unused"), vec![7u8; 64 * 1024]).unwrap();
        ex.command_timeout = Duration::from_secs(secs);
        let started = std::time::Instant::now();
        let r = ex.execute(&p, &mut |_, _, _| {}).unwrap().remove(0);
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "it was stopped, not waited for"
        );
        // Not a timeout: retrying can't help, let the checks below report it.
        if ready.exists() || !r.message.contains("was still running after") {
            break (secs, r);
        }
    };
    assert_eq!(r.outcome, Outcome::Failed);
    let stopped = format!("`hangclean clean` was still running after {secs}s and was stopped");
    for want in [
        stopped.as_str(),
        "last output: Removed 1 package",
        "run `hangclean clean` yourself",
    ] {
        assert!(r.message.contains(want), "{want:?} in {:?}", r.message);
    }
    assert!(
        r.freed_bytes > 0 && r.freed_bytes < planned,
        "counts only the file it removed: {} of {planned}",
        r.freed_bytes
    );
    assert!(store.join("used").exists());
}

/// `bun pm cache rm` exits 1("No package.json was found ... Run bun init")
/// unless its folder holds a package.json, wherever `lysosome` was started.
/// Commands run in a scratch folder, which bun gets a stub package.json in.
#[test]
fn commands_run_in_a_scratch_folder_and_bun_gets_a_project() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = base.join("cwd");
    let bun = bin.join("bun");
    std::fs::write(
        &bun,
        format!(
            "#!/bin/sh\npwd -P > '{}'\nif [ ! -f package.json ]; then\n  echo 'error: No package.json was found for directory' >&2\n  echo 'note: Run \"bun init\" to initialize a project' >&2\n  exit 1\nfi\necho \"Cleared 'bun install' cache\"\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut f = cache_cmd("bun-cache", Tier::Regenerable, 9);
    f.cleanup = Some(Cleanup::command(vec![
        "bun".into(),
        "pm".into(),
        "cache".into(),
        "rm".into(),
    ]));
    let p = plan(&[f], &Selection::default(), PlanOptions::default());
    let trash = DirTrash::new(base.join("t"));
    let mut ex = Executor::new(&trash, base.join("home"), None);
    ex.path_env = Some(bin.as_os_str().to_owned());
    let r = &ex.execute(&p, &mut |_, _, _| {}).unwrap()[0];
    assert_eq!(r.outcome, Outcome::Done, "{r:?}");
    assert_eq!(r.message, "Cleared 'bun install' cache");
    let ran_in = PathBuf::from(std::fs::read_to_string(&marker).unwrap().trim());
    assert_ne!(
        ran_in,
        std::env::current_dir().unwrap().canonicalize().unwrap(),
        "never in the caller's folder"
    );
    assert!(!ran_in.exists(), "the scratch folder is removed afterwards");
}

/// Moves a real folder to the real system Trash. Opt-in so CI and normal test
/// runs never litter anyone's Trash: `LYSOSOME_TEST_REAL_TRASH=1 cargo test
/// -p lysosome-core real_trash -- --nocapture`. Prints where the item went;
/// remove it from the Trash afterwards.
#[test]
fn real_trash_is_recoverable() {
    if std::env::var_os("LYSOSOME_TEST_REAL_TRASH").is_none_or(|v| v != "1") {
        eprintln!("skipped: set LYSOSOME_TEST_REAL_TRASH=1 to run");
        return;
    }
    let t = tempfile::tempdir().unwrap();
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("lysosome-trash-test-{stamp}");
    let dir = t.path().join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("payload.txt"), b"recover me").unwrap();
    let dest = SystemTrash.trash(&dir).expect("trash");
    assert!(!dir.exists());
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
        vec![home.join(".Trash").join(&name)]
    } else {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share")
            });
        vec![data.join("Trash/files").join(&name)]
    };
    let found = candidates.iter().find(|c| c.join("payload.txt").exists());
    eprintln!("trashed to {dest}; found at {found:?}");
    let found = found.expect("item is in the Trash");
    assert_eq!(
        std::fs::read(found.join("payload.txt")).unwrap(),
        b"recover me"
    );
}

#[test]
fn docker_pseudo_paths_are_commands_and_never_trash_targets() {
    let mut img = cache_cmd("docker-image", Tier::Regenerable, 5);
    img.category = Category::Containers;
    img.path = PathBuf::from("docker://image/sha256:1111");
    img.cleanup = Some(Cleanup::command(vec![
        "docker".into(),
        "image".into(),
        "rm".into(),
        "web:1.0".into(),
    ]));
    let mut bogus = img.clone();
    bogus.id = "docker-image:bogus".into();
    bogus.cleanup = Some(Cleanup::trash(vec!["docker://image/sha256:1111".into()]));
    let mut pnpm = cache_cmd("pnpm-store", Tier::Regenerable, 7);
    pnpm.details = json!({"name": "pnpm store", "size_is_upper_bound": true});
    let p = plan(
        &[img, bogus, pnpm],
        &Selection::default(),
        PlanOptions::default(),
    );
    assert_eq!(p.items.len(), 2, "{:?}", p.items);
    let docker = p.items.iter().find(|i| i.kind == "docker-image").unwrap();
    assert_eq!(docker.action, ActionKind::Command);
    assert_eq!(
        docker.guard,
        Guard::Command {
            existing_path: None,
            fallback: None,
        }
    );
    assert_eq!(p.excluded.nothing_to_do.items, 1);
    assert!(
        p.items
            .iter()
            .find(|i| i.kind == "pnpm-store")
            .unwrap()
            .size_is_upper_bound
    );
}

#[test]
fn nested_items_survive_until_the_pick_when_asked() {
    let outer = cache_trash(Path::new("/h/.cache/big"), 100);
    let inner = cache_trash(Path::new("/h/.cache/big/small"), 10);
    let findings = vec![outer, inner];
    let sel = Selection::default();
    let opts = PlanOptions {
        keep_nested: true,
        ..PlanOptions::default()
    };
    assert_eq!(plan(&findings, &sel, PlanOptions::default()).items.len(), 1);
    let p = plan(&findings, &sel, opts);
    assert_eq!(p.items.len(), 2);
    let big = p
        .items
        .iter()
        .position(|i| i.path.ends_with("big"))
        .unwrap();
    let small = 1 - big;
    // Both picked: the nested one is dropped (acted on once).
    let both = p.subset(&[0, 1].into_iter().collect(), &sel.tiers);
    assert_eq!(both.items.len(), 1);
    assert!(both.items[0].path.ends_with("big"));
    assert!(
        both.excluded.deselected.is_zero(),
        "swallowed, not left out"
    );
    // Only the small one: it stays.
    let s = p.subset(&[small].into_iter().collect(), &sel.tiers);
    assert_eq!(s.items.len(), 1);
    assert!(s.items[0].path.ends_with("small"));
    assert_eq!(
        s.excluded.deselected,
        Count {
            items: 1,
            bytes: 100
        }
    );
    // Left out and outside --tier: counted as a tier exclusion (keeps the hint).
    let s = p.subset(&BTreeSet::new(), &BTreeSet::new());
    assert_eq!(s.excluded.tier.items, p.excluded.tier.items + 2);
    let _ = big;
}

#[test]
fn subset_only_narrows_and_keeps_order_and_totals() {
    let findings = vec![
        cache_cmd("npm", Tier::Regenerable, 300),
        cache_cmd("brew", Tier::Regenerable, 200),
        cache_cmd("pip", Tier::Regenerable, 100),
    ];
    let p = plan(&findings, &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 3);
    let ids = |p: &Plan| p.items.iter().map(|i| i.kind.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&p), ["npm", "brew", "pip"]);

    let s = p.subset(
        &[2, 0, 99].into_iter().collect(),
        &Selection::default().tiers,
    );
    assert_eq!(ids(&s), ["npm", "pip"], "plan order, unknown index ignored");
    assert_eq!(s.total_bytes, 400);
    assert_eq!(
        s.excluded.deselected,
        Count {
            items: 1,
            bytes: 200
        }
    );
    assert_eq!(s.excluded.tier, p.excluded.tier);
    assert_eq!(s.permanent, p.permanent);
    // Guards travel with the items (execution re-checks them).
    assert_eq!(s.items[1].guard, p.items[2].guard);

    let none = p.subset(&BTreeSet::new(), &Selection::default().tiers);
    assert!(none.items.is_empty());
    assert_eq!(none.total_bytes, 0);
}

#[test]
fn held_for_review_lists_review_items_in_scope() {
    let findings = vec![
        worktree(
            "/c/wt-review",
            Status::Review,
            &[("/c/wt-review/node_modules", 10)],
        ),
        worktree("/c/wt-ok", Status::Removable, &[]),
        worktree("/c/wt-orphan", Status::Orphan, &[]),
        finding(
            "archives:/x/Archives",
            Category::Xcode,
            Status::Removable,
            Tier::Review,
            50,
        ),
        finding(
            "volume:/v",
            Category::Containers,
            Status::Review,
            Tier::Review,
            70,
        ),
        finding(
            "npm:/n",
            Category::PackageCaches,
            Status::Active,
            Tier::Review,
            70,
        ),
    ];
    let ids = |v: Vec<&Finding>| v.iter().map(|f| f.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(held_for_review(
            &findings,
            &Selection::default(),
            SystemTime::now()
        )),
        ["worktree:/c/wt-review", "archives:/x/Archives", "volume:/v"]
    );
    let only_wt = Selection {
        scopes: [Scope::Worktrees].into_iter().collect(),
        ..Selection::default()
    };
    assert_eq!(
        ids(held_for_review(&findings, &only_wt, SystemTime::now())),
        ["worktree:/c/wt-review"]
    );
    // --only and --older-than narrow them like planned items.
    let only_vol = Selection {
        only: vec!["volume*".into()],
        ..Selection::default()
    };
    assert_eq!(
        ids(held_for_review(&findings, &only_vol, SystemTime::now())),
        ["volume:/v"]
    );
    let old = Selection {
        older_than_days: Some(90),
        ..Selection::default()
    };
    assert_eq!(
        ids(held_for_review(&findings, &old, SystemTime::now())),
        ["worktree:/c/wt-review"],
        "only the worktree has a known age (100 days)"
    );
    // Stripping artifacts plans the REVIEW worktree's folders instead.
    let strip = Selection {
        strip_artifacts: true,
        ..only_wt
    };
    assert!(held_for_review(&findings, &strip, SystemTime::now()).is_empty());
}

/// Homebrew prints `Error: …` for an untrusted tap and still exits 0. That
/// is a failure, with a fix hint, never "done".
#[test]
fn exit_zero_with_an_error_line_is_a_failure() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let bin = base.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let brew = bin.join("brew");
    std::fs::write(
        &brew,
        "#!/bin/sh\necho '==> Pruning'\necho 'Error: Refusing to load the untrusted tap example/tap.' >&2\necho 'Run `brew trust example/tap` to trust it.' >&2\nexit 0\n",
    )
    .unwrap();
    let quiet = bin.join("quietclean");
    std::fs::write(&quiet, "#!/bin/sh\necho 'removed 3 files, no errors'\n").unwrap();
    for f in [&brew, &quiet] {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut b = cache_cmd("homebrew-cache", Tier::Regenerable, 9);
    b.cleanup = Some(Cleanup::command(vec![
        "brew".into(),
        "cleanup".into(),
        "-s".into(),
    ]));
    let q = cache_cmd("quietclean", Tier::Regenerable, 9);
    let p = plan(&[b, q], &Selection::default(), PlanOptions::default());
    let trash = DirTrash::new(base.join("t"));
    let mut ex = Executor::new(&trash, base.join("home"), None);
    ex.path_env = Some(bin.as_os_str().to_owned());
    let results = ex.execute(&p, &mut |_, _, _| {}).unwrap();
    let get = |kind: &str| {
        let i = p.items.iter().position(|i| i.kind == kind).unwrap();
        results[i].clone()
    };
    let r = get("homebrew-cache");
    assert_eq!(r.outcome, Outcome::Failed, "{r:?}");
    assert!(
        r.message.contains("Error: Refusing to load"),
        "{}",
        r.message
    );
    assert!(r.message.contains("brew trust"), "fix hint: {}", r.message);
    assert_eq!(r.freed_bytes, 0);
    let q = get("quietclean");
    assert_eq!(q.outcome, Outcome::Done, "`no errors` is not an error line");
}

/// A cache whose tool is gone is moved to the Trash, when the finding
/// allows it; others are still skipped.
#[test]
fn missing_tool_falls_back_to_trashing_the_cache_folder() {
    let t = tempfile::tempdir().unwrap();
    let base = t.path().canonicalize().unwrap();
    let home = base.join("home");
    let yarn_dir = home.join("Library/Caches/Yarn");
    let pnpm_dir = home.join("Library/pnpm/store");
    for d in [&yarn_dir, &pnpm_dir] {
        std::fs::create_dir_all(d.join("v6")).unwrap();
        std::fs::write(d.join("v6/pkg.tgz"), vec![7u8; 8192]).unwrap();
    }
    let mut y = cache_cmd("yarn-cache", Tier::Regenerable, 8192);
    y.id = format!("yarn-cache:{}", yarn_dir.display());
    y.path = yarn_dir.clone();
    y.details = json!({"name": "Yarn cache", "trash_fallback": true});
    y.cleanup = Some(Cleanup::command(vec![
        "yarn".into(),
        "cache".into(),
        "clean".into(),
    ]));
    let mut pn = cache_cmd("pnpm-store", Tier::Regenerable, 8192);
    pn.id = format!("pnpm-store:{}", pnpm_dir.display());
    pn.path = pnpm_dir.clone();
    pn.cleanup = Some(Cleanup::command(vec![
        "pnpm".into(),
        "store".into(),
        "prune".into(),
    ]));
    let p = plan(&[y, pn], &Selection::default(), PlanOptions::default());
    assert_eq!(p.items.len(), 2);
    let trash = FakeTrash {
        inner: DirTrash::new(base.join("t")),
        seen: Mutex::new(Vec::new()),
    };
    let mut ex = Executor::new(&trash, home.clone(), None);
    ex.path_env = Some(base.join("empty-bin").into_os_string());
    let results = ex.execute(&p, &mut |_, _, _| {}).unwrap();
    let get = |kind: &str| {
        let i = p.items.iter().position(|i| i.kind == kind).unwrap();
        results[i].clone()
    };
    let y = get("yarn-cache");
    assert_eq!(y.outcome, Outcome::Done, "{y:?}");
    assert!(y.message.contains("`yarn` is not on PATH"), "{}", y.message);
    assert!(y.freed_bytes > 0);
    assert_eq!(y.trashed_bytes, y.freed_bytes);
    assert!(!yarn_dir.exists());
    assert_eq!(*trash.seen.lock().unwrap(), vec![yarn_dir]);
    let pn = get("pnpm-store");
    assert_eq!(pn.outcome, Outcome::Skipped);
    assert!(pnpm_dir.exists(), "no fallback without trash_fallback");
}

#[test]
fn reclaimable_defaults_to_the_size_and_upper_bounds_say_so() {
    let mut pnpm = cache_cmd("pnpm-store", Tier::Regenerable, 70);
    pnpm.details = json!({"name": "pnpm store", "size_is_upper_bound": true});
    let npm = cache_cmd("npm-cache", Tier::Regenerable, 30);
    let mut p = plan(&[pnpm, npm], &Selection::default(), PlanOptions::default());
    assert_eq!(p.total_bytes, 100);
    assert_eq!(p.reclaimable_bytes, 100);
    assert!(p.reclaimable_is_upper_bound());
    let i = p.items.iter_mut().find(|i| i.kind == "pnpm-store").unwrap();
    assert_eq!(i.reclaim, Reclaim::UpperBound);
    i.reclaimable_bytes = 5;
    i.reclaim = Reclaim::Measured;
    p.retotal();
    assert_eq!(p.reclaimable_bytes, 35);
    assert_eq!(p.total_bytes, 100, "the scan's size stays");
    assert!(!p.reclaimable_is_upper_bound());
    let v = serde_json::to_value(&p.items[0]).unwrap();
    assert_eq!(v["reclaim"], "measured");
    assert_eq!(v["reclaimable_bytes"], 5);
}

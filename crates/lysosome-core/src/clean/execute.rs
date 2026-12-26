//! Carry out a [`Plan`]: re-check, act, log. Items are handled one at a time,
//! in plan order; a failure is recorded and the next item still runs.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use super::log::ActionLog;
use super::process::{self, Proc};
use super::recheck::{self, Ctx};
use super::{worktree_remove_argv, ActionKind, Guard, Plan, PlanItem};
use crate::git::{Git, REPO_ENV_VARS};
use crate::model::Status;
use crate::projects::OwnMtimes;
use crate::sessions::LiveSessions;
use crate::worktree::discover;
use crate::worktree::gh::{self, Gh};
use crate::worktree::NestedWorktree;

/// Message (prefix) of items not acted on because of an interrupt.
pub const INTERRUPTED: &str = "not attempted: interrupted";

/// Default limit for one cleanup command (`docker builder prune` can be slow).
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Moves things somewhere they can be recovered from.
pub trait Trasher: Send + Sync {
    /// Move `path` (a file or folder, never followed if a symlink) out of the
    /// way, recoverably. Returns where it went, for the log.
    fn trash(&self, path: &Path) -> Result<String, String>;

    /// Like [`Trasher::trash`], and also returns the item's new path inside
    /// the Trash when the platform reports it (so it can be put back).
    fn trash_to(&self, path: &Path) -> Result<(String, Option<PathBuf>), String> {
        self.trash(path).map(|d| (d, None))
    }
}

/// The system Trash: the macOS Trash (via `NSFileManager`, no Finder
/// automation prompt) or the freedesktop.org trash on Linux.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemTrash;

impl Trasher for SystemTrash {
    fn trash(&self, path: &Path) -> Result<String, String> {
        self.trash_to(path).map(|(d, _)| d)
    }

    fn trash_to(&self, path: &Path) -> Result<(String, Option<PathBuf>), String> {
        #[cfg(target_os = "macos")]
        if let Some(s) = path.to_str() {
            return macos_trash(s).map(|loc| ("Trash".into(), loc));
        }
        #[allow(unused_mut)]
        let mut ctx = trash::TrashContext::default();
        #[cfg(target_os = "macos")]
        {
            use trash::macos::{DeleteMethod, TrashContextExtMacos};
            ctx.set_delete_method(DeleteMethod::NsFileManager);
        }
        ctx.delete(path)
            .map_err(|e| format!("could not move to the Trash: {e}"))?;
        Ok(("Trash".into(), freedesktop_location(path)))
    }
}

/// `NSFileManager trashItemAtURL:resultingItemURL:`, keeping the resulting
/// URL (the `trash` crate drops it). `path` is absolute.
#[cfg(target_os = "macos")]
fn macos_trash(path: &str) -> Result<Option<PathBuf>, String> {
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    let mut out: Option<Retained<NSURL>> = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut out))
        .map_err(|e| format!("could not move to the Trash: {}", e.localizedDescription()))?;
    Ok(out
        .and_then(|u| u.path())
        .map(|p| PathBuf::from(p.to_string())))
}

/// Where the freedesktop trash put `original`: the newest trash entry whose
/// original path it is (`<trash>/files/<name>`, next to `info/<name>.trashinfo`).
#[cfg(all(unix, not(target_os = "macos")))]
fn freedesktop_location(original: &Path) -> Option<PathBuf> {
    // The trash records the canonical parent (symlinks resolved), so match
    // on that: `/home -> /var/home` must still find the entry.
    let parent = original.parent()?;
    let canonical = fs::canonicalize(parent)
        .unwrap_or_else(|_| parent.to_path_buf())
        .join(original.file_name()?);
    let items = trash::os_limited::list().ok()?;
    let item = items
        .into_iter()
        .filter(|i| {
            let p = i.original_path();
            p == canonical || p == original
        })
        .max_by_key(|i| i.time_deleted)?;
    let info = PathBuf::from(&item.id);
    let name = info.file_stem()?.to_owned();
    let loc = info.parent()?.parent()?.join("files").join(name);
    fs::symlink_metadata(&loc).is_ok().then_some(loc)
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn freedesktop_location(_original: &Path) -> Option<PathBuf> {
    None
}

/// "Trash" into a folder of your choice (a rename, so it only works within
/// one filesystem). Used by tests and by `LYSOSOME_TRASH_DIR`.
#[derive(Debug, Clone)]
pub struct DirTrash {
    dir: PathBuf,
}

impl DirTrash {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        DirTrash { dir: dir.into() }
    }
}

impl Trasher for DirTrash {
    fn trash(&self, path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".into());
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mut dest = self.dir.join(&name);
        let mut n = 0;
        while fs::symlink_metadata(&dest).is_ok() {
            n += 1;
            dest = self.dir.join(format!("{name}.{stamp}.{n}"));
        }
        fs::rename(path, &dest)
            .map_err(|e| format!("could not move to {}: {e}", dest.display()))?;
        Ok(dest.to_string_lossy().into_owned())
    }

    fn trash_to(&self, path: &Path) -> Result<(String, Option<PathBuf>), String> {
        self.trash(path)
            .map(|d| (d.clone(), Some(PathBuf::from(d))))
    }
}

/// Delete `path` for good. Never follows symlinks (a symlink target is
/// refused; links inside a folder are unlinked, not followed) and never
/// touches another filesystem: the target must not be a mount point and
/// nothing may be mounted inside it. Folders are removed with std's
/// `remove_dir_all`, which walks with `openat`/`O_NOFOLLOW`, so a folder
/// swapped for a symlink mid-delete is not followed.
pub fn delete_permanently(path: &Path) -> Result<(), String> {
    delete_checked(path, false)
}

/// `inspected`: the caller just ran [`recheck::inspect_tree`] on `path`.
fn delete_checked(path: &Path, inspected: bool) -> Result<(), String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if m.file_type().is_symlink() {
        return Err("refusing to delete a symlink target".into());
    }
    if m.is_dir() {
        if !inspected {
            recheck::inspect_tree(path, false)?;
        }
        fs::remove_dir_all(path).map_err(|e| format!("could not delete: {e}"))
    } else {
        fs::remove_file(path).map_err(|e| format!("could not delete: {e}"))
    }
}

/// What happened to one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Removed (or the command succeeded).
    Done,
    /// Not touched: something changed since the scan, or it's already gone.
    Skipped,
    /// Tried and failed (the command failed, the Trash refused...).
    Failed,
}

/// Result of acting on one [`PlanItem`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemResult {
    pub outcome: Outcome,
    /// Bytes removed from where they were (measured right before acting
    /// where possible). Includes [`ItemResult::trashed_bytes`]: moving to the
    /// Trash takes an item out of the way but frees no disk space until the
    /// Trash is emptied.
    pub freed_bytes: u64,
    /// The part of `freed_bytes` that went to the Trash (or the
    /// `LYSOSOME_TRASH_DIR` folder) and so still takes up disk space.
    /// `freed_bytes - trashed_bytes` is free right now.
    pub trashed_bytes: u64,
    /// Where it went: `Trash`, a trash folder path, `deleted permanently`,
    /// `git worktree remove`, `command`.
    pub destination: Option<String>,
    /// Why it was skipped, why it failed, or a short summary of what happened.
    pub message: String,
    /// Every entry moved to the Trash for this item, with its new location
    /// inside the Trash when known, so it can be put back.
    pub trashed: Vec<Trashed>,
}

/// One entry moved to the Trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trashed {
    /// Where it was.
    pub original: PathBuf,
    /// Where it is now, inside the Trash (`null` when the platform doesn't say).
    pub location: Option<PathBuf>,
}

impl ItemResult {
    fn skip(reason: impl Into<String>) -> Self {
        ItemResult {
            outcome: Outcome::Skipped,
            freed_bytes: 0,
            trashed_bytes: 0,
            destination: None,
            message: reason.into(),
            trashed: Vec::new(),
        }
    }

    fn fail(dest: Option<String>, msg: impl Into<String>) -> Self {
        ItemResult {
            outcome: Outcome::Failed,
            freed_bytes: 0,
            trashed_bytes: 0,
            destination: dest,
            message: msg.into(),
            trashed: Vec::new(),
        }
    }

    fn with_trashed(mut self, trashed: Vec<Trashed>) -> Self {
        self.trashed = trashed;
        self
    }

    fn done(freed: u64, dest: impl Into<String>, msg: impl Into<String>) -> Self {
        ItemResult {
            outcome: Outcome::Done,
            freed_bytes: freed,
            trashed_bytes: 0,
            destination: Some(dest.into()),
            message: msg.into(),
            trashed: Vec::new(),
        }
    }
}

/// Executes plans.
pub struct Executor<'a> {
    pub trasher: &'a dyn Trasher,
    /// The user's home folder: never a target, nor anything above it.
    pub home: PathBuf,
    /// Idle days for the worktree / project re-checks (same as the scan).
    pub dormant_after_days: u64,
    pub command_timeout: Duration,
    pub git_timeout: Duration,
    /// `PATH` used to find cleanup commands.
    pub path_env: Option<OsString>,
    /// Extra environment for git processes (tests isolate config).
    pub git_env: Vec<(OsString, OsString)>,
    /// An `attempt` entry is appended before acting on each item and its
    /// outcome after. If a write fails, that item and every remaining one are
    /// reported `failed` (the remaining ones are not attempted).
    pub log: Option<&'a ActionLog>,
    /// Set (e.g. by a Ctrl-C handler) to stop after the current item; the
    /// remaining items are reported `skipped: not attempted: interrupted`.
    pub stop: Option<&'a AtomicBool>,
    /// `gh` to re-verify worktrees planned because their PR was
    /// squash-merged. `None` (the default): such worktrees are skipped.
    pub gh: Option<Gh>,
    /// Folders where agent sessions are recorded, read again before each
    /// worktree or project item: one running in it keeps it. Defaults to
    /// [`LiveSessions::default_dirs`] of `home`.
    pub session_dirs: Vec<PathBuf>,
}

impl<'a> Executor<'a> {
    pub fn new(trasher: &'a dyn Trasher, home: PathBuf, log: Option<&'a ActionLog>) -> Self {
        Executor {
            trasher,
            session_dirs: LiveSessions::default_dirs(&home),
            home,
            dormant_after_days: crate::worktree::DEFAULT_DORMANT_DAYS,
            command_timeout: DEFAULT_COMMAND_TIMEOUT,
            git_timeout: Duration::from_secs(10 * 60),
            path_env: std::env::var_os("PATH"),
            git_env: Vec::new(),
            log,
            stop: None,
            gh: None,
        }
    }

    /// Re-check and act on every item of `plan`, in order. `on_item` is called
    /// after each one (for progress). Returns one result per item.
    pub fn execute(
        &self,
        plan: &Plan,
        on_item: &mut dyn FnMut(usize, &PlanItem, &ItemResult),
    ) -> crate::Result<Vec<ItemResult>> {
        // Cleaning caches doesn't need git; git-backed items are skipped
        // (never acted on unchecked) if it can't be run.
        let git = Git::new(crate::git::DEFAULT_TIMEOUT, Some(2))
            .ok()
            .map(|mut g| {
                for (k, v) in &self.git_env {
                    g = g.with_env(k.clone(), v.clone());
                }
                g
            });
        let own = RefCell::new(OwnMtimes::new());
        let mut results = Vec::with_capacity(plan.items.len());
        let mut log_broken: Option<String> = None;
        for (i, item) in plan.items.iter().enumerate() {
            let interrupted = self.stop.is_some_and(|s| s.load(Ordering::SeqCst));
            let started = match (&log_broken, self.log) {
                (None, Some(log)) if !interrupted => log.record_attempt(item).err(),
                _ => None,
            };
            if let Some(e) = started {
                log_broken = Some(e.to_string());
            }
            let r = match &log_broken {
                Some(e) => ItemResult::fail(
                    None,
                    format!("not attempted: the action log could not be written ({e})"),
                ),
                None if interrupted => {
                    let r = ItemResult::skip(INTERRUPTED);
                    if let Some(log) = self.log {
                        let _ = log.record(item, &r);
                    }
                    r
                }
                None => {
                    let ctx = Ctx {
                        own: &own,
                        git: git.as_ref(),
                        home: &self.home,
                        dormant_after_days: self.dormant_after_days,
                        now: SystemTime::now(),
                        path_env: self.path_env.as_ref(),
                        gh: self.gh.as_ref(),
                        session_dirs: &self.session_dirs,
                    };
                    let mut r = self.one(&ctx, item, plan.permanent);
                    // Ctrl-C can kill a re-check's git process; a skip then
                    // says nothing about the item itself.
                    if r.outcome == Outcome::Skipped
                        && r.message != INTERRUPTED
                        && self.stop.is_some_and(|s| s.load(Ordering::SeqCst))
                    {
                        r.message = format!("{INTERRUPTED} (during the re-check: {})", r.message);
                    }
                    if let Some(log) = self.log {
                        if let Err(e) = log.record(item, &r) {
                            // Whatever happened to this item is unrecorded:
                            // report it as a failure and stop acting.
                            r.message = format!(
                                "{} — but the action log could not be written ({e})",
                                if r.message.is_empty() {
                                    "done"
                                } else {
                                    &r.message
                                }
                            );
                            r.outcome = Outcome::Failed;
                            log_broken = Some(e.to_string());
                        }
                    }
                    r
                }
            };
            on_item(i, item, &r);
            results.push(r);
        }
        Ok(results)
    }

    fn one(&self, ctx: &Ctx<'_>, item: &PlanItem, permanent: bool) -> ItemResult {
        match self.try_one(ctx, item, permanent) {
            Ok(r) => r,
            Err(reason) => ItemResult::skip(reason),
        }
    }

    /// `Err` = skip with that reason.
    fn try_one(
        &self,
        ctx: &Ctx<'_>,
        item: &PlanItem,
        permanent: bool,
    ) -> Result<ItemResult, String> {
        let path = &item.path;
        match &item.guard {
            Guard::Worktree {
                main_repo,
                gitdir,
                squash_pr,
                nested,
            } => {
                if item.action != ActionKind::WorktreeRemove {
                    return Err("internal: unexpected action for a worktree".into());
                }
                recheck::protected(path, ctx.home)?;
                // GitHub vouched for it at scan time: it must again.
                let ask = squash_pr.is_some() || item.reason.starts_with(gh::PUSHED_NO_OPEN_PR);
                let now = recheck::worktree(ctx, path, gitdir, ask)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                if now.status != Status::Removable {
                    // GitHub couldn't be asked: nothing is known to have changed.
                    return Err(now
                        .unverified
                        .unwrap_or_else(|| changed(now.status, &now.reason)));
                }
                // A gh lookup can take seconds; honor a Ctrl-C that came in
                // meanwhile rather than acting on this item.
                if self.stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
                    return Err(INTERRUPTED.into());
                }
                if !now
                    .main_repo
                    .as_deref()
                    .is_some_and(|m| discover::same_path(m, main_repo))
                {
                    return Err("changed since scan: it belongs to a different repository".into());
                }
                if nested.is_empty() {
                    return self.remove_worktree(ctx, main_repo, path, item.size_bytes, permanent);
                }
                self.remove_with_nested(ctx, main_repo, path, nested, permanent)
            }
            Guard::WorktreeArtifact { worktree, gitdir } => {
                recheck::protected(path, ctx.home)?;
                if !path.starts_with(worktree) || path == worktree {
                    return Err("not inside its worktree".into());
                }
                // REVIEW is fine here, so GitHub's answer can't matter.
                let now = recheck::worktree(ctx, worktree, gitdir, false)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                match now.status {
                    Status::Removable | Status::Review => {}
                    // Same rule as planning (`strippable_worktree`).
                    Status::Active
                        if !now.live
                            && now.idle_days.is_some_and(|d| {
                                u64::try_from(d)
                                    .is_ok_and(|d| d >= super::STRIP_ACTIVE_MIN_IDLE_DAYS)
                            }) => {}
                    Status::Active if !now.live => {
                        return Err("changed since scan: the worktree was used recently".into());
                    }
                    s => return Err(changed(s, &now.reason)),
                }
                recheck::real_target(path, true, None)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                recheck::no_repo_between(worktree, path)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                recheck::still_ignored(ctx, worktree, path)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                let size = self.checked_size(path)?;
                Ok(self.dispose(ctx, item.action, &[(path.clone(), size)]))
            }
            Guard::RepoArtifact { project } => {
                recheck::protected(path, ctx.home)?;
                if !path.starts_with(project) || path == project {
                    return Err("not inside its project".into());
                }
                if !fs::symlink_metadata(project.join(".git")).is_ok_and(|m| m.is_dir()) {
                    return Err(
                        "changed since scan: the project is no longer a git repository".into(),
                    );
                }
                recheck::real_target(path, true, None)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                recheck::no_repo_between(project, path)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                recheck::still_ignored(ctx, project, path)
                    .map_err(|e| format!("changed since scan: {e}"))?;
                let (status, reason) = recheck::repo_status(ctx, project)?;
                if status != Status::Removable {
                    return Err(match status {
                        Status::Active => {
                            "changed since scan: the project was used recently".into()
                        }
                        s => changed(s, &reason),
                    });
                }
                let size = self.checked_size(path)?;
                Ok(self.dispose(ctx, item.action, &[(path.clone(), size)]))
            }
            Guard::Paths { parents } => {
                let mut todo = Vec::new();
                for (p, parent) in item.paths.iter().zip(parents) {
                    recheck::protected(p, ctx.home)?;
                    let Some(parent) = parent else {
                        return Err("could not verify its folder when planning".into());
                    };
                    match recheck::real_target(p, false, Some(parent)) {
                        Ok(()) => {}
                        Err(e) if e == recheck::GONE => continue,
                        Err(e) => return Err(format!("changed since scan: {e}")),
                    }
                    let size = if fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()) {
                        recheck::inspect_tree(p, false)
                            .map_err(|e| format!("changed since scan: {e}"))?
                    } else {
                        crate::size::allocated_size(p)
                    };
                    todo.push((p.clone(), size));
                }
                if todo.is_empty() {
                    return Err("already gone".into());
                }
                Ok(self.dispose(ctx, item.action, &todo))
            }
            Guard::Command {
                existing_path,
                fallback,
            } => {
                if item.action != ActionKind::Command || item.command.is_empty() {
                    return Err("internal: unexpected action for a command".into());
                }
                if let Some(p) = existing_path {
                    if fs::symlink_metadata(p).is_err() {
                        return Err("already gone".into());
                    }
                }
                let program = match (recheck::program(ctx, &item.command[0]), fallback) {
                    (Ok(p), _) => p,
                    (Err(missing), Some(fb)) => {
                        let Some(p) = existing_path else {
                            return Err(missing);
                        };
                        return self.fallback_dispose(ctx, p, fb, &item.command[0]);
                    }
                    (Err(missing), None) => return Err(missing),
                };
                Ok(self.run_command(
                    &program,
                    &item.command,
                    existing_path.as_deref(),
                    item.size_bytes,
                ))
            }
        }
    }

    /// The cache's tool is gone: trash (or, with `--permanent`, delete) the
    /// cache folder itself, with the same re-checks as any planned path.
    fn fallback_dispose(
        &self,
        ctx: &Ctx<'_>,
        path: &Path,
        fb: &super::Fallback,
        program: &str,
    ) -> Result<ItemResult, String> {
        recheck::protected(path, ctx.home)?;
        match recheck::real_target(path, true, Some(&fb.parent)) {
            Ok(()) => {}
            Err(e) if e == recheck::GONE => return Err("already gone".into()),
            Err(e) => return Err(format!("changed since scan: {e}")),
        }
        let size =
            recheck::inspect_tree(path, false).map_err(|e| format!("changed since scan: {e}"))?;
        let mut r = self.dispose(ctx, fb.action, &[(path.to_path_buf(), size)]);
        if r.outcome == Outcome::Done {
            r.message = format!(
                "`{program}` is not on PATH, so the cache folder was {} instead",
                if fb.action == ActionKind::Delete {
                    "deleted permanently"
                } else {
                    "moved to the Trash"
                }
            );
        }
        Ok(r)
    }

    /// Size right before acting; refuses folders that now hold a `.git`.
    fn checked_size(&self, path: &Path) -> Result<u64, String> {
        recheck::inspect_tree(path, true).map_err(|e| format!("changed since scan: {e}"))
    }

    fn dispose(&self, ctx: &Ctx<'_>, action: ActionKind, targets: &[(PathBuf, u64)]) -> ItemResult {
        for (p, _) in targets {
            note_own(ctx, p);
        }
        let mut freed = 0;
        let mut dests = Vec::new();
        let mut errors = Vec::new();
        let mut trashed = Vec::new();
        for (p, size) in targets {
            let r = match action {
                ActionKind::Trash => self.trasher.trash_to(p).map(|(d, location)| {
                    trashed.push(Trashed {
                        original: p.clone(),
                        location,
                    });
                    d
                }),
                // Every folder reaching here was inspect_tree'd moments ago.
                ActionKind::Delete => {
                    delete_checked(p, true).map(|()| "deleted permanently".into())
                }
                _ => Err("internal: not a trash or delete action".into()),
            };
            match r {
                Ok(d) => {
                    freed += size;
                    if !dests.contains(&d) {
                        dests.push(d);
                    }
                }
                Err(e) => errors.push(format!("{}: {e}", p.display())),
            }
        }
        let dest = (!dests.is_empty()).then(|| dests.join(", "));
        // Still on disk until the Trash is emptied.
        let trashed_bytes = if action == ActionKind::Trash {
            freed
        } else {
            0
        };
        if errors.is_empty() {
            let msg = match action {
                ActionKind::Delete => "deleted permanently".to_string(),
                _ => "moved to the Trash".to_string(),
            };
            let mut r = ItemResult::done(freed, dest.unwrap_or_default(), msg);
            r.trashed = trashed;
            r.trashed_bytes = trashed_bytes;
            r
        } else {
            let mut r = ItemResult::fail(dest, errors.join("; "));
            r.freed_bytes = freed;
            r.trashed = trashed;
            r.trashed_bytes = trashed_bytes;
            r
        }
    }

    fn git_env(&self) -> Vec<(OsString, OsString)> {
        let mut env = vec![("GIT_TERMINAL_PROMPT".into(), "0".into())];
        env.extend(self.git_env.iter().cloned());
        env
    }

    /// Ignored files that `git worktree remove` would delete for good and that
    /// aren't regenerable build output (`.env`, local databases, editor
    /// settings...). Artifact folders are left to git.
    fn precious_ignored(&self, ctx: &Ctx<'_>, path: &Path) -> Result<Vec<PathBuf>, String> {
        let git = ctx
            .git
            .ok_or("git could not be run, so it can't be re-checked")?;
        let out = git.run(
            path,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--ignored",
                "--untracked-files=normal",
            ],
        );
        if !out.success {
            return Err("could not list its ignored files".into());
        }
        let mut keep = Vec::new();
        for e in out.stdout.split(|b| *b == 0).filter(|e| e.len() > 3) {
            if !e.starts_with(b"!! ") {
                continue;
            }
            let rel = &e[3..];
            let rel = rel.strip_suffix(b"/").unwrap_or(rel);
            use std::os::unix::ffi::OsStrExt;
            let abs = path.join(std::ffi::OsStr::from_bytes(rel));
            let is_dir = fs::symlink_metadata(&abs).is_ok_and(|m| m.is_dir());
            let artifact = abs
                .file_name()
                .is_some_and(crate::artifacts::is_artifact_dir);
            if !(artifact && is_dir) && abs.starts_with(path) && abs != path {
                keep.push(abs);
            }
        }
        Ok(keep)
    }

    /// A worktree holding other linked worktrees (a multi-repo workspace):
    /// every nested one is re-checked like a worktree of its own, the outer
    /// folder is inspected around them, then the nested ones are removed
    /// through their own repositories (deepest first) and the outer one last.
    fn remove_with_nested(
        &self,
        ctx: &Ctx<'_>,
        main_repo: &Path,
        path: &Path,
        nested: &[NestedWorktree],
        permanent: bool,
    ) -> Result<ItemResult, String> {
        let rel = |p: &Path| p.strip_prefix(path).unwrap_or(p).display().to_string();
        for n in nested {
            if !n.path.starts_with(path) || n.path == path {
                return Err("internal: a nested worktree is not inside it".into());
            }
            recheck::protected(&n.path, ctx.home)?;
            let now = recheck::worktree(ctx, &n.path, &n.gitdir, true).map_err(|e| {
                format!(
                    "kept the worktree: nested worktree {} changed: {e}",
                    rel(&n.path)
                )
            })?;
            if now.status != Status::Removable {
                let why = now
                    .unverified
                    .unwrap_or_else(|| changed(now.status, &now.reason));
                return Err(format!(
                    "kept the worktree: nested worktree {}: {why}",
                    rel(&n.path)
                ));
            }
            if !now
                .main_repo
                .as_deref()
                .is_some_and(|m| discover::same_path(m, &n.main_repo))
            {
                return Err(format!(
                    "kept the worktree: nested worktree {} belongs to a different repository",
                    rel(&n.path)
                ));
            }
        }
        // Nothing else in the outer folder may be a checkout, a mount or
        // unreadable, before anything is removed.
        let skip: Vec<PathBuf> = nested.iter().map(|n| n.path.clone()).collect();
        recheck::inspect_worktree_except(path, &skip)
            .map_err(|e| format!("kept the worktree: {e}"))?;
        if self.stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
            return Err(INTERRUPTED.into());
        }
        let mut freed = 0u64;
        let mut trashed_bytes = 0u64;
        let mut trashed = Vec::new();
        let mut done = Vec::new();
        // Something already went: say what, and where rescued files are.
        let partial = |why: String, freed, trashed_bytes, trashed, done: &[String]| {
            let why = why.trim_start_matches("kept the worktree: ");
            let mut f = ItemResult::fail(
                Some("git worktree remove".into()),
                format!(
                    "kept the worktree: {why} (already removed: {})",
                    done.join(", ")
                ),
            );
            f.freed_bytes = freed;
            f.trashed_bytes = trashed_bytes;
            f.with_trashed(trashed)
        };
        for n in nested {
            // Already gone with a deeper one's removal? Nothing to do.
            if fs::symlink_metadata(&n.path).is_err() {
                continue;
            }
            let r = match self.remove_worktree(ctx, &n.main_repo, &n.path, 0, permanent) {
                Ok(r) => r,
                Err(e) if done.is_empty() => return Err(e),
                Err(e) => {
                    let why = format!(
                        "nested worktree {}: {}",
                        rel(&n.path),
                        e.trim_start_matches("kept the worktree: ")
                    );
                    return Ok(partial(why, freed, trashed_bytes, trashed, &done));
                }
            };
            freed += r.freed_bytes;
            trashed_bytes += r.trashed_bytes;
            trashed.extend(r.trashed);
            if r.outcome != Outcome::Done {
                let mut f = ItemResult::fail(
                    r.destination,
                    format!(
                        "kept the worktree: nested worktree {}: {}{}",
                        rel(&n.path),
                        r.message,
                        if done.is_empty() {
                            String::new()
                        } else {
                            format!(" (already removed: {})", done.join(", "))
                        }
                    ),
                );
                f.freed_bytes = freed;
                f.trashed_bytes = trashed_bytes;
                return Ok(f.with_trashed(trashed));
            }
            done.push(rel(&n.path));
        }
        let mut r = match self.remove_worktree(ctx, main_repo, path, 0, permanent) {
            Ok(r) => r,
            Err(e) if done.is_empty() => return Err(e),
            Err(e) => return Ok(partial(e, freed, trashed_bytes, trashed, &done)),
        };
        r.freed_bytes += freed;
        r.trashed_bytes += trashed_bytes;
        trashed.append(&mut r.trashed);
        r.trashed = trashed;
        r.message = format!(
            "{}; first removed {} nested {} through {} ({})",
            r.message,
            done.len(),
            if done.len() == 1 {
                "worktree"
            } else {
                "worktrees"
            },
            if done.len() == 1 {
                "its repository"
            } else {
                "their repositories"
            },
            done.join(", ")
        );
        Ok(r)
    }

    fn remove_worktree(
        &self,
        ctx: &Ctx<'_>,
        main_repo: &Path,
        path: &Path,
        size: u64,
        permanent: bool,
    ) -> Result<ItemResult, String> {
        let dest = Some("git worktree remove".to_string());
        // Pre-flight, before anything moves: git would delete everything in
        // the folder, so nothing in it may be a nested checkout (submodule,
        // clone inside an ignored folder), unreadable, or a mount.
        let total =
            recheck::inspect_worktree(path).map_err(|e| format!("kept the worktree: {e}"))?;
        note_own(ctx, path);
        // `git worktree remove` deletes ignored files outright. Move the ones
        // that aren't build output to the Trash first (unless --permanent).
        let mut rescued: Vec<PathBuf> = Vec::new();
        let mut trashed: Vec<Trashed> = Vec::new();
        let mut rescued_bytes = 0u64;
        let rescued_note = |r: &[PathBuf]| -> String {
            if r.is_empty() {
                return String::new();
            }
            let names: Vec<String> = r
                .iter()
                .take(5)
                .map(|p| p.strip_prefix(path).unwrap_or(p).display().to_string())
                .collect();
            format!(
                "; {} ignored {} already moved to the Trash ({}{})",
                r.len(),
                if r.len() == 1 {
                    "entry was"
                } else {
                    "entries were"
                },
                names.join(", "),
                if r.len() > 5 { ", …" } else { "" }
            )
        };
        if !permanent {
            for p in self.precious_ignored(ctx, path)? {
                let size = match fs::symlink_metadata(&p) {
                    Ok(m) if m.is_dir() => recheck::inspect_tree(&p, false).unwrap_or(0),
                    Ok(_) => crate::size::allocated_size(&p),
                    Err(_) => 0,
                };
                match self.trasher.trash_to(&p) {
                    Ok((_, location)) => {
                        trashed.push(Trashed {
                            original: p.clone(),
                            location,
                        });
                        rescued.push(p);
                        rescued_bytes += size;
                    }
                    Err(e) => {
                        let msg = format!(
                            "kept the worktree: could not move ignored {} to the Trash first: {e}{}",
                            p.display(),
                            rescued_note(&rescued)
                        );
                        return Ok(ItemResult::fail(dest, msg).with_trashed(trashed));
                    }
                }
            }
        }
        let env = self.git_env();
        let git = Path::new("git");
        let hardened = |rest: &[&str]| -> Vec<String> {
            let mut a: Vec<String> = vec![
                "--no-optional-locks".into(),
                "-c".into(),
                "core.fsmonitor=false".into(),
                "-c".into(),
                "core.hooksPath=/dev/null".into(),
                "-C".into(),
                main_repo.to_string_lossy().into_owned(),
            ];
            a.extend(rest.iter().map(|s| s.to_string()));
            a
        };
        let remove_args = {
            let mut a = hardened(&["worktree", "remove"]);
            a.push(path.to_string_lossy().into_owned());
            a
        };
        debug_assert_eq!(
            &remove_args[7..],
            &worktree_remove_argv(main_repo, path)[3..]
        );
        let out = process::run(&Proc {
            program: git,
            args: &remove_args,
            env: &env,
            env_remove: REPO_ENV_VARS,
            cwd: None,
            timeout: self.git_timeout,
        });
        let out = match out {
            Ok(o) => o,
            Err(e) => {
                return Ok(ItemResult::fail(
                    dest,
                    format!("could not run git: {e}{}", rescued_note(&rescued)),
                )
                .with_trashed(trashed))
            }
        };
        if !out.success {
            let why = if out.timed_out {
                "timed out".to_string()
            } else {
                out.summary()
            };
            return Ok(ItemResult::fail(
                dest,
                format!(
                    "git worktree remove failed: {why}{}",
                    rescued_note(&rescued)
                ),
            )
            .with_trashed(trashed.clone()));
        }
        if fs::symlink_metadata(path).is_ok() {
            return Ok(ItemResult::fail(
                dest,
                "git reported success but the folder is still there",
            )
            .with_trashed(trashed.clone()));
        }
        let pruned = process::run(&Proc {
            program: git,
            args: &hardened(&["worktree", "prune"]),
            env: &env,
            env_remove: REPO_ENV_VARS,
            cwd: None,
            timeout: self.git_timeout,
        })
        .is_ok_and(|o| o.success);
        let mut msg = if pruned {
            "removed with `git worktree remove` and pruned; the branch is kept".to_string()
        } else {
            "removed with `git worktree remove` (prune failed); the branch is kept".to_string()
        };
        if !rescued.is_empty() {
            write!(
                msg,
                "{}",
                rescued_note(&rescued).replace("already moved", "moved")
            )
            .ok();
        }
        let _ = size; // the scan's estimate; report what was measured now
        Ok(ItemResult::done(
            total.saturating_sub(rescued_bytes),
            "git worktree remove",
            msg,
        )
        .with_trashed(trashed))
    }

    fn run_command(
        &self,
        program: &Path,
        argv: &[String],
        path: Option<&Path>,
        planned: u64,
    ) -> ItemResult {
        let dest = Some("command".to_string());
        // Corepack may fetch the tool (cleaning is an explicit request) but
        // must never pin or edit the package.json in the current folder.
        let mut env: Vec<(OsString, OsString)> = crate::system::tools::COREPACK_NO_EDIT
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect();
        if argv[0] == "brew" {
            env.extend(super::measure::brew_env());
        }
        // Never in the user's current folder (its package.json or toolchain
        // pins would steer the tool): in a fresh scratch folder.
        let scratch = match ScratchDir::new(&argv[0]) {
            Ok(d) => d,
            Err(e) => {
                return ItemResult::fail(dest, format!("could not make a scratch folder: {e}"))
            }
        };
        let out = match process::run(&Proc {
            program,
            args: &argv[1..],
            env: &env,
            env_remove: &[],
            cwd: Some(&scratch.0),
            timeout: self.command_timeout,
        }) {
            Ok(o) => o,
            Err(e) => return ItemResult::fail(dest, format!("could not run `{}`: {e}", argv[0])),
        };
        drop(scratch);
        // Measure what's left when the finding is a real folder; otherwise
        // trust the scan's estimate.
        let measured_freed = || match path {
            Some(p) => {
                let left = match fs::symlink_metadata(p) {
                    Ok(m) if m.is_dir() => recheck::measure_dir(p).map_or(0, |(s, _)| s),
                    Ok(_) => crate::size::allocated_size(p),
                    Err(_) => 0,
                };
                Some(planned.saturating_sub(left))
            }
            None => None,
        };
        if out.timed_out {
            // A bare "timed out" leaves the user nothing to do (a pnpm store
            // prune that normally takes seconds once hung for the whole
            // timeout). Say what was stopped, what it last printed, how to
            // retry, and count anything it freed before it was stopped.
            let mut r = ItemResult::fail(dest, timeout_message(argv, self.command_timeout, &out));
            r.freed_bytes = measured_freed().unwrap_or(0);
            return r;
        }
        if !out.success {
            let code = out
                .code
                .map_or("killed".to_string(), |c| format!("exit {c}"));
            let s = out.summary();
            return ItemResult::fail(
                dest,
                if s.is_empty() {
                    code
                } else {
                    format!("{code}: {s}")
                },
            );
        }
        // Some tools (Homebrew) print an error and still exit 0: that is a
        // failure, not "done".
        if let Some(err) = out.reported_error() {
            let mut msg = format!("exit 0 but it reported: {err}");
            if argv[0] == "brew" && out.mentions("brew trust") {
                msg.push_str(
                    " — Homebrew stopped at a tap it doesn't trust: run the `brew trust …` command it names (or `brew untap` that tap), then clean again",
                );
            }
            let mut r = ItemResult::fail(dest, msg);
            r.freed_bytes = measured_freed().unwrap_or(0);
            return r;
        }
        let freed = measured_freed().unwrap_or(planned);
        let s = out.summary();
        ItemResult::done(
            freed,
            "command",
            if s.is_empty() { "ok".to_string() } else { s },
        )
    }
}

/// Failure message for a cleanup command stopped at the timeout: the
/// command, what it last printed (if anything), and what the user can do.
fn timeout_message(argv: &[String], timeout: Duration, out: &process::ProcOutput) -> String {
    let cmd = argv.join(" ");
    let mut msg = format!(
        "`{cmd}` was still running after {}s and was stopped",
        timeout.as_secs()
    );
    let last = out.summary();
    if last.is_empty() {
        msg.push_str(" (it printed nothing)");
    } else {
        write!(msg, " (last output: {last})").ok();
    }
    write!(
        msg,
        "; another `{}` may have been using the same files: run `{cmd}` yourself to see where it stops, or clean again later (LYSOSOME_CLEAN_TIMEOUT_SECS sets the limit)",
        argv[0]
    )
    .ok();
    msg
}

/// An empty folder that cleanup commands run in, removed afterwards.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(argv0: &str) -> std::io::Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        // `create_dir`, not `create_dir_all`: never reuse an existing folder.
        let mut tries = 0;
        let dir = loop {
            let dir = std::env::temp_dir().join(format!(
                "{}-cmd-{}-{stamp}-{}",
                crate::TOOL_NAME,
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 16 => {
                    tries += 1;
                }
                Err(e) => return Err(e),
            }
        };
        let d = ScratchDir(dir);
        // `bun pm cache rm` refuses to run outside a project ("No package.json
        // was found"), even though it clears the global cache.
        if Path::new(argv0).file_name().is_some_and(|n| n == "bun") {
            fs::write(d.0.join("package.json"), "{}\n")?;
        }
        Ok(d)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Before removing `path`, remember what its folder's mtime and `.DS_Store`
/// were (the first time only), so the removal itself never reads as activity
/// to later re-checks in this run ([`OwnMtimes`]).
fn note_own(ctx: &Ctx<'_>, path: &Path) {
    let Some(parent) = path.parent() else { return };
    let mut own = ctx.own.borrow_mut();
    for p in [parent.to_path_buf(), parent.join(".DS_Store")] {
        own.entry(p)
            .or_insert_with_key(|p| crate::projects::mtime_nofollow(p));
    }
}

fn changed(status: Status, reason: &str) -> String {
    if reason.is_empty() {
        format!("changed since scan: now {}", status.as_str())
    } else {
        format!("changed since scan: now {} ({reason})", status.as_str())
    }
}

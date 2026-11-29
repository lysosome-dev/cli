//! Live coding-agent sessions. A folder that a running agent session works
//! in is in use, however long ago its files last changed: a Claude Code
//! session left idle for days still has its worktree as its working folder.
//!
//! Claude Code records every session it starts in
//! `~/.claude/sessions/<pid>.json` (or `$CLAUDE_CONFIG_DIR/sessions`) with
//! the process id and working folder. A record counts while that process is
//! still alive. A reused process id can only make a folder look *more* in
//! use, never less, so no start-time check is needed for safety.
//!
//! Read-only: nothing here writes, and unreadable records are ignored.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// One running agent session and the folder it works in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LiveSession {
    /// Which agent recorded it (`"claude-code"`).
    pub agent: &'static str,
    pub pid: u32,
    /// The session's working folder, as recorded.
    #[serde(with = "crate::model::lossy_path")]
    pub cwd: PathBuf,
    /// `cwd` with symlinks resolved, when it still exists.
    #[serde(skip)]
    pub canonical: Option<PathBuf>,
}

impl LiveSession {
    /// "a Claude Code session (pid 123) is running in it".
    pub fn reason(&self) -> String {
        let who = match self.agent {
            "claude-code" => "Claude Code",
            other => other,
        };
        format!("a {who} session (pid {}) is running in it", self.pid)
    }
}

/// The live sessions found in some session folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveSessions {
    sessions: Vec<LiveSession>,
}

impl LiveSessions {
    /// No sessions (nothing is protected by this check).
    pub fn none() -> Self {
        Self::default()
    }

    /// Session folders for a home folder: `$CLAUDE_CONFIG_DIR/sessions` when
    /// set, and `<home>/.claude/sessions`.
    pub fn default_dirs(home: &Path) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(c) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|c| !c.is_empty()) {
            dirs.push(PathBuf::from(c).join("sessions"));
        }
        let d = home.join(".claude").join("sessions");
        if !dirs.contains(&d) {
            dirs.push(d);
        }
        dirs
    }

    /// Session folders for the current user (`$HOME`), empty without one.
    pub fn default_dirs_from_env() -> Vec<PathBuf> {
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(|h| Self::default_dirs(Path::new(&h)))
            .unwrap_or_default()
    }

    /// Read every `*.json` record in `dirs` and keep those whose process is
    /// alive. Missing folders and unreadable records are skipped.
    pub fn load(dirs: &[PathBuf]) -> Self {
        let mut sessions = Vec::new();
        for dir in dirs {
            let Ok(rd) = fs::read_dir(dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_none_or(|x| x != "json") {
                    continue;
                }
                // Records are small; refuse anything odd rather than read it.
                let small =
                    fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() < 1 << 20);
                if !small {
                    continue;
                }
                let Some((pid, cwd)) = fs::read(&p).ok().and_then(|b| parse(&b)) else {
                    continue;
                };
                if !alive(pid) {
                    continue;
                }
                let canonical = cwd.canonicalize().ok();
                let s = LiveSession {
                    agent: "claude-code",
                    pid,
                    cwd,
                    canonical,
                };
                if !sessions.contains(&s) {
                    sessions.push(s);
                }
            }
        }
        sessions.sort_by(|a, b| (&a.cwd, a.pid).cmp(&(&b.cwd, b.pid)));
        LiveSessions { sessions }
    }

    /// Every live session.
    pub fn all(&self) -> &[LiveSession] {
        &self.sessions
    }

    /// A live session that uses `dir`: one working in `dir` or anywhere
    /// below it, or one working at the root of a linked worktree that holds
    /// `dir` (a multi-repo workspace session uses every sub-repo worktree
    /// inside its own). A session in a *main* checkout doesn't cover the
    /// worktrees below it (`.claude/worktrees/*` belong to other sessions).
    pub fn inside(&self, dir: &Path) -> Option<&LiveSession> {
        let canon = dir.canonicalize().ok();
        let dirs: Vec<&Path> = std::iter::once(dir).chain(canon.as_deref()).collect();
        self.sessions.iter().find(|s| {
            [Some(&s.cwd), s.canonical.as_ref()]
                .into_iter()
                .flatten()
                .any(|c| {
                    dirs.iter().any(|d| {
                        c.starts_with(d) || (d.starts_with(c) && is_linked_worktree_root(c))
                    })
                })
        })
    }
}

/// `dir/.git` is a file (a linked worktree or submodule root, not a main
/// checkout). Symlinks are not followed.
fn is_linked_worktree_root(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(".git")).is_ok_and(|m| m.is_file())
}

/// `(pid, cwd)` from one session record; `None` unless both are usable.
fn parse(bytes: &[u8]) -> Option<(u32, PathBuf)> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let pid = u32::try_from(v.get("pid")?.as_u64()?)
        .ok()
        .filter(|p| *p > 1)?;
    let cwd = PathBuf::from(v.get("cwd")?.as_str()?);
    cwd.is_absolute().then_some((pid, cwd))
}

/// Is process `pid` running? (`kill(pid, 0)`: success, or "not permitted"
/// for another user's process, both mean it exists.)
pub fn alive(pid: u32) -> bool {
    let Ok(p) = i32::try_from(pid) else {
        return false;
    };
    if p <= 1 {
        return false;
    }
    // SAFETY: signal 0 only checks for the process; nothing is sent.
    let rc = unsafe { libc::kill(p, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(dir: &Path, pid: u32, cwd: &Path) {
        fs::create_dir_all(dir).unwrap();
        let body = serde_json::json!({"pid": pid, "cwd": cwd, "kind": "interactive"});
        fs::write(dir.join(format!("{pid}.json")), body.to_string()).unwrap();
    }

    #[test]
    fn only_live_processes_count_and_subfolders_match() {
        let t = tempfile::tempdir().unwrap();
        let sessions = t.path().join("sessions");
        let wt = t.path().join("repo/.claude/worktrees/a");
        fs::create_dir_all(wt.join("src")).unwrap();
        // This test process is alive; pid 0x7fff_fff0 almost surely isn't.
        record(&sessions, std::process::id(), &wt.join("src"));
        record(&sessions, 0x7fff_fff0, &t.path().join("repo/other"));
        fs::write(sessions.join("junk.json"), "{not json").unwrap();
        fs::write(sessions.join("x.key"), "k").unwrap();
        let live = LiveSessions::load(&[sessions, t.path().join("missing")]);
        assert_eq!(live.all().len(), 1, "{live:?}");
        let s = live.inside(&wt).expect("session inside the worktree");
        assert_eq!(s.pid, std::process::id());
        assert!(s.reason().contains("Claude Code session (pid"));
        assert!(live
            .inside(&t.path().join("repo/.claude/worktrees/b"))
            .is_none());
        assert!(
            live.inside(&t.path().join("repo")).is_some(),
            "parents count too"
        );
    }

    #[test]
    fn a_session_at_a_worktree_root_covers_worktrees_inside_it_but_a_main_checkout_does_not() {
        let t = tempfile::tempdir().unwrap();
        let sessions = t.path().join("sessions");
        let main = t.path().join("main");
        let ws = main.join(".claude/worktrees/ws");
        fs::create_dir_all(main.join(".git")).unwrap();
        fs::create_dir_all(ws.join("cli")).unwrap();
        fs::write(ws.join(".git"), "gitdir: /x/.git/worktrees/ws\n").unwrap();
        fs::write(ws.join("cli/.git"), "gitdir: /y/.git/worktrees/cli\n").unwrap();
        // Same pid: the second record replaces the first.
        record(&sessions, std::process::id(), &main);
        let live = LiveSessions::load(std::slice::from_ref(&sessions));
        assert!(live.inside(&ws).is_none(), "main checkout session");
        record(&sessions, std::process::id(), &ws);
        let live = LiveSessions::load(&[sessions]);
        assert!(live.inside(&ws.join("cli")).is_some(), "workspace session");
    }

    #[test]
    fn parse_rejects_bad_records() {
        assert!(parse(br#"{"pid": 0, "cwd": "/x"}"#).is_none());
        assert!(parse(br#"{"pid": 12, "cwd": "rel"}"#).is_none());
        assert!(parse(br#"{"cwd": "/x"}"#).is_none());
        assert_eq!(
            parse(br#"{"pid": 12, "cwd": "/x"}"#),
            Some((12, PathBuf::from("/x")))
        );
        assert!(!alive(0));
        assert!(alive(std::process::id()));
    }
}

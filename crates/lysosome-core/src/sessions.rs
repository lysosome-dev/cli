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
//! Records can be missing (older Claude Code versions, a cleared config
//! folder, a session started with another `CLAUDE_CONFIG_DIR`), so running
//! processes count too: every `claude` process of this user whose current
//! folder can be read (macOS: `proc_pidinfo`, Linux: `/proc/<pid>/cwd`) is a
//! live session in that folder, as `pgrep claude` + `lsof -d cwd` shows it.
//!
//! Read-only: nothing here writes, and unreadable records or processes are
//! ignored.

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

    /// The live sessions: every `*.json` record in `dirs` whose process is
    /// alive, plus every running `claude` process by its current folder.
    pub fn load(dirs: &[PathBuf]) -> Self {
        let mut live = Self::from_records(dirs);
        live.add_processes(running_claude_processes());
        live
    }

    /// Only the records in `dirs` whose process is alive (no process scan).
    /// Missing folders and unreadable records are skipped.
    pub fn from_records(dirs: &[PathBuf]) -> Self {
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

    /// Add running processes as `(pid, current folder)`. A process already
    /// recorded with that folder is not listed twice.
    fn add_processes(&mut self, procs: Vec<(u32, PathBuf)>) {
        for (pid, cwd) in procs {
            let known = self.sessions.iter().any(|s| s.pid == pid && s.cwd == cwd);
            if known || !cwd.is_absolute() {
                continue;
            }
            let canonical = cwd.canonicalize().ok();
            self.sessions.push(LiveSession {
                agent: "claude-code",
                pid,
                cwd,
                canonical,
            });
        }
        self.sessions
            .sort_by(|a, b| (&a.cwd, a.pid).cmp(&(&b.cwd, b.pid)));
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

/// Is this process Claude Code? `exe` is its executable, `argv0` its first
/// argument (Claude Code sets its process title to `claude`). Installs name
/// the binary `claude`, `claude.exe` (npm) or by version under
/// `.../claude/versions/<version>` (native installer).
fn is_claude(exe: Option<&Path>, argv0: Option<&str>) -> bool {
    let named = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "claude" || n == "claude.exe")
    };
    exe.is_some_and(|e| named(e) || e.parent().is_some_and(|d| d.ends_with("claude/versions")))
        || argv0.is_some_and(|a| named(Path::new(a)))
}

/// This user's running Claude Code processes as `(pid, current folder)`.
/// Processes whose folder can't be read (another user's) are left out.
#[cfg(target_os = "linux")]
fn running_claude_processes() -> Vec<(u32, PathBuf)> {
    let Ok(rd) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let me = std::process::id();
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid <= 1 || pid == me {
            continue;
        }
        let dir = e.path();
        let exe = fs::read_link(dir.join("exe")).ok();
        let cmdline = fs::read(dir.join("cmdline")).unwrap_or_default();
        let argv0 = cmdline
            .split(|b| *b == 0)
            .next()
            .and_then(|a| std::str::from_utf8(a).ok());
        if !is_claude(exe.as_deref(), argv0) {
            continue;
        }
        if let Ok(cwd) = fs::read_link(dir.join("cwd")) {
            out.push((pid, cwd));
        }
    }
    out
}

/// This user's running Claude Code processes as `(pid, current folder)`.
/// Processes whose folder can't be read (another user's) are left out.
#[cfg(target_os = "macos")]
fn running_claude_processes() -> Vec<(u32, PathBuf)> {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;

    // SAFETY: a null buffer only asks for the count.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    let mut pids: Vec<libc::c_int> = vec![0; n as usize + 64];
    let bytes = libc::c_int::try_from(pids.len() * std::mem::size_of::<libc::c_int>())
        .unwrap_or(libc::c_int::MAX);
    // SAFETY: the buffer holds `bytes` bytes; the call returns how many pids
    // it wrote.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate(usize::try_from(n).unwrap_or(0).min(pids.len()));
    let me = std::process::id();
    let mut out = Vec::new();
    for pid in pids {
        let Ok(upid) = u32::try_from(pid) else {
            continue;
        };
        if upid <= 1 || upid == me {
            continue;
        }
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer's size is passed; the result is the length used.
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        let exe = usize::try_from(len)
            .ok()
            .filter(|l| *l > 0 && *l <= path.len())
            .map(|l| PathBuf::from(OsStr::from_bytes(&path[..l])));
        let by_exe = is_claude(exe.as_deref(), None);
        if !by_exe && !is_claude(None, macos_argv0(pid).as_deref()) {
            continue;
        }
        // SAFETY: all-zero is a valid proc_vnodepathinfo (plain C data); its
        // size is passed and the result is checked against it.
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        let got = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                (&mut info as *mut libc::proc_vnodepathinfo).cast(),
                size,
            )
        };
        if got != size {
            continue;
        }
        let raw: &[u8] = {
            let p = info.pvi_cdir.vip_path.as_ptr().cast::<libc::c_char>();
            // SAFETY: the kernel writes a NUL-terminated path into the
            // zeroed MAXPATHLEN buffer.
            unsafe { CStr::from_ptr(p) }.to_bytes()
        };
        if !raw.is_empty() {
            out.push((upid, PathBuf::from(OsStr::from_bytes(raw))));
        }
    }
    out
}

/// A process's `argv[0]` (`KERN_PROCARGS2`: argc, the exec path, NUL
/// padding, then the arguments). `None` for another user's process.
#[cfg(target_os = "macos")]
fn macos_argv0(pid: libc::c_int) -> Option<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut buf = vec![0u8; 64 * 1024];
    let mut len = buf.len();
    // SAFETY: `buf` holds `len` bytes; the kernel writes at most that many
    // and sets `len` to what it wrote.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let rest = buf.get(4..len.min(buf.len()))?;
    // Skip the exec path, then the NUL padding.
    let rest = &rest[rest.iter().position(|b| *b == 0)?..];
    let rest = &rest[rest.iter().position(|b| *b != 0)?..];
    let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
    String::from_utf8(rest[..end].to_vec()).ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn running_claude_processes() -> Vec<(u32, PathBuf)> {
    Vec::new()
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
        let live = LiveSessions::from_records(&[sessions, t.path().join("missing")]);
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
        let live = LiveSessions::from_records(std::slice::from_ref(&sessions));
        assert!(live.inside(&ws).is_none(), "main checkout session");
        record(&sessions, std::process::id(), &ws);
        let live = LiveSessions::from_records(&[sessions]);
        assert!(live.inside(&ws.join("cli")).is_some(), "workspace session");
    }

    #[test]
    fn claude_is_recognised_by_its_executable_or_argv0() {
        fn p(s: &str) -> Option<&Path> {
            Some(Path::new(s))
        }
        let npm = "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe";
        assert!(is_claude(p(npm), None));
        assert!(is_claude(
            p("/home/a/.local/share/claude/versions/2.1.331"),
            None
        ));
        assert!(is_claude(p("/usr/local/bin/claude"), None));
        assert!(is_claude(p("/usr/bin/node"), Some("claude")));
        assert!(!is_claude(p("/usr/bin/node"), Some("node")));
        assert!(!is_claude(p("/bin/zsh"), Some("/bin/zsh")));
        assert!(!is_claude(
            p("/Applications/Claude.app/Contents/MacOS/Claude"),
            None
        ));
        assert!(!is_claude(None, None));
    }

    /// A `claude` process with no session record still protects the folder
    /// it runs in (`sleep` with `claude` as its `argv[0]`).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_running_claude_process_counts_without_a_record() {
        use std::os::unix::process::CommandExt;
        let t = tempfile::tempdir().unwrap();
        let wt = t.path().join("repo/.claude/worktrees/a");
        fs::create_dir_all(&wt).unwrap();
        let no_records = [t.path().join("no-records")];
        // Not a copy of `sleep`: macOS can leave a copied system binary stuck
        // in exec, unkillable, and `wait` below would never return.
        let mut child = std::process::Command::new("sleep")
            .arg0("claude")
            .arg("60")
            .current_dir(&wt)
            .spawn()
            .unwrap();
        // The new process may take a moment to exec.
        let mut found = None;
        for _ in 0..50 {
            found = LiveSessions::load(&no_records).inside(&wt).cloned();
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        child.kill().unwrap();
        child.wait().unwrap();
        let s = found.expect("process session inside the worktree");
        assert_eq!(s.pid, child.id());
        assert!(s.reason().contains("Claude Code session (pid"));
        assert!(
            LiveSessions::load(&no_records).inside(&wt).is_none(),
            "ended: no longer protected"
        );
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

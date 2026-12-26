//! `--debug`: a session log for issue reports.
//!
//! Off by default: without the flag nothing is created. With it, `scan`,
//! `worktrees` and `clean` write `<state dir>/debug/session-<time>-<pid>.log`
//! (next to the action log) and print its path on stderr at the end. The log
//! records the detectors that ran, the items skipped and why, and the commands
//! invoked. Every line has the home folder replaced with `~`, and file
//! contents are never read into it: only paths, names, counts and reasons.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use lysosome_core::detectors::ScanRun;
use lysosome_core::model::Status;
use lysosome_core::worktree::WorktreeScan;

struct Session {
    file: File,
    path: PathBuf,
    homes: Vec<String>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> std::sync::MutexGuard<'static, Option<Session>> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every spelling of the home folder that could show up in a path.
fn home_spellings(home: &Path) -> Vec<String> {
    let mut v = vec![home.to_string_lossy().into_owned()];
    if let Ok(c) = std::fs::canonicalize(home) {
        v.push(c.to_string_lossy().into_owned());
    }
    if let Some(h) = std::env::var_os("HOME") {
        v.push(h.to_string_lossy().into_owned());
    }
    v.retain(|h| h.len() > 1);
    v.sort();
    v.dedup();
    // Longest first, so `/private/var/x` wins over a shorter prefix.
    v.sort_by_key(|h| std::cmp::Reverse(h.len()));
    v
}

/// `text` with each home folder replaced by `~` (only where it ends a path
/// component: `/home/ann2` is not `/home/ann`).
pub fn redact(text: &str, homes: &[String]) -> String {
    let mut out = text.to_string();
    for home in homes {
        let mut res = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(i) = rest.find(home.as_str()) {
            let after = &rest[i + home.len()..];
            let ends = after
                .chars()
                .next()
                .is_none_or(|c| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.')));
            res.push_str(&rest[..i]);
            res.push_str(if ends { "~" } else { home });
            rest = after;
        }
        res.push_str(rest);
        out = res;
    }
    out
}

/// Where debug logs go: a `debug` folder beside the action log.
fn debug_dir(home: &Path) -> PathBuf {
    let log = lysosome_core::clean::default_log_path(
        home,
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .as_deref(),
    );
    log.parent()
        .map_or_else(|| PathBuf::from("debug"), |d| d.join("debug"))
}

/// Open the session log. A failure only warns: `--debug` never stops a command.
pub fn start(command: &str) {
    let Some(home) = dirs::home_dir() else {
        eprintln!("warning: --debug needs a home folder; no log written");
        return;
    };
    let dir = debug_dir(&home);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let path = dir.join(format!("session-{secs}-{}.log", std::process::id()));
    let opened = std::fs::create_dir_all(&dir).and_then(|()| File::create(&path));
    match opened {
        Ok(file) => {
            *session() = Some(Session {
                file,
                path,
                homes: home_spellings(&home),
            });
            log(&format!(
                "lysosome {} {} on {}",
                env!("CARGO_PKG_VERSION"),
                command,
                std::env::consts::OS
            ));
            let args: Vec<String> = std::env::args_os()
                .skip(1)
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            log(&format!("command: lysosome {}", args.join(" ")));
        }
        Err(e) => eprintln!("warning: could not write the --debug log: {e}"),
    }
}

/// Append one line (redacted). No-op without `--debug`.
pub fn log(line: &str) {
    if let Some(s) = session().as_mut() {
        let clean = redact(line, &s.homes).replace('\n', " ");
        let _ = writeln!(s.file, "{clean}");
    }
}

/// Print the log's path on stderr, if a session is open.
pub fn finish() {
    if let Some(s) = session().take() {
        eprintln!("debug log: {}", s.path.display());
    }
}

/// Detectors run, how long they took, and the folders that couldn't be read.
pub fn scan_run(run: &ScanRun) {
    for r in &run.runs {
        match &r.error {
            None => log(&format!(
                "detector {} ({:?}): {} findings in {} ms",
                r.id,
                r.category,
                r.findings,
                r.elapsed.as_millis()
            )),
            Some(e) => log(&format!(
                "detector {} failed after {} ms: {e:#}",
                r.id,
                r.elapsed.as_millis()
            )),
        }
    }
    let s = &run.report.skipped;
    log(&format!(
        "skipped: {} permission denied, {} other errors",
        s.permission_denied, s.other_errors
    ));
    for m in &s.missing_roots {
        log(&format!("skipped root (not a folder): {}", m.display()));
    }
    if let Some(p) = &run.projects {
        log(&format!("git calls: {}", p.stats.git_calls));
    }
    for f in &run.report.findings {
        if f.status != Status::Removable && f.status != Status::Active {
            log(&format!("kept {:?}: {} ({})", f.status, f.id, f.reason));
        }
    }
}

/// The `worktrees` command's scan: counts, and why each non-removable
/// worktree is kept.
pub fn worktree_scan(scan: &WorktreeScan) {
    log(&format!(
        "worktree scan: {} worktrees, {} git calls, {} gh calls, {} permission denied, {} other errors",
        scan.worktrees.len(),
        scan.stats.git_calls,
        scan.stats.gh_calls,
        scan.stats.permission_denied,
        scan.stats.other_errors
    ));
    for m in &scan.missing_roots {
        log(&format!("skipped root (not a folder): {}", m.display()));
    }
    for w in &scan.worktrees {
        if w.status != Status::Removable && w.status != Status::Active {
            log(&format!(
                "kept {:?}: {} ({})",
                w.status,
                w.path.display(),
                w.reason
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::redact;

    fn homes() -> Vec<String> {
        vec!["/Users/ann".to_string()]
    }

    #[test]
    fn replaces_the_home_folder() {
        assert_eq!(
            redact("/Users/ann/code and /Users/ann", &homes()),
            "~/code and ~"
        );
    }

    #[test]
    fn leaves_lookalikes_alone() {
        assert_eq!(redact("/Users/ann2/x", &homes()), "/Users/ann2/x");
    }

    #[test]
    fn prefers_the_longest_spelling() {
        let h = vec!["/private/var/ann".to_string(), "/var/ann".to_string()];
        assert_eq!(redact("/private/var/ann/x /var/ann/y", &h), "~/x ~/y");
    }
}

//! The Claude Code plugin (integrations/claude-code): its manifests, and its
//! hooks driving the real `lysosome` binary against fixture worktrees. HOME,
//! git config, the Trash and the plugin's data folder are all isolated; the
//! worker runs inline (LYSOSOME_HOOK_SYNC=1). Skipped without python3.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn python() -> Option<&'static str> {
    Command::new("python3")
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|_| "python3")
}

struct Fx {
    _tmp: tempfile::TempDir,
    dest: PathBuf,
    data: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let out = Command::new("bash")
            .arg(repo_root().join("tests/fixtures/make_worktrees.sh"))
            .arg(tmp.path().join("fx"))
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
        let data = tmp.path().join("plugin-data");
        Fx {
            _tmp: tmp,
            dest,
            data,
        }
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.dest.join(rel)
    }

    /// Run a hook with `input` on stdin; returns stdout.
    fn hook(&self, event: &str, mode: &str, input: Value) -> String {
        let mut child = Command::new(python().unwrap())
            .arg(repo_root().join("integrations/claude-code/scripts/lysosome_hook.py"))
            .arg(event)
            .env("HOME", self.p("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.p("home"))
            .env("GIT_CONFIG_GLOBAL", self.p("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LYSOSOME_BIN", assert_cmd::cargo::cargo_bin("lysosome"))
            .env("CLAUDE_PLUGIN_DATA", &self.data)
            .env("CLAUDE_PLUGIN_OPTION_AUTO_TIDY", mode)
            .env("LYSOSOME_HOOK_SYNC", "1")
            .env("LYSOSOME_HOOK_DEBUG", "1")
            .env("LYSOSOME_TRASH_DIR", self.p("trash"))
            .env("XDG_STATE_HOME", self.p("state"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "hook {event} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn end(&self, mode: &str, reason: &str, cwd: &Path) {
        self.hook(
            "session-end",
            mode,
            serde_json::json!({"session_id": "s1", "reason": reason, "cwd": cwd, "hook_event_name": "SessionEnd"}),
        );
    }

    fn start(&self) -> String {
        self.hook(
            "session-start",
            "off",
            serde_json::json!({"session_id": "s2", "source": "startup", "cwd": self.p("code/app")}),
        )
    }

    fn recorded(&self) -> Vec<Value> {
        fs::read_to_string(self.data.join("worktrees.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn actors(&self) -> Vec<String> {
        let log = if cfg!(target_os = "macos") {
            self.p("home/Library/Logs/lysosome/actions.log")
        } else {
            self.p("state/lysosome/actions.log")
        };
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter_map(|v| v["actor"].as_str().map(String::from))
            .collect()
    }
}

#[test]
fn manifests_are_valid_json_and_point_at_the_plugin() {
    let m: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join(".claude-plugin/marketplace.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(m["name"], "lysosome");
    let entry = &m["plugins"][0];
    let dir = repo_root().join(entry["source"].as_str().unwrap());
    let p: Value =
        serde_json::from_str(&fs::read_to_string(dir.join(".claude-plugin/plugin.json")).unwrap())
            .unwrap();
    assert_eq!(p["name"], entry["name"], "entry and manifest names match");
    assert_eq!(
        p["userConfig"]["auto_tidy"]["default"], "off",
        "safe by default"
    );
    let hooks: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("hooks/hooks.json")).unwrap()).unwrap();
    for ev in ["SessionEnd", "SessionStart"] {
        let cmd = hooks["hooks"][ev][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(cmd.ends_with("|| true"), "{ev} never fails a session");
    }
    for c in ["status", "tidy"] {
        assert!(dir.join(format!("commands/{c}.md")).is_file());
    }
}

#[test]
fn off_by_default_records_and_reports_once_without_touching_anything() {
    if python().is_none() {
        eprintln!("skipped: no python3");
        return;
    }
    let fx = Fx::new();
    // The main checkout is not a worktree: nothing recorded.
    fx.end("off", "other", &fx.p("code/app"));
    assert!(fx.recorded().is_empty());

    fx.end("off", "prompt_input_exit", &fx.p("code/app-merged"));
    let r = fx.recorded();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0]["status"], "REMOVABLE");
    assert_eq!(r[0]["merged"], true);
    assert!(r[0]["action"].is_null());
    assert!(
        fx.p("code/app-merged/node_modules").is_dir(),
        "off changes nothing"
    );

    let out: Value = serde_json::from_str(fx.start().trim()).unwrap();
    let msg = out["systemMessage"].as_str().unwrap();
    assert!(
        msg.contains("/lysosome:tidy") && msg.contains("can go"),
        "{msg}"
    );
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert!(fx.start().trim().is_empty(), "reported once");
}

#[test]
fn strip_merged_frees_build_output_and_keeps_the_worktree() {
    if python().is_none() {
        return;
    }
    let fx = Fx::new();
    fx.end("strip-merged", "other", &fx.p("code/app-merged"));
    assert!(!fx.p("code/app-merged/node_modules").exists());
    assert!(fx.p("code/app-merged/README.md").exists(), "worktree kept");
    assert!(
        fx.p("code/app-merged/dist").exists(),
        "tracked dist/ is never an artifact"
    );
    assert!(fx.p("trash/node_modules").exists(), "moved to the Trash");
    assert_eq!(fx.recorded()[0]["action"]["kind"], "stripped");
    assert!(fx.actors().iter().all(|a| a == "claude-code") && !fx.actors().is_empty());
    let msg = fx.start();
    assert!(msg.contains("tidied up after earlier sessions"), "{msg}");
}

#[test]
fn review_worktrees_keep_their_build_output() {
    if python().is_none() {
        return;
    }
    let fx = Fx::new();
    let exclude = fx.p("code/app/.git/info/exclude");
    fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    fs::write(exclude, "node_modules/\n").unwrap();
    for wt in ["code/app-dirty", "code/app-locked"] {
        let modules = fx.p(wt).join("node_modules");
        fs::create_dir_all(&modules).unwrap();
        fs::write(modules.join("x.js"), vec![1u8; 50_000]).unwrap();
        for mode in ["strip-merged", "remove-merged"] {
            fx.end(mode, "other", &fx.p(wt));
            let last = fx.recorded().pop().unwrap();
            assert_eq!(last["status"], "REVIEW", "{last:#}");
            assert_eq!(last["merged"], true, "{last:#}");
            assert!(last["artifact_bytes"].as_u64().unwrap() > 0, "{last:#}");
            assert!(last["action"].is_null(), "{last:#}");
            assert!(modules.is_dir(), "{wt} left alone with {mode}");
        }
    }
}

#[test]
fn remove_merged_removes_only_finished_worktrees_and_only_when_the_session_ended() {
    if python().is_none() {
        return;
    }
    let fx = Fx::new();
    // /clear keeps the session going in the same folder: never act.
    fx.end("remove-merged", "clear", &fx.p("code/app-merged"));
    assert!(fx.p("code/app-merged").is_dir());
    // Dirty (REVIEW) and pushed-but-unmerged worktrees stay.
    fx.end("remove-merged", "other", &fx.p("code/app-dirty"));
    fx.end("remove-merged", "other", &fx.p("code/app-pushed"));
    assert!(fx.p("code/app-dirty").is_dir());
    assert!(fx.p("code/app-pushed").is_dir());
    // A finished one goes, with git; its branch is kept.
    fx.end("remove-merged", "other", &fx.p("code/app-merged"));
    assert!(!fx.p("code/app-merged").exists());
    let r = fx.recorded();
    assert_eq!(r.last().unwrap()["action"]["kind"], "removed");
    assert!(r.iter().take(3).all(|e| e["action"].is_null()));
}

#[test]
fn missing_cli_or_bad_input_is_silent() {
    if python().is_none() {
        return;
    }
    let script = repo_root().join("integrations/claude-code/scripts/lysosome_hook.py");
    for (event, input) in [("session-end", "not json"), ("session-start", "{}")] {
        let tmp = tempfile::tempdir().unwrap();
        let mut child = Command::new("python3")
            .arg(&script)
            .arg(event)
            .env("LYSOSOME_BIN", "/nonexistent/lysosome")
            .env("CLAUDE_PLUGIN_DATA", tmp.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
    }
}

#[test]
fn never_tidies_a_worktree_another_process_is_working_in() {
    if python().is_none() {
        return;
    }
    let fx = Fx::new();
    // A shell (or dev server) still sitting in the worktree.
    let mut shell = Command::new("sleep")
        .arg("30")
        .current_dir(fx.p("code/app-merged"))
        .spawn()
        .unwrap();
    fx.end("remove-merged", "other", &fx.p("code/app-merged"));
    let _ = shell.kill();
    let _ = shell.wait();
    assert!(fx.p("code/app-merged/node_modules").is_dir(), "left alone");
    let r = fx.recorded();
    assert_eq!(r[0]["skipped"], "in use");
    assert!(r[0]["action"].is_null());
}

/// Anthropic's directory refuses hooks, scripts and pre-approved shell access,
/// and it follows main, so the skills-only edition has to stay that way.
#[test]
fn directory_edition_is_skills_only() {
    let dir = repo_root().join("integrations/claude-directory");
    let p: Value =
        serde_json::from_str(&fs::read_to_string(dir.join(".claude-plugin/plugin.json")).unwrap())
            .unwrap();
    assert_eq!(p["name"], "lysosome", "the listing's name can't change");
    for banned in ["hooks", "scripts", ".mcp.json"] {
        assert!(!dir.join(banned).exists(), "{banned} isn't allowed");
    }
    assert!(
        !p["author"]["name"].as_str().unwrap().contains('.'),
        "the author's name isn't a domain"
    );
    // The directory's text check refuses web addresses and install steps
    // anywhere but plugin.json's link fields.
    let readme = fs::read_to_string(dir.join("README.md")).unwrap();
    for s in ["status", "tidy"] {
        let md = fs::read_to_string(dir.join(format!("skills/{s}/SKILL.md"))).unwrap();
        assert!(!md.contains("allowed-tools"), "{s} pre-approves nothing");
        assert!(md.contains("--no-gh"), "{s} sends nothing off the machine");
        for text in [&md, &readme] {
            for banned in ["http", "lysosome.dev", "install", "README.md"] {
                assert!(!text.contains(banned), "{s}/README mentions {banned}");
            }
        }
    }
}

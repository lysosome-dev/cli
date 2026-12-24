//! Opt-in MCP usage events: off by default, `--offline` wins, and when on
//! the payload holds only the documented fields. `curl` is replaced by a
//! script (LYSOSOME_TELEMETRY_CURL) that records its arguments and body, so
//! no test touches the network and "no file" proves "no send".

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fx {
    _tmp: tempfile::TempDir,
    dest: PathBuf,
    record: PathBuf,
    curl: PathBuf,
}

impl Fx {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let out = Command::new("bash")
            .arg(repo_root().join("tests/fixtures/make_projects.sh"))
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
        let record = tmp.path().join("sent");
        let curl = tmp.path().join("fake-curl");
        fs::write(
            &curl,
            format!(
                "#!/bin/sh\n{{ printf '%s\\n' \"$@\"; echo ---; cat; echo; }} > \"{0}.tmp.$$\" && mv \"{0}.tmp.$$\" \"{0}.$$\"\n",
                record.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o755)).unwrap();
        Fx {
            _tmp: tmp,
            dest,
            record,
            curl,
        }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::cargo_bin("lysosome").unwrap();
        c.env("HOME", self.dest.join("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.dest.join("home"))
            .env("GIT_CONFIG_GLOBAL", self.dest.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_COLOR", "1")
            .env("LYSOSOME_TRASH_DIR", self.dest.join("fake-trash"))
            .env("LYSOSOME_TELEMETRY_CURL", &self.curl)
            .env("LYSOSOME_TELEMETRY_URL", "https://example.invalid/e")
            .env_remove("LYSOSOME_TELEMETRY")
            .env_remove("DO_NOT_TRACK")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .current_dir(&self.dest);
        c
    }

    fn telemetry(&self, action: &str) -> String {
        let out = self.cmd().args(["telemetry", action]).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// A session: initialize, a worktrees scan and a clean dry run of the fixture.
    fn session(&self, extra: &[&str], env: &[(&str, &str)]) {
        let mut c = self.cmd();
        c.arg("mcp").args(extra);
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let root = self.dest.to_string_lossy().into_owned();
        {
            let mut stdin = child.stdin.take().unwrap();
            for r in [
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                    "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "claude-code", "version": "2.1.0" } } }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                    "name": "worktrees", "arguments": { "roots": [root] } } }),
                json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
                    "name": "clean", "arguments": { "roots": [root], "worktrees": true } } }),
            ] {
                writeln!(stdin, "{r}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 3);
    }

    /// Bodies the fake curl received, waiting up to `wait` for the first.
    fn sent(&self, wait: Duration) -> Vec<(Vec<String>, Value)> {
        let dir = self.record.parent().unwrap();
        let prefix = format!("{}.", self.record.file_name().unwrap().to_string_lossy());
        let start = Instant::now();
        loop {
            let mut got = Vec::new();
            for e in fs::read_dir(dir).unwrap().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.starts_with(&prefix) || name.contains(".tmp.") {
                    continue;
                }
                let text = fs::read_to_string(e.path()).unwrap();
                let (args, body) = text.split_once("---\n").unwrap();
                got.push((
                    args.lines().map(str::to_string).collect(),
                    serde_json::from_str(body.trim()).expect("body is JSON"),
                ));
            }
            if !got.is_empty() || start.elapsed() >= wait {
                return got;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[test]
fn off_by_default_nothing_is_sent() {
    let fx = Fx::new();
    assert!(fx.telemetry("status").contains("off (the default)"));
    fx.session(&[], &[]);
    assert!(fx.sent(Duration::from_millis(1500)).is_empty());
}

#[test]
fn offline_and_env_switches_beat_telemetry_on() {
    let fx = Fx::new();
    assert!(fx.telemetry("on").contains("are on"));
    fx.session(&["--offline"], &[]);
    fx.session(&[], &[("LYSOSOME_TELEMETRY", "0")]);
    fx.session(&[], &[("DO_NOT_TRACK", "1")]);
    assert!(fx.sent(Duration::from_millis(1500)).is_empty());
}

#[test]
fn off_again_sends_nothing() {
    let fx = Fx::new();
    fx.telemetry("on");
    assert!(fx.telemetry("off").contains("are off"));
    assert!(fx.telemetry("status").contains("off (the default)"));
    fx.session(&[], &[]);
    assert!(fx.sent(Duration::from_millis(1500)).is_empty());
}

#[test]
fn when_on_events_hold_only_the_documented_fields() {
    let fx = Fx::new();
    fx.telemetry("on");
    let status = fx.telemetry("status");
    assert!(status.contains("on (`lysosome telemetry on`)"), "{status}");
    fx.session(&[], &[]);
    let sent = fx.sent(Duration::from_secs(10));
    assert_eq!(sent.len(), 1, "one batch at session end");
    let (args, body) = &sent[0];
    assert_eq!(args.last().unwrap(), "https://example.invalid/e");
    assert!(args.iter().any(|a| a == "3"), "short timeout: {args:?}");

    let keys = |v: &Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(body),
        [
            "client",
            "client_version",
            "events",
            "install_id",
            "os",
            "v",
            "version"
        ]
    );
    assert_eq!(body["client"], "claude-code");
    assert_eq!(body["client_version"], "2.1.0");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    let id = body["install_id"].as_str().unwrap();
    assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));

    let events = body["events"].as_array().unwrap();
    let names: Vec<&str> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["mcp_session_start", "mcp_tool_called", "mcp_tool_called"]
    );
    for e in events {
        for k in keys(e) {
            assert!(
                ["event", "tool", "mode", "error", "items"].contains(&k.as_str()),
                "unexpected field {k} in {e}"
            );
        }
    }
    assert_eq!(events[1]["tool"], "worktrees");
    assert!(events[1].get("mode").is_none());
    assert_eq!(events[2]["tool"], "clean");
    assert_eq!(events[2]["mode"], "dry_run");
    for e in &events[1..] {
        assert!(["0", "1-10", "11+"].contains(&e["items"].as_str().unwrap_or("0")));
    }

    // No path, folder, branch or user name from the scanned fixture.
    let text = body.to_string();
    let fixture = fx.dest.to_string_lossy();
    assert!(!text.contains(fixture.as_ref()));
    assert!(!text.contains('/'), "no path-like strings: {text}");
    assert!(!text.contains("bytes"), "no sizes: {text}");
}

#[test]
fn reset_makes_a_new_install_id() {
    let fx = Fx::new();
    fx.telemetry("on");
    let a = fx.telemetry("reset");
    let b = fx.telemetry("reset");
    assert_ne!(a, b);
}

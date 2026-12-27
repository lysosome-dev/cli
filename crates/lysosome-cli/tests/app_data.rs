//! `LYSOSOME_SKIP_APP_DATA`: nothing under `~/Library/Containers` or
//! `~/Library/Group Containers` is touched. Runs in a macOS sandbox that kills
//! lysosome (or a tool it runs) on any access there, even an `lstat`.
#![cfg(target_os = "macos")]

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

struct Home {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
}

/// Only what the fixture holds, not this machine's simulators.
const CACHES: [&str; 6] = [
    "caches",
    "--json",
    "--category",
    "app_caches",
    "--category",
    "containers",
];
const GROUP: &str = "Library/Group Containers";

impl Home {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join("home");
        let blob = |rel: &str, bytes: usize| {
            let p = dir.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, vec![1u8; bytes]).unwrap();
        };
        blob(
            "Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw",
            50_000,
        );
        blob(
            "Library/Containers/com.example.app/Data/Library/Caches/x",
            11_000_000,
        );
        blob(&format!("{GROUP}/group.com.docker/settings-store.json"), 2);
        blob(
            &format!("{GROUP}/HUAQ24HBR6.dev.orbstack/data/data.img"),
            50_000,
        );
        blob("Library/Caches/com.example.other/x", 11_000_000);
        // A repository in there, reachable only with ~/Library as a root.
        fs::create_dir_all(dir.join("Library/Containers/com.example.app/repo/.git")).unwrap();
        fs::create_dir_all(dir.join("code")).unwrap();
        Home { _tmp: tmp, dir }
    }

    fn command(&self, trap: bool, skip: Option<&str>, args: &[&str]) -> Command {
        let bin = assert_cmd::cargo::cargo_bin("lysosome");
        let mut cmd = if trap {
            let deny = |d: &str| {
                format!(
                    "(deny file-read* (subpath \"{}\") (with send-signal SIGKILL))",
                    self.dir.join(d).display()
                )
            };
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-p")
                .arg(format!(
                    "(version 1)(allow default){}{}",
                    deny("Library/Containers"),
                    deny(GROUP)
                ))
                .arg(bin);
            c
        } else {
            Command::new(bin)
        };
        cmd.env_clear()
            .env("HOME", &self.dir)
            // Never the real `/tmp`.
            .env("LYSOSOME_SYSTEM_ROOT", &self.dir)
            .env("PATH", "/usr/bin:/bin")
            .env("NO_COLOR", "1")
            .current_dir(&self.dir)
            .args(args);
        if let Some(v) = skip {
            cmd.env("LYSOSOME_SKIP_APP_DATA", v);
        }
        cmd
    }

    fn run(&self, trap: bool, skip: Option<&str>, args: &[&str]) -> Output {
        self.command(trap, skip, args).output().unwrap()
    }

    fn path(&self, rel: &str) -> String {
        self.dir.join(rel).to_string_lossy().into_owned()
    }
}

fn text(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn report(out: &Output) -> Value {
    serde_json::from_str(&text(out)).unwrap()
}

fn kinds(r: &Value) -> Vec<&str> {
    let mut k: Vec<_> = r["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    k.sort_unstable();
    k
}

fn left_out(h: &Home) -> Value {
    serde_json::json!([h.path("Library/Containers"), h.path(GROUP)])
}

#[test]
fn no_detector_touches_other_apps_data() {
    let h = Home::new();
    // The trap works: without the variable, a scan is killed.
    assert!(!h.run(true, None, &["caches", "--json"]).status.success());

    for args in [
        &["caches", "--json"][..],
        &["scan", "--json"],
        &["scan", "--json", "Library"],
        &["scan", "--summary", "--json"],
        &["worktrees", "--json"],
    ] {
        let r = report(&h.run(true, Some("1"), args));
        assert_eq!(r["skipped"]["app_data"], left_out(&h), "{args:?}");
    }
    let r = report(&h.run(true, Some("1"), &CACHES));
    assert_eq!(kinds(&r), ["app-cache"], "the rest is still found");
    text(&h.run(true, Some("1"), &["clean", "--json"]));

    // Asking for such a folder outright doesn't get it read either.
    let out = h.run(
        true,
        Some("1"),
        &["worktrees", "Library/Containers/com.example.app"],
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    for cmd in ["scan", "worktrees", "caches"] {
        let t = text(&h.run(true, Some("1"), &[cmd]));
        assert!(
            t.contains("~/Library/Containers, ~/Library/Group Containers"),
            "{t}"
        );
    }
}

#[test]
fn mcp_scans_honor_it() {
    let h = Home::new();
    let mut child = h
        .command(true, Some("1"), &["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "caches", "arguments": {}}});
    writeln!(child.stdin.take().unwrap(), "{call}").unwrap();
    let r = report(&child.wait_with_output().unwrap());
    let inner = r["result"]["content"][0]["text"].as_str().unwrap();
    let inner: Value = serde_json::from_str(inner).unwrap();
    assert_eq!(inner["skipped"]["app_data"], left_out(&h));
}

#[test]
fn nothing_changes_without_it() {
    let h = Home::new();
    for skip in [None, Some(""), Some("0")] {
        let r = report(&h.run(false, skip, &CACHES));
        assert_eq!(
            kinds(&r),
            [
                "app-cache",
                "container-cache",
                "docker-disk-image",
                "orbstack-data"
            ]
        );
        assert!(r["skipped"].get("app_data").is_none());
        assert!(!text(&h.run(false, skip, &["caches"])).contains("LYSOSOME_SKIP_APP_DATA"));
    }
}

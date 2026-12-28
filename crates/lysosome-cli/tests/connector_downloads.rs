//! Folders named `connector-downloads` under `~/.claude/projects` are
//! report-only.

use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::Value;

const KIB: usize = 1024;

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    /// A home with one project, holding a transcript and no downloads yet.
    fn empty() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["home/.claude/projects/app/session", "code", "bin"] {
            fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        // `scan` needs `git`; nothing else is on PATH.
        let git = std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let git = String::from_utf8(git.stdout).unwrap();
        std::os::unix::fs::symlink(git.trim(), tmp.path().join("bin/git")).unwrap();
        let fx = Fixture { tmp };
        for transcript in ["app/session.jsonl", "app/session/agent.jsonl"] {
            fs::write(fx.projects().join(transcript), vec![1u8; 4096 * KIB]).unwrap();
        }
        fx
    }

    fn new() -> Self {
        let fx = Self::empty();
        fs::create_dir(fx.downloads()).unwrap();
        fs::write(fx.downloads().join("report.pdf"), vec![1u8; 64 * KIB]).unwrap();
        fx
    }

    fn projects(&self) -> PathBuf {
        let home = self.tmp.path().canonicalize().unwrap().join("home");
        home.join(".claude/projects")
    }

    fn downloads(&self) -> PathBuf {
        self.projects().join("app/session/connector-downloads")
    }

    /// Run `lysosome <command> <code> <args> --json` in a cleared environment.
    fn run(&self, command: &str, args: &[&str]) -> std::process::Output {
        std::process::Command::cargo_bin("lysosome")
            .unwrap()
            .env_clear()
            .env("PATH", self.tmp.path().join("bin"))
            .env("HOME", self.tmp.path().join("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.tmp.path().join("root"))
            .arg(command)
            .arg(self.tmp.path().join("code"))
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    }

    fn items(&self, args: &[&str]) -> Vec<Value> {
        let out = self.run("scan", args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "claude-connector-downloads")
            .cloned()
            .collect()
    }
}

fn assert_len(path: &Path, len: usize) {
    assert_eq!(fs::metadata(path).unwrap().len(), len as u64);
}

#[test]
fn scan_lists_the_folder_for_review_without_the_transcripts() {
    let fx = Fixture::new();
    let items = fx.items(&[]);
    assert_eq!(items.len(), 1, "{items:?}");
    let f = &items[0];
    assert_eq!(f["path"], fx.downloads().to_str().unwrap());
    assert_eq!(f["status"], "REVIEW");
    assert_eq!(f["tier"], "review");
    assert!(f["last_activity"].is_string());
    assert!(f.get("cleanup").is_none_or(Value::is_null));
    // The 64 KiB download, not the 4 MiB transcripts beside it.
    let size = f["size_bytes"].as_u64().unwrap() as usize;
    assert!((64 * KIB..1024 * KIB).contains(&size), "{size}");
}

#[test]
fn clean_yes_leaves_the_folder_in_place() {
    let fx = Fixture::new();
    let id = fx.items(&[])[0]["id"].as_str().unwrap().to_string();
    let path = fx.downloads();
    let path = path.to_str().unwrap();
    fx.run("clean", &["--yes"]);
    for only in [id.as_str(), path] {
        fx.run("clean", &["--only", only, "--yes"]);
        fx.run("clean", &["--only", only, "--permanent", "--yes"]);
    }
    assert_len(&fx.downloads().join("report.pdf"), 64 * KIB);
    assert_len(&fx.projects().join("app/session.jsonl"), 4096 * KIB);
}

#[test]
fn a_symlinked_folder_is_not_followed() {
    let fx = Fixture::empty();
    let outside = fx.tmp.path().join("elsewhere");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), vec![1u8; 64 * KIB]).unwrap();
    std::os::unix::fs::symlink(&outside, fx.downloads()).unwrap();
    assert!(fx.items(&[]).is_empty());
}

#[test]
fn absent_when_left_out_or_missing() {
    let fx = Fixture::new();
    let path = fx.downloads();
    assert!(fx.items(&["--no-system"]).is_empty());
    assert!(fx.items(&["--skip", path.to_str().unwrap()]).is_empty());
    assert!(Fixture::empty().items(&[]).is_empty());
}

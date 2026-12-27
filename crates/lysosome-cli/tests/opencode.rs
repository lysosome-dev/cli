//! OpenCode's database is report-only: one REVIEW item that nothing removes.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use assert_cmd::cargo::CommandCargoExt;
use serde_json::Value;

const DATABASE: [&str; 3] = ["opencode.db", "opencode.db-wal", "opencode.db-shm"];

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["home", "code", "bin", "root"] {
            fs::create_dir_all(tmp.path().join(dir)).unwrap();
        }
        // `scan` needs `git`; nothing else is on PATH.
        let git = std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let git = String::from_utf8(git.stdout).unwrap();
        std::os::unix::fs::symlink(git.trim(), tmp.path().join("bin/git")).unwrap();
        Fixture { tmp }
    }

    /// Fill `<data home>/opencode` with a database, its sidecars and a
    /// neighbor that is not part of it.
    fn write_data(&self, data_home: &str) -> PathBuf {
        let dir = self.tmp.path().join(data_home).join("opencode");
        fs::create_dir_all(&dir).unwrap();
        for name in DATABASE.iter().chain(&["auth.json"]) {
            fs::write(dir.join(name), vec![1u8; 8192]).unwrap();
        }
        dir
    }

    /// Run `lysosome <command> <code> <args> --json` in a cleared environment.
    fn json(&self, command: &str, args: &[&str], data_home: Option<&str>) -> (Value, String) {
        let mut cmd = std::process::Command::cargo_bin("lysosome").unwrap();
        cmd.env_clear()
            .env("PATH", self.tmp.path().join("bin"))
            .env("HOME", self.tmp.path().join("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.tmp.path().join("root"))
            .arg(command)
            .arg(self.tmp.path().join("code"))
            .args(args)
            .arg("--json");
        if let Some(d) = data_home {
            cmd.env("XDG_DATA_HOME", self.tmp.path().join(d));
        }
        let out = cmd.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{stderr}");
        (serde_json::from_slice(&out.stdout).unwrap(), stderr)
    }

    fn items(&self, data_home: Option<&str>) -> Vec<Value> {
        self.json("scan", &[], data_home).0["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "opencode-database")
            .cloned()
            .collect()
    }
}

/// Name, contents and modification time of every file in `dir`.
fn snapshot(dir: &PathBuf) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let p = e.unwrap().path();
            let modified = fs::metadata(&p).unwrap().modified().unwrap();
            (p.clone(), fs::read(&p).unwrap(), modified)
        })
        .collect();
    files.sort();
    files
}

#[test]
fn scan_lists_one_review_item_with_the_sidecars_in_its_size() {
    let fx = Fixture::new();
    fx.write_data("home/.local/share");
    let items = fx.items(None);
    assert_eq!(items.len(), 1, "{items:?}");
    let f = &items[0];
    assert_eq!(f["status"], "REVIEW");
    assert_eq!(f["tier"], "review");
    assert!(f["cleanup"].is_null());
    assert!(f["size_bytes"].as_u64().unwrap() >= 3 * 8192);
    assert!(f["last_activity"].is_string());
    assert!(f["reason"].as_str().unwrap().contains("session history"));
}

#[test]
fn xdg_data_home_replaces_the_default_folder() {
    let fx = Fixture::new();
    fx.write_data("home/.local/share");
    assert!(fx.items(Some("data")).is_empty());
    let dir = fx.write_data("data");
    fs::write(dir.join("opencode-local.db"), vec![1u8; 8192]).unwrap();
    let items = fx.items(Some("data"));
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(items[0]["size_bytes"].as_u64().unwrap() >= 4 * 8192);
    let path = items[0]["path"].as_str().unwrap();
    assert!(path.ends_with("data/opencode/opencode.db"), "{path}");
}

#[test]
fn clean_yes_leaves_every_file_unchanged() {
    let fx = Fixture::new();
    let dir = fx.write_data("home/.local/share");
    let before = snapshot(&dir);
    let id = fx.items(None)[0]["id"].as_str().unwrap().to_string();
    fx.json("clean", &["--yes"], None);
    fx.json("clean", &["--only", &id, "--yes"], None);
    fx.json("clean", &["--only", &id, "--yes", "--permanent"], None);
    assert_eq!(snapshot(&dir), before);
}

#[test]
fn no_data_gives_no_item_and_no_warning() {
    let fx = Fixture::new();
    let (report, stderr) = fx.json("scan", &[], None);
    assert!(!report.to_string().to_lowercase().contains("opencode"));
    assert!(!stderr.to_lowercase().contains("opencode"), "{stderr}");
    assert!(!stderr.to_lowercase().contains("warning"), "{stderr}");
}

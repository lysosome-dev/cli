//! Large entries in `/tmp` are report-only. `LYSOSOME_SYSTEM_ROOT` points the
//! scan at a fixture folder instead of `/`.

use std::fs;
use std::path::PathBuf;

use assert_cmd::cargo::CommandCargoExt;
use serde_json::Value;

const MIB: usize = 1024 * 1024;

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    /// A temporary folder holding one entry above the threshold (`big`), one
    /// below it (`small`) and a symlink to a large folder elsewhere (`link`).
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        for dir in ["home", "code", "bin", "elsewhere"] {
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
        for dir in ["big", "small"] {
            fs::create_dir_all(fx.entry(dir)).unwrap();
        }
        fs::write(fx.entry("big").join("file"), vec![1u8; 101 * MIB]).unwrap();
        fs::write(fx.entry("small").join("file"), vec![1u8; MIB]).unwrap();
        let elsewhere = fx.tmp.path().join("elsewhere");
        fs::write(elsewhere.join("file"), vec![1u8; 101 * MIB]).unwrap();
        std::os::unix::fs::symlink(elsewhere, fx.entry("link")).unwrap();
        fx
    }

    fn entry(&self, name: &str) -> PathBuf {
        let folder = if cfg!(target_os = "macos") {
            "root/private/tmp"
        } else {
            "root/tmp"
        };
        self.tmp.path().join(folder).join(name)
    }

    /// Run `<command> <code> <args> --json` in a cleared environment.
    fn json(&self, command: &str, args: &[&str]) -> Value {
        let out = std::process::Command::cargo_bin("lysosome")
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
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn leftovers(&self, args: &[&str]) -> Vec<Value> {
        self.json("scan", args)["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "tmp-leftover")
            .cloned()
            .collect()
    }
}

#[test]
fn scan_lists_only_the_large_entry_for_review() {
    let fx = Fixture::new();
    let items = fx.leftovers(&[]);
    assert_eq!(items.len(), 1, "{items:?}");
    let f = &items[0];
    assert_eq!(
        f["path"],
        fx.entry("big").canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(f["status"], "REVIEW");
    assert_eq!(f["tier"], "review");
    assert!(f["size_bytes"].as_u64().unwrap() >= 101 * MIB as u64);
    assert!(f["last_activity"].is_string());
    assert!(f.get("cleanup").is_none_or(Value::is_null));
}

#[test]
fn clean_yes_leaves_the_folder_in_place() {
    let fx = Fixture::new();
    let id = fx.leftovers(&[])[0]["id"].as_str().unwrap().to_string();
    fx.json("clean", &["--yes"]);
    fx.json("clean", &["--only", &id, "--yes"]);
    fx.json("clean", &["--only", &id, "--permanent", "--yes"]);
    let file = fx.entry("big").join("file");
    assert_eq!(fs::metadata(file).unwrap().len(), 101 * MIB as u64);
}

#[test]
fn no_system_omits_the_entry() {
    assert!(Fixture::new().leftovers(&["--no-system"]).is_empty());
}

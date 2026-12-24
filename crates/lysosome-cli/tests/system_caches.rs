//! Linux system package caches are report-only. `LYSOSOME_SYSTEM_ROOT` points
//! the scan at fixture folders instead of `/var/cache`.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use assert_cmd::cargo::CommandCargoExt;
use serde_json::Value;

/// `(kind, folder, command)`.
const CACHES: [(&str, &str, &str); 4] = [
    ("apt-cache", "var/cache/apt", "sudo apt-get clean"),
    ("dnf-cache", "var/cache/dnf", "sudo dnf clean all"),
    ("libdnf5-cache", "var/cache/libdnf5", "sudo dnf clean all"),
    (
        "rpm-ostree-cache",
        "var/cache/rpm-ostree",
        "rpm-ostree cleanup -m",
    ),
];

struct Fixture {
    tmp: tempfile::TempDir,
}

impl Fixture {
    fn new(with_caches: bool) -> Self {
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
        let fx = Fixture { tmp };
        if with_caches {
            for (_, folder, _) in CACHES {
                fs::create_dir_all(fx.file(folder).parent().unwrap()).unwrap();
                fs::write(fx.file(folder), vec![1u8; 8192]).unwrap();
            }
        }
        fx
    }

    fn file(&self, folder: &str) -> PathBuf {
        self.tmp.path().join("root").join(folder).join("sub/pkg")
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

    fn system_items(&self, args: &[&str]) -> Vec<Value> {
        self.json("scan", args)["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| CACHES.iter().any(|c| f["kind"] == c.0))
            .cloned()
            .collect()
    }
}

#[test]
fn scan_lists_each_cache_for_review_with_its_command() {
    let items = Fixture::new(true).system_items(&[]);
    assert_eq!(items.len(), CACHES.len());
    for (kind, _, command) in CACHES {
        let f = items.iter().find(|f| f["kind"] == kind).expect(kind);
        assert_eq!(f["status"], "REVIEW");
        assert_eq!(f["tier"], "review");
        assert!(f["size_bytes"].as_u64().unwrap() >= 8192);
        assert_eq!(f["details"]["native_command"], command);
    }
}

#[test]
fn clean_yes_leaves_the_caches_alone() {
    let fx = Fixture::new(true);
    fx.json("clean", &["--yes"]);
    fx.json("clean", &["--yes", "--only", "apt-cache"]);
    fx.json("clean", &["--yes", "--permanent", "--only", "*-cache"]);
    for (_, folder, _) in CACHES {
        assert_eq!(fs::read(fx.file(folder)).unwrap().len(), 8192, "{folder}");
    }
}

#[test]
fn unreadable_subfolder_marks_the_size_partial() {
    let fx = Fixture::new(true);
    let file = fx.file("var/cache/apt");
    let locked = file.parent().unwrap();
    fs::set_permissions(locked, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway; nothing to test then.
    let readable = fs::read_dir(locked).is_ok();
    let items = fx.system_items(&[]);
    fs::set_permissions(locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return;
    }
    let apt = items.iter().find(|f| f["kind"] == "apt-cache").unwrap();
    assert_eq!(apt["details"]["size_partial"], true);
}

#[test]
fn no_system_skip_and_absent_folders_omit_the_items() {
    let fx = Fixture::new(true);
    assert!(fx.system_items(&["--no-system"]).is_empty());
    let cache = fx.tmp.path().join("root/var/cache");
    assert!(fx
        .system_items(&["--skip", cache.to_str().unwrap()])
        .is_empty());
    assert!(Fixture::new(false).system_items(&[]).is_empty());
}

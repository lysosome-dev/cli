//! `--debug` session log and the `--version` install line.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use assert_cmd::cargo::CommandCargoExt;

/// Runs `lysosome` with an isolated HOME holding an empty `code` folder.
struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(tmp.path().join("home/code")).unwrap();
        Env { tmp }
    }

    fn home(&self) -> PathBuf {
        self.tmp.path().join("home")
    }

    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::cargo_bin("lysosome").expect("binary");
        cmd.env_clear()
            .env("HOME", self.home())
            .env("LYSOSOME_SYSTEM_ROOT", self.home())
            .env("GIT_CONFIG_GLOBAL", self.tmp.path().join("gitconfig"))
            .env("PATH", "/usr/bin:/bin")
            .args(args)
            .output()
            .expect("run lysosome")
    }

    /// Every file under HOME's state folders whose name says it is a debug log.
    fn logs(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack = vec![self.home()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("session-"))
                {
                    found.push(p);
                }
            }
        }
        found
    }
}

fn scan_args(env: &Env, extra: &[&str]) -> Vec<String> {
    let mut v = vec!["scan".to_string(), "--no-system".to_string()];
    v.push(env.home().join("code").to_string_lossy().into_owned());
    v.push(env.home().join("missing").to_string_lossy().into_owned());
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn run_scan(env: &Env, extra: &[&str]) -> Output {
    let args = scan_args(env, extra);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    env.run(&refs)
}

fn printed_path(out: &Output) -> PathBuf {
    let err = String::from_utf8_lossy(&out.stderr);
    let line = err
        .lines()
        .find_map(|l| l.strip_prefix("debug log: "))
        .unwrap_or_else(|| panic!("no `debug log:` line in stderr:\n{err}"));
    PathBuf::from(line.trim())
}

#[test]
fn scan_debug_prints_a_path_and_the_file_exists() {
    let env = Env::new();
    let out = run_scan(&env, &["--debug"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = printed_path(&out);
    assert!(path.is_file(), "{} should exist", path.display());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("detector"), "detectors are logged:\n{text}");
    assert!(text.contains("skipped"), "skips are logged:\n{text}");
    assert!(text.contains("command: lysosome scan"), "{text}");
}

#[test]
fn the_log_has_no_home_path() {
    let env = Env::new();
    let out = run_scan(&env, &["--debug"]);
    let text = fs::read_to_string(printed_path(&out)).unwrap();
    for home in [env.home(), fs::canonicalize(env.home()).unwrap()] {
        let h = home.to_string_lossy();
        assert!(!text.contains(h.as_ref()), "home {h} leaked:\n{text}");
    }
    // The paths are still there, home replaced by `~`.
    assert!(text.contains("~/missing"), "{text}");
}

#[test]
fn worktrees_and_clean_write_logs_too() {
    for sub in ["worktrees", "clean"] {
        let env = Env::new();
        let code = env.home().join("code");
        let out = env.run(&[sub, code.to_str().unwrap(), "--debug"]);
        assert!(
            out.status.success(),
            "{sub}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = fs::read_to_string(printed_path(&out)).unwrap();
        assert!(text.contains(&format!("command: lysosome {sub}")), "{text}");
        assert!(
            !text.contains(env.home().to_string_lossy().as_ref()),
            "{text}"
        );
    }
}

#[test]
fn without_debug_no_log_is_created() {
    let env = Env::new();
    let out = run_scan(&env, &[]);
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("debug log"));
    assert!(env.logs().is_empty(), "{:?}", env.logs());
}

#[test]
fn version_names_the_install_method_or_omits_it() {
    let env = Env::new();
    let out = env.run(&["--version"]);
    let text = String::from_utf8_lossy(&out.stdout);
    // The test binary sits in target/, so the method is unknown: no line.
    assert!(!text.contains("installed via"), "{text}");
    assert!(text.starts_with("lysosome "), "{text}");
}

#[test]
fn version_install_line_for_cargo_installs() {
    let env = Env::new();
    // A copy of the binary in $CARGO_HOME/bin, recorded by `cargo install`.
    let cargo_home = env.tmp.path().join("cargo");
    let bin = cargo_home.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("lysosome");
    fs::copy(Command::cargo_bin("lysosome").unwrap().get_program(), &exe).unwrap();
    fs::write(
        cargo_home.join(".crates.toml"),
        "[v1]\n\"lysosome 0.5.1 (registry+https://github.com/rust-lang/crates.io-index)\" = [\"lysosome\"]\n",
    )
    .unwrap();
    let out = Command::new(Path::new(&exe))
        .env_clear()
        .env("HOME", env.home())
        .env("LYSOSOME_SYSTEM_ROOT", env.home())
        .env("CARGO_HOME", &cargo_home)
        .arg("--version")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("installed via: cargo"), "{text}");
}

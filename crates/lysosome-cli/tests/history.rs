//! `lysosome history` end to end against a fixture action log in an
//! isolated HOME. It must validate against schema/history.schema.json and
//! must write nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::cargo::CommandCargoExt;
use serde_json::Value;

const LOG: &str = r#"{"ts":"2026-01-01T00:00:00Z","action":"trash","target":"/p/a","outcome":"attempt"}
{"ts":"2026-01-01T00:00:01Z","action":"trash","target":"/p/a/node_modules","paths":["/p/a/node_modules"],"size_bytes":100,"freed_bytes":100,"trashed_bytes":100,"outcome":"done","destination":"Trash","message":"ok","actor":"claude-code"}
{"ts":"2026-01-02T00:00:00Z","action":"command","target":"npm cache","size_bytes":50,"freed_bytes":50,"trashed_bytes":0,"outcome":"done","destination":"command","message":"ok"}
{"ts":"2026-01-03T00:00:00Z","action":"trash","target":"/p/b/target","size_bytes":70,"freed_bytes":0,"trashed_bytes":0,"outcome":"skipped","message":"changed since the scan","actor":"claude-code"}
{"ts":"2026-01-04T00:00:00Z","action":"trash","target":"/p/c/dist","size_bytes":30,"outcome":"failed","message":"trash refused","actor":"claude-code"}
{"ts":"2026-01-05T00:00:00Z","action":"trash","target":"/p/d/.venv","size_bytes":10,"freed_bytes":10,"trashed_bytes":10,"outcome":"done","destination":"Trash","message":"ok","actor":"claude-code"}
"#;

fn log_path(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Logs/lysosome/actions.log")
    } else {
        home.join(".local/state/lysosome/actions.log")
    }
}

fn run(home: &Path, args: &[&str]) -> (String, bool) {
    let out = Command::cargo_bin("lysosome")
        .unwrap()
        .arg("history")
        .args(args)
        .env("HOME", home)
        .env("NO_COLOR", "1")
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap();
    (String::from_utf8(out.stdout).unwrap(), out.status.success())
}

fn validate(doc: &Value) {
    let schema: Value = serde_json::from_str(
        &fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/history.schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let v = jsonschema::draft202012::new(&schema).expect("schema compiles");
    let errors: Vec<String> = v
        .iter_errors(doc)
        .map(|e| format!("{} at {}", e, e.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "schema violations:\n{}",
        errors.join("\n")
    );
}

#[test]
fn limit_json_validates_and_nothing_is_written() {
    let tmp = tempfile::tempdir().unwrap();
    let log = log_path(tmp.path());
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, LOG).unwrap();
    let before = fs::read(&log).unwrap();

    let (out, ok) = run(tmp.path(), &["--limit", "3", "--json"]);
    assert!(ok);
    let v: Value = serde_json::from_str(&out).unwrap();
    validate(&v);
    assert_eq!(v["operations"].as_array().unwrap().len(), 3);
    assert_eq!(v["operations"][0]["target"], "/p/d/.venv");

    let (text, ok) = run(tmp.path(), &[]);
    assert!(ok);
    assert!(text.contains("claude-code / trash"), "{text}");
    assert!(text.contains("reason: changed since the scan"), "{text}");

    assert_eq!(fs::read(&log).unwrap(), before, "log was modified");
}

#[test]
fn missing_log_is_friendly_and_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (text, ok) = run(tmp.path(), &[]);
    assert!(ok);
    assert!(text.starts_with("No cleanups recorded yet"), "{text}");
    let (out, ok) = run(tmp.path(), &["--json"]);
    assert!(ok);
    let v: Value = serde_json::from_str(&out).unwrap();
    validate(&v);
    assert!(v["operations"].as_array().unwrap().is_empty());
    assert!(!log_path(tmp.path()).exists());
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

    // An empty file too.
    let log = log_path(tmp.path());
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "").unwrap();
    let (text, ok) = run(tmp.path(), &[]);
    assert!(ok && text.starts_with("No cleanups recorded yet"), "{text}");
}

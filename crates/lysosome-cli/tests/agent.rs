//! Agent ergonomics end to end: `scan --summary`, plan tokens
//! (`clean --plan-token` / `--plan`), `clean --empty-own-trash`, and the
//! MCP background clean (`clean_status`). Isolated HOME and a fake Trash
//! (LYSOSOME_TRASH_DIR), so nothing touches the real home folder.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Fixture {
    _tmp: tempfile::TempDir,
    dest: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let out = Command::new("bash")
            .arg(repo_root().join("tests/fixtures/make_projects.sh"))
            .arg(tmp.path().join("fx"))
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .expect("run fixture script");
        assert!(
            out.status.success(),
            "fixture script failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let dest = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        Fixture { _tmp: tmp, dest }
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.dest.join(rel)
    }

    fn s(&self, rel: &str) -> String {
        self.p(rel).to_string_lossy().into_owned()
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("lysosome").unwrap();
        cmd.env("HOME", self.dest.join("home"))
            .env("LYSOSOME_SYSTEM_ROOT", self.dest.join("home"))
            .env("GIT_CONFIG_GLOBAL", self.dest.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("NO_COLOR", "1")
            .env("LYSOSOME_TRASH_DIR", self.dest.join("fake-trash"))
            .env_remove("LYSOSOME_ACTOR")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("LYSOSOME_MCP_WAIT_SECS")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .current_dir(&self.dest);
        cmd
    }

    fn json(&self, args: &[&str]) -> (Value, bool) {
        let out = self.cmd().args(args).output().unwrap();
        let v = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?}: {e}\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (v, out.status.success())
    }

    fn session(&self, env: &[(&str, &str)], requests: &[Value]) -> BTreeMap<i64, Value> {
        let mut cmd = self.cmd();
        for (k, v) in env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for r in requests {
                writeln!(stdin, "{r}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let mut replies = BTreeMap::new();
        for line in String::from_utf8(out.stdout).unwrap().lines() {
            let v: Value = serde_json::from_str(line).expect("stdout line is JSON");
            replies.insert(v["id"].as_i64().expect("reply has an id"), v);
        }
        replies
    }
}

fn validate(schema: &str, doc: &Value) {
    let schema: Value =
        serde_json::from_str(&fs::read_to_string(repo_root().join("schema").join(schema)).unwrap())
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

fn call(id: i64, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } })
}

fn init() -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": { "name": "test", "version": "0" } } })
}

fn doc(reply: &Value) -> (Value, bool) {
    let r = &reply["result"];
    let text = r["content"][0]["text"].as_str().expect("text content");
    (
        serde_json::from_str(text).expect("tool text is JSON"),
        r["isError"].as_bool().unwrap(),
    )
}

#[test]
fn scan_summary_is_small_and_adds_up() {
    let fx = Fixture::new();
    let code = fx.s("code");
    let (full, ok) = fx.json(&["scan", &code, "--no-system", "--offline", "--json"]);
    assert!(ok);
    let (sum, ok) = fx.json(&[
        "scan",
        &code,
        "--no-system",
        "--offline",
        "--json",
        "--summary",
        "--top",
        "2",
    ]);
    assert!(ok, "{sum:#}");
    assert_eq!(sum["kind"], "summary");
    validate("summary.schema.json", &sum);
    assert!(sum.get("findings").is_some_and(Value::is_u64));
    assert_eq!(sum["summary"], full["summary"]);
    assert!(sum["top"].as_array().unwrap().len() <= 2);
    let findings = full["findings"].as_array().unwrap();
    let removable: u64 = findings
        .iter()
        .filter(|f| f["status"] == "REMOVABLE")
        .map(|f| f["size_bytes"].as_u64().unwrap())
        .sum();
    assert_eq!(sum["by_status"]["REMOVABLE"]["bytes"], removable);
    assert_eq!(sum["findings"], findings.len());

    // Human summary and the worktrees command take it too.
    let out = fx
        .cmd()
        .args(["scan", &code, "--no-system", "--offline", "--summary"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Reclaimable now"));
    let (wt, ok) = fx.json(&["worktrees", &code, "--offline", "--json", "--summary"]);
    assert!(ok && wt["kind"] == "summary", "{wt:#}");
}

#[test]
fn plan_token_cleans_exactly_the_dry_run_once() {
    let fx = Fixture::new();
    let code = fx.s("code");
    let (plan, ok) = fx.json(&[
        "clean",
        &code,
        "--artifacts",
        "--offline",
        "--only",
        "target",
        "--plan-token",
        "--json",
    ]);
    assert!(ok, "{plan:#}");
    validate("clean.schema.json", &plan);
    let token = plan["plan_token"].as_str().expect("token").to_string();
    let planned: Vec<String> = plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_string())
        .collect();
    assert!(!planned.is_empty());
    assert!(fx.p("code/old-web/dist").exists());

    // --plan without --yes is a dry run of exactly that plan.
    let (again, ok) = fx.json(&["clean", "--plan", &token, "--json"]);
    assert!(ok && again["mode"] == "dry_run", "{again:#}");
    assert_eq!(again["items"].as_array().unwrap().len(), planned.len());
    // Options come from the plan.
    let out = fx
        .cmd()
        .args(["clean", "--plan", &token, "--caches"])
        .output()
        .unwrap();
    assert!(!out.status.success());

    let (done, ok) = fx.json(&["clean", "--plan", &token, "--yes", "--json"]);
    assert!(ok, "{done:#}");
    assert_eq!(done["mode"], "execute");
    validate("clean.schema.json", &done);
    assert_eq!(done["summary"]["done"], planned.len());
    for p in &planned {
        assert!(!Path::new(p).exists(), "{p} cleaned");
    }
    assert!(fx.p("code/old-web/dist").exists(), "not in the plan");

    let (gone, ok) = fx.json(&["clean", "--plan", &token, "--yes", "--json"]);
    assert!(!ok);
    assert_eq!(gone["error"]["code"], "plan_unknown", "{gone:#}");
    let (bad, ok) = fx.json(&["clean", "--plan", "../x", "--json"]);
    assert!(!ok && bad["error"]["code"] == "plan_invalid", "{bad:#}");
}

#[test]
fn empty_own_trash_deletes_only_what_lysosome_trashed() {
    let fx = Fixture::new();
    let code = fx.s("code");
    let trash = fx.p("fake-trash");
    fs::create_dir_all(&trash).unwrap();
    fs::write(trash.join("users-own-file"), b"keep me").unwrap();

    let (empty, ok) = fx.json(&["clean", "--empty-own-trash", "--json"]);
    assert!(ok, "{empty:#}");
    assert_eq!(empty["summary"]["ready_items"], 0);

    let (done, ok) = fx.json(&[
        "clean",
        &code,
        "--artifacts",
        "--offline",
        "--only",
        "target",
        "--yes",
        "--json",
    ]);
    assert!(ok, "{done:#}");
    let trashed = done["summary"]["trashed_bytes"].as_u64().unwrap();
    assert!(trashed > 0);

    let (dry, ok) = fx.json(&["clean", "--empty-own-trash", "--json"]);
    assert!(ok, "{dry:#}");
    assert_eq!(dry["mode"], "dry_run");
    validate("empty-own-trash.schema.json", &dry);
    assert_eq!(dry["summary"]["ready_items"], done["summary"]["done"]);
    assert!(dry["summary"]["ready_bytes"].as_u64().unwrap() > 0);
    let in_trash = fs::read_dir(&trash).unwrap().count();
    assert!(in_trash >= 2);

    let (ran, ok) = fx.json(&["clean", "--empty-own-trash", "--yes", "--json"]);
    assert!(ok, "{ran:#}");
    validate("empty-own-trash.schema.json", &ran);
    assert_eq!(ran["summary"]["done"], dry["summary"]["ready_items"]);
    assert_eq!(ran["summary"]["freed_bytes"], dry["summary"]["ready_bytes"]);
    let left: Vec<_> = fs::read_dir(&trash)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["users-own-file"], "only our entries were deleted");

    let (after, _) = fx.json(&["clean", "--empty-own-trash", "--json"]);
    assert_eq!(after["summary"]["ready_items"], 0);
    // Never mixed with a normal clean.
    let out = fx
        .cmd()
        .args(["clean", "--empty-own-trash", "--caches"])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn mcp_plan_tokens_summary_and_background_clean() {
    let fx = Fixture::new();
    let code = fx.s("code");
    let r = fx.session(
        &[],
        &[
            init(),
            call(
                2,
                "scan",
                json!({ "roots": [code], "no_system": true, "offline": true, "summary": true, "top": 3 }),
            ),
            call(
                3,
                "clean",
                json!({ "roots": [code], "artifacts": true, "offline": true, "only": ["target"] }),
            ),
            call(4, "clean", json!({ "plan": "nothex", "confirm": true })),
            call(5, "clean_status", json!({})),
        ],
    );
    let (sum, err) = doc(&r[&2]);
    assert!(!err && sum["kind"] == "summary", "{sum:#}");
    assert!(sum["top"].as_array().unwrap().len() <= 3);
    let (plan, err) = doc(&r[&3]);
    assert!(!err, "{plan:#}");
    let token = plan["plan_token"]
        .as_str()
        .expect("MCP dry runs return a token");
    let n = plan["items"].as_array().unwrap().len();
    assert!(n > 0);
    let (bad, err) = doc(&r[&4]);
    assert!(err && bad["error"]["code"] == "usage", "{bad:#}");
    let (none, err) = doc(&r[&5]);
    assert!(err && none["error"]["code"] == "no_job", "{none:#}");

    // A confirm that doesn't finish within the wait comes back as a job;
    // clean_status then returns the result.
    let mut reqs = vec![
        init(),
        call(2, "clean", json!({ "plan": token, "confirm": true })),
    ];
    for i in 3..13 {
        reqs.push(call(i, "clean_status", json!({})));
    }
    let r = fx.session(&[("LYSOSOME_MCP_WAIT_SECS", "0")], &reqs);
    let mut result = None;
    for i in 2..13 {
        let (d, err) = doc(&r[&i]);
        if d["status"] == "running" {
            assert!(
                d["job"].as_str().is_some_and(|j| j.starts_with("clean-")),
                "{d:#}"
            );
            continue;
        }
        if result.is_none() && d.get("mode").is_some() {
            assert!(!err, "{d:#}");
            result = Some(d);
        } else {
            assert_eq!(d["error"]["code"], "no_job", "after the result: {d:#}");
        }
    }
    let result = result.expect("the clean finished within the polls");
    assert_eq!(result["mode"], "execute");
    assert_eq!(result["summary"]["done"], n);
    assert!(!fx.p("code/old-rust/target").exists());
}

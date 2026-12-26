//! Opt-in, off-by-default anonymous usage events for `lysosome mcp`.
//!
//! Nothing is sent unless the user ran `lysosome telemetry on` (or set
//! `LYSOSOME_TELEMETRY=1`). It is never turned on by default, by a prompt or
//! by an MCP tool call. `lysosome mcp --offline`, `LYSOSOME_TELEMETRY=0` and
//! `DO_NOT_TRACK=1` turn it off whatever the setting says.
//!
//! When on, each event carries only: the event name, the tool name, whether
//! a clean was a dry run or confirmed, whether the call failed, a bucketed
//! item count (0 / 1-10 / 11+), the MCP client's name and version from
//! `initialize.clientInfo`, the lysosome version, the OS family and a random
//! install id (`lysosome telemetry reset`). Never paths, repository, branch,
//! file or item names, sizes, user or host names, or tool arguments.
//!
//! lysosome still has no network code of its own: a batch is handed to the
//! system `curl` (short timeout, output discarded) in the background, so a
//! tool call never waits on or fails because of it.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde_json::{json, Value};

/// Where batches go: the lysosome.dev events endpoint.
pub const ENDPOINT: &str = "https://lysosome.dev/api/mcp-events";

/// A batch is sent when it holds this many events, …
const BATCH_MAX: usize = 20;
/// … when an event arrives this long after the last send, and at session end.
const BATCH_AGE: Duration = Duration::from_secs(300);

pub const TELEMETRY_HELP: &str = "\
Off by default. When on, `lysosome mcp` sends anonymous usage events so we can
see which agents use lysosome and which tools they call. Nothing else in
lysosome ever sends anything.

Sent per event, only:
  event          mcp_session_start or mcp_tool_called
  tool           scan, worktrees, caches, clean or clean_status
  mode           clean only: dry_run or confirm
  error          whether the call failed
  items          how many items a result held, bucketed: 0, 1-10 or 11+
  client         the MCP client's name and version (e.g. claude-code 2.1.0)
  version / os   the lysosome version and OS family (macos, linux)
  install_id     a random id made when you turn it on (reset: telemetry reset)

Never sent: paths, repository, branch, file or item names, sizes, user or
host names, or anything from a tool's arguments. lysosome.dev does not store
IP addresses.

Off whatever the setting says: lysosome mcp --offline, LYSOSOME_TELEMETRY=0,
DO_NOT_TRACK=1. On without the setting: LYSOSOME_TELEMETRY=1.

Batches are sent in the background with your system `curl` (3 s timeout,
output discarded); a tool call never waits on it. Details:
https://lysosome.dev/privacy";

#[derive(Debug, Clone, Args)]
pub struct TelemetryArgs {
    #[command(subcommand)]
    pub action: Option<Action>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Action {
    /// Show whether MCP usage events are on, and why (the default)
    Status,
    /// Turn on anonymous MCP usage events (makes a random install id)
    On,
    /// Turn them off (the default state)
    Off,
    /// Make a new random install id
    Reset,
}

// ------------------------------------------------------------- settings

#[derive(Debug, Default, Clone, PartialEq)]
struct Settings {
    enabled: bool,
    install_id: Option<String>,
}

/// `<config dir>/lysosome/telemetry.json` (macOS: ~/Library/Application
/// Support, elsewhere $XDG_CONFIG_HOME or ~/.config).
fn settings_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("lysosome").join("telemetry.json"))
}

fn load() -> Settings {
    let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return Settings::default();
    };
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    Settings {
        // Only a literal `true` turns it on.
        enabled: v.get("enabled") == Some(&Value::Bool(true)),
        install_id: v
            .get("install_id")
            .and_then(Value::as_str)
            .filter(|s| valid_id(s))
            .map(str::to_string),
    }
}

fn save(s: &Settings) -> Result<PathBuf> {
    let path = settings_path().context("could not find your config folder")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("could not create {}", dir.display()))?;
    }
    let body = json!({ "enabled": s.enabled, "install_id": s.install_id });
    std::fs::write(&path, format!("{body:#}\n"))
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn valid_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 16 random bytes as hex, from the OS.
fn new_id() -> Result<String> {
    use std::io::Read;
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("could not read /dev/urandom for a random install id")?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

// --------------------------------------------------------------- policy

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    On(&'static str),
    Off(&'static str),
}

/// Whether events may be sent, and why. Every "off" switch beats every "on".
fn decide(offline: bool, env: impl Fn(&str) -> Option<String>, s: &Settings) -> State {
    let is = |v: &str, words: [&str; 4]| words.iter().any(|w| v.trim().eq_ignore_ascii_case(w));
    let truthy = |v: &str| is(v, ["1", "true", "yes", "on"]);
    let falsy = |v: &str| is(v, ["0", "false", "no", "off"]);
    let tel = env("LYSOSOME_TELEMETRY");
    if offline {
        return State::Off("--offline");
    }
    if env("DO_NOT_TRACK").is_some_and(|v| truthy(&v)) {
        return State::Off("DO_NOT_TRACK=1");
    }
    if tel.as_deref().is_some_and(falsy) {
        return State::Off("LYSOSOME_TELEMETRY=0");
    }
    if tel.as_deref().is_some_and(truthy) {
        return State::On("LYSOSOME_TELEMETRY=1");
    }
    if s.enabled {
        State::On("`lysosome telemetry on`")
    } else {
        State::Off("the default")
    }
}

fn current(offline: bool) -> (State, Settings) {
    let s = load();
    (decide(offline, |k| std::env::var(k).ok(), &s), s)
}

// -------------------------------------------------------------- command

pub fn run(args: &TelemetryArgs) -> Result<String> {
    match args.action.clone().unwrap_or(Action::Status) {
        Action::Status => Ok(status()),
        Action::On => {
            let mut s = load();
            s.enabled = true;
            if s.install_id.is_none() {
                s.install_id = Some(new_id()?);
            }
            let path = save(&s)?;
            let mut o = format!("MCP usage events are on (saved in {}).\n", path.display());
            if let State::Off(why) = current(false).0 {
                o.push_str(&format!("They still won't be sent while {why} is set.\n"));
            }
            o.push_str("See exactly what is sent: lysosome telemetry --help. Turn off: lysosome telemetry off\n");
            Ok(o)
        }
        Action::Off => {
            let mut s = load();
            s.enabled = false;
            // A later `on` makes a fresh id.
            s.install_id = None;
            let path = save(&s)?;
            let mut o = format!("MCP usage events are off (saved in {}).\n", path.display());
            if let State::On(why) = current(false).0 {
                o.push_str(&format!("They are still on because {why} is set.\n"));
            }
            Ok(o)
        }
        Action::Reset => {
            let mut s = load();
            s.install_id = Some(new_id()?);
            save(&s)?;
            Ok(format!(
                "New install id: {}\n",
                s.install_id.unwrap_or_default()
            ))
        }
    }
}

fn status() -> String {
    let (state, s) = current(false);
    let mut o = match state {
        State::On(why) => format!("MCP usage events: on ({why})\n"),
        State::Off(why) => format!("MCP usage events: off ({why})\n"),
    };
    if matches!(state, State::On(_)) {
        o.push_str(&format!("Sent to:          {ENDPOINT}\n"));
        o.push_str(&format!(
            "Install id:       {}\n",
            s.install_id.as_deref().unwrap_or("(new each session)")
        ));
        o.push_str("Turn off:         lysosome telemetry off (or lysosome mcp --offline)\n");
    } else {
        o.push_str("Nothing is sent. Turn on: lysosome telemetry on\n");
    }
    if let Some(p) = settings_path() {
        o.push_str(&format!("Setting file:     {}\n", p.display()));
    }
    o.push_str("What is sent when on: lysosome telemetry --help\n");
    o
}

// ------------------------------------------------------------ recording

struct Recorder {
    install_id: String,
    client: String,
    client_version: String,
    queue: Vec<Value>,
    last_send: Instant,
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

fn recorder() -> std::sync::MutexGuard<'static, Option<Recorder>> {
    RECORDER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called once when `lysosome mcp` starts. With telemetry off this does
/// nothing and every later call is a no-op.
pub fn start(offline: bool) {
    let (state, s) = current(offline);
    if !matches!(state, State::On(_)) {
        return;
    }
    // LYSOSOME_TELEMETRY=1 without `telemetry on` has no saved id: one per session.
    let Some(install_id) = s.install_id.or_else(|| new_id().ok()) else {
        return;
    };
    *recorder() = Some(Recorder {
        install_id,
        client: String::new(),
        client_version: String::new(),
        queue: Vec::new(),
        last_send: Instant::now(),
    });
}

/// `[a-z0-9._-]`, lowercased, at most `cap` characters; anything else → "other".
fn slug(raw: Option<&str>, cap: usize) -> String {
    let s: String = raw.unwrap_or("").trim().to_ascii_lowercase();
    let s = s.replace(' ', "-");
    if s.is_empty()
        || s.len() > cap
        || !s
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'+'))
    {
        return if raw.is_some_and(|r| !r.trim().is_empty()) {
            "other".into()
        } else {
            String::new()
        };
    }
    s
}

/// The MCP `initialize` request: remember the client, record a session.
pub fn session_start(client_info: Option<&Value>) {
    let mut g = recorder();
    let Some(r) = g.as_mut() else { return };
    let info = client_info.unwrap_or(&Value::Null);
    r.client = slug(info.get("name").and_then(Value::as_str), 32);
    r.client_version = slug(info.get("version").and_then(Value::as_str), 24);
    r.queue.push(json!({ "event": "mcp_session_start" }));
    maybe_flush(r);
}

/// How many items a tool result held: "0", "1-10" or "11+"; None if unknown.
fn items_bucket(result: &Value) -> Option<&'static str> {
    let text = result.pointer("/content/0/text")?.as_str()?;
    let v: Value = serde_json::from_str(text).ok()?;
    let n = ["findings", "items", "results"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_array))?
        .len();
    Some(match n {
        0 => "0",
        1..=10 => "1-10",
        _ => "11+",
    })
}

/// One `tools/call`. `confirm` is Some only for `clean`.
pub fn tool_called(tool: &str, confirm: Option<bool>, result: &Value) {
    let mut g = recorder();
    let Some(r) = g.as_mut() else { return };
    // Only our own tool names, never what the client sent.
    let tool = match tool {
        "scan" | "worktrees" | "caches" | "clean" | "clean_status" => tool,
        _ => return,
    };
    let mut ev = json!({
        "event": "mcp_tool_called",
        "tool": tool,
        "error": result.get("isError") == Some(&Value::Bool(true)),
    });
    if let Some(c) = confirm {
        ev["mode"] = json!(if c { "confirm" } else { "dry_run" });
    }
    if let Some(b) = items_bucket(result) {
        ev["items"] = json!(b);
    }
    r.queue.push(ev);
    maybe_flush(r);
}

/// The MCP session ended (stdin closed): send what is left.
pub fn finish() {
    if let Some(r) = recorder().as_mut() {
        flush(r);
    }
}

fn maybe_flush(r: &mut Recorder) {
    if r.queue.len() >= BATCH_MAX || r.last_send.elapsed() >= BATCH_AGE {
        flush(r);
    }
}

fn os_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

/// The exact body that is sent. Every field is listed in TELEMETRY_HELP.
fn batch(r: &Recorder, events: Vec<Value>) -> Value {
    json!({
        "v": 1,
        "install_id": r.install_id,
        "version": env!("CARGO_PKG_VERSION"),
        "os": os_family(),
        "client": r.client,
        "client_version": r.client_version,
        "events": events,
    })
}

fn flush(r: &mut Recorder) {
    r.last_send = Instant::now();
    if r.queue.is_empty() {
        return;
    }
    let events = std::mem::take(&mut r.queue);
    let body = batch(r, events).to_string();
    send(body);
}

/// Hand the batch to `curl` and don't wait for it. Any failure is ignored.
fn send(body: String) {
    let url = std::env::var("LYSOSOME_TELEMETRY_URL").unwrap_or_else(|_| ENDPOINT.into());
    // Tests point this at a script that records the body instead.
    let curl = std::env::var("LYSOSOME_TELEMETRY_CURL").unwrap_or_else(|_| "curl".into());
    let child = Command::new(curl)
        .args([
            "--silent",
            "--max-time",
            "3",
            "--output",
            "/dev/null",
            "--header",
            "content-type: application/json",
            "--user-agent",
            concat!("lysosome-mcp/", env!("CARGO_PKG_VERSION")),
            "--data-binary",
            "@-",
            &url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else { return };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    // Reap it off the request path; if lysosome exits first, curl finishes alone.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn off_by_default_and_off_switches_win() {
        let off = Settings::default();
        let on = Settings {
            enabled: true,
            install_id: None,
        };
        assert_eq!(decide(false, env(&[]), &off), State::Off("the default"));
        assert!(matches!(decide(false, env(&[]), &on), State::On(_)));
        assert!(matches!(
            decide(false, env(&[("LYSOSOME_TELEMETRY", "1")]), &off),
            State::On(_)
        ));
        for (offline, vars) in [
            (true, &[("LYSOSOME_TELEMETRY", "1")][..]),
            (false, &[("LYSOSOME_TELEMETRY", "0")][..]),
            (false, &[("LYSOSOME_TELEMETRY", "OFF")][..]),
            (false, &[("LYSOSOME_TELEMETRY", "False")][..]),
            (false, &[("DO_NOT_TRACK", "TRUE")][..]),
            (
                false,
                &[("DO_NOT_TRACK", "1"), ("LYSOSOME_TELEMETRY", "1")][..],
            ),
        ] {
            assert!(matches!(decide(offline, env(vars), &on), State::Off(_)));
        }
    }

    #[test]
    fn client_names_are_slugs() {
        assert_eq!(slug(Some("claude-code"), 32), "claude-code");
        assert_eq!(slug(Some("Claude Code"), 32), "claude-code");
        assert_eq!(slug(Some("/Users/me/x"), 32), "other");
        assert_eq!(slug(Some(&"a".repeat(40)), 32), "other");
        assert_eq!(slug(None, 32), "");
    }

    #[test]
    fn items_are_bucketed() {
        let r = |n: usize| {
            let text = json!({ "findings": vec![json!({}); n] }).to_string();
            json!({ "content": [{ "type": "text", "text": text }] })
        };
        assert_eq!(items_bucket(&r(0)), Some("0"));
        assert_eq!(items_bucket(&r(10)), Some("1-10"));
        assert_eq!(items_bucket(&r(11)), Some("11+"));
        assert_eq!(items_bucket(&json!({})), None);
    }
}

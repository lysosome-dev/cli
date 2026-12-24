//! `lysosome history`: read-only view of the action log. Recent operations
//! grouped by actor and action, with freed / trashed / skipped / failed
//! counts and bytes, then the operations themselves. Never writes anything,
//! not even the log folder (the log is read, never opened for append).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use clap::Args;
use lysosome_core::{TOOL_NAME, TOOL_VERSION};
use serde_json::{json, Value};

use crate::ui::{human_bytes, plural, PathShortener};
use crate::{errors, GlobalArgs};

pub const HISTORY_HELP: &str = "\
Read-only: shows what `lysosome clean` did, from the action log. Recent
operations are grouped by actor (who asked: claude-code, mcp, scheduled,
\"you\" when unlabeled) and action (trash, command, worktree_remove,
empty_trash), with counts and bytes freed, trashed, skipped and failed. Below
that, the latest operations with their paths and the reason for any skip or
failure.

`freed` is disk free right now; `trashed` is in the Trash and frees disk
once the Trash is emptied. Schema: schema/history.schema.json.";

#[derive(Debug, Clone, Args)]
pub struct HistoryArgs {
    /// Show at most this many of the latest operations
    #[arg(long, value_name = "N", default_value_t = 10)]
    pub limit: usize,

    /// Machine-readable output (schema/history.schema.json)
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    pub ts: String,
    pub actor: Option<String>,
    pub action: String,
    pub target: String,
    pub paths: Vec<String>,
    pub outcome: String,
    pub bytes: u64,
    pub trashed_bytes: u64,
    pub destination: Option<String>,
    pub message: String,
}

impl Op {
    /// `freed`, `trashed`, `skipped` or `failed`.
    fn bucket(&self) -> &'static str {
        match self.outcome.as_str() {
            "skipped" => "skipped",
            "failed" => "failed",
            _ if self.trashed_bytes > 0 => "trashed",
            _ => "freed",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Counts {
    pub count: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub actor: Option<String>,
    pub action: String,
    pub last_ts: String,
    pub freed: Counts,
    pub trashed: Counts,
    pub skipped: Counts,
    pub failed: Counts,
}

/// Parse the log text: finished outcomes only (`attempt` lines and anything
/// unparseable are ignored), oldest first.
pub fn parse(raw: &str) -> Vec<Op> {
    raw.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| {
            let outcome = v["outcome"].as_str()?;
            if !matches!(outcome, "done" | "skipped" | "failed") {
                return None;
            }
            let s = |k: &str| v[k].as_str().map(String::from);
            let n = |k: &str| v[k].as_u64().unwrap_or(0);
            let freed = n("freed_bytes");
            let trashed = n("trashed_bytes");
            let size = n("size_bytes");
            Some(Op {
                ts: s("ts").unwrap_or_default(),
                actor: s("actor"),
                action: s("action").unwrap_or_else(|| "unknown".into()),
                target: s("target").unwrap_or_default(),
                paths: v["paths"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|p| p.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default(),
                outcome: outcome.to_string(),
                // Skipped and failed items freed nothing; show what was at stake.
                bytes: if outcome == "done" { freed } else { size },
                trashed_bytes: if outcome == "done" { trashed } else { 0 },
                destination: s("destination").filter(|d| !d.is_empty()),
                message: s("message").unwrap_or_default(),
            })
        })
        .collect()
}

/// The latest `limit` operations, newest first.
pub fn latest(mut ops: Vec<Op>, limit: usize) -> Vec<Op> {
    ops.reverse();
    ops.truncate(limit);
    ops
}

/// Group operations by (actor, action), most recently active group first.
pub fn group(ops: &[Op]) -> Vec<Group> {
    let mut map: BTreeMap<(Option<String>, String), Group> = BTreeMap::new();
    for op in ops {
        let g = map
            .entry((op.actor.clone(), op.action.clone()))
            .or_insert_with(|| Group {
                actor: op.actor.clone(),
                action: op.action.clone(),
                last_ts: String::new(),
                freed: Counts::default(),
                trashed: Counts::default(),
                skipped: Counts::default(),
                failed: Counts::default(),
            });
        if op.ts > g.last_ts {
            g.last_ts = op.ts.clone();
        }
        let (c, bytes) = match op.bucket() {
            "freed" => (&mut g.freed, op.bytes),
            "trashed" => (&mut g.trashed, op.trashed_bytes),
            "skipped" => (&mut g.skipped, op.bytes),
            _ => (&mut g.failed, op.bytes),
        };
        c.count += 1;
        c.bytes += bytes;
    }
    let mut groups: Vec<Group> = map.into_values().collect();
    groups.sort_by(|a, b| b.last_ts.cmp(&a.last_ts));
    groups
}

fn counts_json(c: &Counts) -> Value {
    json!({"count": c.count, "bytes": c.bytes})
}

pub fn to_json(log_path: &Path, ops: &[Op], groups: &[Group]) -> Value {
    json!({
        "schema_version": 1,
        "tool_version": TOOL_VERSION,
        "kind": "history",
        "log_path": log_path.to_string_lossy(),
        "groups": groups.iter().map(|g| json!({
            "actor": g.actor,
            "action": g.action,
            "last_ts": g.last_ts,
            "freed": counts_json(&g.freed),
            "trashed": counts_json(&g.trashed),
            "skipped": counts_json(&g.skipped),
            "failed": counts_json(&g.failed),
        })).collect::<Vec<_>>(),
        "operations": ops.iter().map(|o| json!({
            "ts": o.ts,
            "actor": o.actor,
            "action": o.action,
            "target": o.target,
            "paths": o.paths,
            "outcome": o.bucket(),
            "bytes": if o.bucket() == "trashed" { o.trashed_bytes } else { o.bytes },
            "destination": o.destination,
            "message": o.message,
        })).collect::<Vec<_>>(),
    })
}

fn to_text(log_path: &Path, ops: &[Op], groups: &[Group], p: &crate::ui::Painter) -> String {
    let home = dirs::home_dir();
    let short = PathShortener::new(home);
    if ops.is_empty() {
        return format!(
            "No cleanups recorded yet ({}).\nRun `{TOOL_NAME} clean --yes` to clean something; every action is logged here.\n",
            short.short(log_path)
        );
    }
    let mut out = String::new();
    out.push_str(&p.bold("Recent runs by actor and action"));
    out.push('\n');
    for g in groups {
        let who = g.actor.as_deref().unwrap_or("you");
        let part =
            |label: &str, c: &Counts| format!("{} {} ({})", c.count, label, human_bytes(c.bytes));
        out.push_str(&format!(
            "  {who} / {}: {}, {}, {}, {}\n",
            g.action,
            part("freed", &g.freed),
            part("trashed", &g.trashed),
            part("skipped", &g.skipped),
            part("failed", &g.failed),
        ));
    }
    out.push('\n');
    out.push_str(&p.bold(format!(
        "Latest {}",
        plural(ops.len() as u64, "operation", "operations")
    )));
    out.push('\n');
    for o in ops {
        let who = o.actor.as_deref().unwrap_or("you");
        let size = if o.bucket() == "trashed" {
            o.trashed_bytes
        } else {
            o.bytes
        };
        out.push_str(&format!(
            "  {}  {:<8} {}  {}  [{who}, {}]\n",
            o.ts,
            o.bucket(),
            human_bytes(size),
            short.short(Path::new(&o.target)),
            o.action
        ));
        if matches!(o.bucket(), "skipped" | "failed") && !o.message.is_empty() {
            out.push_str(&format!("      reason: {}\n", o.message));
        }
    }
    out.push_str(&p.dim(format!("\nAction log: {}\n", short.short(log_path))));
    out
}

pub fn run(args: &HistoryArgs, global: &GlobalArgs) -> Result<String> {
    let home = dirs::home_dir().ok_or(lysosome_core::Error::NoHomeDir)?;
    let log_path = crate::clean::action_log_path(&home);
    let raw = match std::fs::read(&log_path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(errors::fail(
                "action_log",
                format!("could not read the action log {}: {e}", log_path.display()),
                "check that the file is readable",
            ))
        }
    };
    let ops = latest(parse(&raw), args.limit);
    let groups = group(&ops);
    if args.json {
        let mut s = serde_json::to_string_pretty(&to_json(&log_path, &ops, &groups))?;
        s.push('\n');
        return Ok(s);
    }
    let p = crate::ui::Painter::new(crate::ui::color_enabled(
        global.no_color,
        crate::ui::stdout_is_tty(),
    ));
    Ok(to_text(&log_path, &ops, &groups, &p))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture log: two actors, every outcome, an attempt line and junk.
    pub const LOG: &str = r#"{"ts":"2026-01-01T00:00:00Z","action":"trash","target":"/p/a","outcome":"attempt"}
{"ts":"2026-01-01T00:00:01Z","action":"trash","target":"/p/a/node_modules","paths":["/p/a/node_modules"],"size_bytes":100,"freed_bytes":100,"trashed_bytes":100,"outcome":"done","destination":"Trash","message":"ok","actor":"claude-code"}
{"ts":"2026-01-02T00:00:00Z","action":"command","target":"npm cache","size_bytes":50,"freed_bytes":50,"trashed_bytes":0,"outcome":"done","destination":"command","message":"ok"}
not json
{"ts":"2026-01-03T00:00:00Z","action":"trash","target":"/p/b/target","size_bytes":70,"freed_bytes":0,"trashed_bytes":0,"outcome":"skipped","message":"changed since the scan","actor":"claude-code"}
{"ts":"2026-01-04T00:00:00Z","action":"trash","target":"/p/c/dist","size_bytes":30,"outcome":"failed","message":"trash refused","actor":"claude-code"}
{"ts":"2026-01-05T00:00:00Z","action":"trash","target":"/p/d/.venv","size_bytes":10,"freed_bytes":10,"trashed_bytes":10,"outcome":"done","destination":"Trash","message":"ok","actor":"claude-code"}
"#;

    #[test]
    fn ignores_attempts_and_junk() {
        assert_eq!(parse(LOG).len(), 5);
    }

    #[test]
    fn groups_by_actor_and_action() {
        let groups = group(&parse(LOG));
        assert_eq!(groups.len(), 2);
        let cc = &groups[0];
        assert_eq!(cc.actor.as_deref(), Some("claude-code"));
        assert_eq!(cc.action, "trash");
        assert_eq!((cc.trashed.count, cc.trashed.bytes), (2, 110));
        assert_eq!((cc.skipped.count, cc.skipped.bytes), (1, 70));
        assert_eq!((cc.failed.count, cc.failed.bytes), (1, 30));
        assert_eq!(cc.freed.count, 0);
        let me = &groups[1];
        assert_eq!(me.actor, None);
        assert_eq!((me.freed.count, me.freed.bytes), (1, 50));
    }

    #[test]
    fn limit_keeps_the_newest() {
        let ops = latest(parse(LOG), 2);
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].target, "/p/d/.venv");
        assert_eq!(ops[1].target, "/p/c/dist");
        // Groups cover only the operations shown.
        let g = group(&ops);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].trashed.count + g[0].failed.count, 2);
    }

    #[test]
    fn json_shape_and_limit() {
        let ops = latest(parse(LOG), 3);
        let v = to_json(Path::new("/log"), &ops, &group(&ops));
        assert_eq!(v["kind"], "history");
        assert_eq!(v["operations"].as_array().unwrap().len(), 3);
        assert_eq!(v["operations"][1]["outcome"], "failed");
        assert_eq!(v["operations"][2]["outcome"], "skipped");
        assert_eq!(v["operations"][2]["message"], "changed since the scan");
    }

    #[test]
    fn text_lists_skip_reason_and_empty_is_friendly() {
        let p = crate::ui::Painter::new(false);
        let ops = latest(parse(LOG), 10);
        let t = to_text(Path::new("/log"), &ops, &group(&ops), &p);
        assert!(t.contains("claude-code / trash: 0 freed"), "{t}");
        assert!(t.contains("reason: changed since the scan"), "{t}");
        let e = to_text(Path::new("/log"), &[], &[], &p);
        assert!(e.starts_with("No cleanups recorded yet"), "{e}");
    }
}

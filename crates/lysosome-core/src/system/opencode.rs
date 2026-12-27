//! OpenCode's database. It holds the session history, so it is `review`,
//! report only: the files are listed and `lstat`ed, never opened.

use super::{files, finish, real_dir, touched, Item, SystemEnv};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Tier};
use crate::walk::{is_within, skip_paths};

const CAT: Category = Category::AppCaches;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 1] = [("opencode", CAT, database)];

/// `opencode.db`, a release channel's `opencode-<channel>.db`, or a SQLite
/// sidecar of either.
fn is_database_file(name: &str) -> bool {
    let db = ["-wal", "-shm", "-journal"]
        .iter()
        .find_map(|s| name.strip_suffix(s))
        .unwrap_or(name);
    db == "opencode.db" || (db.starts_with("opencode-") && db.ends_with(".db"))
}

/// One item for every database file in `$XDG_DATA_HOME/opencode`
/// (`~/.local/share/opencode`, on macOS too).
fn database(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let data = env
        .var_path("XDG_DATA_HOME")
        .unwrap_or_else(|| ctx.home.join(".local/share"));
    let Some(dir) = real_dir(data.join("opencode")) else {
        return Vec::new();
    };
    // `--skip` paths are canonical.
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    let skip = skip_paths();
    let found: Vec<_> = files(&dir)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_database_file)
                && !is_within(p, &skip)
        })
        .collect();
    let Some(first) = found.first() else {
        return Vec::new();
    };
    // Named after the database itself, not its folder, which holds more.
    let main = dir.join("opencode.db");
    let path = if found.contains(&main) {
        main
    } else {
        first.clone()
    };
    let used = found.iter().filter_map(|p| touched(p)).max();
    let bytes = found
        .iter()
        .filter_map(|p| super::measure(p))
        .map(|(bytes, _)| bytes)
        .sum();
    finish(vec![Item::new(
        "opencode-database",
        CAT,
        path,
        "OpenCode database",
        Tier::Review,
    )
    .size(bytes)
    .last_activity(used)
    .reason("holds your OpenCode session history, report only")])
}

//! Files Claude Code saved from connectors: folders named
//! `connector-downloads` under `~/.claude/projects`. Report only: every
//! finding is `review` with no cleanup. Nothing else under `~/.claude`
//! (transcripts, for one) is listed or counted.
//!
//! The exact nesting is not specified, so folders are searched for up to
//! [`MAX_DEPTH`] levels down. Symlinks are never followed.

use std::path::{Path, PathBuf};

use super::{file_name, finish, list, lstat, real_dir, subdirs, Item, SystemEnv};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Tier};

const NAME: &str = "connector-downloads";

/// How far below `projects` a folder is looked for.
const MAX_DEPTH: usize = 5;

const CAT: Category = Category::AppCaches;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 1] =
    [("claude-connector-downloads", CAT, connector_downloads)];

fn connector_downloads(_env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    scan_projects(
        &ctx.home.join(".claude/projects"),
        &crate::walk::skip_paths(),
    )
}

fn scan_projects(projects: &Path, skip: &[PathBuf]) -> Vec<Finding> {
    // `--skip` paths are canonical, so compare canonical paths.
    let Some(projects) =
        real_dir(projects.to_path_buf()).and_then(|p| std::fs::canonicalize(p).ok())
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    search(&projects, MAX_DEPTH, skip, &mut found);
    let items = found
        .into_iter()
        .map(|path| {
            let name = path.strip_prefix(&projects).unwrap_or(&path);
            let name = name.to_string_lossy().into_owned();
            // Newest change to the folder or a direct child; reads don't count.
            let modified = list(&path)
                .map(|e| e.path())
                .chain([path.clone()])
                .filter_map(|p| lstat(&p)?.modified().ok())
                .max();
            Item::new("claude-connector-downloads", CAT, path, name, Tier::Review)
                .last_activity(modified)
                .reason("files Claude Code saved from connectors, report only")
        })
        .collect();
    finish(items)
}

/// Collect non-empty [`NAME`] folders at most `depth` levels below `dir`.
fn search(dir: &Path, depth: usize, skip: &[PathBuf], found: &mut Vec<PathBuf>) {
    for sub in subdirs(dir) {
        if crate::walk::is_within(&sub, skip) {
            continue;
        }
        if file_name(&sub) == NAME {
            // Sizing can't leave out a subfolder, so a skip inside the folder
            // leaves the whole folder out.
            if list(&sub).next().is_some() && !skip.iter().any(|s| s.starts_with(&sub)) {
                found.push(sub);
            }
        } else if depth > 1 {
            search(&sub, depth - 1, skip, found);
        }
    }
}

//! `clean --empty-own-trash`: permanently delete what lysosome itself moved
//! to the Trash, and nothing else.
//!
//! The list comes from the action log (`trashed[].location` of `done`
//! entries). An entry is only deleted when it is still where lysosome put
//! it: a direct child of a Trash folder, not a symlink, and still named
//! after the folder it was (macOS and the freedesktop trash add a suffix on
//! name clashes). Anything the user already emptied or put back is "gone";
//! anything that doesn't look like ours is refused. Other items in the
//! Trash are never listed or touched.

use std::collections::BTreeMap;
use std::fs;
use std::io::BufRead;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use super::execute::delete_permanently;
use super::recheck;
use super::ActionLog;
use crate::model::lossy_path;

/// What `--empty-own-trash` would do with one logged Trash entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnTrashState {
    /// Still in the Trash where lysosome put it: will be deleted.
    Ready,
    /// No longer there (emptied, put back or deleted already).
    Gone,
    /// There, but it can't be shown to be ours: never deleted.
    Refused,
}

/// One entry lysosome moved to the Trash, as found now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnTrashEntry {
    /// Where it was before it went to the Trash.
    #[serde(with = "lossy_path")]
    pub original: PathBuf,
    /// Where it is in the Trash.
    #[serde(with = "lossy_path")]
    pub location: PathBuf,
    /// When it was trashed (the log entry's `ts`).
    pub trashed_at: Option<String>,
    /// Allocated bytes now (0 unless `ready`).
    pub size_bytes: u64,
    pub state: OwnTrashState,
    /// Why it is `refused` (empty otherwise).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

/// The Trash folders lysosome may have put things in: the user's Trash
/// (`~/.Trash` on macOS, `$XDG_DATA_HOME/Trash/files` elsewhere), plus
/// `extra` (the `LYSOSOME_TRASH_DIR` folder). Per-volume Trash folders are
/// recognized by shape in [`in_trash`].
pub fn trash_roots(
    home: &Path,
    xdg_data_home: Option<&Path>,
    extra: Option<&Path>,
) -> Vec<PathBuf> {
    let mut v = vec![home.join(".Trash")];
    let data = xdg_data_home
        .filter(|p| p.is_absolute())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| home.join(".local/share"));
    v.push(data.join("Trash/files"));
    v.extend(extra.filter(|p| p.is_absolute()).map(Path::to_path_buf));
    v.into_iter()
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect()
}

/// Is `folder` (canonical) a Trash folder: one of `roots`, or a volume's
/// `.Trashes/<uid>` (macOS), `.Trash-<uid>/files` or `.Trash/<uid>/files`
/// (freedesktop) for the current user?
fn is_trash_folder(folder: &Path, roots: &[PathBuf]) -> bool {
    if roots.iter().any(|r| r == folder) {
        return true;
    }
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() }.to_string();
    let names: Vec<String> = folder
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let tail = |n: usize| names.len().checked_sub(n).map(|i| &names[i..]);
    matches!(tail(2), Some([a, b]) if a == ".Trashes" && *b == uid)
        || matches!(tail(2), Some([a, b]) if *a == format!(".Trash-{uid}") && b == "files")
        || matches!(tail(3), Some([a, b, c]) if a == ".Trash" && *b == uid && c == "files")
}

/// `location` sits directly in a Trash folder (its parent, canonicalized,
/// is one) and is not that folder itself.
fn in_trash(location: &Path, roots: &[PathBuf]) -> bool {
    let (Some(parent), Some(_)) = (location.parent(), location.file_name()) else {
        return false;
    };
    let parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    is_trash_folder(&parent, roots)
}

/// Every Trash entry the action log at `log_path` says lysosome made, newest
/// record per location, checked against the disk now. A missing log means
/// nothing was ever trashed.
pub fn own_trash_entries(
    log_path: &Path,
    roots: &[PathBuf],
) -> std::io::Result<Vec<OwnTrashEntry>> {
    let file = match fs::File::open(log_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut seen: BTreeMap<PathBuf, (PathBuf, Option<String>)> = BTreeMap::new();
    for line in std::io::BufReader::new(file).lines() {
        let line = line?;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v["outcome"] != "done" {
            continue;
        }
        let ts = v["ts"].as_str().map(str::to_string);
        for t in v["trashed"].as_array().into_iter().flatten() {
            let (Some(orig), Some(loc)) = (t["original"].as_str(), t["location"].as_str()) else {
                continue;
            };
            seen.insert(PathBuf::from(loc), (PathBuf::from(orig), ts.clone()));
        }
    }
    Ok(seen
        .into_iter()
        .map(|(location, (original, trashed_at))| check(original, location, trashed_at, roots))
        .collect())
}

fn check(
    original: PathBuf,
    location: PathBuf,
    trashed_at: Option<String>,
    roots: &[PathBuf],
) -> OwnTrashEntry {
    let mut e = OwnTrashEntry {
        original,
        location,
        trashed_at,
        size_bytes: 0,
        state: OwnTrashState::Refused,
        reason: String::new(),
    };
    let refuse = |mut e: OwnTrashEntry, why: &str| {
        e.reason = why.into();
        e
    };
    let Ok(m) = fs::symlink_metadata(&e.location) else {
        e.state = OwnTrashState::Gone;
        return e;
    };
    if !e.location.is_absolute() || !in_trash(&e.location, roots) {
        return refuse(e, "not in a Trash folder");
    }
    if m.file_type().is_symlink() {
        return refuse(e, "it is a symlink now");
    }
    let named_after = match (e.location.file_name(), e.original.file_name()) {
        (Some(l), Some(o)) => l.to_string_lossy().starts_with(&*o.to_string_lossy()),
        _ => false,
    };
    if !named_after {
        return refuse(e, "its name no longer matches the folder lysosome trashed");
    }
    e.size_bytes = if m.is_dir() {
        recheck::measure_dir(&e.location).map_or(0, |(s, _)| s)
    } else {
        crate::size::allocated_size(&e.location)
    };
    e.state = OwnTrashState::Ready;
    e
}

/// Permanently delete every `ready` entry (re-checked first). Returns, per
/// entry, the bytes freed or why it wasn't deleted. Each deletion is logged.
pub fn empty_own_trash(
    entries: &[OwnTrashEntry],
    roots: &[PathBuf],
    log: &ActionLog,
) -> Vec<Result<u64, String>> {
    entries
        .iter()
        .map(|e| {
            if e.state != OwnTrashState::Ready {
                return Err("not deleted".into());
            }
            let now = check(e.original.clone(), e.location.clone(), None, roots);
            let r = match now.state {
                OwnTrashState::Ready => delete_permanently(&e.location).map(|()| {
                    remove_trashinfo(&e.location);
                    now.size_bytes
                }),
                OwnTrashState::Gone => Err("already gone".into()),
                OwnTrashState::Refused => Err(now.reason),
            };
            let _ = log.record_empty_trash(e, &r);
            r
        })
        .collect()
}

/// freedesktop: `<trash>/files/<name>` has `<trash>/info/<name>.trashinfo`.
fn remove_trashinfo(location: &Path) {
    let (Some(files), Some(name)) = (location.parent(), location.file_name()) else {
        return;
    };
    if files.file_name().is_some_and(|n| n == "files") {
        if let Some(trash) = files.parent() {
            let mut info = name.to_os_string();
            info.push(".trashinfo");
            let _ = fs::remove_file(trash.join("info").join(info));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean::{ActionKind, Guard, ItemResult, Outcome, PlanItem, Trashed};
    use crate::model::{Category, Status, Tier};

    fn result(outcome: Outcome, trashed: Vec<Trashed>) -> ItemResult {
        ItemResult {
            outcome,
            freed_bytes: 0,
            trashed_bytes: 0,
            destination: None,
            message: String::new(),
            trashed,
        }
    }

    #[test]
    fn trash_folder_shapes() {
        let uid = unsafe { libc::getuid() };
        let roots = vec![PathBuf::from("/h/.Trash")];
        assert!(is_trash_folder(Path::new("/h/.Trash"), &roots));
        assert!(is_trash_folder(
            &PathBuf::from(format!("/Volumes/X/.Trashes/{uid}")),
            &roots
        ));
        assert!(is_trash_folder(
            &PathBuf::from(format!("/mnt/d/.Trash-{uid}/files")),
            &roots
        ));
        assert!(is_trash_folder(
            &PathBuf::from(format!("/mnt/d/.Trash/{uid}/files")),
            &roots
        ));
        assert!(!is_trash_folder(Path::new("/h/code"), &roots));
        assert!(!is_trash_folder(
            &PathBuf::from(format!("/Volumes/X/.Trashes/{}", uid + 1)),
            &roots
        ));
    }

    fn log_with(dir: &Path, trashed: Vec<Trashed>) -> PathBuf {
        let path = dir.join("actions.log");
        let log = ActionLog::open(&path).unwrap();
        let item = PlanItem {
            id: "node_modules:/p/node_modules".into(),
            category: Category::Artifacts,
            kind: "node_modules".into(),
            name: "node_modules".into(),
            path: "/p/node_modules".into(),
            project: None,
            size_bytes: 1,
            size_is_upper_bound: false,
            reclaimable_bytes: 1,
            reclaim: super::super::Reclaim::Size,
            reclaim_note: None,
            tier: Tier::RegenerableExpensive,
            status: Status::Removable,
            reason: String::new(),
            action: ActionKind::Trash,
            command: Vec::new(),
            paths: vec!["/p/node_modules".into()],
            guard: Guard::Paths {
                parents: Vec::new(),
            },
        };
        log.record(&item, &result(Outcome::Done, trashed)).unwrap();
        // A skipped entry's trash list never counts.
        let other = vec![Trashed {
            original: "/p/other".into(),
            location: Some(dir.join("trash/other")),
        }];
        log.record(&item, &result(Outcome::Skipped, other)).unwrap();
        path
    }

    #[test]
    fn lists_and_empties_only_our_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        fs::create_dir_all(trash.join("node_modules/x")).unwrap();
        fs::write(trash.join("node_modules/x/f"), vec![0u8; 8192]).unwrap();
        fs::create_dir_all(trash.join("renamed")).unwrap();
        fs::create_dir_all(trash.join("other")).unwrap();
        fs::write(trash.join("not-ours"), b"keep").unwrap();
        let outside = tmp.path().join("elsewhere/target");
        fs::create_dir_all(&outside).unwrap();
        let log_path = log_with(
            tmp.path(),
            vec![
                Trashed {
                    original: "/p/node_modules".into(),
                    location: Some(trash.join("node_modules")),
                },
                Trashed {
                    original: "/p/target".into(),
                    location: Some(trash.join("renamed")),
                },
                Trashed {
                    original: "/p/target".into(),
                    location: Some(outside.clone()),
                },
                Trashed {
                    original: "/p/dist".into(),
                    location: Some(trash.join("dist")),
                },
            ],
        );
        let roots = trash_roots(tmp.path(), None, Some(&trash));
        let entries = own_trash_entries(&log_path, &roots).unwrap();
        let state = |loc: &Path| {
            entries
                .iter()
                .find(|e| e.location == loc)
                .map(|e| e.state)
                .unwrap()
        };
        assert_eq!(entries.len(), 4, "{entries:?}");
        assert_eq!(state(&trash.join("node_modules")), OwnTrashState::Ready);
        assert_eq!(state(&trash.join("renamed")), OwnTrashState::Refused);
        assert_eq!(state(&outside), OwnTrashState::Refused);
        assert_eq!(state(&trash.join("dist")), OwnTrashState::Gone);
        let ready = entries
            .iter()
            .find(|e| e.state == OwnTrashState::Ready)
            .unwrap();
        assert!(ready.size_bytes >= 8192);

        let log = ActionLog::open(&log_path).unwrap();
        let out = empty_own_trash(&entries, &roots, &log);
        assert_eq!(out.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(!trash.join("node_modules").exists());
        assert!(trash.join("renamed").exists());
        assert!(trash.join("other").exists());
        assert!(trash.join("not-ours").exists());
        assert!(outside.exists());
        // Now it's gone, and the log says it was emptied.
        let again = own_trash_entries(&log_path, &roots).unwrap();
        assert!(again.iter().all(|e| e.state != OwnTrashState::Ready));
        let text = fs::read_to_string(&log_path).unwrap();
        assert!(text.contains("\"action\":\"empty_trash\""), "{text}");
    }

    #[test]
    fn missing_log_means_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(own_trash_entries(&tmp.path().join("none.log"), &[])
            .unwrap()
            .is_empty());
    }
}

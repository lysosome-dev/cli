//! Linux system package caches (apt, dnf, libdnf5, rpm-ostree). Report only:
//! they belong to root, so every finding is `review` with no cleanup, and the
//! native command is given for the user to run. Nothing here runs a command.

use std::path::{Path, PathBuf};

use super::{finish, last_used, measure, real_dir, Item, SystemEnv};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Tier};

const CAT: Category = Category::PackageCaches;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 1] =
    [("linux-system-caches", CAT, system_caches)];

/// `(kind, name, folder under the system root, command for the user)`.
const CACHES: [(&str, &str, &str, &str); 4] = [
    (
        "apt-cache",
        "apt cache",
        "var/cache/apt",
        "sudo apt-get clean",
    ),
    (
        "dnf-cache",
        "dnf cache",
        "var/cache/dnf",
        "sudo dnf clean all",
    ),
    (
        "libdnf5-cache",
        "libdnf5 cache",
        "var/cache/libdnf5",
        "sudo dnf clean all",
    ),
    (
        "rpm-ostree-cache",
        "rpm-ostree cache",
        "var/cache/rpm-ostree",
        "rpm-ostree cleanup -m",
    ),
];

fn system_caches(env: &SystemEnv, _ctx: &ScanContext<'_>) -> Vec<Finding> {
    match env.system_root() {
        Some(root) => scan_root(root, &crate::walk::skip_paths()),
        None => Vec::new(),
    }
}

fn scan_root(root: &Path, skip: &[PathBuf]) -> Vec<Finding> {
    // `--skip` paths are canonical, so compare canonical paths.
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    finish(
        CACHES
            .iter()
            .filter_map(|&(kind, name, folder, command)| {
                let path = root.join(folder);
                // Sizing can't leave out a subfolder, so a skip inside the
                // cache leaves the whole item out.
                if skip
                    .iter()
                    .any(|s| path.starts_with(s) || s.starts_with(&path))
                {
                    return None;
                }
                item(kind, name, real_dir(path)?, command)
            })
            .collect(),
    )
}

fn item(kind: &'static str, name: &str, path: PathBuf, command: &str) -> Option<Item> {
    let used = last_used(&path);
    let (bytes, unreadable) = measure(&path)?;
    let mut reason = format!("system package cache, report only; to clear it run `{command}`");
    let mut item = Item::new(kind, CAT, path, name, Tier::Review)
        .size(bytes)
        .last_activity(used)
        .detail("native_command", command);
    if unreadable > 0 {
        reason.push_str(" (size is partial: some folders can't be read)");
        item = item
            .detail("size_partial", true)
            .detail("unreadable_entries", unreadable);
        item.keep_empty = true;
    }
    Some(item.reason(reason))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::model::Status;
    use crate::system::testutil::{by_kind, ctx, write};

    fn fixture() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for (_, _, folder, _) in CACHES {
            write(&t.path().join(folder).join("sub/pkg"), 8192);
        }
        t
    }

    fn scan(t: &Path) -> Vec<Finding> {
        let env = SystemEnv::isolated([("LYSOSOME_SYSTEM_ROOT", t.as_os_str())]);
        (TABLE[0].2)(&env, &ctx(t))
    }

    #[test]
    fn each_cache_is_a_review_item_with_its_command() {
        let t = fixture();
        let found = scan(t.path());
        assert_eq!(found.len(), CACHES.len());
        for (kind, _, _, command) in CACHES {
            let f = by_kind(&found, kind)[0];
            assert_eq!(f.tier, Tier::Review);
            assert_eq!(f.status, Status::Review);
            assert!(f.cleanup.is_none());
            assert!(f.size_bytes >= 8192);
            assert_eq!(f.details["native_command"], command);
            assert!(f.details.get("size_partial").is_none());
        }
    }

    #[test]
    fn absent_folders_and_an_unset_root_give_nothing() {
        let t = tempfile::tempdir().unwrap();
        assert!(scan(t.path()).is_empty());
        let env = SystemEnv::isolated(Vec::<(String, String)>::new());
        assert!(system_caches(&env, &ctx(t.path())).is_empty());
    }

    #[test]
    fn unreadable_subfolder_marks_the_size_partial() {
        let t = fixture();
        let locked = t.path().join("var/cache/apt/sub");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway; nothing to test then.
        let readable = std::fs::read_dir(&locked).is_ok();
        let found = scan(t.path());
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            return;
        }
        let apt = by_kind(&found, "apt-cache")[0];
        assert_eq!(apt.details["size_partial"], true);
        assert!(apt.reason.contains("partial"), "{}", apt.reason);
    }

    #[test]
    fn skip_at_above_or_inside_a_cache_leaves_it_out() {
        let t = fixture();
        let root = t.path().canonicalize().unwrap();
        let kinds = |skip: &str| {
            scan_root(t.path(), &[root.join(skip)])
                .into_iter()
                .map(|f| f.kind)
                .collect::<Vec<_>>()
        };
        assert!(kinds("var/cache").is_empty());
        for skip in ["var/cache/apt", "var/cache/apt/sub"] {
            let k = kinds(skip);
            assert_eq!(k.len(), CACHES.len() - 1, "{skip}: {k:?}");
            assert!(!k.contains(&"apt-cache".to_string()));
        }
    }
}

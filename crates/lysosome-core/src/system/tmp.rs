//! Large leftovers in `/tmp` (`/private/tmp` on macOS). Report only: nothing
//! says what a temporary file is for, so every finding is `review` with no
//! cleanup.
//!
//! Only top-level files and folders owned by the current user and at least
//! [`MIN_BYTES`] in size are listed. Symlinks, other filesystems and entries
//! that can't be read are left out.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{file_name, finish, list, lstat, real_dir, Item, SystemEnv};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Tier};

/// The finding kind.
pub(crate) const KIND: &str = "tmp-leftover";

/// Smallest entry listed: 100 MiB on disk.
const MIN_BYTES: u64 = 100 * 1024 * 1024;

const CAT: Category = Category::AppCaches;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 1] =
    [("tmp-leftovers", CAT, tmp_leftovers)];

/// The temporary folder, relative to the system root.
const TMP: &str = if cfg!(target_os = "macos") {
    "private/tmp"
} else {
    "tmp"
};

fn tmp_leftovers(env: &SystemEnv, _ctx: &ScanContext<'_>) -> Vec<Finding> {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    match env.system_root() {
        Some(root) => scan_tmp(&root.join(TMP), uid, &crate::walk::skip_paths()),
        None => Vec::new(),
    }
}

fn scan_tmp(tmp: &Path, uid: u32, skip: &[PathBuf]) -> Vec<Finding> {
    // `--skip` paths are canonical, so compare canonical paths.
    let tmp = std::fs::canonicalize(tmp).unwrap_or_else(|_| tmp.to_path_buf());
    let Some(dev) = real_dir(tmp.clone()).and_then(|t| Some(lstat(&t)?.dev())) else {
        return Vec::new();
    };
    let items = list(&tmp)
        .filter_map(|e| {
            let path = e.path();
            let meta = lstat(&path)?;
            let readable = if meta.is_dir() {
                std::fs::read_dir(&path).is_ok()
            } else {
                meta.is_file()
            };
            // Sizing can't leave out a subfolder, so a skip inside an entry
            // leaves the whole entry out.
            let skipped = skip
                .iter()
                .any(|s| path.starts_with(s) || s.starts_with(&path));
            if !readable || skipped || meta.uid() != uid || meta.dev() != dev {
                return None;
            }
            let name = file_name(&path);
            Some(
                Item::new(KIND, CAT, path, name, Tier::Review)
                    .last_activity(meta.modified().ok())
                    .reason("large leftover in the temporary folder, report only"),
            )
        })
        .collect();
    let mut found = finish(items);
    found.retain(|f| f.size_bytes >= MIN_BYTES);
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::testutil::write;

    #[test]
    fn only_the_given_users_entries_outside_skips_are_listed() {
        let t = tempfile::tempdir().unwrap();
        let tmp = t.path().canonicalize().unwrap();
        write(&tmp.join("big/file"), MIN_BYTES as usize);
        let uid = std::fs::metadata(&tmp).unwrap().uid();
        assert_eq!(scan_tmp(&tmp, uid, &[]).len(), 1);
        assert!(scan_tmp(&tmp, uid + 1, &[]).is_empty());
        assert!(scan_tmp(&tmp, uid, &[tmp.join("big/file")]).is_empty());
    }
}

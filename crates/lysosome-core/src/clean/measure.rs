//! Measure what a plan's cleanup commands would actually free.
//!
//! A cache folder's size is what a trash or a "clear everything" command
//! frees, but some tools free only part of their folder: `pnpm store prune`
//! keeps packages a project still uses, `conda clean --all` keeps packages
//! hard-linked into environments, `brew cleanup` keeps current downloads.
//! [`measure`] works out what those would free and sets each item's
//! [`PlanItem::reclaimable_bytes`]; the scan's size stays in `size_bytes`.
//!
//! * pnpm and conda: lysosome applies the tool's own rule to the folder
//!   (a store / package file nothing else hard-links to goes). Read-only, no
//!   tool is run, so it works for every tool version.
//! * Homebrew: `brew cleanup -s --dry-run`, bounded by a timeout.
//!
//! When a measurement can't tell, the item keeps its size as an upper bound,
//! with a note saying why.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use super::process::{self, Proc};
use super::{Plan, PlanItem, Reclaim};

/// How long one tool's dry run may take.
pub const DEFAULT_MEASURE_TIMEOUT: Duration = Duration::from_secs(60);

/// Options for [`measure`].
#[derive(Debug, Clone)]
pub struct MeasureOptions {
    /// `PATH` used to find the tools.
    pub path_env: Option<OsString>,
    pub timeout: Duration,
}

impl Default for MeasureOptions {
    fn default() -> Self {
        MeasureOptions {
            path_env: std::env::var_os("PATH"),
            timeout: DEFAULT_MEASURE_TIMEOUT,
        }
    }
}

/// What one measurement found.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    Bytes(u64, String),
    /// Couldn't tell; keep the upper bound. The note says why.
    Unknown(String),
}

/// Measure every item of `plan` whose cleanup frees only part of its folder
/// (in parallel), then re-total the plan. Other items are left as they are.
pub fn measure(plan: &mut Plan, opts: &MeasureOptions) {
    let items = &plan.items;
    let results: Vec<(usize, Found)> = std::thread::scope(|s| {
        let jobs: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, i)| i.action == super::ActionKind::Command)
            .filter_map(|(n, i)| {
                let path = i.path.as_path();
                let h = match i.kind.as_str() {
                    "pnpm-store" => s.spawn(move || pnpm_unreferenced(path)),
                    "conda-pkgs" => s.spawn(move || conda_unused(path)),
                    "homebrew-cache" => s.spawn(move || brew_dry_run(opts)),
                    _ => return None,
                };
                Some((n, h))
            })
            .collect();
        jobs.into_iter()
            .map(|(n, h)| {
                let f = h
                    .join()
                    .unwrap_or_else(|_| Found::Unknown("measurement failed".into()));
                (n, f)
            })
            .collect()
    });
    if results.is_empty() {
        return;
    }
    for (n, found) in results {
        apply(&mut plan.items[n], found);
    }
    plan.retotal();
}

fn apply(i: &mut PlanItem, found: Found) {
    match found {
        Found::Bytes(b, note) => {
            // A measurement never claims more than the folder holds.
            i.reclaimable_bytes = b.min(i.size_bytes);
            i.reclaim = Reclaim::Measured;
            i.reclaim_note = Some(note);
        }
        Found::Unknown(note) => {
            i.reclaimable_bytes = i.size_bytes;
            i.reclaim = if i.size_is_upper_bound {
                Reclaim::UpperBound
            } else {
                Reclaim::Size
            };
            i.reclaim_note = Some(note);
        }
    }
}

/// Allocated bytes of a file (like `du`).
fn alloc(m: &fs::Metadata) -> u64 {
    m.blocks() * 512
}

/// pnpm's content-addressed store hard-links (or, on APFS, clones) its files
/// into each project's `node_modules`. With hard links, a store file whose
/// link count is 1 is used by no project, so `pnpm store prune` would free
/// it; files with more links stay. Clones and copies leave no trace in the
/// link count, so when no store file has a second link the amount can't be
/// told apart from "nothing is used" and stays an upper bound.
fn pnpm_unreferenced(store: &Path) -> Found {
    let mut acc = LinkCount::default();
    count_links(store, &mut |rel| rel.iter().any(|c| c == "files"), &mut acc);
    if acc.files == 0 {
        return Found::Unknown("no package files found in the store".into());
    }
    if acc.linked == 0 {
        return Found::Unknown(
            "pnpm cloned or copied its packages (no hard links), so what a prune frees can't be measured".into(),
        );
    }
    Found::Bytes(
        acc.unlinked_bytes,
        format!(
            "{} of {} package files are used by no project",
            acc.unlinked, acc.files
        ),
    )
}

/// What `conda clean --all` frees in a package folder, by conda's own rule:
/// every tarball (`*.tar.bz2`, `*.conda`), the index `cache/`, and each
/// extracted package none of whose files is hard-linked into an environment.
fn conda_unused(pkgs: &Path) -> Found {
    let Ok(rd) = fs::read_dir(pkgs) else {
        return Found::Unknown("could not read the package folder".into());
    };
    let (mut tarballs, mut unused) = (0u64, 0u64);
    let (mut n_unused, mut n_kept) = (0u64, 0u64);
    for e in rd.flatten() {
        let path = e.path();
        let Ok(m) = path.symlink_metadata() else {
            continue;
        };
        let name = e.file_name();
        let name = name.to_string_lossy();
        if m.is_file() {
            if name.ends_with(".tar.bz2") || name.ends_with(".conda") {
                tarballs += alloc(&m);
            }
            continue;
        }
        if !m.is_dir() {
            continue;
        }
        let mut acc = LinkCount::default();
        count_links(&path, &mut |_| true, &mut acc);
        if name == "cache" {
            unused += acc.linked_bytes + acc.unlinked_bytes;
        } else if !path.join("info").is_dir() {
            // Not a package: conda leaves it alone.
        } else if acc.linked == 0 {
            unused += acc.unlinked_bytes;
            n_unused += 1;
        } else {
            n_kept += 1;
        }
    }
    Found::Bytes(
        tarballs + unused,
        format!(
            "tarballs and {n_unused} unused packages; {n_kept} packages are linked into environments and stay"
        ),
    )
}

#[derive(Default)]
struct LinkCount {
    files: u64,
    linked: u64,
    linked_bytes: u64,
    unlinked: u64,
    unlinked_bytes: u64,
}

/// Walk `root` without following symlinks, counting regular files whose path
/// relative to `root` passes `want` by link count.
fn count_links(root: &Path, want: &mut dyn FnMut(&Path) -> bool, acc: &mut LinkCount) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(m) = p.symlink_metadata() else {
                continue;
            };
            if m.is_dir() {
                stack.push(p);
            } else if m.is_file() && want(p.strip_prefix(root).unwrap_or(&p)) {
                acc.files += 1;
                if m.nlink() > 1 {
                    acc.linked += 1;
                    acc.linked_bytes += alloc(&m);
                } else {
                    acc.unlinked += 1;
                    acc.unlinked_bytes += alloc(&m);
                }
            }
        }
    }
}

/// `brew cleanup -s --dry-run`: Homebrew prints what it would remove and
/// "This operation would free approximately 1.2GB of disk space." Nothing
/// printed means nothing to remove.
fn brew_dry_run(opts: &MeasureOptions) -> Found {
    let Some(program) = process::which("brew", opts.path_env.as_ref()) else {
        return Found::Unknown("`brew` is not on PATH, so what it frees can't be measured".into());
    };
    let args: Vec<String> = ["cleanup", "-s", "--dry-run"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let env = brew_env();
    let out = match process::run(&Proc {
        program: &program,
        args: &args,
        env: &env,
        env_remove: &[],
        cwd: Some(&std::env::temp_dir()),
        timeout: opts.timeout,
    }) {
        Ok(o) => o,
        Err(_) => return Found::Unknown("could not run `brew cleanup --dry-run`".into()),
    };
    if out.timed_out || !out.success {
        return Found::Unknown("`brew cleanup --dry-run` failed".into());
    }
    if let Some(e) = out.reported_error() {
        return Found::Unknown(format!("`brew cleanup --dry-run` reported: {e}"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    match parse_brew_free(&text) {
        Some(b) => Found::Bytes(b, "measured with `brew cleanup -s --dry-run`".into()),
        None => Found::Bytes(
            0,
            "`brew cleanup -s --dry-run` found nothing to remove".into(),
        ),
    }
}

/// Environment for Homebrew runs: no auto-update, no hints.
pub(crate) fn brew_env() -> Vec<(OsString, OsString)> {
    [
        ("HOMEBREW_NO_AUTO_UPDATE", "1"),
        ("HOMEBREW_NO_ENV_HINTS", "1"),
        ("HOMEBREW_NO_INSTALL_CLEANUP", "1"),
    ]
    .iter()
    .map(|(k, v)| (OsString::from(k), OsString::from(v)))
    .collect()
}

/// Bytes from Homebrew's "would free approximately 1.2GB" line (Homebrew's
/// units are powers of 1024).
pub(crate) fn parse_brew_free(text: &str) -> Option<u64> {
    let line = text
        .lines()
        .rev()
        .find(|l| l.contains("would free approximately"))?;
    let rest = line.split("would free approximately").nth(1)?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(rest.len());
    let n: f64 = rest[..end].parse().ok()?;
    let unit = rest[end..].trim_start();
    let mult = if unit.starts_with("GB") {
        1u64 << 30
    } else if unit.starts_with("MB") {
        1 << 20
    } else if unit.starts_with("KB") {
        1 << 10
    } else if unit.starts_with('B') {
        1
    } else {
        return None;
    };
    Some((n * mult as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brew_free_line_parses_in_1024_units() {
        let t = "Would remove: /x (1.2MB)\n==> This operation would free approximately 1.5GB of disk space.\n";
        assert_eq!(parse_brew_free(t), Some((1.5 * (1u64 << 30) as f64) as u64));
        assert_eq!(
            parse_brew_free("This operation would free approximately 321MB of disk space."),
            Some(321 << 20)
        );
        assert_eq!(parse_brew_free("nothing"), None);
    }

    fn size(p: &Path) -> u64 {
        alloc(&fs::symlink_metadata(p).unwrap())
    }

    #[test]
    fn conda_counts_tarballs_cache_and_unlinked_packages() {
        let t = tempfile::tempdir().unwrap();
        let pkgs = t.path().join("pkgs");
        let env = t.path().join("envs/x/lib");
        fs::create_dir_all(&env).unwrap();
        for p in ["used-1.0/info", "unused-1.0/info", "cache", "not-a-pkg"] {
            fs::create_dir_all(pkgs.join(p)).unwrap();
        }
        let blob = vec![1u8; 64 * 1024];
        for f in [
            "used-1.0/lib.so",
            "unused-1.0/lib.so",
            "cache/repodata.json",
            "not-a-pkg/x",
            "a-1.0.tar.bz2",
            "b-2.0.conda",
            "urls.txt",
        ] {
            fs::write(pkgs.join(f), &blob).unwrap();
        }
        fs::hard_link(pkgs.join("used-1.0/lib.so"), env.join("lib.so")).unwrap();
        let want = size(&pkgs.join("unused-1.0/lib.so"))
            + size(&pkgs.join("cache/repodata.json"))
            + size(&pkgs.join("a-1.0.tar.bz2"))
            + size(&pkgs.join("b-2.0.conda"));
        match conda_unused(&pkgs) {
            Found::Bytes(b, note) => {
                assert_eq!(b, want);
                assert!(
                    note.contains("1 unused") && note.contains("1 packages are linked"),
                    "{note}"
                );
            }
            f => panic!("{f:?}"),
        }
    }

    #[test]
    fn pnpm_counts_only_files_no_project_links() {
        let t = tempfile::tempdir().unwrap();
        let store = t.path().join("store/v10");
        let files = store.join("files/00");
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("used"), vec![1u8; 64 * 1024]).unwrap();
        fs::write(files.join("unused"), vec![2u8; 64 * 1024]).unwrap();
        fs::write(store.join("index-not-counted"), vec![3u8; 64 * 1024]).unwrap();
        // Nothing linked yet: can't tell clones from "unused".
        assert!(matches!(
            pnpm_unreferenced(&t.path().join("store")),
            Found::Unknown(_)
        ));
        let nm = t.path().join("project/node_modules");
        fs::create_dir_all(&nm).unwrap();
        fs::hard_link(files.join("used"), nm.join("used")).unwrap();
        match pnpm_unreferenced(&t.path().join("store")) {
            Found::Bytes(b, note) => {
                assert_eq!(b, size(&files.join("unused")));
                assert!(note.contains("1 of 2"), "{note}");
            }
            f => panic!("{f:?}"),
        }
    }
}

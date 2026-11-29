//! App caches in the home folder that no tool-specific detector owns:
//!
//! * `app-cache`: each top-level folder of `~/Library/Caches` (macOS) or
//!   `$XDG_CACHE_HOME` (`~/.cache`, elsewhere), minus the ones another
//!   detector already reports (Homebrew, Yarn, pip, JetBrains...).
//! * `browser-cache`: the cache folders of each Chromium browser profile
//!   (`Cache`, `Code Cache`, `GPUCache`, `Service Worker/CacheStorage`...)
//!   under Application Support (`~/.config` elsewhere). Never profile data.
//! * `electron-cache`: the same cache folders of Electron apps (Slack,
//!   Discord, ...).
//! * `container-cache` (macOS): `~/Library/Containers/<app>/Data/Library/Caches`
//!   of sandboxed apps.
//!
//! All are `regenerable`: apps rebuild their caches. Anything written in the
//! last day is reported `ACTIVE` (the app is probably running; quit it
//! first) and is never a cleanup candidate. Folders under [`MIN_BYTES`] are
//! left out to keep reports short.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rayon::prelude::*;

use super::{file_name, measure, real_dir, subdirs, touched, Item, SystemEnv};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Status, Tier};

const CAT: Category = Category::AppCaches;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 4] = [
    ("app-caches", CAT, app_caches),
    ("browser-caches", CAT, browser_caches),
    ("electron-caches", CAT, electron_caches),
    ("container-caches", CAT, container_caches),
];

/// Smaller folders aren't worth a row.
pub(crate) const MIN_BYTES: u64 = 10_000_000;

/// Written this recently = in use.
const RECENT: Duration = Duration::from_secs(24 * 3600);

/// How deep [`newest_write`] looks for recent writes.
const RECENT_DEPTH: usize = 3;
/// Entries [`newest_write`] stats at most per folder before giving up
/// (keeps a scan of a huge cache cheap; unknown means "not recent").
const RECENT_BUDGET: usize = 20_000;

/// Top-level cache folders other detectors report (exact names, both
/// platforms), plus our own state.
const OWNED_ELSEWHERE: [&str; 15] = [
    "Homebrew",
    "Yarn",
    "yarn",
    "pip",
    "uv",
    "go-build",
    "CocoaPods",
    "JetBrains",
    "huggingface",
    "torch",
    "whisper",
    "pnpm",
    "lysosome",
    // VS Code and Cursor report their own caches from Application Support.
    "com.microsoft.VSCode.ShipIt",
    "com.todesktop.230313mzl4w4u92.ShipIt",
];

/// Cache folders inside a Chromium profile or an Electron app's folder.
const CHROMIUM_CACHES: [&str; 8] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "Service Worker/CacheStorage",
    "Service Worker/ScriptCache",
];

/// Browser-wide (not per-profile) cache folders.
const BROWSER_ROOT_CACHES: [&str; 3] = ["GrShaderCache", "GraphiteDawnCache", "ShaderCache"];

/// `(name, macOS folder under Application Support, Linux folder under ~/.config)`.
const BROWSERS: [(&str, &str, &str); 6] = [
    ("Chrome", "Google/Chrome", "google-chrome"),
    (
        "Brave",
        "BraveSoftware/Brave-Browser",
        "BraveSoftware/Brave-Browser",
    ),
    ("Edge", "Microsoft Edge", "microsoft-edge"),
    ("Arc", "Arc/User Data", ""),
    ("Chromium", "Chromium", "chromium"),
    ("Vivaldi", "Vivaldi", "vivaldi"),
];

/// `(name, macOS folder under Application Support, Linux folder under ~/.config)`.
const ELECTRON_APPS: [(&str, &str, &str); 9] = [
    ("Slack", "Slack", "Slack"),
    ("Discord", "discord", "discord"),
    ("Microsoft Teams", "Microsoft Teams", "Microsoft Teams"),
    ("Notion", "Notion", "Notion"),
    ("Figma", "Figma", "Figma"),
    ("Postman", "Postman", "Postman"),
    ("Obsidian", "obsidian", "obsidian"),
    ("Claude", "Claude", "Claude"),
    ("Spotify", "Spotify", "spotify"),
];

const REASON: &str = "app cache, rebuilt automatically (quit the app before cleaning)";

/// `~/Library/Caches` on macOS, `$XDG_CACHE_HOME` elsewhere.
fn caches_root(env: &SystemEnv, home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Caches")
    } else {
        env.xdg_cache(home)
    }
}

/// `~/Library/Application Support` on macOS, `$XDG_CONFIG_HOME` elsewhere.
fn support_root(env: &SystemEnv, home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        env.var_path("XDG_CONFIG_HOME")
            .unwrap_or_else(|| home.join(".config"))
    }
}

fn app_caches(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let items = subdirs(&caches_root(env, &ctx.home))
        .into_iter()
        .filter(|p| {
            let n = file_name(p);
            !n.starts_with("com.apple.") && !OWNED_ELSEWHERE.contains(&n.as_str())
        })
        .map(|p| {
            let n = file_name(&p);
            Group::new("app-cache", p.clone(), n.clone(), vec![p]).detail("app", n)
        })
        .collect();
    finish_groups(items, ctx.now, MIN_BYTES)
}

fn browser_caches(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let support = support_root(env, &ctx.home);
    let mut groups = Vec::new();
    for (name, mac, linux) in BROWSERS {
        let rel = if cfg!(target_os = "macos") {
            mac
        } else {
            linux
        };
        if rel.is_empty() {
            continue;
        }
        let Some(base) = real_dir(support.join(rel)) else {
            continue;
        };
        let root: Vec<PathBuf> = BROWSER_ROOT_CACHES
            .iter()
            .filter_map(|c| real_dir(base.join(c)))
            .collect();
        if !root.is_empty() {
            groups.push(
                Group::new(
                    "browser-cache",
                    base.clone(),
                    format!("{name} shader caches"),
                    root,
                )
                .detail("app", name),
            );
        }
        for profile in subdirs(&base) {
            let pname = file_name(&profile);
            if !is_chromium_profile(&pname) {
                continue;
            }
            let caches = cache_folders(&profile);
            if caches.is_empty() {
                continue;
            }
            groups.push(
                Group::new(
                    "browser-cache",
                    profile.clone(),
                    format!("{name} ({pname}) caches"),
                    caches,
                )
                .detail("app", name)
                .detail("profile", pname),
            );
        }
    }
    finish_groups(groups, ctx.now, MIN_BYTES)
}

fn electron_caches(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let support = support_root(env, &ctx.home);
    let groups = ELECTRON_APPS
        .iter()
        .filter_map(|(name, mac, linux)| {
            let rel = if cfg!(target_os = "macos") {
                mac
            } else {
                linux
            };
            let base = real_dir(support.join(rel))?;
            let caches = cache_folders(&base);
            (!caches.is_empty()).then(|| {
                Group::new("electron-cache", base, format!("{name} caches"), caches)
                    .detail("app", *name)
            })
        })
        .collect();
    finish_groups(groups, ctx.now, MIN_BYTES)
}

#[cfg(target_os = "macos")]
fn container_caches(_env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let groups = subdirs(&ctx.home.join("Library/Containers"))
        .into_iter()
        .filter(|c| !file_name(c).starts_with("com.apple."))
        .filter_map(|c| {
            let caches = real_dir(c.join("Data/Library/Caches"))?;
            let bundle = file_name(&c);
            Some(
                Group::new(
                    "container-cache",
                    caches.clone(),
                    bundle.clone(),
                    vec![caches],
                )
                .detail("app", bundle),
            )
        })
        .collect();
    finish_groups(groups, ctx.now, MIN_BYTES)
}

#[cfg(not(target_os = "macos"))]
fn container_caches(_env: &SystemEnv, _ctx: &ScanContext<'_>) -> Vec<Finding> {
    Vec::new()
}

/// `Default`, `Profile 3`, `Guest Profile`, `System Profile`.
fn is_chromium_profile(name: &str) -> bool {
    name == "Default" || name.starts_with("Profile ") || name.ends_with(" Profile")
}

/// The known cache subfolders of a Chromium profile / Electron app folder.
fn cache_folders(dir: &Path) -> Vec<PathBuf> {
    CHROMIUM_CACHES
        .iter()
        .filter_map(|c| real_dir(dir.join(c)))
        .collect()
}

/// One finding: a display location plus the cache folders trashed together.
struct Group {
    kind: &'static str,
    /// Where the caches live (the profile, the app folder or the cache itself).
    location: PathBuf,
    name: String,
    folders: Vec<PathBuf>,
    details: serde_json::Map<String, serde_json::Value>,
}

impl Group {
    fn new(kind: &'static str, location: PathBuf, name: String, folders: Vec<PathBuf>) -> Self {
        Group {
            kind,
            location,
            name,
            folders,
            details: serde_json::Map::new(),
        }
    }

    fn detail(mut self, k: &str, v: impl Into<serde_json::Value>) -> Self {
        self.details.insert(k.into(), v.into());
        self
    }
}

/// Measure groups (in parallel) and build findings: `path` is the first cache
/// folder, `cleanup.paths` all of them. Groups smaller than `min_bytes` are
/// dropped; groups written in the last day are `ACTIVE` with no cleanup.
fn finish_groups(groups: Vec<Group>, now: SystemTime, min_bytes: u64) -> Vec<Finding> {
    groups
        .into_par_iter()
        .filter_map(|g| {
            // Timestamps first: sizing lists folders, which can bump atimes.
            let last = g.folders.iter().filter_map(|f| newest_write(f)).max();
            let mut size = 0u64;
            let mut unreadable = 0u64;
            for f in &g.folders {
                let (b, u) = measure(f)?;
                size += b;
                unreadable += u;
            }
            if size < min_bytes.max(1) {
                return None;
            }
            let mut folders = g.folders.into_iter();
            let first = folders.next()?;
            let mut item = Item::new(g.kind, CAT, first, g.name, Tier::Regenerable)
                .reason(REASON)
                .size(size)
                .last_activity(last)
                .detail("location", g.location.to_string_lossy().into_owned());
            item.extra_trash = folders.collect();
            let mut all = vec![item.path.to_string_lossy().into_owned()];
            all.extend(
                item.extra_trash
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned()),
            );
            item.details.insert("cache_folders".into(), all.into());
            if unreadable > 0 {
                item.details
                    .insert("unreadable_entries".into(), unreadable.into());
            }
            item.details.extend(g.details);
            let mut f = super::to_finding(item, size);
            if last.is_some_and(|t| now.duration_since(t).map_or(true, |d| d < RECENT)) {
                f.status = Status::Active;
                f.reason = String::new();
                f.cleanup = None;
            }
            Some(f)
        })
        .collect()
}

/// Newest mtime of `dir` and everything below it to [`RECENT_DEPTH`] levels.
/// Stops after [`RECENT_BUDGET`] entries. Never follows symlinks.
pub(crate) fn newest_write(dir: &Path) -> Option<SystemTime> {
    let mut newest = touched(dir);
    let mut budget = RECENT_BUDGET;
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            if budget == 0 {
                return newest;
            }
            budget -= 1;
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if let Ok(t) = m.modified() {
                newest = newest.max(Some(t));
            }
            if m.is_dir() && depth + 1 < RECENT_DEPTH {
                stack.push((e.path(), depth + 1));
            }
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::testutil::{bare_env, ctx, write};
    use std::time::UNIX_EPOCH;

    /// Back-date every entry under `dir` (and `dir`) to 2020.
    fn age(dir: &Path) {
        let old = filetime_2020();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                }
                set_mtime(&e.path(), old);
            }
        }
        set_mtime(dir, old);
    }

    fn filetime_2020() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_580_000_000)
    }

    fn set_mtime(p: &Path, t: SystemTime) {
        let f = std::fs::File::open(p).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(t).set_accessed(t))
            .unwrap();
    }

    fn names(f: &[Finding]) -> Vec<String> {
        let mut v: Vec<String> = f
            .iter()
            .map(|x| x.details["name"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn per_app_caches_skip_owned_and_tiny_folders() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let env = bare_env();
        let root = caches_root(&env, h);
        write(&root.join("com.spotify.client/Data/x"), 30_000);
        write(&root.join("Google/Chrome/Default/Cache/x"), 30_000);
        write(&root.join("Homebrew/downloads/x"), 30_000);
        write(&root.join("com.apple.Safari/x"), 30_000);
        write(&root.join("tiny/x"), 10);
        age(&root);
        let groups = subdirs(&root)
            .into_iter()
            .filter(|p| {
                let n = file_name(p);
                !n.starts_with("com.apple.") && !OWNED_ELSEWHERE.contains(&n.as_str())
            })
            .map(|p| {
                let n = file_name(&p);
                Group::new("app-cache", p.clone(), n, vec![p])
            })
            .collect();
        let f = finish_groups(groups, SystemTime::now(), 20_000);
        assert_eq!(names(&f), ["Google", "com.spotify.client"]);
        for x in &f {
            assert_eq!(x.status, Status::Removable);
            assert_eq!(x.tier, Tier::Regenerable);
            assert_eq!(x.cleanup.as_ref().unwrap().paths, vec![x.path.clone()]);
        }
        // The real detector applies the 10 MB floor.
        assert!(app_caches(&env, &ctx(h)).is_empty());
    }

    #[test]
    fn recently_written_caches_are_active_without_cleanup() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("Slack/Cache");
        write(&p.join("deep/deeper/f"), 30_000);
        age(&t.path().join("Slack"));
        write(&p.join("deep/new"), 10); // written now, two levels down
        let g = vec![Group::new("electron-cache", p.clone(), "x".into(), vec![p])];
        let f = finish_groups(g, SystemTime::now(), 1);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].status, Status::Active);
        assert!(f[0].cleanup.is_none());
        assert!(f[0].reason.is_empty());
    }

    #[test]
    fn browser_profiles_list_only_cache_folders() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let env = bare_env();
        let base = support_root(&env, h).join(if cfg!(target_os = "macos") {
            "Google/Chrome"
        } else {
            "google-chrome"
        });
        write(&base.join("Default/Code Cache/js/x"), 6_000_000);
        write(&base.join("Default/GPUCache/x"), 6_000_000);
        write(
            &base.join("Default/Service Worker/CacheStorage/x"),
            6_000_000,
        );
        write(&base.join("Default/History"), 6_000_000);
        write(&base.join("Default/Local Storage/x"), 6_000_000);
        write(&base.join("Profile 2/Cache/x"), 1_000);
        write(&base.join("Crashpad/x"), 6_000_000);
        write(&base.join("GrShaderCache/x"), 11_000_000);
        age(&base);
        let f = browser_caches(&env, &ctx(h));
        assert_eq!(
            names(&f),
            ["Chrome (Default) caches", "Chrome shader caches"]
        );
        let d = f
            .iter()
            .find(|x| x.details["name"] == "Chrome (Default) caches")
            .unwrap();
        assert!(d.size_bytes >= 18_000_000);
        let paths = &d.cleanup.as_ref().unwrap().paths;
        assert_eq!(paths.len(), 3);
        assert!(paths.iter().all(|p| !p.ends_with("History")));
        assert_eq!(d.details["profile"], "Default");
        assert_eq!(d.details["cache_folders"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn electron_apps_list_only_cache_folders() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let env = bare_env();
        let base = support_root(&env, h).join("Slack");
        write(&base.join("Cache/Cache_Data/x"), 11_000_000);
        write(&base.join("IndexedDB/x"), 11_000_000);
        age(&base);
        let f = electron_caches(&env, &ctx(h));
        assert_eq!(names(&f), ["Slack caches"]);
        assert_eq!(
            f[0].cleanup.as_ref().unwrap().paths,
            vec![base.join("Cache")]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn container_caches_per_sandboxed_app() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let c = h.join("Library/Containers");
        write(
            &c.join("com.tinyspeck.slackmacgap/Data/Library/Caches/x"),
            11_000_000,
        );
        write(
            &c.join("com.tinyspeck.slackmacgap/Data/Documents/x"),
            11_000_000,
        );
        write(&c.join("com.apple.mail/Data/Library/Caches/x"), 11_000_000);
        age(&c);
        let f = container_caches(&bare_env(), &ctx(h));
        assert_eq!(names(&f), ["com.tinyspeck.slackmacgap"]);
        assert!(f[0].path.ends_with("Data/Library/Caches"));
    }
}

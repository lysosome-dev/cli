//! Docker (via `docker system df -v`, only if the daemon already answers),
//! Docker Desktop's disk image (`Docker.raw`), the Docker Scout cache and the
//! OrbStack data folder. Never starts Docker, never touches `Docker.raw`.

use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{
    finish, lstat, parse_human_bytes, parse_timestamp, read_text, real_dir, Item, SystemEnv, Tools,
};
use crate::detector::ScanContext;
use crate::model::{Category, Finding, Tier};

const CAT: Category = Category::Containers;

pub(super) const TABLE: [(&str, Category, super::ScanFn); 4] = [
    ("docker", CAT, docker),
    ("docker-disk", CAT, docker_disk),
    ("docker-scout", CAT, docker_scout),
    ("orbstack", CAT, orbstack),
];

/// `docker system df -v` computes sizes and can take a while.
const DF_TIMEOUT: Duration = Duration::from_secs(45);

fn docker(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let tools = env.tools(&ctx.home);
    // Probe first: if the daemon isn't running this fails fast (the CLI never
    // starts Docker Desktop).
    if tools
        .output_with_timeout(
            "docker",
            ["version", "--format", "{{.Server.Version}}"],
            env.probe_timeout,
        )
        .is_none_or(|v| v.is_empty())
    {
        return Vec::new();
    }
    let Some(out) = tools.output_with_timeout(
        "docker",
        ["system", "df", "-v", "--format", "json"],
        DF_TIMEOUT,
    ) else {
        return Vec::new();
    };
    match serde_json::from_str::<Value>(&out) {
        Ok(v) => {
            let mut items = docker_items(&v);
            if items.iter().any(is_volume) {
                if let Some(disk) = engine_disk(env, ctx) {
                    check_volume_sizes(&mut items, &disk);
                }
            }
            finish(items)
        }
        Err(_) => Vec::new(),
    }
}

/// The disk Docker keeps its data on, as far as this machine can see it.
#[derive(Debug, Default)]
struct EngineDisk {
    /// Bytes in use there: Docker's data can't take more.
    used: u64,
    /// Images and build cache are on it too (containerd's image store may
    /// keep them elsewhere).
    holds_images: bool,
    /// Docker's data folder when the engine runs right here, not in a VM or on
    /// another host: its volumes can then be measured, if they're readable.
    root: Option<PathBuf>,
    /// Mount points on this machine. A volume with one inside is on a disk of
    /// its own.
    mounts: Vec<PathBuf>,
}

/// Find the running engine's disk: Docker Desktop's disk image, or the
/// filesystem of a local engine's data folder. `None` when it's out of sight
/// (another VM, a remote host).
fn engine_disk(env: &SystemEnv, ctx: &ScanContext<'_>) -> Option<EngineDisk> {
    let info = env.tools(&ctx.home).output_with_timeout(
        "docker",
        [
            "info",
            "--format",
            "{{.OperatingSystem}}\n{{.Name}}\n{{.Driver}}\n{{.DockerRootDir}}",
        ],
        env.probe_timeout,
    )?;
    let mut lines = info.lines().map(str::trim);
    let (os, name, driver, root) = (lines.next()?, lines.next()?, lines.next()?, lines.next()?);
    if os == "Docker Desktop" {
        // macOS can hold this up until the user answers a privacy prompt; the
        // `docker` items must not wait for that.
        let home = ctx.home.clone();
        let image = within(env.probe_timeout, move || {
            docker_raw_path(&home).map(|raw| crate::size::allocated_size(&raw))
        });
        return Some(EngineDisk {
            used: image??,
            holds_images: true,
            ..EngineDisk::default()
        });
    }
    // An engine reports the host name of the machine (or VM) it runs on.
    if name != host_name()? {
        return None;
    }
    let root = PathBuf::from(root);
    let mounts = crate::mounts::mount_points()?;
    if !root.is_absolute() || mounts.contains(&root.join("volumes")) {
        return None;
    }
    Some(EngineDisk {
        used: used_space(&root)?,
        holds_images: driver == "overlay2",
        root: Some(root),
        mounts,
    })
}

/// Run `f` on a thread of its own, and leave it behind if it takes longer than
/// `limit`.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}

fn host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is writable for the length passed.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return None;
    }
    let name = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
    (!name.is_empty()).then(|| name.to_string())
}

/// Bytes in use on the filesystem holding `path`. Works without read access to
/// `path` itself (`/var/lib/docker` is root's).
// The field types differ between macOS and Linux.
#[allow(clippy::unnecessary_cast)]
fn used_space(path: &Path) -> Option<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero `statvfs` is valid; the call only writes to it.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is NUL-terminated and `st` is writable.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let blocks = (st.f_blocks as u64).saturating_sub(st.f_bfree as u64);
    Some(blocks.saturating_mul(st.f_frsize as u64))
}

const VOLUME: &str = "docker-volume";

/// A volume that Docker gives a size.
fn is_volume(i: &Item) -> bool {
    i.kind == VOLUME && i.size.is_some_and(|s| s > 0)
}

/// Docker adds up the logical size of a volume's files, so sparse files make
/// it report far more than the volume takes on disk (moby/moby#47783).
/// Measure the volumes that can be read. If the sizes still add up to more
/// than the disk holds, leave the largest volumes uncounted until they fit.
fn check_volume_sizes(items: &mut [Item], disk: &EngineDisk) {
    let mut unsure = Vec::new();
    let mut total = 0u64;
    for (n, i) in items.iter_mut().enumerate() {
        let size = i.size.unwrap_or(0);
        if !is_volume(i) {
            if disk.holds_images {
                total = total.saturating_add(size);
            }
            continue;
        }
        let dir = PathBuf::from(i.details["mountpoint"].as_str().unwrap_or(""));
        if let (Some(root), Some(volume)) = (&disk.root, dir.parent()) {
            if disk.mounts.iter().any(|m| m.starts_with(volume)) {
                continue;
            }
            if dir.starts_with(root) {
                if let Some((bytes, 0)) = crate::limit::walk(|| super::measure(&dir)) {
                    i.size = Some(bytes);
                    total = total.saturating_add(bytes);
                    continue;
                }
            }
        }
        unsure.push((size, n));
    }
    // Docker rounds the sizes it prints.
    let most = disk.used.saturating_add(disk.used / 100);
    if total > most {
        // Not the volumes' doing, so it says nothing about them.
        total = 0;
    }
    total = unsure.iter().fold(total, |t, (s, _)| t.saturating_add(*s));
    unsure.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
    for (size, n) in unsure {
        if total <= most {
            break;
        }
        total = total.saturating_sub(size);
        let i = &mut items[n];
        i.size = Some(0);
        i.keep_empty = true;
        i.reason = format!(
            "{}; real size unknown: Docker's sizes add up to more than its disk holds, probably because of sparse files, so this one isn't counted",
            i.reason
        );
        i.details.insert("reported_bytes".into(), size.into());
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}

fn bytes(v: &Value, key: &str) -> u64 {
    match &v[key] {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(x) => parse_human_bytes(x).unwrap_or(0),
        _ => 0,
    }
}

fn count(v: &Value, key: &str) -> u64 {
    match &v[key] {
        Value::Number(n) => n.as_u64().unwrap_or(0),
        Value::String(x) => x.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn truthy(v: &Value, key: &str) -> bool {
    match &v[key] {
        Value::Bool(b) => *b,
        Value::String(x) => x == "true",
        _ => false,
    }
}

/// Docker objects have no folder of their own; findings use a
/// `docker://<type>/<id>` pseudo-path and always clean up through `docker`.
fn pseudo(kind: &str, id: &str) -> PathBuf {
    PathBuf::from(format!("docker://{kind}/{id}"))
}

/// Turn `docker system df -v --format json` into items.
pub(super) fn docker_items(v: &Value) -> Vec<Item> {
    let mut items = Vec::new();
    // `docker system df -v` lists an image once per tag; group rows by ID so
    // a multi-tagged image is one finding counted once.
    let mut images: Vec<(&str, Vec<&Value>)> = Vec::new();
    for img in v["Images"].as_array().into_iter().flatten() {
        let id = s(img, "ID");
        if id.is_empty() {
            continue;
        }
        match images.iter_mut().find(|(i, _)| *i == id) {
            Some((_, rows)) => rows.push(img),
            None => images.push((id, vec![img])),
        }
    }
    for (id, rows) in images {
        let img = rows[0];
        let tags: Vec<String> = rows
            .iter()
            .filter_map(|r| {
                let (repo, tag) = (s(r, "Repository"), s(r, "Tag"));
                if repo.is_empty() || repo == "<none>" {
                    None
                } else if tag.is_empty() || tag == "<none>" {
                    Some(repo.to_string())
                } else {
                    Some(format!("{repo}:{tag}"))
                }
            })
            .collect();
        let short = id.trim_start_matches("sha256:");
        let short = &short[..short.len().min(12)];
        let dangling = tags.is_empty();
        let name = if dangling {
            format!("<untagged> {short}")
        } else {
            tags.join(", ")
        };
        let total = bytes(img, "Size");
        let unique = if img.get("UniqueSize").is_some() {
            bytes(img, "UniqueSize")
        } else {
            total
        };
        let containers = rows
            .iter()
            .map(|r| count(r, "Containers"))
            .max()
            .unwrap_or(0);
        // Docker doesn't report when an image was last used; CreatedAt is the
        // build time, so it goes in details rather than last_activity.
        let created = parse_timestamp(s(img, "CreatedAt")).map(crate::rfc3339::format);
        let mut item = Item::new(
            "docker-image",
            CAT,
            pseudo("image", id),
            name,
            Tier::RegenerableExpensive,
        )
        .size(unique)
        .detail("image_id", id)
        .detail("tags", tags.clone())
        .detail("created_at", created)
        .detail("total_bytes", total)
        .detail("shared_bytes", bytes(img, "SharedSize"))
        .detail("containers", containers)
        .detail("dangling", dangling);
        item.redownload_bytes = Some(total);
        if containers > 0 {
            item.tier = Tier::Review;
            item = item.reason(format!(
                "used by {containers} container{}",
                if containers == 1 { "" } else { "s" }
            ));
        } else {
            // Removing by ID fails for an image tagged in several
            // repositories; removing every tag removes the image.
            let mut argv = vec!["docker".to_string(), "image".into(), "rm".into()];
            if dangling {
                argv.push(id.to_string());
            } else {
                argv.extend(tags);
            }
            item = item.command(argv).reason(if dangling {
                "untagged image, not used by any container"
            } else {
                "not used by any container; pulled or rebuilt on next use"
            });
        }
        items.push(item);
    }

    // Build cache: what `docker builder prune` can free = entries neither in
    // use nor shared with images.
    let cache: Vec<&Value> = v["BuildCache"].as_array().into_iter().flatten().collect();
    if !cache.is_empty() {
        let reclaimable: u64 = cache
            .iter()
            .filter(|c| !truthy(c, "InUse") && !truthy(c, "Shared"))
            .map(|c| bytes(c, "Size"))
            .sum();
        let total: u64 = cache.iter().map(|c| bytes(c, "Size")).sum();
        let last = cache
            .iter()
            .filter_map(|c| parse_timestamp(s(c, "LastUsedAt")))
            .max();
        items.push(
            Item::new(
                "docker-build-cache",
                CAT,
                pseudo("build-cache", "all"),
                "Docker build cache",
                Tier::Regenerable,
            )
            .command(["docker", "builder", "prune", "--force"])
            .reason("rebuilt by the next `docker build`")
            .size(reclaimable)
            .last_activity(last)
            .detail("entries", cache.len() as u64)
            .detail("total_bytes", total),
        );
    }

    for vol in v["Volumes"].as_array().into_iter().flatten() {
        let name = s(vol, "Name");
        if name.is_empty() {
            continue;
        }
        let links = count(vol, "Links");
        items.push(
            Item::new(VOLUME, CAT, pseudo("volume", name), name, Tier::Review)
                .reason(if links > 0 {
                    format!("volume data used by {links} container(s); may hold databases or state")
                } else {
                    "volume data (databases, state) can't be rebuilt automatically".to_string()
                })
                .size(bytes(vol, "Size"))
                .detail("links", links)
                .detail("mountpoint", s(vol, "Mountpoint")),
        );
    }
    items
}

/// Docker Desktop's VM disk image. It's a sparse file: images, containers,
/// volumes and build cache live inside it, and space they free comes back
/// only once Docker Desktop trims the file (it does after a prune, or on
/// restart). Reported as `REVIEW` with no cleanup (lysosome never touches
/// it). When Docker Desktop's daemon answers, `size_bytes` is only the part *beyond* what
/// Docker reports using (the rest is listed by the `docker` detector), so
/// nothing is counted twice.
fn docker_disk(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let Some(raw) = docker_raw_path(&ctx.home) else {
        return Vec::new();
    };
    let tools = env.tools(&ctx.home);
    // `docker` talks to whatever DOCKER_HOST or the current context names.
    // Another engine's usage (OrbStack, Colima, a remote host) says nothing
    // about this file.
    let desktop_up = tools
        .output_with_timeout(
            "docker",
            ["info", "--format", "{{.OperatingSystem}}"],
            env.probe_timeout,
        )
        .is_some_and(|os| os.trim() == "Docker Desktop");
    let used = if desktop_up {
        tools
            .output_with_timeout("docker", ["system", "df", "--format", "json"], DF_TIMEOUT)
            .and_then(|out| docker_df_used(&out))
            .map(|used| used.saturating_sub(overcounted(&tools, &raw, used)))
    } else {
        None
    };
    finish(vec![docker_disk_item(&raw, used)])
}

/// The part of `used` that comes from volume sizes that can't be right (see
/// [`check_volume_sizes`]).
fn overcounted(tools: &Tools, raw: &Path, used: u64) -> u64 {
    let disk = EngineDisk {
        used: crate::size::allocated_size(raw),
        holds_images: true,
        ..EngineDisk::default()
    };
    if used <= disk.used {
        return 0;
    }
    let Some(v) = tools
        .output_with_timeout(
            "docker",
            ["system", "df", "-v", "--format", "json"],
            DF_TIMEOUT,
        )
        .and_then(|out| serde_json::from_str::<Value>(&out).ok())
    else {
        return 0;
    };
    let mut items = docker_items(&v);
    check_volume_sizes(&mut items, &disk);
    items
        .iter()
        .filter_map(|i| i.details.get("reported_bytes")?.as_u64())
        .sum()
}

/// Where Docker Desktop keeps `Docker.raw`: its settings' `DataFolder`, else
/// the default folder.
fn docker_raw_path(home: &Path) -> Option<PathBuf> {
    let group = home.join("Library/Group Containers/group.com.docker");
    let configured = ["settings-store.json", "settings.json"]
        .iter()
        .filter_map(|f| read_text(&group.join(f)))
        .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
        .find_map(|v| {
            v.get("DataFolder")
                .or_else(|| v.get("dataFolder"))
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        });
    configured
        .into_iter()
        .chain([
            home.join("Library/Containers/com.docker.docker/Data/vms/0/data"),
            home.join(".docker/desktop/vms/0/data"),
        ])
        .map(|d| d.join("Docker.raw"))
        .find(|p| lstat(p).is_some_and(|m| m.is_file()))
}

/// Bytes Docker says it uses: the sum of `Size` over `docker system df
/// --format json` (one JSON object per line: Images, Containers, Local
/// Volumes, Build Cache).
fn docker_df_used(out: &str) -> Option<u64> {
    let mut total = None;
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).ok()?;
        *total.get_or_insert(0) += bytes(&v, "Size");
    }
    total
}

fn docker_disk_item(raw: &Path, used: Option<u64>) -> Item {
    let allocated = crate::size::allocated_size(raw);
    let (size, reason) = match used {
        Some(u) => (
            allocated.saturating_sub(u),
            "Docker Desktop's disk image holds more than Docker uses; restart Docker Desktop to trim it after removing images, volumes or build cache (Troubleshoot > Clean / Purge data resets everything)",
        ),
        None => (
            allocated,
            "Docker Desktop's disk image (images, containers, volumes, build cache); start Docker Desktop to see what's inside, or use Troubleshoot > Clean / Purge data in Docker Desktop",
        ),
    };
    let mut item = Item::new(
        "docker-disk-image",
        CAT,
        raw.to_path_buf(),
        "Docker Desktop disk image",
        Tier::Review,
    )
    .reason(reason)
    .size(size)
    .last_activity(super::touched(raw))
    .detail("image_bytes", allocated);
    if let Some(u) = used {
        item = item.detail("docker_used_bytes", u);
    }
    item
}

/// Docker Scout's SBOM cache (`~/.docker/scout`), regenerated on demand.
/// Cleaned with `docker scout cache prune` when the Scout plugin answers,
/// else moved to the Trash.
fn docker_scout(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    let Some(dir) = real_dir(ctx.home.join(".docker/scout")) else {
        return Vec::new();
    };
    let has_scout = env
        .tools(&ctx.home)
        .output_with_timeout("docker", ["scout", "version"], env.probe_timeout)
        .is_some();
    finish(vec![scout_item(dir, has_scout)])
}

fn scout_item(dir: PathBuf, has_scout: bool) -> Item {
    let item = Item::new(
        "docker-scout-cache",
        CAT,
        dir,
        "Docker Scout cache",
        Tier::Regenerable,
    )
    .reason("Docker Scout's cached SBOMs, regenerated when needed");
    if has_scout {
        item.command(["docker", "scout", "cache", "prune", "--sboms", "--force"])
    } else {
        item
    }
}

/// OrbStack keeps images, volumes and Linux machines in one data folder.
fn orbstack(env: &SystemEnv, ctx: &ScanContext<'_>) -> Vec<Finding> {
    // When OrbStack *is* the Docker engine, its images and volumes are already
    // listed by the docker detector; reporting the whole data folder too would
    // count them twice.
    let context =
        env.tools(&ctx.home)
            .output_with_timeout("docker", ["context", "show"], env.probe_timeout);
    if context.as_deref() == Some("orbstack") {
        return Vec::new();
    }
    orbstack_items(&ctx.home)
}

fn orbstack_items(home: &Path) -> Vec<Finding> {
    let candidates = [
        home.join("Library/Group Containers/HUAQ24HBR6.dev.orbstack/data"),
        home.join(".orbstack/data"),
    ];
    let Some(dir) = candidates.into_iter().find_map(real_dir) else {
        return Vec::new();
    };
    finish(vec![Item::new(
        "orbstack-data",
        CAT,
        dir,
        "OrbStack data (containers, images, volumes, machines)",
        Tier::Review,
    )
    .reason(
        "OrbStack's VM disk (containers, images, volumes, machines); manage it from OrbStack",
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Status;
    use crate::system::testutil;
    use serde_json::json;

    #[test]
    fn maps_docker_df_to_findings() {
        let v = json!({
          "Images": [
            {"Containers":"0","CreatedAt":"2026-04-28 21:21:29 -0400 EDT","ID":"sha256:aaaabbbbccccdddd","Repository":"web","Tag":"1.0","SharedSize":"100MB","Size":"1.2GB","UniqueSize":"1.1GB"},
            {"Containers":"2","CreatedAt":"2026-04-28 21:21:29 -0400 EDT","ID":"sha256:eeee","Repository":"db","Tag":"latest","SharedSize":"0B","Size":"300MB","UniqueSize":"300MB"},
            {"Containers":"0","CreatedAt":"2026-04-28 21:21:29 -0400 EDT","ID":"sha256:ffff0000","Repository":"<none>","Tag":"<none>","SharedSize":"0B","Size":"5MB","UniqueSize":"5MB"}
          ],
          "Containers": [],
          "Volumes": [{"Name":"pgdata","Links":"1","Size":"2GB","Mountpoint":"/var/lib/docker/volumes/pgdata/_data"}],
          "BuildCache": [
            {"ID":"a","InUse":"false","Shared":"false","Size":"40MB","LastUsedAt":"2026-04-04 00:19:24.8 +0000 UTC"},
            {"ID":"b","InUse":"false","Shared":"true","Size":"500MB","LastUsedAt":"2026-04-05 00:00:00 +0000 UTC"}
          ]
        });
        let f = finish(docker_items(&v));
        let web = f.iter().find(|x| x.details["name"] == "web:1.0").unwrap();
        assert_eq!(web.size_bytes, 1_100_000_000);
        assert_eq!(web.details["redownload_bytes"], 1_200_000_000u64);
        assert_eq!(web.status, Status::Removable);
        assert_eq!(
            web.cleanup.as_ref().unwrap().command,
            ["docker", "image", "rm", "web:1.0"]
        );
        let db = f.iter().find(|x| x.details["name"] == "db:latest").unwrap();
        assert_eq!(db.status, Status::Review);
        assert!(db.cleanup.is_none());
        let untagged = f
            .iter()
            .find(|x| x.details["name"] == "<untagged> ffff0000")
            .unwrap();
        assert_eq!(
            untagged.cleanup.as_ref().unwrap().command,
            ["docker", "image", "rm", "sha256:ffff0000"]
        );
        assert!(web.last_activity.is_none(), "build time is not last use");
        let bc = testutil::by_kind(&f, "docker-build-cache");
        assert_eq!(bc[0].size_bytes, 40_000_000);
        assert_eq!(
            bc[0].cleanup.as_ref().unwrap().command,
            ["docker", "builder", "prune", "--force"]
        );
        assert_eq!(bc[0].tier, Tier::Regenerable);
        let vol = testutil::by_kind(&f, "docker-volume");
        assert_eq!(vol[0].status, Status::Review);
        assert_eq!(vol[0].tier, Tier::Review);
    }

    /// Only the tools in `bin`, with time to spare: macOS scans brand-new
    /// scripts on first exec, which takes seconds when tests run in parallel.
    fn env_with(bin: &Path) -> SystemEnv {
        let mut env = SystemEnv::isolated([("PATH", bin.to_str().unwrap())]);
        env.probe_timeout = Duration::from_secs(20);
        env
    }

    /// `(name, docker's size)` volumes next to a 100-byte image.
    fn sized(volumes: &[(&str, u64)]) -> Vec<Item> {
        let volumes: Vec<Value> = volumes
            .iter()
            .map(|(n, s)| json!({"Name": n, "Links": "0", "Size": format!("{s}B"), "Mountpoint": format!("/var/lib/docker/volumes/{n}/_data")}))
            .collect();
        docker_items(&json!({
            "Images": [{"Containers":"0","ID":"sha256:abc","Repository":"web","Tag":"1","Size":"100B","UniqueSize":"100B"}],
            "Volumes": volumes,
        }))
    }

    fn sizes(items: Vec<Item>) -> Vec<(String, u64)> {
        testutil::by_kind(&finish(items), VOLUME)
            .iter()
            .map(|f| (f.details["name"].as_str().unwrap().into(), f.size_bytes))
            .collect()
    }

    #[test]
    fn volumes_larger_than_dockers_disk_are_not_counted() {
        let disk = |used, holds_images| EngineDisk {
            used,
            holds_images,
            ..EngineDisk::default()
        };
        let named = |v: &[(&str, u64)]| -> Vec<(String, u64)> {
            v.iter().map(|(n, s)| (n.to_string(), *s)).collect()
        };
        let check = |v: &[(&str, u64)], d: EngineDisk| {
            let mut items = sized(v);
            check_volume_sizes(&mut items, &d);
            items
        };

        // One volume alone is more than the disk holds.
        let items = check(&[("db", 50), ("sparse", 5000)], disk(1000, true));
        let f = finish(items.clone());
        let sparse = f.iter().find(|x| x.details["name"] == "sparse").unwrap();
        assert_eq!(sparse.size_bytes, 0);
        assert_eq!(sparse.status, Status::Review);
        assert_eq!(sparse.details["reported_bytes"], 5000);
        assert!(sparse.reason.contains("real size unknown"));
        assert_eq!(sizes(items), named(&[("db", 50), ("sparse", 0)]));

        // Each one fits, but not together with the rest.
        let v = [("db", 50), ("sparse", 900)];
        let got = sizes(check(&v, disk(1000, true)));
        assert_eq!(got, named(&[("db", 50), ("sparse", 0)]));
        // Images on another disk don't count against this one.
        assert_eq!(sizes(check(&v, disk(1000, false))), named(&v));
        // Everything fits, rounding included.
        assert_eq!(sizes(check(&v, disk(1045, true))), named(&v));
        // The image alone doesn't fit: no reason to doubt the volumes.
        let v = [("db", 50)];
        assert_eq!(sizes(check(&v, disk(60, true))), named(&v));
    }

    #[test]
    fn readable_volumes_are_measured() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let volume = |n: &str| root.join("volumes").join(n).join("_data");
        let log = volume("sparse").join("log");
        testutil::write(&log, 10_000);
        let log = std::fs::File::options().write(true).open(log).unwrap();
        log.set_len(1 << 40).unwrap();
        testutil::write(&volume("elsewhere").join("f"), 10);
        let row =
            |n: &str| json!({"Name": n, "Links": "0", "Size": "1.1TB", "Mountpoint": volume(n)});
        let v = json!({"Volumes": [row("sparse"), row("elsewhere")]});
        let mut items = docker_items(&v);
        let disk = EngineDisk {
            used: 1 << 30,
            holds_images: true,
            mounts: vec![volume("elsewhere")],
            root: Some(root),
        };
        check_volume_sizes(&mut items, &disk);
        let f = finish(items);
        assert!(f[0].size_bytes < 1_000_000, "{}", f[0].size_bytes);
        assert!(f[0].details.get("reported_bytes").is_none());
        assert_eq!(f[1].size_bytes, 1_100_000_000_000, "on a disk of its own");
    }

    #[test]
    fn a_blocked_lookup_is_left_behind() {
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let got = within(Duration::from_millis(50), move || blocked.recv().is_ok());
        assert_eq!(got, None);
        drop(release);
        assert_eq!(within(Duration::from_secs(20), || 1), Some(1));
    }

    #[test]
    fn finds_the_disk_of_a_local_engine_only() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let env = env_with(&bin);
        let disk_of = |os: &str, name: &str| {
            let docker = bin.join("docker");
            let root = t.path().display();
            let script = format!("#!/bin/sh\nprintf '%s\\n' '{os}' '{name}' overlay2 '{root}'\n");
            std::fs::write(&docker, script).unwrap();
            std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
            engine_disk(&env, &testutil::ctx(t.path()))
        };
        let here = host_name().unwrap();
        let disk = disk_of("Debian GNU/Linux 12", &here).unwrap();
        assert!(disk.used > 0 && disk.holds_images);
        assert_eq!(disk.root.as_deref(), Some(t.path()));
        assert!(disk_of("Ubuntu 24.04", "some-other-host").is_none());
        assert!(disk_of("Docker Desktop", "docker-desktop").is_none());
        let raw = t.path().join(".docker/desktop/vms/0/data/Docker.raw");
        testutil::write(&raw, 3_000_000);
        let disk = disk_of("Docker Desktop", "docker-desktop").unwrap();
        assert_eq!(disk.used, crate::size::allocated_size(&raw));
        assert!(disk.root.is_none());
    }

    #[test]
    fn multi_tagged_images_are_one_finding() {
        let row = |tag: &str| json!({"Containers":"0","ID":"sha256:abc","Repository":"node","Tag":tag,"Size":"1GB","UniqueSize":"1GB","SharedSize":"0B"});
        let v = json!({"Images": [row("20"), row("latest")]});
        let f = finish(docker_items(&v));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].size_bytes, 1_000_000_000);
        assert_eq!(f[0].details["name"], "node:20, node:latest");
        assert_eq!(
            f[0].cleanup.as_ref().unwrap().command,
            ["docker", "image", "rm", "node:20", "node:latest"]
        );
    }

    #[test]
    fn finds_orbstack_data_as_review() {
        let t = tempfile::tempdir().unwrap();
        testutil::write(
            &t.path()
                .join("Library/Group Containers/HUAQ24HBR6.dev.orbstack/data/data.img"),
            10_000,
        );
        let f = orbstack_items(t.path());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].status, Status::Review);
    }

    #[test]
    fn docker_disk_image_counts_only_what_docker_does_not_use() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        assert!(docker_raw_path(h).is_none());
        let data = h.join("custom/data");
        testutil::write(&data.join("Docker.raw"), 3_000_000);
        let settings = h.join("Library/Group Containers/group.com.docker/settings-store.json");
        testutil::write(&settings, 0);
        std::fs::write(
            &settings,
            format!(r#"{{"DataFolder": "{}"}}"#, data.display()),
        )
        .unwrap();
        let raw = docker_raw_path(h).unwrap();
        assert_eq!(raw, data.join("Docker.raw"));
        let out = "{\"Type\":\"Images\",\"Size\":\"1MB\"}\n{\"Type\":\"Build Cache\",\"Size\":\"500kB\"}\n";
        assert_eq!(docker_df_used(out), Some(1_500_000));
        let f = finish(vec![docker_disk_item(&raw, Some(1_500_000))]);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].status, Status::Review);
        assert!(f[0].cleanup.is_none());
        let image = f[0].details["image_bytes"].as_u64().unwrap();
        assert_eq!(f[0].size_bytes, image - 1_500_000);
        assert_eq!(f[0].details["docker_used_bytes"], 1_500_000);
        let f = finish(vec![docker_disk_item(&raw, None)]);
        assert_eq!(f[0].size_bytes, image, "daemon down: the whole image");
    }

    #[test]
    fn docker_disk_ignores_what_another_engine_uses() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let raw = h.join(".docker/desktop/vms/0/data/Docker.raw");
        testutil::write(&raw, 3_000_000);
        let bin = h.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let env = env_with(&bin);
        let size_with = |engine: &str| {
            let docker = bin.join("docker");
            let script = format!(
                "#!/bin/sh\ncase \"$1\" in\ninfo) echo '{engine}' ;;\nversion) echo 27.0 ;;\n\
                 system) echo '{{\"Type\":\"Images\",\"Size\":\"1MB\"}}' ;;\nesac\n"
            );
            std::fs::write(&docker, script).unwrap();
            std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
            docker_disk(&env, &testutil::ctx(h))[0].size_bytes
        };
        let image = crate::size::allocated_size(&raw);
        assert_eq!(size_with("Docker Desktop"), image - 1_000_000);
        assert_eq!(size_with("OrbStack"), image);
    }

    #[test]
    fn docker_disk_image_ignores_impossible_volume_sizes() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        let raw = h.join(".docker/desktop/vms/0/data/Docker.raw");
        testutil::write(&raw, 3_000_000);
        let bin = h.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let env = env_with(&bin);
        let docker = bin.join("docker");
        std::fs::write(
            &docker,
            r#"#!/bin/sh
case "$*" in
info*) echo 'Docker Desktop' ;;
"system df -v "*) echo '{"Volumes":[{"Name":"sparse","Size":"100GB"},{"Name":"db","Size":"1MB"}]}' ;;
"system df "*) echo '{"Type":"Local Volumes","Size":"100.001GB"}' ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let f = docker_disk(&env, &testutil::ctx(h));
        let image = crate::size::allocated_size(&raw);
        assert_eq!(f[0].size_bytes, image - 1_000_000);
    }

    #[test]
    fn scout_cache_uses_scout_when_available_else_trash() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join(".docker/scout");
        testutil::write(&dir.join("sbom/x"), 10_000);
        let f = finish(vec![scout_item(dir.clone(), true)]);
        assert_eq!(
            f[0].cleanup.as_ref().unwrap().command,
            ["docker", "scout", "cache", "prune", "--sboms", "--force"]
        );
        assert_eq!(f[0].status, Status::Removable);
        let f = finish(vec![scout_item(dir.clone(), false)]);
        assert_eq!(f[0].cleanup.as_ref().unwrap().paths, vec![dir]);
    }
}

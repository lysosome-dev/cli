//! Docker (via `docker system df -v`, only if the daemon already answers),
//! Docker Desktop's disk image (`Docker.raw`), the Docker Scout cache and the
//! OrbStack data folder. Never starts Docker, never touches `Docker.raw`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{
    finish, lstat, parse_human_bytes, parse_timestamp, read_text, real_dir, Item, SystemEnv,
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
        Ok(v) => finish(docker_items(&v)),
        Err(_) => Vec::new(),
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
            Item::new(
                "docker-volume",
                CAT,
                pseudo("volume", name),
                name,
                Tier::Review,
            )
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
    } else {
        None
    };
    finish(vec![docker_disk_item(&raw, used)])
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
        let env = SystemEnv::isolated([("PATH", bin.to_str().unwrap())]);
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

//! Plan tokens: `clean --plan-token` saves a dry run's exact item ids (and
//! the options that found them) under a short token, so `clean --plan
//! <token> --yes` cleans exactly that plan without retyping ids. Every item
//! is still found again and re-checked before acting; items that changed
//! since the dry run stop the clean (nothing is half-done).
//!
//! Plans live next to the action log in `plans/<token>.json`, expire after
//! [`PLAN_TTL_SECS`], and are deleted once executed.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

/// A plan token is good for an hour: after that the disk has likely moved on.
pub const PLAN_TTL_SECS: u64 = 60 * 60;

/// What a token stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPlan {
    pub token: String,
    pub created: u64,
    pub roots: Vec<PathBuf>,
    pub days: u64,
    pub depth: usize,
    pub regenerable_expensive: bool,
    pub worktrees: bool,
    pub artifacts: bool,
    pub caches: bool,
    pub strip_artifacts: bool,
    pub older_than: Option<u64>,
    pub no_gh: bool,
    pub offline: bool,
    pub skip: Vec<PathBuf>,
    pub ids: Vec<String>,
    pub planned_bytes: u64,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `<state dir>/plans`, next to the action log.
pub fn dir(log_path: &Path) -> PathBuf {
    log_path
        .parent()
        .map_or_else(|| PathBuf::from("plans"), |d| d.join("plans"))
}

/// Tokens are 16 lowercase hex characters (they name a file).
pub fn valid_token(t: &str) -> bool {
    t.len() == 16 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn path_for(dir: &Path, token: &str) -> PathBuf {
    dir.join(format!("{token}.json"))
}

fn token_for(p: &SavedPlan) -> String {
    let mut h = DefaultHasher::new();
    p.ids.hash(&mut h);
    p.planned_bytes.hash(&mut h);
    p.roots.hash(&mut h);
    std::process::id().hash(&mut h);
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
        .hash(&mut h);
    format!("{:016x}", h.finish())
}

fn to_json(p: &SavedPlan) -> Value {
    let paths = |v: &[PathBuf]| {
        v.iter()
            .map(|r| r.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    json!({
        "token": p.token,
        "created": p.created,
        "roots": paths(&p.roots),
        "days": p.days,
        "depth": p.depth,
        "regenerable_expensive": p.regenerable_expensive,
        "worktrees": p.worktrees,
        "artifacts": p.artifacts,
        "caches": p.caches,
        "strip_artifacts": p.strip_artifacts,
        "older_than": p.older_than,
        "no_gh": p.no_gh,
        "offline": p.offline,
        "skip": paths(&p.skip),
        "ids": p.ids,
        "planned_bytes": p.planned_bytes,
    })
}

fn from_json(v: &Value) -> Option<SavedPlan> {
    let paths = |k: &str| -> Option<Vec<PathBuf>> {
        v[k].as_array()?
            .iter()
            .map(|x| x.as_str().map(PathBuf::from))
            .collect()
    };
    Some(SavedPlan {
        token: v["token"].as_str()?.to_string(),
        created: v["created"].as_u64()?,
        roots: paths("roots")?,
        days: v["days"].as_u64()?,
        depth: usize::try_from(v["depth"].as_u64()?).ok()?,
        regenerable_expensive: v["regenerable_expensive"].as_bool()?,
        worktrees: v["worktrees"].as_bool()?,
        artifacts: v["artifacts"].as_bool()?,
        caches: v["caches"].as_bool()?,
        strip_artifacts: v["strip_artifacts"].as_bool()?,
        older_than: v["older_than"].as_u64(),
        no_gh: v["no_gh"].as_bool()?,
        offline: v["offline"].as_bool()?,
        skip: paths("skip")?,
        ids: v["ids"]
            .as_array()?
            .iter()
            .map(|x| x.as_str().map(str::to_string))
            .collect::<Option<_>>()?,
        planned_bytes: v["planned_bytes"].as_u64()?,
    })
}

/// Save `plan` (its `token` and `created` are filled in) and return the
/// token. Expired plans in `dir` are removed on the way.
pub fn save(dir: &Path, mut plan: SavedPlan) -> std::io::Result<String> {
    fs::create_dir_all(dir)?;
    prune(dir);
    plan.created = now_secs();
    plan.token = token_for(&plan);
    let body = serde_json::to_vec_pretty(&to_json(&plan)).map_err(std::io::Error::other)?;
    let path = path_for(dir, &plan.token);
    let tmp = dir.join(format!(".{}.tmp", plan.token));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &path)?;
    Ok(plan.token)
}

/// Why a token can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    Invalid,
    Unknown,
    Expired,
    Corrupt,
}

/// Load the plan behind `token`.
pub fn load(dir: &Path, token: &str) -> Result<SavedPlan, LoadError> {
    if !valid_token(token) {
        return Err(LoadError::Invalid);
    }
    let path = path_for(dir, token);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return Err(LoadError::Unknown),
    };
    let plan = serde_json::from_str::<Value>(&text)
        .ok()
        .as_ref()
        .and_then(from_json)
        .filter(|p| p.token == token)
        .ok_or(LoadError::Corrupt)?;
    if now_secs().saturating_sub(plan.created) > PLAN_TTL_SECS {
        let _ = fs::remove_file(&path);
        return Err(LoadError::Expired);
    }
    Ok(plan)
}

/// A plan is used once: forget it after it ran.
pub fn forget(dir: &Path, token: &str) {
    if valid_token(token) {
        let _ = fs::remove_file(path_for(dir, token));
    }
}

fn prune(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let now = now_secs();
    for e in rd.flatten() {
        let p = e.path();
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        if p.extension().is_some_and(|x| x == "json") && valid_token(stem) {
            let old = fs::read_to_string(&p)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["created"].as_u64())
                .is_none_or(|c| now.saturating_sub(c) > PLAN_TTL_SECS);
            if old {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> SavedPlan {
        SavedPlan {
            token: String::new(),
            created: 0,
            roots: vec!["/code".into()],
            days: 3,
            depth: 8,
            regenerable_expensive: true,
            worktrees: true,
            artifacts: false,
            caches: false,
            strip_artifacts: false,
            older_than: Some(90),
            no_gh: false,
            offline: true,
            skip: vec!["/code/big".into()],
            ids: vec!["worktree:/code/wt".into()],
            planned_bytes: 42,
        }
    }

    #[test]
    fn round_trip_expiry_and_single_use() {
        let tmp = tempfile::tempdir().unwrap();
        let token = save(tmp.path(), plan()).unwrap();
        assert!(valid_token(&token));
        let back = load(tmp.path(), &token).unwrap();
        assert_eq!(back.ids, plan().ids);
        assert_eq!(back.older_than, Some(90));
        assert_eq!(back.skip, plan().skip);
        assert_eq!(load(tmp.path(), "../../etc/passw"), Err(LoadError::Invalid));
        assert_eq!(
            load(tmp.path(), "0123456789abcdef"),
            Err(LoadError::Unknown)
        );
        forget(tmp.path(), &token);
        assert_eq!(load(tmp.path(), &token), Err(LoadError::Unknown));

        // An old plan is refused (and removed).
        let token = save(tmp.path(), plan()).unwrap();
        let path = path_for(tmp.path(), &token);
        let mut v: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        v["created"] = json!(now_secs() - PLAN_TTL_SECS - 1);
        fs::write(&path, v.to_string()).unwrap();
        assert_eq!(load(tmp.path(), &token), Err(LoadError::Expired));
        assert!(!path.exists());
    }
}

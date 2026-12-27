//! The detector registry and the runner that merges detectors into one report.
//!
//! * [`project_detectors`] — scanners driven by the scan roots (worktrees,
//!   artifacts). They share one walk through [`ScanContext::projects`].
//! * [`all_detectors`] — everything `lysosome scan` runs: the project
//!   detectors plus the machine-wide [`crate::system`] detectors.
//! * [`run`] — runs detectors concurrently and builds the combined [`Report`].
//!
//! Adding a scanner: implement [`Detector`] and append it to [`all_detectors`].
//! The CLI renders every category generically (category display name, tier,
//! status, size, `last_activity`; rows group under `details.project` when
//! present), so a new detector needs no CLI changes.

use std::collections::HashSet;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::detector::{ArtifactDetector, Detector, DetectorOutput, ScanContext, WorktreeDetector};
use crate::error::Error;
use crate::limit::Stop;
use crate::model::{Category, Finding, Report, Skipped};
use crate::projects::ProjectScan;

/// Detectors that scan the user's roots: worktrees, then project artifacts.
pub fn project_detectors() -> Vec<Box<dyn Detector>> {
    vec![Box::new(WorktreeDetector), Box::new(ArtifactDetector)]
}

/// Everything `lysosome scan` runs: project detectors, then the system
/// detectors (caches, AI models, Docker, Xcode, Android, editors).
pub fn all_detectors() -> Vec<Box<dyn Detector>> {
    let mut all = project_detectors();
    all.extend(crate::system::detectors());
    all
}

/// How one detector did.
#[derive(Debug)]
pub struct DetectorRun {
    pub id: &'static str,
    pub category: Category,
    pub elapsed: Duration,
    pub findings: usize,
    /// Set when the detector failed; its findings are then missing from the report.
    pub error: Option<Error>,
}

/// Output of [`run`].
#[derive(Debug)]
pub struct ScanRun {
    pub report: Report,
    /// One entry per detector, in registry order.
    pub runs: Vec<DetectorRun>,
    /// The shared project scan, when a project detector ran it (worktree
    /// details, stale records, phase timings).
    pub projects: Option<Arc<ProjectScan>>,
    pub total: Duration,
}

impl ScanRun {
    /// True when every root-driven detector ran and failed (e.g. no scan root
    /// exists). The scan is then meaningless even if the root-independent
    /// system detectors succeeded.
    pub fn project_detectors_failed(&self) -> bool {
        let ids: Vec<&str> = project_detectors().iter().map(|d| d.id()).collect();
        let mut project = self.runs.iter().filter(|r| ids.contains(&r.id)).peekable();
        project.peek().is_some() && project.all(|r| r.error.is_some())
    }

    /// True when every detector failed (nothing useful to show).
    pub fn all_failed(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(|r| r.error.is_some())
    }
}

/// Run one detector within its [`Detector::time_limit`] and report it to
/// `ctx.progress`.
pub(crate) fn run_one(
    d: &dyn Detector,
    ctx: &ScanContext<'_>,
) -> (Duration, crate::Result<DetectorOutput>) {
    let started = Instant::now();
    let out = match d.time_limit() {
        Some((limit, copy)) => run_limited(limit, copy, ctx),
        None => d.run(ctx),
    };
    let took = started.elapsed();
    let (n, err) = match &out {
        Ok(o) => (o.findings.len(), None),
        Err(e) => (0, Some(e.to_string())),
    };
    ctx.progress
        .detector_finished(d.id(), d.category(), n, err.as_deref(), took);
    if let Ok(o) = &out {
        ctx.progress
            .detector_findings(d.id(), d.category(), &o.findings);
    }
    (took, out)
}

/// Run `d` on a thread of its own; after `limit`, tell it to stop and leave it.
fn run_limited(
    limit: Duration,
    d: Box<dyn Detector>,
    ctx: &ScanContext<'_>,
) -> crate::Result<DetectorOutput> {
    let mut own = ScanContext::new(ctx.roots.clone(), ctx.home.clone());
    own.dormant_after_days = ctx.dormant_after_days;
    own.max_depth = ctx.max_depth;
    own.now = ctx.now;
    own.github = ctx.github;
    let stop = Stop::default();
    let theirs = stop.clone();
    let (tx, rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name(d.id().to_string())
        .spawn(move || {
            theirs.enter();
            let _ = tx.send(d.run(&own));
        })
        .map_err(|e| Error::ThreadPool(e.to_string()))?;
    match rx.recv_timeout(limit) {
        Ok(out) => out,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stop.stop();
            // A moment to kill a tool it is waiting for, so none outlives us.
            // Whatever it still sends may be incomplete.
            let _ = rx.recv_timeout(STOP_GRACE);
            Err(Error::DetectorTimeout(limit))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match thread.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => Err(Error::ThreadPool("detector ended early".into())),
        },
    }
}

/// How long a detector that was told to stop is still waited for.
const STOP_GRACE: Duration = Duration::from_millis(500);

/// Run `detectors` concurrently (one thread each; detectors parallelize
/// internally) and merge their output. Findings keep registry order.
/// A detector that fails, or takes longer than its [`Detector::time_limit`],
/// is recorded in [`ScanRun::runs`], never fatal.
pub fn run(detectors: &[Box<dyn Detector>], ctx: &ScanContext<'_>) -> ScanRun {
    let started = Instant::now();
    let results: Vec<(Duration, crate::Result<DetectorOutput>)> = std::thread::scope(|s| {
        let handles: Vec<_> = detectors
            .iter()
            .map(|d| s.spawn(move || run_one(d.as_ref(), ctx)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    });

    let projects = ctx.projects_if_scanned();
    let mut findings = Vec::new();
    let mut stale = Vec::new();
    let mut skipped = projects.as_ref().map(|p| p.skipped()).unwrap_or_default();
    let mut runs = Vec::with_capacity(detectors.len());
    for (d, (elapsed, out)) in detectors.iter().zip(results) {
        let mut run = DetectorRun {
            id: d.id(),
            category: d.category(),
            elapsed,
            findings: 0,
            error: None,
        };
        match out {
            Ok(o) => {
                run.findings = o.findings.len();
                findings.extend(o.findings);
                stale.extend(o.stale_metadata);
                merge_skipped(&mut skipped, o.skipped);
            }
            Err(e) => run.error = Some(e),
        }
        runs.push(run);
    }
    drop_listed_tmp(&mut findings);
    let roots = projects
        .as_ref()
        .map(|p| p.worktrees.roots.clone())
        .unwrap_or_else(|| ctx.roots.clone());
    ScanRun {
        report: Report::new(roots, ctx.dormant_after_days, findings, stale, skipped),
        runs,
        projects,
        total: started.elapsed(),
    }
}

/// Drop temporary-folder leftovers that hold, or sit inside, another finding
/// (a worktree in `/tmp`, say), so no byte is counted twice.
fn drop_listed_tmp(findings: &mut Vec<Finding>) {
    let (tmp, others): (Vec<&Finding>, Vec<&Finding>) = findings
        .iter()
        .partition(|f| f.kind == crate::system::TMP_KIND);
    let listed: HashSet<String> = tmp
        .iter()
        .filter(|t| {
            others
                .iter()
                .any(|o| o.path.starts_with(&t.path) || t.path.starts_with(&o.path))
        })
        .map(|t| t.id.clone())
        .collect();
    findings.retain(|f| !listed.contains(&f.id));
}

fn merge_skipped(into: &mut Skipped, other: Skipped) {
    into.permission_denied += other.permission_denied;
    into.other_errors += other.other_errors;
    for r in other.missing_roots {
        if !into.missing_roots.contains(&r) {
            into.missing_roots.push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Status, Tier};

    struct Fake(Category, Option<u64>);

    impl Detector for Fake {
        fn id(&self) -> &'static str {
            "fake"
        }
        fn category(&self) -> Category {
            self.0
        }
        fn scan(&self, _ctx: &ScanContext<'_>) -> crate::Result<Vec<Finding>> {
            let Some(size) = self.1 else {
                return Err(Error::NoHomeDir);
            };
            Ok(vec![Finding {
                id: "x:/x".into(),
                category: self.0,
                kind: "x".into(),
                path: "/x".into(),
                size_bytes: size,
                tier: Tier::Regenerable,
                status: Status::Removable,
                reason: "r".into(),
                last_activity: None,
                details: serde_json::json!({}),
                cleanup: None,
            }])
        }
    }

    #[test]
    fn merges_detectors_and_records_failures() {
        let ctx = ScanContext::new(vec!["/nonexistent".into()], "/nonexistent".into());
        let dets: Vec<Box<dyn Detector>> = vec![
            Box::new(Fake(Category::Xcode, Some(7))),
            Box::new(Fake(Category::AiModels, None)),
        ];
        let out = run(&dets, &ctx);
        assert_eq!(out.report.findings.len(), 1);
        assert_eq!(out.report.summary.by_category[&Category::Xcode], 7);
        assert!(out.runs[1].error.is_some());
        assert!(!out.all_failed());
        assert!(out.projects.is_none());
    }

    #[test]
    fn a_temporary_entry_holding_another_finding_is_dropped() {
        let finding = |kind: &str, path: &str| {
            let mut f = Fake(Category::AppCaches, Some(1))
                .scan(&ScanContext::new(vec![], "/nonexistent".into()))
                .unwrap()
                .remove(0);
            (f.id, f.kind, f.path) = (format!("{kind}:{path}"), kind.into(), path.into());
            f
        };
        let tmp = crate::system::TMP_KIND;
        let mut all = vec![
            finding(tmp, "/tmp/a"),
            finding("worktree", "/tmp/a/wt"),
            finding(tmp, "/tmp/ab"),
        ];
        drop_listed_tmp(&mut all);
        let left: Vec<_> = all.iter().map(|f| f.path.to_str().unwrap()).collect();
        assert_eq!(left, ["/tmp/a/wt", "/tmp/ab"]);
    }

    /// Stalls until it is told to stop, then says so.
    #[derive(Clone)]
    struct Stalled(mpsc::Sender<()>);

    impl Detector for Stalled {
        fn id(&self) -> &'static str {
            "stalled"
        }
        fn category(&self) -> Category {
            Category::Containers
        }
        fn scan(&self, _ctx: &ScanContext<'_>) -> crate::Result<Vec<Finding>> {
            while !crate::limit::stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = self.0.send(());
            Fake(self.category(), Some(1)).scan(_ctx)
        }
        fn time_limit(&self) -> Option<(Duration, Box<dyn Detector>)> {
            Some((Duration::from_millis(100), Box::new(self.clone())))
        }
    }

    #[test]
    fn a_stalled_detector_is_given_up_and_the_others_kept() {
        let ctx = ScanContext::new(vec!["/nonexistent".into()], "/nonexistent".into());
        let (tx, rx) = mpsc::channel();
        let dets: Vec<Box<dyn Detector>> = vec![
            Box::new(Stalled(tx)),
            Box::new(Fake(Category::Xcode, Some(7))),
        ];
        let out = run(&dets, &ctx);
        assert!(matches!(out.runs[0].error, Some(Error::DetectorTimeout(_))));
        assert!(out.runs[0].elapsed >= Duration::from_millis(100));
        assert!(out.runs[1].error.is_none());
        assert_eq!(out.report.findings.len(), 1, "a late answer is dropped");
        assert_eq!(out.report.findings[0].category, Category::Xcode);
        rx.recv_timeout(Duration::from_secs(20))
            .expect("the stalled detector was told to stop");
    }

    #[test]
    fn registry_lists_project_then_system_detectors() {
        let ids: Vec<_> = all_detectors().iter().map(|d| d.id()).collect();
        assert_eq!(ids[..2], ["worktrees", "artifacts"]);
        for id in [
            "ollama",
            "huggingface",
            "docker",
            "npm",
            "homebrew",
            "android-avd",
            "vscode",
        ] {
            assert!(ids.contains(&id), "{id} missing from {ids:?}");
        }
        assert_eq!(ids.len(), 2 + crate::system::detectors().len());
    }
}

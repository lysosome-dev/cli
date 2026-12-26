//! `lysosome clean`: scan, plan, and (only with consent) clean up.
//!
//! Dry run unless `--yes` is given or the user answers `y` at the prompt
//! (offered only when stdin and stderr are terminals and `--json` is off).
//! Planning, re-checks and execution live in `lysosome_core::clean`; this
//! module only renders.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{BufRead, IsTerminal, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::Result;
use clap::{Args, ValueEnum};
use lysosome_core::clean::{
    self, ActionKind, ActionLog, DirTrash, Excluded, Executor, ItemResult, Outcome, Plan, PlanItem,
    PlanOptions, Reclaim, Scope, Selection, SystemTrash, Trasher,
};
use lysosome_core::detector::{Detector, ScanContext};
use lysosome_core::detectors;
use lysosome_core::model::{Category, Status, Tier};
use lysosome_core::progress::NoProgress;
use lysosome_core::system;
use owo_colors::Style;
use serde_json::{json, Value};

use crate::errors;
use crate::pick;
use crate::plans;
use crate::progress::Reporter;
use crate::ui::{self, human_bytes, pad_left, pad_right, plural, Painter, PathShortener};
use crate::worktrees;
use crate::GlobalArgs;

/// Which tiers to clean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TierArg {
    /// Cheap to rebuild only (the default)
    #[value(name = "regenerable")]
    Regenerable,
    /// Also items that are costly to get back (dependencies, models, images)
    #[value(name = "regenerable_expensive", alias = "regenerable-expensive")]
    RegenerableExpensive,
}

#[derive(Debug, Clone, Args)]
pub struct CleanArgs {
    /// Folders to scan for worktrees and project artifacts [default: your home folder]
    #[arg(value_name = "ROOTS")]
    pub roots: Vec<PathBuf>,

    /// Clean dormant git worktrees
    #[arg(long)]
    pub worktrees: bool,

    /// Clean git-ignored build/dependency folders of idle projects
    #[arg(long)]
    pub artifacts: bool,

    /// Clean package caches, AI models, Docker, Xcode, Android and editor data
    #[arg(long)]
    pub caches: bool,

    /// Keep the worktrees; remove only the git-ignored artifact folders
    /// inside them (also in REVIEW worktrees, and in ACTIVE ones idle a day
    /// with no agent session running in them). Implies --worktrees
    #[arg(long)]
    pub strip_artifacts: bool,

    /// Highest tier to clean: regenerable, or regenerable_expensive (both)
    #[arg(long, value_enum, value_name = "TIER", default_value = "regenerable")]
    pub tier: TierArg,

    /// Only items idle at least this long: 90d, 12w, 6mo, 1y (items of unknown age are left out)
    #[arg(long, value_name = "AGE", value_parser = parse_age)]
    pub older_than: Option<u64>,

    /// Only items whose id, kind, name or path matches (exact or glob, repeatable)
    #[arg(long, value_name = "ID|GLOB")]
    pub only: Vec<String>,

    /// Keep only items whose id equals an --only value (no kinds, names or
    /// globs). Used by `lysosome mcp` for confirmed cleans
    #[arg(long, hide = true, requires = "only", conflicts_with = "interactive")]
    pub only_exact: bool,

    /// Pick items in a terminal checklist, then confirm (needs a terminal)
    #[arg(long, short = 'i', conflicts_with = "json")]
    pub interactive: bool,

    /// Do it. Without --yes nothing is changed
    #[arg(long, short = 'y')]
    pub yes: bool,

    /// Delete instead of moving to the Trash (needs --yes)
    #[arg(long)]
    pub permanent: bool,

    /// Print the plan (and results) as JSON (schema/clean.schema.json)
    #[arg(long)]
    pub json: bool,

    /// Idle days before a project or worktree counts as dormant
    #[arg(long, value_name = "N", default_value_t = lysosome_core::worktree::DEFAULT_DORMANT_DAYS)]
    pub days: u64,

    /// Maximum folder depth to search for repositories
    #[arg(long, value_name = "N", default_value_t = lysosome_core::worktree::DEFAULT_MAX_DEPTH)]
    pub depth: usize,

    #[command(flatten)]
    pub net: crate::NetArgs,

    /// Save this dry run's exact items under a token (printed; `plan_token`
    /// in JSON) for `--plan <TOKEN> --yes`. Tokens expire after an hour
    #[arg(long, conflicts_with_all = ["yes", "interactive", "plan", "empty_own_trash"])]
    pub plan_token: bool,

    /// Clean exactly the items of a `--plan-token` dry run, found again with
    /// that run's options and re-checked (dry run unless --yes)
    #[arg(
        long,
        value_name = "TOKEN",
        conflicts_with_all = [
            "roots", "worktrees", "artifacts", "caches", "strip_artifacts", "tier",
            "older_than", "only", "interactive", "days", "depth", "empty_own_trash",
        ]
    )]
    pub plan: Option<String>,

    /// Permanently delete only what lysosome itself moved to the Trash (per
    /// its action log) and is still there; nothing else in the Trash is
    /// touched (dry run unless --yes)
    #[arg(
        long,
        conflicts_with_all = [
            "roots", "worktrees", "artifacts", "caches", "strip_artifacts", "tier",
            "older_than", "only", "interactive", "permanent",
        ]
    )]
    pub empty_own_trash: bool,

    /// Progress of a running clean, for `lysosome mcp` background jobs.
    #[arg(skip)]
    pub job: Option<Arc<JobProgress>>,
}

/// Live counters of an executing clean (read by `lysosome mcp` while the
/// clean runs in the background).
#[derive(Debug, Default)]
pub struct JobProgress {
    pub total: AtomicUsize,
    pub done: AtomicUsize,
    pub freed_bytes: AtomicU64,
    pub trashed_bytes: AtomicU64,
    /// The id of the item being worked on (or last finished).
    pub current: Mutex<String>,
}

fn action_log_path(home: &Path) -> PathBuf {
    clean::default_log_path(
        home,
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .as_deref(),
    )
}

fn parse_age(s: &str) -> Result<u64, String> {
    clean::parse_age_days(s)
        .ok_or_else(|| format!("`{s}` is not an age; use e.g. 90d, 12w, 6mo, 1y"))
}

/// What `run` hands back to `main`.
pub struct CleanOutput {
    pub text: String,
    /// Some item failed (exit status 1).
    pub failed: bool,
}

fn selection(args: &CleanArgs) -> Selection {
    let mut scopes = BTreeSet::new();
    if args.worktrees || args.strip_artifacts {
        scopes.insert(Scope::Worktrees);
    }
    if args.artifacts {
        scopes.insert(Scope::Artifacts);
    }
    if args.caches {
        scopes.insert(Scope::Caches);
    }
    if scopes.is_empty() {
        scopes = Scope::ALL.into_iter().collect();
    }
    let tiers = match args.tier {
        TierArg::Regenerable => vec![Tier::Regenerable],
        TierArg::RegenerableExpensive => vec![Tier::Regenerable, Tier::RegenerableExpensive],
    };
    Selection {
        scopes,
        tiers: tiers.into_iter().collect(),
        older_than_days: args.older_than,
        only: args.only.clone(),
        strip_artifacts: args.strip_artifacts,
    }
}

/// `LYSOSOME_FULL_SCAN=1`: scan everything even when only exact ids were
/// asked for (support and tests; the answer is the same, only slower).
fn full_scan_forced() -> bool {
    std::env::var_os("LYSOSOME_FULL_SCAN").is_some_and(|v| v == "1")
}

pub fn run(args: &CleanArgs, global: &GlobalArgs) -> Result<CleanOutput> {
    if args.empty_own_trash {
        return empty_own_trash(args, global);
    }
    if let Some(token) = &args.plan {
        return run_plan(token, args, global);
    }
    if args.permanent && !args.yes {
        return Err(errors::fail(
            "needs_yes",
            "--permanent deletes for good, so it needs --yes as well (it is never the default)",
            "add --yes to delete permanently, or drop --permanent to use the Trash",
        ));
    }
    if args.interactive && !(std::io::stdin().is_terminal() && ui::stderr_is_tty()) {
        return Err(errors::fail(
            "needs_terminal",
            "--interactive needs a terminal (stdin and stderr must be a TTY)",
            "run `lysosome clean` without -i for a dry run, then pick items with --only",
        ));
    }
    let home = dirs::home_dir().ok_or(lysosome_core::Error::NoHomeDir)?;
    let shortener = PathShortener::new(Some(home.clone()));
    let sel = selection(args);
    let warn = Painter::new(ui::color_enabled(global.no_color, ui::stderr_is_tty()));

    // --- scan ---------------------------------------------------------------
    let project_scopes =
        sel.scopes.contains(&Scope::Worktrees) || sel.scopes.contains(&Scope::Artifacts);
    let roots = if project_scopes {
        worktrees::resolve_roots(&args.roots, Some(&home))?
    } else {
        Vec::new()
    };
    let spinner = Reporter::new(
        global.progress,
        roots
            .iter()
            .map(|r| shortener.short(r))
            .collect::<Vec<_>>()
            .join(", "),
    );
    if let Some(s) = &spinner {
        if !project_scopes {
            s.set_message("Checking caches, AI models, Docker, Xcode and editors");
        }
    }
    let now = SystemTime::now();
    // `only`: look at just these worktrees and build folders.
    let scan_for = |only: Option<Vec<PathBuf>>| {
        let mut dets: Vec<Box<dyn Detector>> = Vec::new();
        if project_scopes {
            dets.extend(
                detectors::project_detectors()
                    .into_iter()
                    .filter(|d| sel.scopes.contains(&Scope::of(d.category()))),
            );
        }
        if sel.scopes.contains(&Scope::Caches) && only.is_none() {
            dets.extend(system::detectors());
        }
        let mut ctx = ScanContext::new(roots.clone(), home.clone());
        ctx.dormant_after_days = args.days;
        ctx.max_depth = args.depth;
        ctx.now = now;
        ctx.github = args.net.github();
        ctx.only_paths = only;
        ctx.progress = match &spinner {
            Some(s) => s,
            None => &NoProgress,
        };
        detectors::run(&dets, &ctx)
    };
    // Interactive mode lists costly items too (unticked), so they can be
    // opted into without re-running with --tier.
    let widened;
    let plan_sel = if args.interactive {
        let mut s = sel.clone();
        s.tiers.insert(Tier::RegenerableExpensive);
        widened = s;
        &widened
    } else {
        &sel
    };
    let plan_for = |scan: &detectors::ScanRun| {
        clean::plan(
            &scan.report.findings,
            plan_sel,
            PlanOptions {
                permanent: args.permanent,
                now: Some(now),
                // Resolved after picking (Plan::subset).
                keep_nested: args.interactive,
            },
        )
    };
    // Exact ids of worktrees and build folders: look at only those. Anything
    // short of a complete plan for them is answered by the full scan instead.
    let narrow = (project_scopes && !args.interactive && !full_scan_forced())
        .then(|| clean::chosen_paths(&sel))
        .flatten()
        .and_then(|only| {
            let scan = scan_for(Some(only));
            let plan = plan_for(&scan);
            let projects = scan.projects.as_ref();
            let incomplete = [
                (
                    "a detector failed",
                    scan.runs.iter().any(|r| r.error.is_some()),
                ),
                (
                    "shared sizes",
                    projects.is_none_or(|p| p.sizes_need_full_scan),
                ),
                (
                    "needs gh",
                    projects.is_none_or(|p| p.worktrees.stats.github_needs_full_scan),
                ),
                // Every check on the chosen items must have got an answer.
                (
                    "git failed",
                    projects.is_none_or(|p| p.stats.git_failures > 0),
                ),
                ("not all planned", !clean::plans_every_id(&plan, &sel)),
            ];
            let why = incomplete.iter().find(|(_, is)| *is);
            if let Some((why, _)) = why {
                crate::debug::log(&format!("chosen items: {why}, scanning everything"));
            }
            let complete = why.is_none();
            complete.then_some((scan, plan))
        });
    let narrowed = narrow.is_some();
    let (mut scan, mut plan) = narrow.unwrap_or_else(|| {
        let scan = scan_for(None);
        let plan = plan_for(&scan);
        (scan, plan)
    });
    if let Some(s) = &spinner {
        s.clear();
    }
    crate::debug::scan_run(&scan);
    if scan.all_failed() {
        let err = scan.runs.iter_mut().find_map(|r| r.error.take());
        return Err(err.map(anyhow::Error::from).unwrap_or_else(|| {
            errors::fail(
                "all_detectors_failed",
                "every detector failed",
                "check that the folders exist and that `git --version` works; `lysosome caches` checks the machine-wide part on its own",
            )
        }));
    }
    for r in &scan.runs {
        if let Some(e) = &r.error {
            Reporter::warn(
                spinner.as_ref(),
                &warn,
                &format!("{} scan failed: {e:#}", r.id),
            );
        }
    }
    for m in &scan.report.skipped.missing_roots {
        Reporter::warn(
            spinner.as_ref(),
            &warn,
            &format!("skipping {} (not a folder)", m.display()),
        );
    }
    if global.profile {
        eprint!("{}", crate::scan::render_profile(&scan, &warn));
    }

    // --- plan ---------------------------------------------------------------
    if args.only_exact {
        // Every listed id must be in this plan: a confirmed clean that finds
        // less than it was told about stops instead of half-succeeding.
        let missing: Vec<&String> = args
            .only
            .iter()
            .filter(|o| !plan.items.iter().any(|i| &i.id == *o))
            .collect();
        if !missing.is_empty() {
            return Err(errors::fail(
                "not_planned",
                format!(
                    "{} of the given ids {} not in the plan: {}",
                    missing.len(),
                    if missing.len() == 1 { "is" } else { "are" },
                    missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
                ),
                "run the dry run again (same roots, days, depth, tier and scope, or a fresh --plan-token); items that changed or became REVIEW are left out",
            ));
        }
        let picked = plan
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| args.only.contains(&i.id))
            .map(|(n, _)| n)
            .collect();
        plan = plan.subset(&picked, &sel.tiers);
    }
    if narrowed {
        // Nothing else was looked at: say so rather than count part of it.
        plan.excluded = Excluded {
            not_counted: true,
            ..Excluded::default()
        };
    }
    // Some cleanups free only part of their folder (pnpm, conda, Homebrew):
    // ask those tools' dry runs what they would free.
    if plan.items.iter().any(|i| i.action == ActionKind::Command) {
        if let Some(s) = &spinner {
            s.set_message("Measuring what the cleanup commands would free");
        }
        clean::measure(&mut plan, &clean::MeasureOptions::default());
        if let Some(s) = &spinner {
            s.clear();
        }
    }
    let p = Painter::new(ui::color_enabled(global.no_color, ui::stdout_is_tty()));
    let nothing_changed = |lead: &str| CleanOutput {
        text: format!(
            "\n  {}{}\n",
            if lead.is_empty() {
                String::new()
            } else {
                format!("{} ", p.bold(lead))
            },
            p.dim("Nothing was changed.")
        ),
        failed: false,
    };

    if args.interactive {
        let held = clean::held_for_review(&scan.report.findings, &sel, now);
        if plan.items.is_empty() {
            // Nothing to pick: say so, and show why REVIEW items are kept.
            let mut text = render_plan(&plan, args, &sel, &p, &shortener, false);
            text.push_str(&pick::held_lines(&held, &p, &shortener));
            return Ok(CleanOutput {
                text,
                failed: false,
            });
        }
        let picker = pick::Picker::new(&plan, &held, &shortener, &sel);
        let Some(picked) = pick::run(picker, &warn).map_err(|e| {
            errors::fail(
                "picker",
                format!("the interactive picker failed: {e}"),
                "run without -i and choose items with --only",
            )
        })?
        else {
            return Ok(nothing_changed(""));
        };
        plan = plan.subset(&picked, &sel.tiers);
        if plan.items.is_empty() {
            return Ok(nothing_changed("Nothing selected."));
        }
    }

    // Ask before acting: always after picking with -i, otherwise on a
    // terminal without --yes. --plan-token is a dry run: it never asks.
    let prompting = !plan.items.is_empty()
        && !args.plan_token
        && (args.interactive
            || (!args.yes && !args.json && std::io::stdin().is_terminal() && ui::stderr_is_tty()));
    let mut execute = args.yes && !plan.items.is_empty();
    if prompting {
        // The plan must be seen before the question: if stdout is redirected,
        // show it on stderr (the terminal the question is asked on).
        if ui::stdout_is_tty() {
            print_now(&render_plan(&plan, args, &sel, &p, &shortener, true));
        } else {
            eprint!(
                "{}",
                render_plan(&plan, args, &sel, &warn, &shortener, true)
            );
        }
        execute = confirm(&warn)?;
        if !execute {
            return Ok(nothing_changed(""));
        }
    }

    if !execute {
        let token = if args.plan_token && !plan.items.is_empty() {
            let saved = plans::SavedPlan {
                token: String::new(),
                created: 0,
                roots: roots.clone(),
                days: args.days,
                depth: args.depth,
                regenerable_expensive: args.tier == TierArg::RegenerableExpensive,
                worktrees: args.worktrees,
                artifacts: args.artifacts,
                caches: args.caches,
                strip_artifacts: args.strip_artifacts,
                older_than: args.older_than,
                no_gh: args.net.no_gh,
                offline: args.net.offline,
                skip: lysosome_core::walk::skip_paths(),
                ids: plan.items.iter().map(|i| i.id.clone()).collect(),
                planned_bytes: plan.total_bytes,
            };
            let dir = plans::dir(&action_log_path(&home));
            Some(plans::save(&dir, saved).map_err(|e| {
                errors::fail(
                    "plan_token",
                    format!("could not save the plan in {}: {e}", dir.display()),
                    "make sure that folder is writable (or set XDG_STATE_HOME to another folder)",
                )
            })?)
        } else {
            None
        };
        let text = if args.json {
            json_doc(
                &scan.report.scanned_roots,
                args,
                &sel,
                &plan,
                None,
                None,
                token.as_deref(),
            )?
        } else {
            let mut t = render_plan(&plan, args, &sel, &p, &shortener, false);
            if let Some(tok) = &token {
                writeln!(
                    t,
                    "  {} {}  {}",
                    p.dim("Plan token:"),
                    p.bold(tok),
                    p.dim(format!(
                        "`lysosome clean --plan {tok} --yes` cleans exactly these items (for an hour)"
                    ))
                )
                .ok();
            }
            t
        };
        return Ok(CleanOutput {
            text,
            failed: false,
        });
    }

    // --- execute ------------------------------------------------------------
    let log_path = action_log_path(&home);
    let log = ActionLog::open(&log_path)
        .map_err(|e| {
            errors::fail(
                "action_log",
                format!(
                    "could not open the action log {}: {e}; nothing was changed",
                    log_path.display()
                ),
                "make sure that folder is writable (or set XDG_STATE_HOME to another folder)",
            )
        })?
        // Integrations (the Claude Code plugin, schedulers) say who they are.
        .with_actor(std::env::var("LYSOSOME_ACTOR").ok().as_deref());
    let dir_trash = std::env::var_os("LYSOSOME_TRASH_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(DirTrash::new);
    let trasher: &dyn Trasher = match &dir_trash {
        Some(d) => d,
        None => &SystemTrash,
    };
    let mut ex = Executor::new(trasher, home.clone(), Some(&log));
    ex.dormant_after_days = args.days;
    // Worktrees planned because their PR was squash-merged are re-verified
    // with gh (and skipped without it).
    ex.gh = args
        .net
        .github()
        .then(lysosome_core::worktree::Gh::from_process)
        .flatten();
    if let Some(secs) = std::env::var("LYSOSOME_CLEAN_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        ex.command_timeout = std::time::Duration::from_secs(secs);
    }

    if !args.json && !prompting {
        print_now(&render_header(&plan, &p, true));
    } else if prompting {
        print_now("\n");
    }
    // Ctrl-C: finish (and log) the current item, then stop. A second Ctrl-C
    // exits at once.
    let _sigint = SigintGuard::install();
    ex.stop = Some(&STOP);
    let stream = !args.json;
    let events = spinner.as_ref().and_then(Reporter::json);
    if let Some(j) = events {
        j.plan(plan.items.len(), plan.total_bytes);
    }
    let total = plan.items.len();
    if let Some(j) = &args.job {
        j.total.store(total, Ordering::SeqCst);
    }
    let results = ex.execute(&plan, &mut |i, item, r| {
        if let Some(j) = &args.job {
            j.done.store(i + 1, Ordering::SeqCst);
            j.freed_bytes.fetch_add(r.freed_bytes, Ordering::SeqCst);
            j.trashed_bytes.fetch_add(r.trashed_bytes, Ordering::SeqCst);
            *j.current.lock().unwrap_or_else(|e| e.into_inner()) = item.id.clone();
        }
        crate::debug::log(&format!(
            "item {:?} {:?} {}: {}",
            r.outcome, item.action, item.id, r.message
        ));
        if stream {
            print_now(&result_line(item, r, &p, &shortener));
        }
        if let Some(j) = events {
            j.item(
                i,
                total,
                &item.id,
                serde_json::to_value(r).unwrap_or(Value::Null),
            );
        }
    })?;
    let interrupted = results
        .iter()
        .any(|r| r.message.starts_with(clean::INTERRUPTED));
    if interrupted {
        Reporter::warn(
            spinner.as_ref(),
            &warn,
            "interrupted: stopped after the current item",
        );
    }
    let failed = interrupted || results.iter().any(|r| r.outcome == Outcome::Failed);
    let text = if args.json {
        json_doc(
            &scan.report.scanned_roots,
            args,
            &sel,
            &plan,
            Some(&results),
            Some(&log_path),
            None,
        )?
    } else {
        let mut text = render_summary(
            &plan,
            &results,
            dir_trash.as_ref().map(|_| ()),
            &log_path,
            &p,
            &shortener,
        );
        let freed: u64 = results.iter().map(|r| r.freed_bytes).sum();
        if !failed && freed > 0 && crate::hint::enabled_now(false, global.progress) {
            text.push_str(&crate::hint::line(&p));
        }
        text
    };
    Ok(CleanOutput { text, failed })
}

/// `--plan <token>`: the saved dry run's options and exact ids.
fn run_plan(token: &str, args: &CleanArgs, global: &GlobalArgs) -> Result<CleanOutput> {
    let home = dirs::home_dir().ok_or(lysosome_core::Error::NoHomeDir)?;
    let dir = plans::dir(&action_log_path(&home));
    let saved = plans::load(&dir, token).map_err(|e| {
        let (code, msg) = match e {
            plans::LoadError::Invalid => ("plan_invalid", format!("`{token}` is not a plan token")),
            plans::LoadError::Unknown => (
                "plan_unknown",
                format!("no plan with token {token} (already used, or made on another machine)"),
            ),
            plans::LoadError::Expired => (
                "plan_expired",
                format!("plan {token} is more than an hour old"),
            ),
            plans::LoadError::Corrupt => ("plan_corrupt", format!("plan {token} can't be read")),
        };
        errors::fail(
            code,
            msg,
            "run `lysosome clean --plan-token` (with the options you want) for a fresh plan",
        )
    })?;
    if saved.skip != lysosome_core::walk::skip_paths() {
        return Err(errors::fail(
            "plan_skip",
            "this plan was made with different --skip folders",
            "pass the same --skip as the dry run that printed the token",
        ));
    }
    let mut a = args.clone();
    a.plan = None;
    a.roots = saved.roots;
    a.days = saved.days;
    a.depth = saved.depth;
    a.tier = if saved.regenerable_expensive {
        TierArg::RegenerableExpensive
    } else {
        TierArg::Regenerable
    };
    a.worktrees = saved.worktrees;
    a.artifacts = saved.artifacts;
    a.caches = saved.caches;
    a.strip_artifacts = saved.strip_artifacts;
    a.older_than = saved.older_than;
    a.net = crate::NetArgs {
        no_gh: saved.no_gh,
        offline: saved.offline,
    };
    a.only = saved.ids;
    a.only_exact = true;
    let out = run(&a, global)?;
    if a.yes {
        plans::forget(&dir, token);
    }
    Ok(out)
}

/// `--empty-own-trash`: list (or with --yes, delete) lysosome's own Trash entries.
fn empty_own_trash(args: &CleanArgs, global: &GlobalArgs) -> Result<CleanOutput> {
    use lysosome_core::clean::OwnTrashState;
    let home = dirs::home_dir().ok_or(lysosome_core::Error::NoHomeDir)?;
    let shortener = PathShortener::new(Some(home.clone()));
    let log_path = action_log_path(&home);
    let dir_trash = std::env::var_os("LYSOSOME_TRASH_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute());
    let xdg_data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let roots = clean::trash_roots(&home, xdg_data.as_deref(), dir_trash.as_deref());
    let entries = clean::own_trash_entries(&log_path, &roots).map_err(|e| {
        errors::fail(
            "action_log",
            format!("could not read the action log {}: {e}", log_path.display()),
            "check that the file is readable",
        )
    })?;
    let ready: Vec<_> = entries
        .iter()
        .filter(|e| e.state == OwnTrashState::Ready)
        .cloned()
        .collect();
    let results = if args.yes && !ready.is_empty() {
        let log = ActionLog::open(&log_path)
            .map_err(|e| {
                errors::fail(
                    "action_log",
                    format!(
                        "could not open the action log {}: {e}; nothing was changed",
                        log_path.display()
                    ),
                    "make sure that folder is writable (or set XDG_STATE_HOME to another folder)",
                )
            })?
            .with_actor(std::env::var("LYSOSOME_ACTOR").ok().as_deref());
        Some(clean::empty_own_trash(&ready, &roots, &log))
    } else {
        None
    };
    let count = |s: OwnTrashState| entries.iter().filter(|e| e.state == s).count();
    let ready_bytes: u64 = ready.iter().map(|e| e.size_bytes).sum();
    let freed: u64 = results
        .iter()
        .flatten()
        .map(|r| *r.as_ref().unwrap_or(&0))
        .sum();
    let failed = results.iter().flatten().filter(|r| r.is_err()).count();
    if args.json {
        let items: Vec<Value> = ready
            .iter()
            .enumerate()
            .map(|(n, e)| {
                let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
                v["result"] = match results.as_ref().map(|r| &r[n]) {
                    None => Value::Null,
                    Some(Ok(b)) => json!({"outcome": "done", "freed_bytes": b, "message": ""}),
                    Some(Err(m)) => json!({"outcome": "failed", "freed_bytes": 0, "message": m}),
                };
                v
            })
            .collect();
        let refused: Vec<Value> = entries
            .iter()
            .filter(|e| e.state == OwnTrashState::Refused)
            .map(|e| serde_json::to_value(e).unwrap_or(Value::Null))
            .collect();
        let doc = json!({
            "schema_version": lysosome_core::SCHEMA_VERSION,
            "tool_version": lysosome_core::TOOL_VERSION,
            "kind": "empty_own_trash",
            "mode": if results.is_some() { "execute" } else { "dry_run" },
            "log_path": log_path.to_string_lossy(),
            "items": items,
            "refused": refused,
            "summary": {
                "ready_items": ready.len(),
                "ready_bytes": ready_bytes,
                "gone": count(OwnTrashState::Gone),
                "refused": count(OwnTrashState::Refused),
                "done": results.iter().flatten().filter(|r| r.is_ok()).count(),
                "failed": failed,
                "freed_bytes": freed,
            },
        });
        let mut s = serde_json::to_string_pretty(&doc)?;
        s.push('\n');
        return Ok(CleanOutput {
            text: s,
            failed: failed > 0,
        });
    }
    let p = Painter::new(ui::color_enabled(global.no_color, ui::stdout_is_tty()));
    let mut o = String::new();
    writeln!(o).ok();
    if results.is_none() {
        writeln!(
            o,
            "  {} {}",
            p.paint("Dry run.", Style::new().bold()),
            p.dim("Nothing will be changed.")
        )
        .ok();
    }
    if ready.is_empty() {
        writeln!(
            o,
            "  {} {}",
            p.paint("✓", Style::new().green().bold()),
            p.bold("Nothing lysosome moved to the Trash is still there.")
        )
        .ok();
    }
    for (n, e) in ready.iter().enumerate() {
        let (mark, note) = match results.as_ref().map(|r| &r[n]) {
            None => (" ".to_string(), String::new()),
            Some(Ok(_)) => (p.paint("✓", Style::new().green().bold()), String::new()),
            Some(Err(m)) => (
                p.paint("✗", Style::new().red().bold()),
                format!("  {}", p.paint(format!("└ {m}"), Style::new().red())),
            ),
        };
        writeln!(
            o,
            "    {mark} {}  {}{note}",
            pad_left(&human_bytes(e.size_bytes), 9),
            shortener.short(&e.location)
        )
        .ok();
    }
    for e in entries.iter().filter(|e| e.state == OwnTrashState::Refused) {
        writeln!(
            o,
            "    {} {}",
            p.dim(format!("kept {}", shortener.short(&e.location))),
            p.dim(format!("({})", e.reason))
        )
        .ok();
    }
    writeln!(o).ok();
    match &results {
        None if !ready.is_empty() => {
            writeln!(
                o,
                "  {} {} {}",
                p.bold("Would free"),
                p.paint(human_bytes(ready_bytes), Style::new().bold().underline()),
                p.dim(format!(
                    "({}) · deleted permanently, the rest of the Trash is left alone",
                    plural(ready.len() as u64, "item", "items")
                ))
            )
            .ok();
            writeln!(o).ok();
            writeln!(o, "  {}", p.bold("Run again with --yes to do it.")).ok();
        }
        None => {}
        Some(_) => {
            writeln!(
                o,
                "  {} {}{}",
                p.bold("Freed"),
                p.paint(human_bytes(freed), Style::new().bold().underline().green()),
                if failed > 0 {
                    format!(
                        " {}",
                        p.paint(format!("· {failed} failed"), Style::new().red())
                    )
                } else {
                    String::new()
                }
            )
            .ok();
            writeln!(
                o,
                "  {}",
                p.dim(format!("Action log: {}", shortener.short(&log_path)))
            )
            .ok();
        }
    }
    Ok(CleanOutput {
        text: o,
        failed: failed > 0,
    })
}

static STOP: AtomicBool = AtomicBool::new(false);

/// Stop the running cleanup after its current item, like Ctrl-C.
pub(crate) fn request_stop() {
    STOP.store(true, Ordering::SeqCst);
}

extern "C" fn on_sigint(_: libc::c_int) {
    if STOP.swap(true, Ordering::SeqCst) {
        // Second Ctrl-C means "now": stop the running cleanup command too
        // (it has its own process group), then exit. Both async-signal-safe.
        clean::kill_active_command();
        // SAFETY: async-signal-safe.
        unsafe { libc::_exit(130) };
    }
}

/// Our Ctrl-C handler for one cleanup. Dropping it restores whatever was
/// there before and clears the stop flag, so a process that outlives the
/// cleanup (`lysosome mcp`) behaves as it did before.
struct SigintGuard(libc::sighandler_t);

impl SigintGuard {
    fn install() -> Self {
        STOP.store(false, Ordering::SeqCst);
        // SAFETY: installs a handler that only touches an atomic (or _exits).
        let prev = unsafe {
            libc::signal(
                libc::SIGINT,
                on_sigint as extern "C" fn(libc::c_int) as libc::sighandler_t,
            )
        };
        SigintGuard(prev)
    }
}

impl Drop for SigintGuard {
    fn drop(&mut self) {
        if self.0 != libc::SIG_ERR {
            // SAFETY: puts back the disposition `install` replaced.
            unsafe {
                libc::signal(libc::SIGINT, self.0);
            }
        }
        STOP.store(false, Ordering::SeqCst);
    }
}

fn print_now(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// `Proceed? [y/N]` on stderr; default No.
fn confirm(p: &Painter) -> Result<bool> {
    eprint!("\n  {} ", p.bold("Proceed? [y/N]"));
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub(crate) fn tier_badge(t: Tier, p: &Painter) -> String {
    let label = match t {
        Tier::Regenerable => "cheap",
        Tier::RegenerableExpensive => "costly",
        Tier::Review => "review",
    };
    p.paint(pad_right(label, 6), ui::tier_style(t))
}

fn action_label(i: &PlanItem) -> &'static str {
    match i.action {
        ActionKind::WorktreeRemove => "remove worktree",
        ActionKind::Command => "run",
        ActionKind::Trash => "move to Trash",
        ActionKind::Delete => "delete forever",
    }
}

/// What the item is expected to free: measured, "≤" an upper bound, or its size.
pub(crate) fn size_cell(i: &PlanItem) -> String {
    match i.reclaim {
        Reclaim::Measured => human_bytes(i.reclaimable_bytes),
        Reclaim::UpperBound => format!("≤{}", human_bytes(i.size_bytes)),
        Reclaim::Size => human_bytes(i.size_bytes),
    }
}

fn argv_display(argv: &[String], paths: &PathShortener) -> String {
    argv.iter()
        .map(|a| {
            let short = if a.starts_with('/') {
                paths.short(Path::new(a))
            } else {
                a.clone()
            };
            if short.contains(' ') || short.contains('"') || short.contains('$') {
                ui::shell_quote(&short)
            } else {
                short
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// What the TARGET column shows.
pub(crate) fn target_of(i: &PlanItem, paths: &PathShortener) -> String {
    match i.action {
        ActionKind::Command => argv_display(&i.command, paths),
        ActionKind::WorktreeRemove => paths.short(&i.path),
        ActionKind::Trash | ActionKind::Delete => i
            .paths
            .iter()
            .map(|x| paths.short(x))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

fn render_header(plan: &Plan, p: &Painter, executing: bool) -> String {
    let mut o = String::new();
    writeln!(o).ok();
    let how = if plan.permanent {
        "deleting permanently"
    } else {
        "moving files to the Trash"
    };
    if executing {
        writeln!(
            o,
            "  {} {}",
            p.paint("Cleaning", Style::new().bold()),
            p.dim(format!(
                "{} · {} · re-checking each item first",
                plural(plan.items.len() as u64, "item", "items"),
                how
            ))
        )
        .ok();
    }
    o
}

fn render_plan(
    plan: &Plan,
    args: &CleanArgs,
    sel: &Selection,
    p: &Painter,
    paths: &PathShortener,
    prompting: bool,
) -> String {
    let mut o = String::new();
    writeln!(o).ok();
    if !prompting {
        writeln!(
            o,
            "  {} {}",
            p.paint("Dry run.", Style::new().bold()),
            p.dim("Nothing will be changed.")
        )
        .ok();
    }
    if plan.items.is_empty() {
        writeln!(
            o,
            "  {} {}",
            p.paint("✓", Style::new().green().bold()),
            p.bold("Nothing to clean with these options.")
        )
        .ok();
        held_back(&mut o, plan, args, sel, p);
        return o;
    }

    let cells: Vec<[String; 3]> = plan
        .items
        .iter()
        .map(|i| {
            [
                size_cell(i),
                action_label(i).to_string(),
                target_of(i, paths),
            ]
        })
        .collect();
    let ws = cells
        .iter()
        .map(|c| c[0].chars().count())
        .max()
        .unwrap_or(4);
    let wa = cells.iter().map(|c| c[1].len()).max().unwrap_or(6);
    for cat in Category::ALL {
        let rows: Vec<(&PlanItem, &[String; 3])> = plan
            .items
            .iter()
            .zip(&cells)
            .filter(|(i, _)| i.category == cat)
            .collect();
        if rows.is_empty() {
            continue;
        }
        let bytes: u64 = rows.iter().map(|(i, _)| i.size_bytes).sum();
        let title = if cat == Category::Worktrees && sel.strip_artifacts {
            "Artifacts inside dormant worktrees (worktrees kept)"
        } else {
            cat.display_name()
        };
        writeln!(o).ok();
        writeln!(
            o,
            "  {} {}  {}",
            p.dim("──"),
            p.paint(title, Style::new().bold().underline()),
            p.dim(format!(
                "{} · {}",
                plural(rows.len() as u64, "item", "items"),
                human_bytes(bytes)
            ))
        )
        .ok();
        if rows
            .iter()
            .any(|(i, _)| i.action == ActionKind::WorktreeRemove)
        {
            writeln!(
                o,
                "    {}",
                p.dim("each: git -C <main repo> worktree remove <path> (no --force), then git worktree prune; branches are kept")
            )
            .ok();
        }
        for (i, c) in rows {
            writeln!(
                o,
                "    {}  {}  {}  {}",
                tier_badge(i.tier, p),
                pad_left(&c[0], ws),
                pad_right(&c[1], wa),
                worktrees::path_cell(&c[2], p, false),
            )
            .ok();
            let note = match i.action {
                _ if i.status == Status::Review => Some(format!(
                    "inside a REVIEW worktree ({}); only this ignored folder goes",
                    i.project
                        .as_deref()
                        .map(|x| paths.short(x))
                        .unwrap_or_default()
                )),
                _ => None,
            };
            if let Some(n) = note {
                writeln!(
                    o,
                    "    {}  {}",
                    " ".repeat(6 + 2 + ws + 2),
                    p.dim(format!("└ {n}"))
                )
                .ok();
            }
        }
    }

    writeln!(o).ok();
    let upper = plan.reclaimable_is_upper_bound();
    writeln!(
        o,
        "  {} {} {}",
        p.bold(if prompting {
            "Will reclaim"
        } else {
            "Would reclaim"
        }),
        p.paint(
            format!(
                "{}{}",
                if upper { "up to " } else { "" },
                human_bytes(plan.reclaimable_bytes)
            ),
            Style::new().bold().underline()
        ),
        p.dim(format!(
            "({}){}",
            plural(plan.items.len() as u64, "item", "items"),
            match (
                plan.permanent,
                plan.items
                    .iter()
                    .any(|i| matches!(i.action, ActionKind::Trash | ActionKind::Delete)),
            ) {
                (_, false) => "",
                (true, true) => " · files are deleted permanently",
                (false, true) => " · files go to the Trash",
            }
        )),
    )
    .ok();
    held_back(&mut o, plan, args, sel, p);
    if !prompting {
        writeln!(o).ok();
        writeln!(o, "  {}", p.bold("Run again with --yes to do it.")).ok();
    }
    o
}

/// "Held back: ..." line explaining what was left out.
fn held_back(o: &mut String, plan: &Plan, args: &CleanArgs, sel: &Selection, p: &Painter) {
    let ex = &plan.excluded;
    let mut bits = Vec::new();
    if ex.not_counted {
        bits.push("not counted (only the chosen items were checked)".to_string());
    }
    if ex.tier.items > 0 {
        let hint = if args.tier == TierArg::Regenerable {
            " (add --tier regenerable_expensive)"
        } else {
            ""
        };
        bits.push(format!(
            "{} costly to get back{hint}",
            human_bytes(ex.tier.bytes)
        ));
    }
    if ex.review.items > 0 {
        bits.push(format!(
            "{} ({}) need review and are never cleaned",
            plural(ex.review.items, "REVIEW item", "REVIEW items"),
            human_bytes(ex.review.bytes)
        ));
    }
    if ex.orphan.items > 0 {
        bits.push(format!(
            "{} never cleaned",
            plural(ex.orphan.items, "ORPHAN", "ORPHANs")
        ));
    }
    if ex.older_than.items > 0 {
        bits.push(format!(
            "{} newer than --older-than or of unknown age",
            plural(ex.older_than.items, "item", "items")
        ));
    }
    if !ex.deselected.is_zero() {
        bits.push(format!(
            "{} ({}) not selected",
            plural(ex.deselected.items, "item", "items"),
            human_bytes(ex.deselected.bytes)
        ));
    }
    if ex.only.items > 0 && !sel.only.is_empty() {
        bits.push(format!(
            "{} not matched by --only",
            plural(ex.only.items, "item", "items")
        ));
    }
    if !bits.is_empty() {
        writeln!(o, "  {} {}", p.dim("Held back:"), p.dim(bits.join(" · "))).ok();
    }
}

fn result_line(item: &PlanItem, r: &ItemResult, p: &Painter, paths: &PathShortener) -> String {
    let target = target_of(item, paths);
    match r.outcome {
        Outcome::Done => {
            // A command item whose tool was missing had its folder trashed
            // (or deleted) instead: say what really happened, and why.
            let fallback = item.action == ActionKind::Command
                && r.destination.as_deref().is_some_and(|d| d != "command");
            let verb = match item.action {
                ActionKind::WorktreeRemove => "removed",
                ActionKind::Command if !fallback => "ran",
                ActionKind::Delete => "deleted",
                ActionKind::Command if r.destination.as_deref() == Some("deleted permanently") => {
                    "deleted"
                }
                ActionKind::Command | ActionKind::Trash => "trashed",
            };
            let mut line = format!(
                "    {}  {}  {}  {}\n",
                p.paint("✓", Style::new().green().bold()),
                pad_left(&human_bytes(r.freed_bytes), 8),
                pad_right(verb, 7),
                worktrees::path_cell(&target, p, false),
            );
            if fallback && !r.message.is_empty() {
                line.push_str(&format!(
                    "    {}  {}\n",
                    " ".repeat(1 + 2 + 8 + 2 + 7),
                    p.dim(format!("└ {}", r.message)),
                ));
            }
            line
        }
        Outcome::Skipped => format!(
            "    {}  {}  {}  {}\n    {}  {}\n",
            p.paint("↷", Style::new().yellow().bold()),
            pad_left("", 8),
            pad_right("skipped", 7),
            p.dim(&target),
            " ".repeat(1 + 2 + 8 + 2 + 7),
            p.paint(format!("└ {}", r.message), Style::new().yellow()),
        ),
        Outcome::Failed => format!(
            "    {}  {}  {}  {}\n    {}  {}\n",
            p.paint("✗", Style::new().red().bold()),
            pad_left("", 8),
            pad_right("failed", 7),
            target,
            " ".repeat(1 + 2 + 8 + 2 + 7),
            p.paint(format!("└ {}", r.message), Style::new().red()),
        ),
    }
}

fn render_summary(
    plan: &Plan,
    results: &[ItemResult],
    dir_trash: Option<()>,
    log_path: &Path,
    p: &Painter,
    paths: &PathShortener,
) -> String {
    let done: Vec<&ItemResult> = results
        .iter()
        .filter(|r| r.outcome == Outcome::Done)
        .collect();
    let skipped: Vec<&ItemResult> = results
        .iter()
        .filter(|r| r.outcome == Outcome::Skipped)
        .collect();
    let failed = results
        .iter()
        .filter(|r| r.outcome == Outcome::Failed)
        .count() as u64;
    let freed: u64 = results.iter().map(|r| r.freed_bytes).sum();
    let mut o = String::new();
    writeln!(o).ok();
    let mut line = format!(
        "  {} {} {}",
        p.bold("Reclaimed"),
        p.paint(human_bytes(freed), Style::new().bold().underline().green()),
        p.dim(format!("({})", plural(done.len() as u64, "item", "items")))
    );
    if !skipped.is_empty() {
        let changed = skipped
            .iter()
            .all(|r| r.message.starts_with("changed since scan"));
        let why = if changed {
            ": changed since scan"
        } else {
            " (reasons above)"
        };
        write!(
            line,
            " {} {}",
            p.dim("·"),
            p.paint(
                format!("{} skipped{why}", skipped.len()),
                Style::new().yellow()
            )
        )
        .ok();
    }
    if failed > 0 {
        write!(
            line,
            " {} {}",
            p.dim("·"),
            p.paint(format!("{failed} failed"), Style::new().red().bold())
        )
        .ok();
    }
    writeln!(o, "{line}").ok();
    let trashed = results.iter().any(|r| r.trashed_bytes > 0)
        || plan
            .items
            .iter()
            .zip(results)
            .any(|(i, r)| i.action == ActionKind::Trash && r.outcome == Outcome::Done);
    if trashed {
        let where_ = if dir_trash.is_some() {
            "the LYSOSOME_TRASH_DIR folder"
        } else {
            "the Trash"
        };
        // Moving to the Trash frees nothing yet: say what is free now and
        // what still needs the Trash emptied.
        let in_trash: u64 = results.iter().map(|r| r.trashed_bytes).sum();
        let now = freed.saturating_sub(in_trash);
        writeln!(
            o,
            "  {} {} {}",
            p.paint(human_bytes(now), Style::new().bold()),
            p.dim("free now ·"),
            p.paint(
                format!(
                    "{} in {where_}: empty it to free that space",
                    human_bytes(in_trash)
                ),
                Style::new().yellow()
            )
        )
        .ok();
    }
    writeln!(
        o,
        "  {}",
        p.dim(format!("Action log: {}", paths.short(log_path)))
    )
    .ok();
    o
}

/// The `--json` document (schema/clean.schema.json).
fn json_doc(
    roots: &[PathBuf],
    args: &CleanArgs,
    sel: &Selection,
    plan: &Plan,
    results: Option<&[ItemResult]>,
    log_path: Option<&Path>,
    plan_token: Option<&str>,
) -> Result<String> {
    let mut items = Vec::with_capacity(plan.items.len());
    for (n, i) in plan.items.iter().enumerate() {
        let mut v = serde_json::to_value(i)?;
        v["result"] = match results {
            Some(r) => serde_json::to_value(&r[n])?,
            None => Value::Null,
        };
        items.push(v);
    }
    let count = |o: Outcome| results.map_or(0, |r| r.iter().filter(|x| x.outcome == o).count());
    let doc = json!({
        "schema_version": lysosome_core::SCHEMA_VERSION,
        "tool_version": lysosome_core::TOOL_VERSION,
        "mode": if results.is_some() { "execute" } else { "dry_run" },
        "permanent": plan.permanent,
        "scanned_roots": roots.iter().map(|r| r.to_string_lossy()).collect::<Vec<_>>(),
        "dormant_after_days": args.days,
        "selection": sel,
        "items": items,
        "excluded": plan.excluded,
        "summary": {
            "planned_items": plan.items.len(),
            "planned_bytes": plan.total_bytes,
            "planned_bytes_is_upper_bound": plan.items.iter().any(|i| i.size_is_upper_bound),
            "reclaimable_bytes": plan.reclaimable_bytes,
            "reclaimable_bytes_is_upper_bound": plan.reclaimable_is_upper_bound(),
            "done": count(Outcome::Done),
            "skipped": count(Outcome::Skipped),
            "failed": count(Outcome::Failed),
            "freed_bytes": results.map_or(0, |r| r.iter().map(|x| x.freed_bytes).sum::<u64>()),
            "trashed_bytes": results.map_or(0, |r| r.iter().map(|x| x.trashed_bytes).sum::<u64>()),
        },
        "log_path": log_path.map(|p| p.to_string_lossy().into_owned()),
        "plan_token": plan_token,
    });
    let mut s = serde_json::to_string_pretty(&doc)?;
    s.push('\n');
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct T {
        #[command(flatten)]
        a: CleanArgs,
    }

    fn sel(argv: &[&str]) -> Selection {
        let mut v = vec!["t"];
        v.extend_from_slice(argv);
        selection(&T::parse_from(v).a)
    }

    #[test]
    fn default_selection_is_everything_but_cheap_only() {
        let s = sel(&[]);
        assert_eq!(s.scopes.len(), 3);
        assert_eq!(s.tiers, [Tier::Regenerable].into_iter().collect());
        let s = sel(&["--tier", "regenerable_expensive", "--caches"]);
        assert_eq!(s.scopes, [Scope::Caches].into_iter().collect());
        assert_eq!(s.tiers.len(), 2);
        let s = sel(&["--strip-artifacts"]);
        assert_eq!(s.scopes, [Scope::Worktrees].into_iter().collect());
        assert!(s.strip_artifacts);
        let s = sel(&["--older-than", "90d", "--only", "npm*", "--only", "x"]);
        assert_eq!(s.older_than_days, Some(90));
        assert_eq!(s.only, ["npm*", "x"]);
        assert!(T::try_parse_from(["t", "--tier", "review"]).is_err());
        assert!(T::try_parse_from(["t", "--older-than", "soon"]).is_err());
    }
}

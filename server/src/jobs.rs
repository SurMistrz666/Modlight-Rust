//! Background jobs: the timers `server.ts` starts after boot.
//!
//! | Job | First run | Then | Upstream |
//! |---|---|---|---|
//! | tus sweep | immediately at boot | every hour from boot | `sweepTusUploads` (lib/upload/tus.ts) |
//! | trash purge | 60 s after boot | every 6 hours from boot | `purgeExpiredTrash` (lib/maintenance/trash.ts) |
//! | temp sweep | immediately at boot | every hour from boot | none ([`crate::maintenance::temp_files`]) |
//! | unfinished app builds | immediately at boot | every hour from boot | none ([`crate::downloads`]) |
//! | mail settings warm-up | once, before listening (not awaited) | - | `warmMailSettings` (lib/mail-settings.ts) |
//! | space of interrupted uploads | once, at boot | - | none ([`crate::upload::finalize::settle_reservations`]) |
//! | parts of stored objects | once, 70 min after boot | - | none ([`crate::maintenance::temp_files::sweep_parts`]) |
//!
//! Like `setInterval(...).unref()` upstream, the timers never keep the process
//! alive: they are aborted on shutdown. A failing run is logged and the timer
//! keeps going. One difference by design: a run that takes longer than its
//! interval delays the next one instead of overlapping it.
//!
//! Adding a job: write the work as a function in the module that owns it
//! (upstream path), then add one entry to [`jobs`].

use std::time::Duration;

use futures_util::future::BoxFuture;
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};

use crate::db::types::JsDate;
use crate::state::AppState;

/// One periodic job.
pub struct Job {
    pub name: &'static str,
    /// Delay before the first run, or `None` to wait for the first interval.
    pub first_run: Option<Duration>,
    /// Interval, counted from boot like `setInterval`.
    pub every: Duration,
    pub run: fn(AppState) -> BoxFuture<'static, ()>,
}

fn tus_sweep(state: AppState) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        match crate::upload::tus::sweep_tus_uploads(&state).await {
            Ok(n) if n > 0 => tracing::info!("[tus] swept {n} stale upload record(s)"),
            Ok(_) => {}
            Err(err) => tracing::error!("[tus] cleanup failed: {err:#}"),
        }
    })
}

fn trash_purge(state: AppState) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        match crate::maintenance::trash::purge_expired_trash(&state, JsDate::now()).await {
            Ok(r) if r.deleted > 0 || r.skipped > 0 => tracing::info!(
                "[trash] purged {} expired item(s), {} byte(s) reclaimed, {} retried next sweep",
                r.deleted,
                r.bytes,
                r.skipped
            ),
            Ok(_) => {}
            Err(err) => tracing::error!("[trash] purge failed: {err:#}"),
        }
    })
}

fn temp_sweep(state: AppState) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        let dir = std::path::Path::new(&state.config.uploads.tmp_path);
        let swept = crate::maintenance::temp_files::sweep(dir, std::time::SystemTime::now()).await;
        if swept > 0 {
            tracing::info!("[tmp] removed {swept} unfinished file(s) of a server that was stopped");
        }
    })
}

/// They went only when the next build was sent, up to 4 GB each.
fn staged_builds_sweep(state: AppState) -> BoxFuture<'static, ()> {
    Box::pin(async move {
        crate::downloads::sweep_staged_uploads(&state.config, std::time::SystemTime::now()).await;
    })
}

/// Every periodic job. ONE ENTRY PER JOB.
pub fn jobs() -> Vec<Job> {
    vec![
        Job {
            name: "tus-sweep",
            // Clear whatever a previous run left behind.
            first_run: Some(Duration::ZERO),
            every: crate::upload::tus::TUS_CLEANUP_INTERVAL,
            run: tus_sweep,
        },
        Job {
            name: "trash-purge",
            // Delayed so a boot loop can never turn into a delete loop, and so
            // startup is not competing with it for the database.
            first_run: Some(crate::maintenance::trash::TRASH_FIRST_SWEEP_DELAY),
            every: crate::maintenance::trash::TRASH_SWEEP_INTERVAL,
            run: trash_purge,
        },
        Job {
            name: "temp-sweep",
            first_run: Some(Duration::ZERO),
            every: crate::maintenance::temp_files::TEMP_SWEEP_INTERVAL,
            run: temp_sweep,
        },
        Job {
            name: "staged-builds-sweep",
            first_run: Some(Duration::ZERO),
            every: crate::maintenance::temp_files::TEMP_SWEEP_INTERVAL,
            run: staged_builds_sweep,
        },
    ]
}

/// Start the one-off boot tasks and every periodic job. Dropping (or
/// `abort_all` on) the returned set stops them.
pub fn start(state: &AppState) -> JoinSet<()> {
    let mut set = JoinSet::new();
    // `void warmMailSettings()`: before traffic arrives, not awaited.
    let warm = state.clone();
    set.spawn(async move { crate::mail_settings::warm_mail_settings(&warm).await });
    // Not upstream: the Turnstile snapshot, which the CSP of every response
    // reads, from the table rather than the environment from the first request.
    let warm = state.clone();
    set.spawn(async move {
        if let Err(err) = warm.turnstile.load(&warm.db, &warm.config, true).await {
            tracing::warn!("[turnstile] could not preload settings: {err}");
        }
    });
    // Not upstream: what the last run had reserved for uploads it did not finish.
    let db = state.db.clone();
    set.spawn(async move {
        if let Err(err) = crate::upload::finalize::settle_reservations(&db).await {
            tracing::error!("[quota] could not count what accounts hold: {err}");
        }
    });
    // Not upstream: what it had written of objects it did not finish.
    if state.config.storage.driver == "local" {
        let storage = std::path::PathBuf::from(&state.config.storage.local_path);
        set.spawn(async move {
            use crate::maintenance::temp_files::{PART_SWEEP_DELAY, sweep_parts};
            tokio::time::sleep(PART_SWEEP_DELAY).await;
            let swept = sweep_parts(&storage, std::time::SystemTime::now()).await;
            if swept > 0 {
                tracing::info!("[storage] removed {swept} unfinished object(s) of a server that was killed");
            }
        });
    }
    // Not upstream: the file vault's background pass (docs/ENCRYPTION.md
    // section 7). It runs its own loop: at boot, when kicked, every 30 s.
    set.spawn(crate::vault::pass::worker(state.clone()));
    for job in jobs() {
        set.spawn(run_job(state.clone(), job));
    }
    set
}

async fn run_job(state: AppState, job: Job) {
    let boot = Instant::now();
    if let Some(delay) = job.first_run {
        let state = state.clone();
        let run = job.run;
        // The first run is a timer of its own, as upstream's setTimeout was.
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            run(state).await;
        });
    }
    let mut ticker = tokio::time::interval_at(boot + job.every, job.every);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        tracing::debug!("job {} running", job.name);
        (job.run)(state.clone()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_matches_server_ts() {
        let jobs = jobs();
        let tus = jobs.iter().find(|j| j.name == "tus-sweep").unwrap();
        assert_eq!(tus.first_run, Some(Duration::ZERO));
        assert_eq!(tus.every, Duration::from_secs(3600));
        let trash = jobs.iter().find(|j| j.name == "trash-purge").unwrap();
        assert_eq!(trash.first_run, Some(Duration::from_secs(60)));
        assert_eq!(trash.every, Duration::from_secs(6 * 3600));
        // Not upstream: what a stopped server left of its uploads and conversions.
        let temp = jobs.iter().find(|j| j.name == "temp-sweep").unwrap();
        assert_eq!(temp.first_run, Some(Duration::ZERO));
        assert_eq!(temp.every, Duration::from_secs(3600));
        // And what was never finished of a new build of the app: it went with the next one only.
        let builds = jobs.iter().find(|j| j.name == "staged-builds-sweep").unwrap();
        assert_eq!((builds.first_run, builds.every), (temp.first_run, temp.every));
    }
}

//! One round of settings sync (`ModlightSettingsSync.SyncAsync`), and the timing rules
//! of when rounds run.
//!
//! The round talks to the server and decides; it does not touch the live configuration.
//! It returns what should happen to it ([`SyncReport::apply`]), and the caller applies
//! that on the thread that owns the settings, where it can also see whether a settings
//! window is open (an adopt then stands down and the marker does NOT move).

use std::path::Path;
use std::time::Duration;

use modlight_api::{Api, Credential, SettingsAnswer};
use serde_json::{Map, Value};

use super::document::{self, SchemaVerdict};
use super::plan::{self, SyncAction, SyncPlan};
use crate::config::{AppConfig, CloudMarker};

/// How long after a configuration save to send it (restarted by every save).
pub const DEBOUNCE: Duration = Duration::from_secs(20);
/// The periodic verification that catches the OTHER machine's change.
pub const INTERVAL: Duration = Duration::from_secs(15 * 60);
/// The first run after start, deliberately not immediate.
pub const STARTUP_DELAY: Duration = Duration::from_secs(45);

/// What survives between rounds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncState {
    /// The server refused this credential (401/403/413): stop until the next sign-in.
    pub refused: bool,
    /// "Bigger than the server accepts" has been said once already.
    pub oversize_reported: bool,
}

/// What the round wants done to this installation.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncApply {
    /// Nothing to do.
    None,
    /// Write the marker only.
    Remember(CloudMarker),
    /// Put the server's document on this machine, then write the marker. The caller
    /// must skip BOTH when a settings window is open.
    Adopt {
        document: Map<String, Value>,
        marker: CloudMarker,
    },
}

/// What a round came to, in terms a person can be told. Not upstream, where only the debug
/// log knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncEnd {
    /// This machine and the account hold the same, or do once `apply` is applied.
    InStep,
    /// Another machine wrote first; the next round decides again.
    Overtaken,
    /// No usable answer.
    Unreachable,
    /// The server does not take this credential.
    Refused,
    /// More than the server keeps.
    TooLarge,
    /// The account holds a document of a newer build.
    Newer,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SyncReport {
    pub plan: Option<SyncPlan>,
    pub apply: SyncApply,
    pub end: SyncEnd,
    /// Lines for the debug log (never shown, never translated).
    pub log: Vec<String>,
}

impl SyncReport {
    fn new() -> Self {
        SyncReport {
            plan: None,
            apply: SyncApply::None,
            end: SyncEnd::InStep,
            log: Vec::new(),
        }
    }
}

/// Run one round for the account `tag` on `credential.host`.
///
/// `local` is the document this machine would send right now, `marker` what the server
/// last confirmed. Backups of superseded documents go to `backup_folder`.
#[allow(clippy::too_many_arguments)]
pub async fn run_round(
    api: &Api,
    credential: &Credential,
    tag: &str,
    local: &Map<String, Value>,
    marker: &CloudMarker,
    state: &mut SyncState,
    backup_folder: Option<&Path>,
    reason: &str,
) -> SyncReport {
    let mut report = SyncReport::new();
    if state.refused {
        report.end = SyncEnd::Refused;
        return report;
    }

    let remote = match fetch(api, credential, None, state, &mut report).await {
        Some(remote) => remote,
        None => return report,
    };

    let account_key = plan::account_key(&credential.host, tag);
    // Digests of the content, not of the bytes: the server hands its copy back in
    // another member order (see `document::digest`).
    let local_digest = document::digest(Some(local));
    let remote_digest = document::digest(Some(&remote.settings));
    let confirmed_digest = document::confirmed_digest(
        &marker.digest,
        local,
        &remote.settings,
        marker.version == remote.version,
    );
    // Not upstream: the server's copy may be another writer's, who leaves out something
    // this machine holds (`document::says_no_more`). Unchanged since it was adopted, this
    // machine is in step with it: neither a document to adopt again nor a change to send.
    let remote_digest =
        if confirmed_digest == local_digest && document::says_no_more(local, &remote.settings) {
            local_digest.clone()
        } else {
            remote_digest
        };
    let verdict = document::read_schema(remote.version, &remote.settings);

    if verdict == SchemaVerdict::Unknown {
        report.log.push(
            "Modlight settings sync: the server holds a document this build does not understand. Nothing done."
                .into(),
        );
        report.end = SyncEnd::Newer;
        return report;
    }

    let decided = if verdict == SchemaVerdict::Empty {
        SyncPlan {
            action: SyncAction::Push,
            version: remote.version,
            reason: "the stored row holds no document",
        }
    } else {
        plan::decide(
            Some(&account_key),
            Some(&marker.account),
            marker.version,
            Some(&confirmed_digest),
            Some(&local_digest),
            remote.version,
            Some(&remote_digest),
        )
    };
    report.log.push(format!(
        "Modlight settings sync ({reason}): {decided}, server v{}.",
        remote.version
    ));
    report.plan = Some(decided.clone());

    match decided.action {
        // A marker an earlier build wrote is brought into today's form: its digest does not
        // change with the pages that build left out.
        SyncAction::Nothing if marker.digest == local_digest => {}
        SyncAction::Nothing | SyncAction::Confirm => {
            report.apply = SyncApply::Remember(CloudMarker {
                account: account_key,
                version: remote.version,
                digest: local_digest,
            });
        }
        SyncAction::Adopt => {
            backup(backup_folder, local, "local");
            // The digest of what the SERVER confirmed, not of what this machine ends up
            // holding: a lossy apply then shows as a local change and is pushed once.
            report.apply = SyncApply::Adopt {
                document: remote.settings.clone(),
                marker: CloudMarker {
                    account: account_key,
                    version: remote.version,
                    digest: remote_digest,
                },
            };
        }
        SyncAction::Seed | SyncAction::Push => {
            if decided.action == SyncAction::Push && verdict == SchemaVerdict::Known {
                backup(backup_folder, &remote.settings, "server");
            }
            let length = document::canonical_length(local) as i64;
            if remote.limit_bytes > 0 && length > remote.limit_bytes {
                if !state.oversize_reported {
                    state.oversize_reported = true;
                    report.log.push(format!(
                        "Modlight settings sync: the configuration is {length} bytes and the server accepts {}. Not sent.",
                        remote.limit_bytes
                    ));
                }
                report.end = SyncEnd::TooLarge;
                return report;
            }
            state.oversize_reported = false;

            let body = Value::Object(local.clone());
            let Some(saved) = fetch(
                api,
                credential,
                Some((&body, decided.version)),
                state,
                &mut report,
            )
            .await
            else {
                return report;
            };
            if saved.conflict {
                report.log.push(format!(
                    "Modlight settings sync: another machine wrote first (now v{}). Deciding again next time.",
                    saved.version
                ));
                report.end = SyncEnd::Overtaken;
                return report;
            }
            report.apply = SyncApply::Remember(CloudMarker {
                account: account_key,
                version: saved.version,
                digest: local_digest,
            });
        }
    }
    report
}

async fn fetch(
    api: &Api,
    credential: &Credential,
    body: Option<(&Value, i64)>,
    state: &mut SyncState,
    report: &mut SyncReport,
) -> Option<modlight_api::CloudDocument> {
    match api.client_settings(credential, body).await {
        Ok(SettingsAnswer::Document(document)) => Some(document),
        Ok(SettingsAnswer::Refused(413)) => {
            report
                .log
                .push("Modlight settings sync: the server refused the configuration as too large. Stopped.".into());
            state.refused = true;
            report.end = SyncEnd::TooLarge;
            None
        }
        Ok(SettingsAnswer::Refused(status)) => {
            report.log.push(format!(
                "Modlight settings sync: the server refused this token ({status}). Stopped until the next sign-in."
            ));
            state.refused = true;
            report.end = SyncEnd::Refused;
            None
        }
        Ok(SettingsAnswer::Failed(status)) => {
            report.log.push(format!(
                "Modlight settings sync: the server answered {status}."
            ));
            report.end = SyncEnd::Unreachable;
            None
        }
        Err(error) => {
            report
                .log
                .push(format!("Modlight settings sync failed: {error}"));
            report.end = SyncEnd::Unreachable;
            None
        }
    }
}

/// Keep a copy of a document that is about to be superseded: one file per side,
/// overwritten. Failure is ignored: a backup must not stop the sync it insures.
fn backup(folder: Option<&Path>, document: &Map<String, Value>, side: &str) {
    let Some(folder) = folder else { return };
    let path = folder.join(format!("CloudSettings-superseded-{side}.json"));
    if let Ok(text) = serde_json::to_vec_pretty(&Value::Object(document.clone())) {
        let _ = std::fs::create_dir_all(folder);
        let _ = std::fs::write(path, text);
    }
}

/// Apply a round's result to the configuration. Returns false when an adopt stood down
/// because a settings editor is open (then nothing at all is written).
pub fn apply_report(config: &mut AppConfig, apply: &SyncApply, editor_open: bool) -> bool {
    match apply {
        SyncApply::None => true,
        SyncApply::Remember(marker) => {
            config.set_cloud_marker(marker);
            true
        }
        SyncApply::Adopt { document, marker } => {
            if editor_open {
                return false;
            }
            let before = config.cloud_marker();
            let app = document.get("app").and_then(Value::as_object);
            // Known to this account and adopting: there was nothing here it did not have.
            if before.version > 0 && before.account == marker.account {
                document::forget_what_is_gone(config, app);
            }
            document::apply_app(config, app);
            if let Some(hotkeys) =
                document::read_hotkeys(document.get("hotkeys").and_then(Value::as_object))
            {
                document::apply_hotkeys(config, hotkeys);
            }
            // What this machine holds besides may be nothing the other writer sends: then
            // it is no change of this machine to push (see `run_round`).
            let held = document::build(config);
            let mut marker = marker.clone();
            if document::says_no_more(&held, document) {
                marker.digest = document::digest(Some(&held));
            }
            config.set_cloud_marker(&marker);
            true
        }
    }
}

/// When the next round is due, given the scheduling rules.
#[derive(Clone, Debug, Default)]
pub struct SyncSchedule {
    started: Option<std::time::Instant>,
    next_tick: Option<std::time::Instant>,
    debounce_until: Option<std::time::Instant>,
    kick: Option<&'static str>,
}

impl SyncSchedule {
    /// Begin: the first round after [`STARTUP_DELAY`], then every [`INTERVAL`].
    pub fn start(&mut self, now: std::time::Instant) {
        if self.started.is_none() {
            self.started = Some(now);
            self.next_tick = Some(now + STARTUP_DELAY);
        }
    }

    /// A token has just landed: run now, and realign the periodic check.
    pub fn signed_in(&mut self, now: std::time::Instant) {
        self.run_now(now, "signed in");
    }

    /// Not upstream: somebody asks for a round.
    pub fn asked(&mut self, now: std::time::Instant) {
        self.run_now(now, "asked");
    }

    fn run_now(&mut self, now: std::time::Instant, reason: &'static str) {
        self.start(now);
        self.next_tick = Some(now + INTERVAL);
        self.kick = Some(reason);
    }

    /// The configuration was saved: run once the saving stops.
    pub fn nudge(&mut self, now: std::time::Instant) {
        if self.started.is_some() {
            self.debounce_until = Some(now + DEBOUNCE);
        }
    }

    /// The reason a round should run now, if one should.
    pub fn due(&mut self, now: std::time::Instant) -> Option<&'static str> {
        if let Some(reason) = self.kick.take() {
            return Some(reason);
        }
        if self.debounce_until.is_some_and(|at| now >= at) {
            self.debounce_until = None;
            return Some("config saved");
        }
        if self.next_tick.is_some_and(|at| now >= at) {
            self.next_tick = Some(now + INTERVAL);
            return Some("timer");
        }
        None
    }

    /// How long until something is due (for a repaint timer).
    pub fn wait(&self, now: std::time::Instant) -> Option<Duration> {
        if self.kick.is_some() {
            return Some(Duration::ZERO);
        }
        [self.debounce_until, self.next_tick]
            .into_iter()
            .flatten()
            .map(|at| at.saturating_duration_since(now))
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    #[test]
    fn the_schedule_follows_upstreams_timers() {
        let t0 = Instant::now();
        let mut schedule = SyncSchedule::default();
        schedule.nudge(t0);
        assert_eq!(schedule.due(t0 + DEBOUNCE), None, "nothing before start");
        schedule.start(t0);
        assert_eq!(schedule.due(t0), None);
        assert_eq!(schedule.due(t0 + STARTUP_DELAY), Some("timer"));
        assert_eq!(schedule.due(t0 + STARTUP_DELAY), None);
        schedule.nudge(t0 + Duration::from_secs(50));
        assert_eq!(schedule.due(t0 + Duration::from_secs(60)), None);
        assert_eq!(
            schedule.due(t0 + Duration::from_secs(70)),
            Some("config saved")
        );
        schedule.signed_in(t0 + Duration::from_secs(80));
        assert_eq!(
            schedule.due(t0 + Duration::from_secs(80)),
            Some("signed in")
        );
        assert!(schedule.wait(t0 + Duration::from_secs(80)).unwrap() > Duration::from_secs(800));
    }

    #[test]
    fn an_open_editor_blocks_an_adopt_entirely() {
        let mut config = AppConfig::in_memory();
        config.set("Language", json!("English"));
        let apply = SyncApply::Adopt {
            document: json!({"schema": 1, "app": {"Language": "Polish"}})
                .as_object()
                .unwrap()
                .clone(),
            marker: CloudMarker {
                account: "h\nT".into(),
                version: 3,
                digest: "d".into(),
            },
        };
        assert!(!apply_report(&mut config, &apply, true));
        assert_eq!(config.get("Language"), Some(&json!("English")));
        assert_eq!(config.cloud_marker(), CloudMarker::default());
        assert!(apply_report(&mut config, &apply, false));
        assert_eq!(config.get("Language"), Some(&json!("Polish")));
        assert_eq!(config.cloud_marker().version, 3);
    }
}

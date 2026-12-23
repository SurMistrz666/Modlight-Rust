//! Keeping this installation in step with the account: the skin (`ModlightTheme`) at
//! sign-in and start, pushed when changed here; the settings document
//! (`ModlightSettingsSync`) on its timers.

use std::time::Instant;

use chrono::{DateTime, Utc};
use modlight_api::Credential;
use modlight_core::l10n::{Arg, format, port, t};
use modlight_core::sync::document;
use modlight_core::sync::theme::{ThemeChange, push_skin, sync_skin};
use modlight_core::sync::{SyncApply, SyncEnd, SyncReport, SyncState, apply_report, run_round};

use crate::state::AppState;

/// What the last rounds of the settings came to. Not upstream, where the sync says nothing
/// but in the debug log: one that had stopped looked like one that works.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncNote {
    /// When this machine and the account last held the same.
    pub in_step: Option<DateTime<Utc>>,
    pub end: Option<SyncEnd>,
    /// The account's newer settings wait for an open editor.
    pub waiting: bool,
    /// The round that is out, or about to be, is one somebody asked for.
    pub asked: bool,
}

impl SyncNote {
    /// The line of the account page.
    pub fn text(&self, running: bool, now: DateTime<Utc>) -> String {
        if running || self.asked {
            return t(port::SettingsSyncRunning).to_string();
        }
        if self.waiting {
            return t(port::SettingsSyncWaiting).to_string();
        }
        let done = self.in_step.map(|at| {
            let age = modlight_core::format::age_of(Some(at), now);
            format(t(port::SettingsSyncDone), &[Arg::from(age)])
        });
        let trouble = match self.end {
            None | Some(SyncEnd::InStep) => {
                return done.unwrap_or_else(|| t(port::SettingsSyncNotYet).to_string());
            }
            Some(SyncEnd::Overtaken) => port::SettingsSyncLater,
            Some(SyncEnd::Unreachable) => port::StripMetadataUnreachable,
            Some(SyncEnd::Refused) => port::SettingsSyncRefused,
            Some(SyncEnd::TooLarge) => port::SettingsSyncTooLarge,
            Some(SyncEnd::Newer) => port::SettingsSyncNewer,
        };
        match done {
            Some(done) => format!("{} {done}", t(trouble)),
            None => t(trouble).to_string(),
        }
    }
}

impl AppState {
    /// "Sync now" of the account page.
    pub fn sync_settings_now(&mut self) {
        if self.credential().is_none() {
            return;
        }
        // One that was refused is worth another try when somebody asks for it.
        self.sync.refused = false;
        self.sync_note.asked = true;
        self.schedule.asked(Instant::now());
        self.sync_skin();
    }

    /// Bring the skin and the account's into agreement, once (`ModlightTheme.SyncAsync`).
    pub fn sync_skin(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        let api = self.api.clone();
        let options = self.options.clone();
        self.rt.spawn(async move {
            let change = sync_skin(&api, &credential, &options).await;
            Box::new(move |state: &mut AppState, ctx: &egui::Context| {
                state.theme_change_arrived(&credential, &options.skin, change, ctx)
            })
        });
    }

    /// The skin was picked here: tell the server (`ModlightTheme.PushAsync`).
    pub fn push_skin(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        let api = self.api.clone();
        let options = self.options.clone();
        self.rt.spawn(async move {
            let change = push_skin(&api, &credential, &options).await;
            Box::new(move |state: &mut AppState, ctx: &egui::Context| {
                state.theme_change_arrived(&credential, &options.skin, change, ctx)
            })
        });
    }

    /// What a skin sync asked with `credential`, deciding from the skin `based_on`,
    /// came back.
    ///
    /// An answer about an account that is no longer signed in changes nothing (the
    /// sign-in asked for its own). And the account's skin never replaces one picked here
    /// while the question was out ("the one thing this must never do is silently discard
    /// a choice somebody made"): what the server holds is still recorded as confirmed, so
    /// the pick reads as unconfirmed and is sent with the next push.
    pub(crate) fn theme_change_arrived(
        &mut self,
        credential: &Credential,
        based_on: &str,
        mut change: ThemeChange,
        ctx: &egui::Context,
    ) {
        if self.credential().as_ref() != Some(credential) {
            return;
        }
        let picked_meanwhile = !self.options.skin.eq_ignore_ascii_case(based_on);
        if picked_meanwhile {
            change.skin = None;
        }
        self.apply_theme_change(&change, ctx);
        // Not upstream: a pick back to the skin the account was known to hold sent nothing,
        // and the account now holds the other one. (An open settings window sends its pick
        // when it closes.)
        if picked_meanwhile && self.windows.settings.is_none() {
            self.push_skin();
        }
    }

    fn apply_theme_change(&mut self, change: &ThemeChange, ctx: &egui::Context) {
        if change.is_empty() {
            return;
        }
        change.apply(&mut self.options);
        self.refresh_theme(Some(ctx));
        self.save_config();
    }

    /// Per frame: run a settings-sync round when one is due (`ModlightSettingsSync`).
    pub fn tick_settings_sync(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(wait) = self.schedule.wait(now) {
            ctx.request_repaint_after(wait.max(std::time::Duration::from_millis(50)));
        }
        if self.sync_running {
            return;
        }
        let Some(reason) = self.schedule.due(now) else {
            return;
        };
        let Some(credential) = self.credential() else {
            return;
        };
        if self.sync.refused {
            return;
        }
        let tag = self.account.account().tag.clone();
        let local = document::build(&self.config);
        // What the round decides from: an Adopt is applied only if this is still what the
        // machine holds when the answer comes back.
        let planned_from = document::digest(Some(&local));
        let marker = document::marker(&self.config);
        if marker != self.config.cloud_marker() {
            // The note an earlier build left, in today's words from now on.
            self.config.set_cloud_marker(&marker);
            if let Err(error) = self.config.save() {
                log::warn!("Modlight: settings could not be saved: {error}");
            }
        }
        let mut sync = self.sync.clone();
        let backup = self.config.backup_folder();
        let api = self.api.clone();
        self.sync_running = true;
        self.rt.spawn(async move {
            let report = run_round(
                &api,
                &credential,
                &tag,
                &local,
                &marker,
                &mut sync,
                backup.as_deref(),
                reason,
            )
            .await;
            Box::new(move |state: &mut AppState, ctx: &egui::Context| {
                state.settings_round_done(&credential, sync, report, &planned_from, ctx)
            })
        });
    }

    /// A round finished: keep what it learned and apply what it decided, on this thread.
    /// `planned_from` is the digest of the document the round was planned from.
    pub(crate) fn settings_round_done(
        &mut self,
        credential: &Credential,
        sync: SyncState,
        report: SyncReport,
        planned_from: &str,
        ctx: &egui::Context,
    ) {
        self.sync_running = false;
        for line in &report.log {
            log::debug!("{line}");
        }
        // Everything the round learned is about the credential it talked with. Signed
        // out since, or signed in with another token (another account, even on the same
        // server): its refusal must not stop the new account's sync, and its document
        // and marker belong to the account that went away. The sign-in asked for a round
        // of its own, which runs next.
        if self.credential().as_ref() != Some(credential) {
            return;
        }
        self.sync = sync;
        let asked = std::mem::take(&mut self.sync_note.asked);
        self.sync_note.end = Some(report.end);
        // `IsEditorOpen`: the settings window, or a hotkey's own (the same window there).
        // Not upstream: the quick task menu's editor too, which writes its whole list; and
        // the account page, which edits nothing, is no reason to wait for whoever asks on it.
        let settings_open = self
            .windows
            .settings
            .as_ref()
            .is_some_and(|window| !(asked && window.section == "account.profile"));
        let editor_open = settings_open
            || self.windows.hotkey_task.is_some()
            || self.captures.quick_task_editor.is_some();
        let adopted = matches!(report.apply, SyncApply::Adopt { .. });
        // Not upstream (`Adopt` checks only for an open settings window): a setting changed
        // here while the round was out (a tray toggle, a "don't show again") is a local
        // change the round never saw. Adopting would overwrite it and move the marker past
        // it, so it would never be sent. Stood down, neither moves: the next round reads
        // the machine as changed since the marker and pushes it.
        if adopted && document::digest(Some(&document::build(&self.config))) != planned_from {
            log::debug!(
                "Modlight settings sync: settings changed here while the round was out, so nothing was replaced."
            );
            self.sync_note.end = Some(SyncEnd::Overtaken);
            self.schedule.nudge(Instant::now());
            return;
        }
        self.sync_note.waiting = !apply_report(&mut self.config, &report.apply, editor_open);
        if self.sync_note.waiting {
            return;
        }
        match report.end {
            SyncEnd::InStep => self.sync_note.in_step = Some(self.env.now()),
            // Not in a quarter of an hour.
            SyncEnd::Overtaken => self.schedule.nudge(Instant::now()),
            _ => {}
        }
        if adopted {
            // The adopted document can carry the skin, the language and the library's
            // switches: read them back as the rest of the app sees them. Hotkeys, watch
            // folders and upload limits follow too.
            self.apply_settings_document(Some(ctx));
            // An account page that asked for it stays open, and has no skin to send.
            if let Some(window) = self.windows.settings.as_mut() {
                window.opened_skin = self.options.skin.clone();
            }
        }
        if !matches!(report.apply, SyncApply::None)
            && let Err(error) = self.config.save()
        {
            log::warn!("Modlight: settings could not be saved: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use modlight_core::account::{AccountStore, StoredAccount};
    use modlight_core::config::CloudMarker;
    use modlight_core::sync::{SyncAction, SyncPlan};
    use serde_json::json;

    use super::*;
    use crate::qa::{Look, state};

    fn adopt_report(language: &str) -> SyncReport {
        SyncReport {
            plan: Some(SyncPlan {
                action: SyncAction::Adopt,
                version: 7,
                reason: "test",
            }),
            apply: SyncApply::Adopt {
                document: json!({"schema": 1, "app": {"Language": language}})
                    .as_object()
                    .unwrap()
                    .clone(),
                marker: CloudMarker {
                    account: "https://files.example.com\nalex".into(),
                    version: 7,
                    digest: "d".into(),
                },
            },
            end: SyncEnd::InStep,
            log: Vec::new(),
        }
    }

    /// A round for one account that finishes after somebody else signed in, on the same
    /// server: it must neither stop the new account's sync with its refusal nor put the
    /// old account's settings and marker on this machine.
    #[test]
    fn a_round_for_an_account_that_went_away_changes_nothing() {
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.config.set("Language", json!("English"));
        let old = app.credential().unwrap();

        // Another account on the same server signs in while the round is out.
        app.account = AccountStore::in_memory(
            StoredAccount {
                host: old.host.clone(),
                tag: "sam".into(),
                ..StoredAccount::default()
            },
            "another-token",
        );
        app.sync.refused = false;
        app.sync_running = true;

        let refused = SyncState {
            refused: true,
            oversize_reported: false,
        };
        let planned_from = document::digest(Some(&document::build(&app.config)));
        app.settings_round_done(&old, refused, adopt_report("Polish"), &planned_from, &ctx);
        assert!(!app.sync_running);
        assert!(
            !app.sync.refused,
            "the old token's refusal does not stop the new account's sync"
        );
        assert_eq!(app.config.get("Language"), Some(&json!("English")));
        assert_eq!(app.config.cloud_marker(), CloudMarker::default());

        // The same round for the account still signed in applies.
        let current = app.credential().unwrap();
        app.settings_round_done(
            &current,
            SyncState::default(),
            adopt_report("Polish"),
            &planned_from,
            &ctx,
        );
        assert_eq!(app.config.get("Language"), Some(&json!("Polish")));
        assert_eq!(app.config.cloud_marker().version, 7);
    }

    /// A setting changed here while a round was out (not in the settings window, which
    /// `apply_report` already waits for) survives a round that ends in Adopt, and is still
    /// sent: the marker stays where it was, so the next round reads a local change and
    /// pushes it. The adopt used to replace it and move the marker past it.
    #[test]
    fn a_change_made_while_a_round_is_out_survives_an_adopt() {
        use modlight_core::sync::{account_key, decide};
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.config.set("Language", json!("English"));
        let current = app.credential().unwrap();
        let key = account_key(&current.host, &app.account.account().tag);
        let planned_from = document::digest(Some(&document::build(&app.config)));
        let before = CloudMarker {
            account: key.clone(),
            version: 6,
            digest: planned_from.clone(),
        };
        app.config.set_cloud_marker(&before);

        // The round is out; meanwhile a setting changes here, outside the settings window.
        app.config.set("UploadLimit", json!(3));
        let adopt = adopt_report("Polish");
        let remote = match &adopt.apply {
            SyncApply::Adopt { document, .. } => document::digest(Some(document)),
            _ => unreachable!(),
        };
        app.settings_round_done(&current, SyncState::default(), adopt, &planned_from, &ctx);

        assert_eq!(
            app.config.get("UploadLimit"),
            Some(&json!(3)),
            "the change stays"
        );
        assert_eq!(app.config.get("Language"), Some(&json!("English")));
        assert_eq!(
            app.config.cloud_marker(),
            before,
            "the marker does not move"
        );
        let local = document::digest(Some(&document::build(&app.config)));
        let next = decide(
            Some(&key),
            Some(&before.account),
            before.version,
            Some(&before.digest),
            Some(&local),
            7,
            Some(&remote),
        );
        assert_eq!(next.action, SyncAction::Push, "the next round sends it");
    }

    /// A hotkey's own settings window and the quick task menu's editor edit what an adopt
    /// replaces, as the settings window does. The first closed by itself in the middle of
    /// an edit (its hotkey was another one now), the second wrote the list it had been
    /// opened with over the one that had just come in.
    #[test]
    fn a_round_waits_for_every_window_that_edits_the_settings() {
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.start_hotkeys();
        app.config.set("Language", json!("English"));
        let current = app.credential().unwrap();
        let round = |app: &mut AppState| {
            let planned_from = document::digest(Some(&document::build(&app.config)));
            let adopt = adopt_report("Polish");
            app.settings_round_done(&current, SyncState::default(), adopt, &planned_from, &ctx);
            app.config.cloud_marker().version == 7
        };
        app.open_hotkey_task_settings(0);
        assert!(app.windows.hotkey_task.is_some());
        assert!(!round(&mut app));
        assert!(app.windows.hotkey_task.is_some(), "it closed by itself");
        app.close_hotkey_task_settings();

        app.open_quick_task_menu_editor();
        assert!(!round(&mut app));
        app.captures.quick_task_editor = None;
        assert_eq!(app.config.get("Language"), Some(&json!("English")));

        assert!(round(&mut app), "nothing is open now");
        assert_eq!(app.config.get("Language"), Some(&json!("Polish")));
    }

    /// The settings of the account wait while the settings are open, and nothing said so.
    /// Asked for on the account page, which edits nothing, they come in at once.
    #[test]
    fn whoever_asks_on_the_account_page_gets_the_settings_at_once() {
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.config.set("Language", json!("English"));
        let current = app.credential().unwrap();
        let round = |app: &mut AppState| {
            let planned_from = document::digest(Some(&document::build(&app.config)));
            let adopt = adopt_report("Polish");
            app.settings_round_done(&current, SyncState::default(), adopt, &planned_from, &ctx);
            app.config.get("Language") == Some(&json!("Polish"))
        };
        let says = |app: &AppState| app.sync_note.text(app.sync_running, app.env.now());
        assert_eq!(says(&app), t(port::SettingsSyncNotYet));

        app.show_settings(Some("account.profile"));
        assert!(!round(&mut app));
        assert_eq!(says(&app), t(port::SettingsSyncWaiting));
        // On another page what is being edited is not pulled away, asked for or not.
        app.show_settings(Some("application.general"));
        app.sync_settings_now();
        assert_eq!(says(&app), t(port::SettingsSyncRunning));
        assert!(!round(&mut app));

        app.show_settings(Some("account.profile"));
        app.sync_settings_now();
        assert!(round(&mut app));
        let just_now = [Arg::from(t(modlight_core::l10n::s::MySpace_TimeNow))];
        assert_eq!(says(&app), format(t(port::SettingsSyncDone), &just_now));

        // Trouble later on, and when it last went well.
        let report = SyncReport {
            apply: SyncApply::None,
            end: SyncEnd::Unreachable,
            ..adopt_report("")
        };
        app.settings_round_done(&current, SyncState::default(), report, "", &ctx);
        let line = says(&app);
        assert!(
            line.starts_with(t(port::StripMetadataUnreachable)),
            "{line}"
        );
        assert!(line.ends_with(&format(t(port::SettingsSyncDone), &just_now)));

        // Another account knows nothing of this one's.
        app.sign_out();
        assert_eq!(app.sync_note, SyncNote::default());
    }

    /// The settings another machine reset are the ones this machine holds afterwards: it
    /// has nothing to send back. (The document's own part: `settings_sync.rs`.)
    #[test]
    fn a_reset_that_arrives_leaves_nothing_to_send() {
        use modlight_core::sync::account_key;
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.start_hotkeys();
        app.config.set("UploadLimit", json!(2));
        app.config.set("ShowTray", json!(false));
        app.library_panel = !app.library_panel;
        app.save_hotkeys();
        let current = app.credential().unwrap();
        let digest = |app: &AppState| document::digest(Some(&document::build(&app.config)));
        let marker = CloudMarker {
            account: account_key(&current.host, &app.account.account().tag),
            version: 6,
            digest: digest(&app),
        };
        app.config.set_cloud_marker(&marker);

        let mut reset = state(&Look::default(), true);
        reset.config = modlight_core::config::AppConfig::in_memory();
        reset.apply_settings_document(None);
        reset.save_hotkeys();
        let theirs = document::build(&reset.config);
        let report = SyncReport {
            apply: SyncApply::Adopt {
                document: theirs.clone(),
                marker: CloudMarker {
                    version: 7,
                    digest: document::digest(Some(&theirs)),
                    ..marker
                },
            },
            ..adopt_report("")
        };
        let planned_from = digest(&app);
        app.settings_round_done(&current, SyncState::default(), report, &planned_from, &ctx);
        assert_eq!(app.config.get("UploadLimit"), None);
        assert!(app.config.show_tray());
        app.save_config();
        assert_eq!(digest(&app), app.config.cloud_marker().digest);
    }

    fn adopted(skin: &str) -> ThemeChange {
        ThemeChange {
            skin: Some(skin.into()),
            skin_confirmed: Some(skin.into()),
        }
    }

    /// A skin is tried on and taken back while its answer is still out. The way back sent
    /// nothing (the account was last known to hold that very skin), so the account kept the
    /// one that was only tried, until the next start of the app.
    #[test]
    fn a_skin_taken_back_while_the_push_is_out_is_sent_too() {
        use std::io::{Read, Write};
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        app.account = AccountStore::in_memory(
            StoredAccount {
                host: origin,
                tag: "alex".into(),
                ..StoredAccount::default()
            },
            "a-token-0123456789",
        );
        // Answers with the skin it was sent, and hands the skins out in order.
        let (sent, skins) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = String::new();
                let mut buffer = [0u8; 4096];
                while !request.ends_with('}') {
                    let n = stream.read(&mut buffer).unwrap();
                    request.push_str(&String::from_utf8_lossy(&buffer[..n]));
                }
                let body = &request[request.find('{').unwrap()..];
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sent.send(body.to_string()).unwrap();
            }
        });
        app.options.set_skin("paper");
        app.options.skin_confirmed = "paper".into();
        app.options.set_skin("deco");
        app.push_skin();
        app.options.set_skin("paper");
        app.push_skin();
        let wait = std::time::Duration::from_secs(10);
        assert_eq!(skins.recv_timeout(wait).unwrap(), r#"{"theme":"deco"}"#);
        let deadline = Instant::now() + wait;
        while app.options.skin_confirmed == "paper" && Instant::now() < deadline {
            for completion in app.rt.drain() {
                completion(&mut app, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(
            skins
                .recv_timeout(std::time::Duration::from_secs(3))
                .as_deref(),
            Ok(r#"{"theme":"paper"}"#)
        );
        while app.options.skin_confirmed != "paper" && Instant::now() < deadline {
            for completion in app.rt.drain() {
                completion(&mut app, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.options.skin_confirmed, "paper");
    }

    /// The account's skin arrives (`ModlightTheme.SyncAsync`, at start and at sign-in).
    /// It belongs to the account it was asked for, and it never replaces a skin picked
    /// here while the question was out: "the one thing this must never do is silently
    /// discard a choice somebody made".
    #[test]
    fn a_skin_answer_changes_only_what_it_was_asked_about() {
        let ctx = egui::Context::default();
        let mut app = state(&Look::default(), true);
        app.options.set_skin("default");
        app.options.skin_confirmed = "default".into();
        let old = app.credential().unwrap();

        // Another account signed in meanwhile: the first account's skin is not this one's.
        // (Its server is a closed port: the pick below is sent nowhere.)
        app.account = AccountStore::in_memory(
            StoredAccount {
                host: "http://127.0.0.1:9".into(),
                tag: "sam".into(),
                ..StoredAccount::default()
            },
            "another-token",
        );
        app.theme_change_arrived(&old, "default", adopted("terminal"), &ctx);
        assert_eq!(app.options.skin, "default");
        assert_eq!(app.options.skin_confirmed, "default");

        // The person picked a skin while the answer was out: the pick stays, and what the
        // server holds is recorded, so the pick goes to the server next time.
        let current = app.credential().unwrap();
        app.options.set_skin("paper");
        app.theme_change_arrived(&current, "default", adopted("terminal"), &ctx);
        assert_eq!(app.options.skin, "paper");
        assert_eq!(app.options.skin_confirmed, "terminal");

        // Nothing moved meanwhile: the account's skin is taken.
        app.theme_change_arrived(&current, "paper", adopted("synthwave"), &ctx);
        assert_eq!(app.options.skin, "synthwave");
        assert_eq!(app.options.skin_confirmed, "synthwave");
    }
}

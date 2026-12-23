//! Quitting with something unfinished. Not upstream, which closed over it: an edited
//! picture was gone without a question, and a recording that was still running or being
//! encoded was lost. The editors ask first (their own exit confirmation), then a
//! recording is finished, then a watched file that is on its way to the screenshots folder
//! gets there, then uploads have a moment to end and the rest of them is left to the offline
//! queue, then the app closes. "Cancel" in an editor cancels the quit. A video that is being
//! converted may take an hour more, and so may the downloads: the app says so and goes on
//! running, and closes over them when it is asked again.

use std::time::{Duration, Instant};

use modlight_core::l10n::{port, t};
use modlight_core::recording::session::{RecorderControl, RecordingStatus};

use crate::state::AppState;

/// After this long, asking to quit again closes the app over a recording that does not end,
/// or a file that takes too long to move.
const PATIENCE: Duration = Duration::from_secs(10);

/// How long captures and uploads have to end by themselves (most take a moment, and their
/// link is wanted), and how long the others then have to reach the offline queue.
const UPLOADS_END: Duration = Duration::from_secs(3);
const UPLOADS_LEAVE: Duration = Duration::from_secs(3);

/// How long the word that a video is being converted, or that downloads are not finished,
/// holds: asked to quit once more in this time, the app stops them and closes.
const PUT_OFF: Duration = Duration::from_secs(60);

/// A quit that waits for something.
#[derive(Clone, Copy, Debug)]
pub struct Quitting {
    since: Instant,
    /// The recording was told to finish.
    finishing: bool,
    /// The file being moved that is waited for ([`crate::uploads::Uploads::moving`]).
    moving: Option<u64>,
    /// Since when uploads are waited for, and whether they were told to leave.
    uploads: Option<Instant>,
    left: bool,
}

/// End a recording so that what it has is kept; one that has not begun has nothing (its
/// Stop is an abort until the first part runs).
fn finish_recording(control: &RecorderControl) {
    match control.status() {
        RecordingStatus::Recording | RecordingStatus::Paused | RecordingStatus::Working => {
            control.start_stop()
        }
        RecordingStatus::Waiting => control.abort(),
        _ => {}
    }
}

impl AppState {
    /// Whether closing now would lose an edited picture, a recording or an upload, or cut
    /// off a file that is being moved.
    pub fn quit_has_to_wait(&self) -> bool {
        self.quitting.is_some()
            || self.records_now()
            || self.editors_ask()
            || self.uploads.moving().is_some()
            || self.uploads_now()
            || self.uploads_ask()
            // Also when the person was told already: only a quit through the window gives
            // ffmpeg the time to finish the file it is stopped in.
            || self.tools.work()
            || self.downloads_wait()
    }

    /// Whether the quit is put off this time because of a conversion or a download.
    fn puts_off(&mut self) -> bool {
        let told = self.quit_put_off.take();
        let text = if self.tools.work() {
            port::QuitStopsConversion
        } else if self.downloads_wait() {
            port::QuitStopsDownloads
        } else {
            return false;
        };
        if told.is_some_and(|told| told.elapsed() < PUT_OFF) {
            return false;
        }
        self.quit_put_off = Some(Instant::now());
        self.updates.keep_this_version();
        self.show_notification_tip(t(text), "Modlight", Some(8000.0));
        true
    }

    /// Whether the Download tab has rows that are not finished: nothing keeps them once the
    /// app is closed, the paused ones neither.
    fn downloads_wait(&self) -> bool {
        !self.env.qa && self.downloads.queue.has_unfinished()
    }

    fn editors_ask(&self) -> bool {
        let mut sessions = self.windows.editors.sessions.iter();
        sessions.any(|s| !s.closed && s.editor.asks_about_changes())
    }

    fn records_now(&self) -> bool {
        // A QA screen's recording has no session behind it that would ever end.
        !self.env.qa && self.captures.recording.is_some()
    }

    /// Whether a task is at work. One that waits for an answer does not end by itself, and
    /// a QA screen's are drawings.
    fn uploads_now(&self) -> bool {
        let waits = |id: u64| {
            let mut asks = self.uploads.asks.iter();
            asks.any(|ask| ask.task == id && !ask.reply.is_closed())
        };
        let mut tasks = self.uploads.tasks.tasks.iter();
        !self.env.qa && tasks.any(|task| task.is_busy() && !waits(task.id))
    }

    /// Whether a task waits for an answer.
    fn uploads_ask(&self) -> bool {
        !self.env.qa && !self.uploads.asks.is_empty()
    }

    /// Whether the quit still waits for uploads ([`UPLOADS_END`]).
    fn uploads_hold(&mut self, quitting: &mut Quitting) -> bool {
        if !self.uploads_now() {
            if quitting.left || !self.uploads_ask() {
                return false;
            }
            // Nobody answers any more: what the questions are about is put away at once.
            quitting.left = true;
            quitting.uploads = Instant::now().checked_sub(UPLOADS_END);
            self.uploads.tasks.leave_all(&self.uploads.ctx);
            return true;
        }
        let Some(since) = quitting.uploads else {
            quitting.uploads = Some(Instant::now());
            self.show_notification_tip(t(port::QuitFinishesTask), "Modlight", Some(8000.0));
            return true;
        };
        if since.elapsed() > UPLOADS_END && !quitting.left {
            quitting.left = true;
            self.uploads.tasks.leave_all(&self.uploads.ctx);
        }
        since.elapsed() <= UPLOADS_END + UPLOADS_LEAVE
    }

    /// One frame of quitting; `asked`: it was asked for in this one. Whether the app
    /// closes now.
    pub fn quit_step(&mut self, asked: bool, ctx: &egui::Context) -> bool {
        if asked && self.puts_off() {
            return false;
        }
        if asked {
            let mut focused = false;
            for session in &mut self.windows.editors.sessions {
                if session.closed || !session.editor.asks_about_changes() {
                    continue;
                }
                if !session.editor.confirms_closing() {
                    session.editor.request_close(true);
                }
                if !focused {
                    focused = true;
                    ctx.send_viewport_cmd_to(
                        crate::editor_window::viewport_id(session.key),
                        egui::ViewportCommand::Focus,
                    );
                }
            }
            match self.quitting {
                Some(quitting) if !focused && quitting.since.elapsed() > PATIENCE => {
                    self.quitting = None;
                    return true;
                }
                Some(_) => {}
                None => {
                    self.quitting = Some(Quitting {
                        since: Instant::now(),
                        finishing: false,
                        moving: None,
                        uploads: None,
                        left: false,
                    })
                }
            }
        }
        let Some(mut quitting) = self.quitting else {
            // Cancelled in an editor or by a recording's error: no update either.
            self.updates.keep_this_version();
            return false;
        };
        let mut waiting = false;
        for session in &self.windows.editors.sessions {
            if session.closed || !session.editor.asks_about_changes() {
                continue;
            }
            if !session.editor.confirms_closing() {
                // The person chose Cancel, or the picture could not be saved.
                self.quitting = None;
                self.updates.keep_this_version();
                return false;
            }
            waiting = true;
        }
        if waiting {
            return false;
        }
        if self.records_now() {
            if !quitting.finishing
                && let Some(recording) = &self.captures.recording
            {
                finish_recording(&recording.control);
                quitting.finishing = true;
                // The recording has its own time to end: what an editor's question took
                // before does not count, or the next Exit would cut it off.
                quitting.since = Instant::now();
                self.quitting = Some(quitting);
                self.show_notification_tip(
                    t(port::QuitFinishesRecording),
                    "Modlight",
                    Some(8000.0),
                );
            }
            return false;
        }
        // One file: those behind it stay in their folder, as those that come later do.
        let moving = self.uploads.moving();
        if moving.is_some() && (quitting.moving.is_none() || quitting.moving == moving) {
            if quitting.moving.is_none() {
                quitting.moving = moving;
                quitting.since = Instant::now();
                self.quitting = Some(quitting);
                self.show_notification_tip(t(port::QuitFinishesMove), "Modlight", Some(8000.0));
            }
            return false;
        }
        if quitting.moving.is_some() {
            // It is there: now, not in the next frame, it becomes an upload to wait for.
            self.pump_watch_folders();
        }
        // The editors with nothing to save: closing keeps their options, and ends the tasks
        // that wait for them.
        let keys: Vec<u64> = self
            .windows
            .editors
            .sessions
            .iter()
            .map(|s| s.key)
            .collect();
        for key in keys {
            self.close_editor(key);
        }
        // The tools keep their options then as well, and a capture that waits for the Image
        // effects window goes on.
        crate::tools::close_all(self);
        if self.uploads_hold(&mut quitting) {
            self.quitting = Some(quitting);
            ctx.request_repaint_after(Duration::from_millis(100));
            return false;
        }
        self.quitting = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_window::InstallState;
    use modlight_core::capture::geometry::IRect;

    fn edited() -> (AppState, u64) {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let image = image::RgbaImage::from_pixel(40, 30, image::Rgba([1, 2, 3, 255]));
        state.open_editor(
            Some(image),
            None,
            false,
            false,
            crate::editor_window::Finish::RunImageTask,
        );
        let session = state.windows.editors.sessions.last_mut().unwrap();
        session.editor.is_dirty = true;
        let key = session.key;
        (state, key)
    }

    /// Quitting with an edited picture open asks about it first; Cancel stays, No closes.
    #[test]
    fn quitting_asks_about_an_edited_picture() {
        let ctx = egui::Context::default();
        let (mut state, key) = edited();
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the edits");
        assert!(!state.quit_step(false, &ctx), "closed without an answer");
        let editor = |state: &mut AppState, answer| {
            let sessions = &mut state.windows.editors.sessions;
            sessions[0].editor.confirmation_answer(answer);
            state.editor_requests(key);
        };
        editor(&mut state, None);
        assert!(!state.quit_step(false, &ctx));
        assert!(state.quitting.is_none(), "Cancel cancels the quit");
        assert!(!state.quit_step(false, &ctx));

        assert!(!state.quit_step(true, &ctx));
        editor(&mut state, Some(false));
        assert!(state.quit_step(false, &ctx), "No closes the app");
        assert!(state.windows.editors.sessions.is_empty());
    }

    /// A video is being converted: the app closed its windows and then hung, unseen, until
    /// ffmpeg was through. It says so now and closes when it is asked again.
    #[test]
    fn quitting_over_a_conversion_is_asked_for_twice() {
        use crate::tools::video::VideoWindow;
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        let key =
            (state.tools).open_keyed(|key| Box::new(VideoWindow::new(key, settings, None, None)));
        let encodes = |state: &mut AppState, encoding| {
            let window = state.tools.window_mut::<VideoWindow>(key).unwrap();
            window.encoding = encoding;
        };
        encodes(&mut state, true);
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the conversion");
        assert!(!state.quit_step(false, &ctx));
        assert!(state.quitting.is_none(), "the app goes on running");
        assert!(state.quit_has_to_wait(), "the system may not end it either");
        // Long after that it is said again.
        state.quit_put_off = Instant::now().checked_sub(PUT_OFF * 2);
        assert!(!state.quit_step(true, &ctx));
        encodes(&mut state, false);
        assert!(!state.quit_has_to_wait());
        encodes(&mut state, true);
        assert!(state.quit_step(true, &ctx), "asked again");
        assert!(state.tools.windows.is_empty(), "closing it stops ffmpeg");
    }

    /// Links waiting in the Download tab, or one half way: the app closed over them without a
    /// word, and the list was empty when it was opened again.
    #[test]
    fn quitting_over_downloads_is_asked_for_twice() {
        use modlight_core::download::{
            AudioFormat, Destination, DownloadFormat, DownloadLink, MediaKind, Quality,
        };
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let id = state.downloads.queue.enqueue(
            DownloadLink::parse("https://vimeo.com/76979871").unwrap(),
            "/tmp".into(),
            false,
            Destination::Disk,
            DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a),
            "Best",
        );
        assert!(!state.quit_has_to_wait(), "a QA screen's are drawings");
        state.env.qa = false;
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the download");
        assert!(!state.quit_step(false, &ctx));
        assert!(state.quitting.is_none(), "the app goes on running");
        assert!(state.quit_step(true, &ctx), "asked again");

        state.downloads.queue.get_mut(id).unwrap().cancel();
        assert!(!state.quit_has_to_wait());
        assert!(state.quit_step(true, &ctx), "nothing is left to do");
    }

    /// What a tool window keeps when it closes was lost when the app closed first: the last
    /// change of the image effects, a colour, a window's size.
    #[test]
    fn quitting_closes_the_tools() {
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.set_recent_colors(&[]);
        let settings = state.default_task_settings();
        state.open_color_picker(&settings);
        assert!(state.quit_step(true, &ctx));
        assert_eq!(state.recent_colors().len(), 1);
        assert!(state.tools.windows.is_empty());
    }

    #[test]
    fn quitting_with_nothing_open_closes_at_once() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        assert!(!state.quit_has_to_wait());
        assert!(!state.quit_step(false, &egui::Context::default()));
        assert!(state.quit_step(true, &egui::Context::default()));
    }

    /// A watched file is on its way to the screenshots folder on another drive: the quit
    /// waits for that one, not for those behind it, and closes over it when it is asked for
    /// again and long enough has passed. The app closed at once and left half of the file.
    #[test]
    fn quitting_waits_for_the_file_that_is_being_moved() {
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.uploads.now_moving(1);
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the file");
        assert!(!state.quit_step(true, &ctx), "asked again too soon");
        assert!(!state.quit_step(false, &ctx));
        state.uploads.now_moving(2);
        assert!(state.quit_step(false, &ctx), "waits for the next one too");

        assert!(!state.quit_step(true, &ctx));
        state.quitting.as_mut().unwrap().since -= PATIENCE * 2;
        assert!(!state.quit_step(false, &ctx), "nobody asked again");
        assert!(state.quit_step(true, &ctx));
        state.uploads.now_moving(0);
        assert!(!state.quit_has_to_wait());
    }

    /// An upload is under way: the quit gives it a moment to end, and then the offline
    /// queue has it, for the next time the app runs. It was gone with the app.
    #[test]
    fn quitting_leaves_an_upload_to_the_queue() {
        use modlight_core::tasks::settings::TaskSettings;
        use modlight_core::tasks::worker::WorkerTask;
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        // A server that takes the connection and never answers.
        let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let account = modlight_core::upload::queue::QueueAccount {
            host: format!("http://127.0.0.1:{}", silent.local_addr().unwrap().port()),
            token: "test".into(),
            tag: "test".into(),
            display_name: "Test".into(),
        };
        *state.uploads.ctx.account.write().unwrap() = Some(account);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a.bin");
        std::fs::write(&path, b"mine").unwrap();
        let tasks = state.uploads.ctx.clone();
        let queued = tasks.queue.count();
        let task = WorkerTask::file_upload(&path, TaskSettings::default(), &tasks).unwrap();
        state.uploads.tasks.start(task.clone(), &tasks);
        assert!(
            !state.quit_has_to_wait(),
            "a QA screen's uploads are drawings"
        );
        state.env.qa = false;
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the upload");
        assert!(!state.quit_step(false, &ctx));
        assert!(task.is_busy(), "it has a moment to end");
        let later = |state: &mut AppState| {
            let since = &mut state.quitting.as_mut().unwrap().uploads;
            *since.as_mut().unwrap() -= UPLOADS_END;
        };
        later(&mut state);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !state.quit_step(false, &ctx) {
            assert!(Instant::now() < deadline, "the upload holds the app");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!task.is_busy());
        assert_eq!(tasks.queue.count(), queued + 1, "the upload is lost");

        // One that does not even leave is not waited for much longer.
        let stuck = WorkerTask::file_upload(&path, TaskSettings::default(), &tasks).unwrap();
        stuck.with(|s| s.status = modlight_core::tasks::info::TaskStatus::Preparing);
        state.uploads.tasks.tasks.push(stuck);
        assert!(!state.quit_step(true, &ctx));
        later(&mut state);
        assert!(!state.quit_step(false, &ctx));
        *state.quitting.as_mut().unwrap().uploads.as_mut().unwrap() -= UPLOADS_LEAVE;
        assert!(state.quit_step(false, &ctx));
    }

    /// The app closes over a question about an upload ("Before upload"): what was to be sent
    /// and is nowhere on the disk was lost with the window.
    #[test]
    fn quitting_keeps_what_an_unanswered_question_is_about() {
        use modlight_core::tasks::host::TaskMessage;
        use modlight_core::tasks::info::DataType;
        use modlight_core::tasks::settings::{AfterCaptureTasks, TaskSettings};
        use modlight_core::tasks::worker::WorkerTask;
        let ctx = egui::Context::default();
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let home = tempfile::tempdir().unwrap();
        state.uploads.ctx.personal_folder = home.path().to_path_buf();
        let account = modlight_core::upload::queue::QueueAccount {
            host: "http://127.0.0.1:9".into(),
            token: "test".into(),
            tag: "test".into(),
            display_name: "Test".into(),
        };
        *state.uploads.ctx.account.write().unwrap() = Some(account);
        let settings = TaskSettings {
            after_capture_job: AfterCaptureTasks::ShowBeforeUploadWindow,
            ..TaskSettings::default()
        };
        let tasks = state.uploads.ctx.clone();
        let task = WorkerTask::data_upload(DataType::File, b"mine".to_vec(), "a.bin", settings);
        state.uploads.tasks.start(task.clone(), &tasks);
        while state.uploads.asks.is_empty() {
            let wait = Duration::from_secs(10);
            if let TaskMessage::Ask {
                task,
                question,
                reply,
            } = state.uploads.receiver.recv_timeout(wait).unwrap()
            {
                state.task_ask(task, question, reply);
            }
        }
        state.env.qa = false;
        assert!(state.quit_has_to_wait());
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut asked = true;
        while !state.quit_step(std::mem::take(&mut asked), &ctx) {
            assert!(Instant::now() < deadline, "the question holds the app");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!task.is_busy());
        let kept = task.info().file_path().to_string();
        assert_eq!(std::fs::read(&kept).ok().as_deref(), Some(&b"mine"[..]));
    }

    /// An update starts its helper as the app closes, not at the button: the helper waits
    /// two minutes, and a question about a picture may stay open longer. It then gave up,
    /// and the app closed with nothing to open it again. Cancel puts the update off.
    #[test]
    fn an_update_starts_when_the_app_really_closes() {
        let ctx = egui::Context::default();
        let folder = tempfile::tempdir().unwrap();
        let log = folder.path().join("helper.log");
        let prepared = modlight_core::update::install::Prepared {
            program: std::env::current_exe().unwrap().into(),
            args: vec!["--list".into()],
            stage: folder.path().into(),
            log: log.clone(),
        };
        let install = |state: &AppState| state.updates.downloader.as_ref().unwrap().install.clone();
        let (mut state, key) = edited();
        let release = crate::update_window::tests::release("https://files.example.com");
        state.updates.downloader = Some(crate::update_window::qa_downloader(release, true));
        for answer in [None, Some(false)] {
            crate::update_window::prepared_done(&mut state, Ok(prepared.clone()));
            assert_eq!(install(&state), InstallState::Restarting);
            assert!(std::mem::take(&mut state.quit_requested));
            assert!(!state.quit_step(true, &ctx));
            assert!(!state.quit_step(false, &ctx), "waits for the answer");
            assert!(!log.exists(), "the helper's two minutes already run");
            let editor = &mut state.windows.editors.sessions[0].editor;
            editor.confirmation_answer(answer);
            state.editor_requests(key);
            let closes = state.quit_step(false, &ctx);
            assert_eq!(closes, answer.is_some());
            if !closes {
                assert_eq!(install(&state), InstallState::Idle, "its button is back");
                assert!(crate::update_window::start_helper(&mut state));
                assert!(!log.exists(), "put off, and started all the same");
            }
        }
        assert!(crate::update_window::start_helper(&mut state));
        assert!(log.exists());
    }

    /// A recording that has not begun must not be started by the quit.
    #[test]
    fn a_waiting_recording_is_dropped() {
        let control = RecorderControl::new(IRect::new(0, 0, 10, 10), 0.0);
        finish_recording(&control);
        assert!(control.is_aborted());
    }
}

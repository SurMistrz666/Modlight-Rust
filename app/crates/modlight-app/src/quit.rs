//! Quitting with something unfinished. Not upstream, which closed over it: an edited
//! picture was gone without a question, and a recording that was still running or being
//! encoded was lost. The editors ask first (their own exit confirmation), then a
//! recording is finished, then the app closes. "Cancel" in an editor cancels the quit.

use std::time::{Duration, Instant};

use modlight_core::l10n::{port, t};
use modlight_core::recording::session::{RecorderControl, RecordingStatus};

use crate::state::AppState;

/// After this long, asking to quit again closes the app over a recording that does not end.
const PATIENCE: Duration = Duration::from_secs(10);

/// A quit that waits for something.
#[derive(Clone, Copy, Debug)]
pub struct Quitting {
    since: Instant,
    /// The recording was told to finish.
    finishing: bool,
}

/// End a recording so that what it has is kept; one that has not begun has nothing.
fn finish_recording(control: &RecorderControl) {
    match control.status() {
        RecordingStatus::Recording | RecordingStatus::Paused => control.start_stop(),
        RecordingStatus::Waiting | RecordingStatus::Working => control.abort(),
        _ => {}
    }
}

impl AppState {
    /// Whether closing now would lose an edited picture or a recording.
    pub fn quit_has_to_wait(&self) -> bool {
        self.quitting.is_some() || self.records_now() || self.editors_ask()
    }

    fn editors_ask(&self) -> bool {
        let mut sessions = self.windows.editors.sessions.iter();
        sessions.any(|s| !s.closed && s.editor.asks_about_changes())
    }

    fn records_now(&self) -> bool {
        // A QA screen's recording has no session behind it that would ever end.
        !self.env.qa && self.captures.recording.is_some()
    }

    /// One frame of quitting; `asked`: it was asked for in this one. Whether the app
    /// closes now.
    pub fn quit_step(&mut self, asked: bool, ctx: &egui::Context) -> bool {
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
                    })
                }
            }
        }
        let Some(mut quitting) = self.quitting else {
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
                self.quitting = Some(quitting);
                self.show_notification_tip(
                    t(port::QuitFinishesRecording),
                    "Modlight",
                    Some(8000.0),
                );
            }
            return false;
        }
        // The editors with nothing to save: closing keeps their options.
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
        self.quitting = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn quitting_with_nothing_open_closes_at_once() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        assert!(!state.quit_has_to_wait());
        assert!(!state.quit_step(false, &egui::Context::default()));
        assert!(state.quit_step(true, &egui::Context::default()));
    }

    /// A recording that has not begun must not be started by the quit.
    #[test]
    fn a_waiting_recording_is_dropped() {
        let control = RecorderControl::new(IRect::new(0, 0, 10, 10), 0.0);
        finish_recording(&control);
        assert!(control.is_aborted());
    }
}

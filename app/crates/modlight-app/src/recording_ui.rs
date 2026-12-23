//! Screen recording on the window's side (`ScreenRecordManager`, `ScreenRecordWindow`,
//! `RecordingRegionBorder`): choosing the area, the dashed frame around it, the toolbar
//! under it (timer, Start/Stop, Pause/Resume, Restart, Abort, the abort confirmation),
//! and the finished file going through the after-capture window into a task.
//!
//! The frame is four thin windows around the area, one per side, and the toolbar one
//! more: macOS cannot cut a hole into a window, as upstream's window region does, and a
//! window with a see-through middle came out black over the area (`frame_strips` says
//! why). The strips lie outside the area and let the pointer through; this app's windows
//! are left out of the recording as well (ScreenCaptureKit's filter on a Mac,
//! `WDA_EXCLUDEFROMCAPTURE` on Windows). The toolbar is square for the same reason: its
//! corners outside a rounded edge would be black.

use std::path::PathBuf;
use std::sync::Arc;

use egui::{Color32, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_core::capture::geometry::IRect;
use modlight_core::capture::region::{RegionKind, RegionSession};
use modlight_core::capture::source::{CaptureError, CaptureSource, ScreenInfo, even_size};
use modlight_core::icons;
use modlight_core::l10n::{Arg, capture as c, format, port, s, t};
use modlight_core::recording::ffmpeg::is_recent;
use modlight_core::recording::recovery;
use modlight_core::recording::session::{
    ControlState, FrameSource, FrameSourceFactory, RecorderControl, RecordingStatus,
    SessionOutcome, SessionParams, free_path, run_session,
};
use modlight_core::recording::{FFmpegVideoCodec, ScreenRecordOutput};
use modlight_core::tasks::host::{MessageIcon, NotificationSound};
use modlight_core::tasks::info::TaskMetadata;
use modlight_core::tasks::settings::{AfterCaptureTasks, TaskSettings};

use crate::capture_flow::{PendingImage, RecordStartMethod};
use crate::dialogs::message::MessageBox;
use crate::frame_strips::{Strip, dashes, strips};
use crate::region_overlay::{OverlayPurpose, RegionOverlay};
use crate::state::AppState;
use crate::theme::{Colors, Weight};
use crate::widgets::{Content, Look, button_at, layout, trimmed};

pub const TOOLBAR_WIDTH: f32 = 461.0;
pub const TOOLBAR_HEIGHT: f32 = 42.0;
const TIMER_WIDTH: f32 = 112.0;
const ACTION_WIDTH: f32 = 86.0;
const COMPACT_ACTION_WIDTH: f32 = 40.0;
const GAP: f32 = 3.0;
const GOLDENROD: Color32 = Color32::from_rgb(0xDA, 0xA5, 0x20);

/// A recording in progress, as the window sees it.
pub struct Recording {
    pub control: Arc<RecorderControl>,
    pub settings: TaskSettings,
    pub metadata: TaskMetadata,
    pub show_timer: bool,
    pub show_labels: bool,
    pub ask_on_abort: bool,
    pub confirming_abort: bool,
    /// The region tool started it: the toolbar takes the focus (`ActivateWindow`).
    pub activate: bool,
    /// Dragging the timer moves the area before recording (`OnTimerPointerMoved`): where the
    /// pointer was on the desktop, the area, and the desktop it stays on.
    drag_from: Option<((i32, i32), IRect, IRect)>,
    /// The displays, and when they were asked for.
    displays: Option<(std::time::Instant, Vec<ScreenInfo>)>,
    /// The session's ended passes the "action completed" sound was played for.
    sounds: u32,
    /// The user was told that the microphone is gone.
    told_of_the_microphone: bool,
}

/// A toolbar button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingAction {
    StartStop,
    PauseResume,
    Restart,
    Abort,
    CancelAbort,
    ConfirmAbort,
}

impl Recording {
    /// A recording as a QA screen shows it (no session behind it).
    pub fn for_qa(
        control: Arc<RecorderControl>,
        settings: TaskSettings,
        compact: bool,
    ) -> Recording {
        Recording {
            control,
            settings,
            metadata: TaskMetadata::default(),
            show_timer: true,
            show_labels: !compact,
            ask_on_abort: false,
            confirming_abort: false,
            activate: false,
            drag_from: None,
            displays: None,
            sounds: 0,
            told_of_the_microphone: false,
        }
    }

    fn toolbar_width(&self) -> f32 {
        if self.confirming_abort {
            return TOOLBAR_WIDTH;
        }
        let mut width =
            TOOLBAR_WIDTH - TIMER_WIDTH + if self.show_timer { TIMER_WIDTH } else { 0.0 };
        if !self.show_labels {
            width -= (ACTION_WIDTH - COMPACT_ACTION_WIDTH) * 4.0;
        }
        width
    }

    /// The area being recorded, in points.
    fn area(&self) -> Rect {
        let r = self.control.snapshot().region;
        Rect::from_min_size(
            pos2(r.x as f32, r.y as f32),
            vec2(r.width as f32, r.height as f32),
        )
    }

    /// The frame's outline: the area plus one point of border all round.
    pub fn frame_rect(&self) -> Rect {
        self.area().expand(1.0)
    }

    /// The frame's four windows, one point wide, outside the area.
    pub fn frame_strips(&self) -> [Strip; 4] {
        strips(self.area(), 1.0)
    }

    /// The displays, asked for once a second: one may go while it records. (Not in every frame,
    /// a Mac takes five milliseconds to say them.)
    pub fn displays(&mut self, desktop: &dyn CaptureSource) -> Vec<ScreenInfo> {
        if let Some((asked, screens)) = &self.displays
            && asked.elapsed() < std::time::Duration::from_secs(1)
        {
            return screens.clone();
        }
        let screens = desktop.screens();
        self.displays = Some((std::time::Instant::now(), screens.clone()));
        screens
    }

    /// The toolbar window: centred under the frame, three points below it.
    ///
    /// Not upstream, where it is off the display with an area down to the display's edge (and
    /// the recording's own tray icon is left, [`crate::recording_tray`]). Without room between
    /// the menu bar and the Dock it goes above the area, else into it (it is not in the
    /// recording).
    pub fn toolbar_rect(&self, screens: &[ScreenInfo]) -> Rect {
        let frame = self.frame_rect();
        let size = vec2(self.toolbar_width(), TOOLBAR_HEIGHT);
        let left = frame.center().x - size.x / 2.0;
        let region = self.control.snapshot().region;
        let covered = |screen: &&ScreenInfo| {
            let part = screen.bounds.intersect(&region);
            part.width as i64 * part.height as i64
        };
        let Some(screen) = screens.iter().max_by_key(covered) else {
            return Rect::from_min_size(pos2(left, frame.bottom() + GAP), size);
        };
        let room = screen.working_area;
        let (from, to) = (room.x as f32, room.right() as f32 - size.x);
        let (highest, lowest) = (room.y as f32, room.bottom() as f32 - size.y);
        let fits = |top: &f32| (highest..=lowest).contains(top);
        let top = [frame.bottom() + GAP, frame.top() - GAP - size.y]
            .into_iter()
            .find(fits)
            .unwrap_or(lowest - GAP);
        Rect::from_min_size(pos2(left.min(to).max(from), top), size)
    }

    /// `RecordingRegionBorder`, one side of it: dark and accent dashes taking turns, five
    /// points each, running on round the corners.
    pub fn strip_ui(&self, ui: &mut Ui, strip: &Strip) {
        let origin = ui.max_rect().min;
        let painter = ui.painter();
        let accent = accent(&self.control.snapshot());
        let dark = Color32::from_rgb(20, 20, 20);
        for (piece, second) in dashes(strip, 5.0) {
            let color = if second { accent } else { dark };
            painter.rect_filled(piece.translate(origin.to_vec2()), 0.0, color);
        }
    }

    /// The toolbar. Returns the button pressed. `desktop`: where the pointer is on it, for the
    /// timer that moves the area.
    pub fn toolbar_ui(
        &mut self,
        ui: &mut Ui,
        colors: &Colors,
        desktop: &dyn CaptureSource,
    ) -> Option<RecordingAction> {
        let full = ui.max_rect();
        let painter = ui.painter().clone();
        let state = self.control.snapshot();
        painter.rect_filled(full, 0.0, colors.background_toolbar());
        let mut action = None;

        if self.confirming_abort {
            // `AbortConfirmation`: the question, Cancel, Abort.
            let text = t(c::ScreenRecordWindow_Abort_this_recording);
            let abort_rect = Rect::from_min_size(
                pos2(full.right() - 1.0 - ACTION_WIDTH, full.top() + 1.0),
                vec2(ACTION_WIDTH, 40.0),
            );
            let cancel_rect = Rect::from_min_size(
                pos2(abort_rect.left() - 1.0 - ACTION_WIDTH, full.top() + 1.0),
                vec2(ACTION_WIDTH, 40.0),
            );
            let label = layout(
                ui,
                trimmed(
                    text,
                    13.0,
                    Weight::SemiBold,
                    colors.text_secondary(),
                    cancel_rect.left() - full.left() - 20.0,
                    1,
                ),
            );
            painter.galley(
                pos2(full.left() + 10.0, full.center().y - label.size().y / 2.0),
                label,
                colors.text_secondary(),
            );
            let look = action_look(colors).radius(0.0);
            if button_at(
                ui,
                colors,
                &look,
                Content::label(t(c::ScreenRecordWindow_Cancel)),
                true,
                cancel_rect,
            )
            .clicked()
            {
                action = Some(RecordingAction::CancelAbort);
            }
            if button_at(
                ui,
                colors,
                &look.radius(7.0),
                Content::label(t(c::ScreenRecordWindow_Abort)),
                true,
                abort_rect,
            )
            .clicked()
            {
                action = Some(RecordingAction::ConfirmAbort);
            }
        } else {
            let mut x = full.left() + 1.0;
            if self.show_timer {
                let timer = Rect::from_min_size(pos2(x, full.top() + 1.0), vec2(TIMER_WIDTH, 40.0));
                painter.rect_filled(timer, 0.0, colors.background_panel());
                let text = RecorderControl::timer_text(&state);
                let galley = ui.fonts_mut(|f| {
                    f.layout_no_wrap(text, egui::FontId::monospace(14.0), colors.text_secondary())
                });
                let total = 8.0 + 9.0 + galley.size().x;
                let left = timer.center().x - total / 2.0;
                painter.circle_filled(pos2(left + 4.0, timer.center().y), 4.0, accent(&state));
                painter.galley(
                    pos2(left + 8.0 + 9.0, timer.center().y - galley.size().y / 2.0),
                    galley,
                    colors.text_secondary(),
                );
                // Dragging the timer moves the area while waiting or paused.
                let response =
                    ui.interact(timer, egui::Id::new("recording-timer"), egui::Sense::drag());
                let movable = matches!(
                    state.status,
                    RecordingStatus::Waiting | RecordingStatus::Paused
                );
                if movable && response.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
                }
                // By the pointer's place on the desktop, as upstream (`PointToScreen`). In the
                // window, which goes along, the area went half as far, and trembled.
                if movable && response.drag_started() {
                    let all = desktop.screen_bounds();
                    self.drag_from = Some((desktop.cursor_position(), state.region, all));
                }
                if let Some((start, region, all)) = self.drag_from
                    && response.dragged()
                {
                    let now = desktop.cursor_position();
                    let (right, bottom) =
                        (all.right() - region.width, all.bottom() - region.height);
                    self.control.move_region(IRect::new(
                        (region.x + now.0 - start.0).min(right).max(all.x),
                        (region.y + now.1 - start.1).min(bottom).max(all.y),
                        region.width,
                        region.height,
                    ));
                }
                if response.drag_stopped() {
                    self.drag_from = None;
                }
                x = timer.right() + 1.0;
            }
            let width = if self.show_labels {
                ACTION_WIDTH
            } else {
                COMPACT_ACTION_WIDTH
            };
            let (start_text, start_icon) = start_label(state.status);
            let (pause_text, pause_icon) = pause_label(state.status);
            let restart_enabled = matches!(
                state.status,
                RecordingStatus::Recording | RecordingStatus::Paused
            );
            let buttons = [
                (start_text, start_icon, true, RecordingAction::StartStop),
                (pause_text, pause_icon, true, RecordingAction::PauseResume),
                (
                    t(c::ScreenRecordWindow_Restart),
                    icons::ROTATE_CCW,
                    restart_enabled,
                    RecordingAction::Restart,
                ),
                (
                    t(c::ScreenRecordWindow_Abort),
                    icons::X,
                    true,
                    RecordingAction::Abort,
                ),
            ];
            for (index, (label, icon, enabled, which)) in buttons.into_iter().enumerate() {
                let rect = Rect::from_min_size(pos2(x, full.top() + 1.0), vec2(width, 40.0));
                let mut look = action_look(colors).width(width);
                look.radius = if index == 3 || (index == 0 && !self.show_timer) {
                    7.0
                } else {
                    0.0
                };
                let content = if self.show_labels {
                    Content::both(icon, label)
                } else {
                    Content::icon(icon)
                };
                let response = button_at(ui, colors, &look, content, enabled, rect);
                let response = if self.show_labels {
                    response
                } else {
                    response.on_hover_text(label)
                };
                if response.clicked() {
                    action = Some(which);
                }
                x = rect.right() + 1.0;
            }
        }
        painter.rect_stroke(
            full,
            0.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        action
    }
}

/// `Button.recorder-action`: no border, square, the icon in the accent.
fn action_look(colors: &Colors) -> Look {
    let mut look = Look::button(colors)
        .height(40.0)
        .padding(8.0)
        .radius(0.0)
        .icon(15.0, Some(colors.accent_ink()));
    look.border = None;
    look.hover_border = None;
    look.spacing = 7.0;
    look
}

/// The Start/Stop button's text and glyph (`UpdateUI`: `ScreenRecordForm_Start`,
/// `ScreenRecordForm_Stop`).
pub(crate) fn start_label(status: RecordingStatus) -> (&'static str, char) {
    match status {
        RecordingStatus::Waiting => (t(c::ScreenRecordForm_Start), icons::CIRCLE_PLAY),
        // Stopped, while ffmpeg finishes the file, too: upstream leaves the button as it was.
        _ => (t(c::ScreenRecordForm_Stop), icons::SQUARE),
    }
}

/// The Pause/Resume button's text and glyph (`UpdateUI`: `Strings.Resume`,
/// `Strings.Pause`).
pub(crate) fn pause_label(status: RecordingStatus) -> (&'static str, char) {
    match status {
        RecordingStatus::Waiting | RecordingStatus::Paused => (t(c::Resume), icons::PLAY),
        _ => (t(c::Pause), icons::PAUSE),
    }
}

/// Goldenrod while waiting or paused, red while recording (`SetRecordingAccent`).
fn accent(state: &ControlState) -> Color32 {
    if state.status == RecordingStatus::Recording {
        Color32::RED
    } else {
        GOLDENROD
    }
}

/// When recordings that could not be brought in yet are looked at again.
const NOTES_AGAIN: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 1 } else { 600 });

/// Where ffmpeg is: the override, the installed component, or (QA only) a test binary.
pub fn ffmpeg_path(
    settings: &TaskSettings,
    profile: &std::path::Path,
    qa: bool,
) -> Option<PathBuf> {
    let installed = crate::recording_ui::installed_ffmpeg(profile, qa);
    settings
        .capture_settings
        .ffmpeg_options
        .ffmpeg_path(installed)
        .filter(|p| p.is_file())
}

/// The ffmpeg the Components window installed (`ExternalTools.Locate("ffmpeg")`); QA runs
/// may point `MODLIGHT_QA_FFMPEG` at one instead.
pub fn installed_ffmpeg(profile: &std::path::Path, qa: bool) -> Option<PathBuf> {
    if qa && let Some(path) = std::env::var_os("MODLIGHT_QA_FFMPEG").map(PathBuf::from) {
        return Some(path);
    }
    modlight_core::components::installed_path(profile, "ffmpeg")
}

impl AppState {
    /// `ScreenRecordManager.StartStopRecording`.
    pub fn start_screen_recording(
        &mut self,
        output: ScreenRecordOutput,
        method: RecordStartMethod,
        settings: TaskSettings,
    ) {
        if let Some(recording) = &self.captures.recording {
            recording.control.start_stop();
            return;
        }
        // An overlay open or being prepared (the desktop is being taken for it).
        if self.captures.overlay.is_some() || self.captures.busy {
            return;
        }
        let mut settings = settings;
        settings.capture_settings.ffmpeg_options.fix_sources();
        if output == ScreenRecordOutput::Gif {
            settings.capture_settings.ffmpeg_options.VideoCodec = FFmpegVideoCodec::gif;
        }
        if settings.capture_settings.ffmpeg_options.is_animated_image() {
            settings.capture_settings.screen_record_two_pass_encoding = true;
        }
        // `CheckFFmpeg`: offer the component, and record when it arrives.
        if ffmpeg_path(&settings, &self.env.profile, self.env.qa).is_none() {
            if !crate::components_window::require(
                self,
                "ffmpeg",
                s::Components_FeatureRecording,
                crate::components_window::AfterClose::Recording(
                    output,
                    method,
                    Box::new(settings.clone()),
                ),
            ) {
                return;
            }
            let shown = settings
                .capture_settings
                .ffmpeg_options
                .ffmpeg_path(installed_ffmpeg(&self.env.profile, self.env.qa))
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| {
                    self.env
                        .profile
                        .join(modlight_core::components::TOOLS_FOLDER)
                        .join("ffmpeg")
                        .display()
                        .to_string()
                });
            self.uploads.windows.messages.push_back(MessageBox::new(
                &format!("Modlight - {}", t(s::FFmpegIsMissing)),
                &format!("{}\n{shown}", t(s::FFmpegDoesNotExistAtTheFollowingPath)),
                MessageIcon::Warning,
            ));
            return;
        }
        if !settings
            .capture_settings
            .ffmpeg_options
            .is_source_selected()
        {
            self.uploads.windows.messages.push_back(MessageBox::new(
                &format!("Modlight - {}", t(s::FFmpeg_FFmpeg_error)),
                t(s::FFmpeg_FFmpeg_video_and_audio_source_both_can_t_be__None__),
                MessageIcon::Warning,
            ));
            return;
        }
        if settings.general_settings.toast_window_auto_hide {
            self.windows.set_notice(None);
        }
        let source = self.captures.source.clone();
        // Not upstream, where nothing happens: without an area to repeat, or with one on a
        // display that has gone, the area is chosen, as "Last region" of a capture does.
        let last = self.screen_record_region();
        let method = match method {
            RecordStartMethod::LastRegion
                if !last.intersect(&source.screen_bounds()).has_area() =>
            {
                RecordStartMethod::Region
            }
            method => method,
        };
        match method {
            RecordStartMethod::Region => {
                let kind = if settings.capture_settings.screen_record_transparent_region {
                    RegionKind::Transparent
                } else {
                    RegionKind::Default
                };
                self.captures.busy = true;
                self.rt.spawn_blocking(move || {
                    let request =
                        modlight_core::capture::region_request(kind, &settings, source.as_ref());
                    move |state: &mut AppState, _ctx: &egui::Context| {
                        state.captures.busy = false;
                        match request {
                            Ok(mut request) => {
                                // `GetRectangleRegion`: an area, no annotation.
                                request.enable_annotations = false;
                                let session = RegionSession::new(request);
                                state.captures.overlay = Some(RegionOverlay::new(
                                    session,
                                    OverlayPurpose::Recording(output),
                                    settings,
                                    state.time,
                                ));
                            }
                            Err(error) => state.capture_failed(Some(error)),
                        }
                    }
                });
            }
            RecordStartMethod::ActiveWindow => {
                let Some(window) = source.active_window() else {
                    return;
                };
                let metadata = TaskMetadata {
                    window_title: Some(window.title.clone()),
                    process_name: Some(window.process_name.clone()),
                    ..TaskMetadata::default()
                };
                // `CaptureClientArea`: the window without its frame, where the platform
                // tells it (Windows); a Mac records the window's rectangle.
                let rect = if settings.capture_settings.capture_client_area {
                    source.active_window_client_rect().unwrap_or(window.rect)
                } else {
                    window.rect
                };
                self.begin_recording(
                    output,
                    rect,
                    metadata,
                    settings,
                    false,
                    &egui::Context::default(),
                );
            }
            RecordStartMethod::CustomRegion => {
                let rect = settings.capture_settings.capture_custom_region;
                self.begin_recording(
                    output,
                    rect,
                    TaskMetadata::default(),
                    settings,
                    false,
                    &egui::Context::default(),
                );
            }
            RecordStartMethod::LastRegion => {
                self.begin_recording(
                    output,
                    last,
                    TaskMetadata::default(),
                    settings,
                    false,
                    &egui::Context::default(),
                );
            }
        }
    }

    /// The area is known: the frame, the toolbar and the session thread.
    pub fn begin_recording(
        &mut self,
        _output: ScreenRecordOutput,
        rect: IRect,
        metadata: TaskMetadata,
        settings: TaskSettings,
        activate: bool,
        _ctx: &egui::Context,
    ) {
        let bounds = self.captures.source.screen_bounds();
        let mut rect = rect.intersect(&bounds);
        if settings
            .capture_settings
            .ffmpeg_options
            .is_even_size_required()
        {
            rect = even_size(rect);
        }
        if self.captures.recording.is_some() || !rect.has_area() {
            return;
        }
        self.set_screen_record_region(rect);
        let capture = &settings.capture_settings;
        let fps = if capture.ffmpeg_options.VideoCodec == FFmpegVideoCodec::gif {
            capture.gif_fps
        } else {
            capture.screen_record_fps
        };
        let duration = if capture.screen_record_fixed_duration {
            capture.screen_record_duration
        } else {
            0.0
        };
        let control = RecorderControl::new(rect, duration);
        // The file: the screenshots folder and the name pattern (`HandleExistsFile` takes a
        // unique name here: the question would stop the recording thread).
        let two_pass = capture.screen_record_two_pass_encoding;
        let extension = if two_pass {
            "mp4"
        } else {
            capture.ffmpeg_options.extension()
        };
        let folder = self
            .uploads
            .ctx
            .screenshots_folder(&settings, Some(&metadata));
        let _ = std::fs::create_dir_all(&folder);
        let name = self
            .uploads
            .ctx
            .file_name(&settings, Some(extension), Some(&metadata));
        let path = free_path(&folder.join(&name));
        // One recording, one name. Upstream names the file of a second pass anew, and so
        // takes a second number of the counter (`%i`) for it.
        let second_name = folder
            .join(&name)
            .with_extension(capture.ffmpeg_options.extension());
        let two_pass_output = free_path(&second_name);
        let Some(ffmpeg_path) = ffmpeg_path(&settings, &self.env.profile, self.env.qa) else {
            return;
        };
        let frames: FrameSourceFactory = if self.env.qa {
            let source = self.captures.source.clone();
            Arc::new(move |rect: IRect, _cursor: bool| {
                let picture = source
                    .capture_rect(rect, false)
                    .map_err(|e| e.to_string())?;
                let picture = image::imageops::resize(
                    &picture,
                    (picture.width() / 2 * 2).max(2),
                    (picture.height() / 2 * 2).max(2),
                    image::imageops::FilterType::Nearest,
                );
                Ok(
                    Box::new(modlight_core::recording::session::StillFrames::new(
                        &picture,
                    )) as Box<dyn FrameSource>,
                )
            })
        } else {
            Arc::new(move |rect: IRect, cursor: bool| {
                Ok(Box::new(crate::platform::capture::ScreenFrames::new(
                    rect, cursor, fps,
                )) as Box<dyn FrameSource>)
            })
        };
        let params = SessionParams {
            ffmpeg_path,
            recent_ffmpeg: false,
            ffmpeg: capture.ffmpeg_options.clone(),
            fps,
            duration,
            draw_cursor: capture.screen_record_show_cursor,
            two_pass,
            auto_start: capture.screen_record_auto_start,
            start_delay: capture.screen_record_start_delay,
            path,
            two_pass_output,
            frames,
            notes: (!self.env.qa).then(|| self.env.profile.join(recovery::FOLDER)),
        };
        self.captures.recording = Some(Recording {
            control: control.clone(),
            settings: settings.clone(),
            metadata: metadata.clone(),
            show_timer: capture.screen_record_show_timer,
            show_labels: capture.screen_record_show_button_labels,
            ask_on_abort: capture.screen_record_ask_confirmation_on_abort,
            confirming_abort: false,
            activate,
            drag_from: None,
            displays: None,
            sounds: 0,
            told_of_the_microphone: false,
        });
        log::info!(
            "Starting screen recording. Video encoder: \"{}\", Audio encoder: \"{}\", FPS: {fps}",
            capture.ffmpeg_options.VideoCodec.description(),
            capture.ffmpeg_options.AudioCodec.description()
        );
        self.rt.spawn_blocking(move || {
            let mut params = params;
            params.recent_ffmpeg = is_recent(&params.ffmpeg_path);
            let outcome = run_session(params, control);
            move |state: &mut AppState, _ctx: &egui::Context| state.recording_finished(outcome)
        });
    }

    fn recording_finished(&mut self, outcome: SessionOutcome) {
        let Some(recording) = self.captures.recording.take() else {
            return;
        };
        // A last pass that ended after the last frame looked.
        if recording.control.parts_ended() > recording.sounds {
            self.play_task_sound(NotificationSound::ActionCompleted, &recording.settings);
        }
        if let Some(error) = outcome.error.filter(|_| !outcome.aborted) {
            // The app stays open to show it.
            self.quitting = None;
            // The frame source said macOS refused the screen (its error, as text).
            if error == CaptureError::NotPermitted.to_string() {
                self.screen_recording_refused();
            } else {
                // `FFmpegCLIManager.ShowError`: ffmpeg's output in the output box
                // (phase 5).
                self.open_output_box(
                    &error,
                    modlight_core::l10n::t(
                        modlight_core::l10n::helpers::FFmpegCLIManager_Error_title,
                    ),
                    true,
                );
            }
            // Below, what was recorded before the pause that this followed, if any.
        }
        let Some(path) = outcome.path else {
            return;
        };
        if self.quitting.is_some() {
            // The app closes now: the file stays where it was recorded, and its note brings
            // it into the history at the next start.
            log::info!("Recorded before closing: {}", path.display());
            return;
        }
        if let Some(note) = outcome.note {
            recovery::forget(&note);
        }
        self.run_image_task(PendingImage {
            metadata: recording.metadata,
            settings: recording.settings,
            file: Some(path),
            skip_quick_menu: true,
        });
    }

    /// The toolbar's buttons (`StartStopRecording`, `PauseResumeRecording`, ...).
    pub fn recording_action(&mut self, action: RecordingAction) {
        let Some(recording) = self.captures.recording.as_mut() else {
            return;
        };
        let control = recording.control.clone();
        match action {
            RecordingAction::StartStop => control.start_stop(),
            RecordingAction::PauseResume => control.pause_resume(),
            RecordingAction::Restart => control.restart(),
            RecordingAction::Abort => {
                if recording.ask_on_abort {
                    recording.confirming_abort = true;
                } else {
                    control.abort();
                }
            }
            RecordingAction::CancelAbort => recording.confirming_abort = false,
            RecordingAction::ConfirmAbort => {
                recording.confirming_abort = false;
                control.abort();
            }
        }
    }

    /// `StopScreenRecording`.
    pub fn recording_stop(&mut self) {
        if let Some(recording) = &self.captures.recording
            && recording.control.status() == RecordingStatus::Recording
        {
            recording.control.start_stop();
        }
    }

    /// `PauseScreenRecording`.
    pub fn recording_pause(&mut self) {
        if let Some(recording) = &self.captures.recording {
            recording.control.pause_resume();
        }
    }

    /// `AbortScreenRecording`.
    pub fn recording_abort(&mut self) {
        if let Some(recording) = &self.captures.recording {
            recording.control.abort();
        }
    }

    /// `FinishRecording`: the name the after-capture window gave, if any. A rename that
    /// is refused shows upstream's message and the recording keeps its name.
    pub(crate) fn recording_file_named(&mut self, path: PathBuf, name: Option<&str>) -> PathBuf {
        let Some(name) = name.filter(|n| !n.is_empty()) else {
            return path;
        };
        match rename_recording(&path, name) {
            Ok(renamed) => renamed,
            Err(message) => {
                self.uploads.windows.messages.push_back(MessageBox::new(
                    &format!(
                        "Modlight - {}",
                        modlight_core::l10n::t(modlight_core::l10n::helpers::Error)
                    ),
                    &message,
                    MessageIcon::Error,
                ));
                path
            }
        }
    }

    /// Repaint while the timer runs.
    pub fn tick_recording(&mut self, ctx: &egui::Context) {
        if self.captures.recording.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        // "Action completed" each time a pass of the recording ends (a pause, the stop),
        // as upstream's loop plays it: not after the second pass.
        let due = self.captures.recording.as_mut().and_then(|recording| {
            let ended = recording.control.parts_ended();
            (ended > recording.sounds).then(|| {
                recording.sounds = ended;
                recording.settings.clone()
            })
        });
        if let Some(settings) = due {
            self.play_task_sound(NotificationSound::ActionCompleted, &settings);
        }
        let gone = self.captures.recording.as_mut().is_some_and(|recording| {
            let gone = recording.control.snapshot().microphone_gone;
            gone && !std::mem::replace(&mut recording.told_of_the_microphone, gone)
        });
        if gone {
            self.show_notification_tip(
                t(port::RecordingMicrophoneGone),
                t(port::RecordingMicrophoneGoneTitle),
                Some(10_000.0),
            );
        }
    }

    /// Recordings that were running when the app or the computer went down, or when the app
    /// was closed over them, go into the history as they are. They are not uploaded, nor
    /// is anything else done with them: that was to happen then, not now.
    pub fn bring_in_recordings(&mut self) {
        if self.env.qa {
            return;
        }
        let notes = recovery::left_behind(&self.env.profile.join(recovery::FOLDER));
        if !notes.is_empty() {
            self.follow_recording_notes(notes);
        }
    }

    fn follow_recording_notes(&mut self, notes: Vec<PathBuf>) {
        let mut settings = self.default_task_settings();
        settings.after_capture_job = AfterCaptureTasks::None;
        settings
            .general_settings
            .show_toast_notification_after_task_completed = false;
        let ffmpeg = ffmpeg_path(&settings, &self.env.profile, false);
        self.rt.spawn_blocking(move || {
            let found = recovery::recover(ffmpeg.as_deref(), &notes);
            // For a drive that is not there yet, or an ffmpeg still at its file. Only these: a
            // recording that began since has a note of its own.
            let waiting: Vec<PathBuf> = notes.into_iter().filter(|note| note.exists()).collect();
            move |state: &mut AppState, _ctx: &egui::Context| {
                if !waiting.is_empty() {
                    state.rt.spawn(async move {
                        tokio::time::sleep(NOTES_AGAIN).await;
                        move |state: &mut AppState, _ctx: &egui::Context| {
                            state.follow_recording_notes(waiting)
                        }
                    });
                }
                let names: Vec<String> = found
                    .iter()
                    .filter_map(|path| path.file_name())
                    .map(|name| name.to_string_lossy().into_owned())
                    .collect();
                for path in found {
                    log::info!("Recovered: {}", path.display());
                    state.run_image_task(PendingImage {
                        metadata: TaskMetadata::default(),
                        settings: settings.clone(),
                        file: Some(path),
                        skip_quick_menu: true,
                    });
                }
                if !names.is_empty() {
                    let text = format(t(port::RecordingRecovered), &[Arg::from(names.join("\n"))]);
                    state.show_notification_tip(&text, "Modlight", Some(10_000.0));
                }
            }
        });
    }
}

/// `FileHelpers.RenameFile(path, name + extension)` as `FinishRecording` uses it: the
/// file keeps its extension, and another file of that name is never written over
/// (`File.Move` refuses; `rename` would replace it). An error is upstream's "Rename file
/// error" text with the reason, and the recording keeps its name.
pub(crate) fn rename_recording(path: &std::path::Path, name: &str) -> Result<PathBuf, String> {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // `OrdinalIgnoreCase`, which folds every letter, not only ASCII ones.
    if stem.to_lowercase() == name.to_lowercase() {
        return Ok(path.to_path_buf());
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = path.with_file_name(if ext.is_empty() {
        name.to_string()
    } else {
        format!("{name}.{ext}")
    });
    let failed = |reason: String| {
        format!(
            "{}\n{}: {reason}",
            modlight_core::l10n::t(modlight_core::l10n::helpers::FileHelpers_Rename_file_error),
            target.display()
        )
    };
    if target.symlink_metadata().is_ok() {
        return Err(failed(t(port::ProblemAlreadyExists).to_string()));
    }
    std::fs::rename(path, &target).map_err(|error| failed(modlight_core::messages::io(&error)))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use modlight_core::l10n::{Language, set_thread_language};

    /// The after-capture window's new name for a recording (`FinishRecording`) keeps the
    /// extension and never writes over another file: upstream's `File.Move` refuses, says
    /// so ("Rename file error") and the recording keeps its name.
    #[test]
    fn a_new_name_never_replaces_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("abc123.mp4");
        std::fs::write(&clip, b"recording").unwrap();
        let other = dir.path().join("holiday.mp4");
        std::fs::write(&other, b"somebody's video").unwrap();
        let error = rename_recording(&clip, "holiday").unwrap_err();
        assert!(error.contains("holiday.mp4"), "{error}");
        assert_eq!(std::fs::read(&other).unwrap(), b"somebody's video");
        assert_eq!(std::fs::read(&clip).unwrap(), b"recording");
        assert_eq!(rename_recording(&clip, "ABC123").unwrap(), clip);
        let renamed = rename_recording(&clip, "trip").unwrap();
        assert_eq!(renamed, dir.path().join("trip.mp4"));
        assert_eq!(std::fs::read(&renamed).unwrap(), b"recording");
        assert!(!clip.exists());
        // The same name with a Polish capital is no rename either (`OrdinalIgnoreCase`).
        let polish = dir.path().join("ćwiczenie.mp4");
        std::fs::write(&polish, b"recording").unwrap();
        assert_eq!(rename_recording(&polish, "Ćwiczenie").unwrap(), polish);
    }

    /// The recording hotkey pressed again while the area is still being prepared (the
    /// desktop being taken for the overlay) is not a second request: the other ways to
    /// open the overlay wait for `busy` the same way.
    #[test]
    fn a_second_press_while_the_area_is_prepared_asks_nothing_more() {
        use image::RgbaImage;
        use modlight_core::capture::source::{
            CaptureError, CaptureSource, FakeSource, ScreenInfo, WindowCapture, WindowInfo,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Counting {
            inner: FakeSource,
            taken: Arc<AtomicUsize>,
        }
        impl CaptureSource for Counting {
            fn screens(&self) -> Vec<ScreenInfo> {
                self.inner.screens()
            }
            fn cursor_position(&self) -> (i32, i32) {
                self.inner.cursor_position()
            }
            fn windows(&self) -> Vec<WindowInfo> {
                self.inner.windows()
            }
            fn active_window(&self) -> Option<WindowInfo> {
                self.inner.active_window()
            }
            fn capture_rect(&self, rect: IRect, cursor: bool) -> Result<RgbaImage, CaptureError> {
                self.taken.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(200));
                self.inner.capture_rect(rect, cursor)
            }
            fn capture_window(
                &self,
                window: &WindowInfo,
                how: WindowCapture,
            ) -> Result<RgbaImage, CaptureError> {
                self.inner.capture_window(window, how)
            }
        }

        let profile = tempfile::tempdir().unwrap();
        let tools = profile.path().join(modlight_core::components::TOOLS_FOLDER);
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(
            tools.join(modlight_core::download::tool::FFMPEG_FILE_NAME),
            b"x",
        )
        .unwrap();
        let env = crate::state::Env {
            profile: profile.path().to_path_buf(),
            qa: true,
            frozen_now: None,
            machine: "QA Mac".into(),
            system_language: "en".into(),
            system_locale: "en_US".into(),
            reduce_motion: true,
            system_dark: Some(true),
        };
        let account = modlight_core::account::AccountStore::in_memory(
            modlight_core::account::StoredAccount::default(),
            "",
        );
        let mut state = AppState::new(env, modlight_core::config::AppConfig::in_memory(), account);
        let taken = Arc::new(AtomicUsize::new(0));
        state.captures.source = Arc::new(Counting {
            inner: crate::qa_capture::qa_desktop(),
            taken: taken.clone(),
        });
        let settings = state.default_task_settings();
        for _ in 0..2 {
            state.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::Region,
                settings.clone(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(1000));
        assert_eq!(taken.load(Ordering::SeqCst), 1);
    }

    /// A recording is one file, so it takes one number of the counter (`%i`). A name for
    /// the second pass was made as well, with or without one: three recordings in a row
    /// were 1, 3 and 5, and three GIFs 2, 4 and 6.
    #[test]
    fn a_recording_takes_one_number_of_the_counter() {
        use std::sync::atomic::Ordering;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.captures.source = Arc::new(crate::qa_capture::qa_desktop());
        let mut settings = state.default_task_settings();
        settings.upload_settings.name_format_pattern = "Recording %i{3}".into();
        let mut gif = settings.clone();
        gif.capture_settings.ffmpeg_options.VideoCodec = FFmpegVideoCodec::gif;
        gif.capture_settings.screen_record_two_pass_encoding = true;
        let counter = state.uploads.ctx.auto_increment.clone();
        let first = counter.load(Ordering::SeqCst);
        for (taken, settings) in [(1, &settings), (2, &settings), (3, &gif), (4, &gif)] {
            // Without an ffmpeg it ends here, after the file has its name.
            state.begin_recording(
                ScreenRecordOutput::FFmpeg,
                IRect::new(0, 0, 64, 48),
                TaskMetadata::default(),
                settings.clone(),
                true,
                &egui::Context::default(),
            );
            if let Some(recording) = state.captures.recording.take() {
                recording.control.abort();
            }
            assert_eq!(counter.load(Ordering::SeqCst) - first, taken);
        }
    }

    /// `ScreenRecordStartMethod.ActiveWindow` records the window's client area when the
    /// task captures the client area (`GetActiveWindowClientRectangle`), where the platform
    /// knows it; the whole window's rectangle was recorded, title bar and frame included.
    #[test]
    fn the_active_window_recording_keeps_to_the_client_area() {
        use image::RgbaImage;
        use modlight_core::capture::source::{
            CaptureError, CaptureSource, FakeSource, ScreenInfo, WindowCapture, WindowInfo,
        };

        struct WithClient(FakeSource);
        impl CaptureSource for WithClient {
            fn screens(&self) -> Vec<ScreenInfo> {
                self.0.screens()
            }
            fn cursor_position(&self) -> (i32, i32) {
                self.0.cursor_position()
            }
            fn windows(&self) -> Vec<WindowInfo> {
                self.0.windows()
            }
            fn active_window(&self) -> Option<WindowInfo> {
                self.0.active_window()
            }
            fn capture_rect(&self, rect: IRect, cursor: bool) -> Result<RgbaImage, CaptureError> {
                self.0.capture_rect(rect, cursor)
            }
            fn capture_window(
                &self,
                window: &WindowInfo,
                how: WindowCapture,
            ) -> Result<RgbaImage, CaptureError> {
                self.0.capture_window(window, how)
            }
            fn active_window_client_rect(&self) -> Option<IRect> {
                Some(IRect::new(98, 102, 400, 240))
            }
        }

        let profile = tempfile::tempdir().unwrap();
        let tools = profile.path().join(modlight_core::components::TOOLS_FOLDER);
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(
            tools.join(modlight_core::download::tool::FFMPEG_FILE_NAME),
            b"x",
        )
        .unwrap();
        let env = crate::state::Env {
            profile: profile.path().to_path_buf(),
            qa: true,
            frozen_now: None,
            machine: "QA Mac".into(),
            system_language: "en".into(),
            system_locale: "en_US".into(),
            reduce_motion: true,
            system_dark: Some(true),
        };
        let region = |client_area: bool| {
            let account = modlight_core::account::AccountStore::in_memory(
                modlight_core::account::StoredAccount::default(),
                "",
            );
            let mut state = AppState::new(
                env.clone(),
                modlight_core::config::AppConfig::in_memory(),
                account,
            );
            state.captures.source = Arc::new(WithClient(crate::qa_capture::qa_desktop()));
            let mut settings = state.default_task_settings();
            settings.capture_settings.capture_client_area = client_area;
            state.start_screen_recording(
                ScreenRecordOutput::FFmpeg,
                RecordStartMethod::ActiveWindow,
                settings,
            );
            let recording = state.captures.recording.as_ref().expect("a recording");
            recording.control.abort();
            recording.control.snapshot().region
        };
        assert_eq!(region(true), IRect::new(98, 102, 400, 240));
        assert_eq!(region(false), IRect::new(90, 70, 420, 300));
    }

    /// A recording the last run left behind is in the history after the next start, like
    /// any other, and nothing else is done with it: whatever the settings say happens to a
    /// capture, it is not sent anywhere now.
    #[test]
    fn a_recording_left_behind_lands_in_the_history_and_nowhere_else() {
        let profile = tempfile::tempdir().unwrap();
        let clip = profile.path().join("left behind.webm");
        std::fs::write(&clip, vec![7; 5000]).unwrap();
        let folder = profile.path().join(recovery::FOLDER);
        recovery::note(&folder, &clip, None).unwrap();
        let mut state = started_in(profile.path());
        state.follow_recording_notes(recovery::left_behind(&folder));
        let items = history_once_it_has_one(&mut state);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].file_path, clip.to_string_lossy());
        assert_eq!(items[0].file_name, "left behind.webm");
        assert_eq!(items[0].url, "", "it was sent somewhere");
        assert!(clip.is_file());
        assert_eq!(recovery::left_behind(&folder), Vec::<PathBuf>::new());
        assert!(state.uploads.queue.snapshot().is_empty());
    }

    /// The recordings lie on a drive that is plugged in after the app was started: what was
    /// left behind there is brought in then, not at some later start of the app.
    #[test]
    fn a_recording_on_a_drive_that_comes_later_is_brought_in_then() {
        let profile = tempfile::tempdir().unwrap();
        let drive = profile.path().join("drive");
        let clip = drive.join("left behind.webm");
        let folder = profile.path().join(recovery::FOLDER);
        recovery::note(&folder, &clip, None).unwrap();
        let notes = recovery::left_behind(&folder);
        let mut state = started_in(profile.path());
        state.follow_recording_notes(notes.clone());
        let ctx = egui::Context::default();
        let started = std::time::Instant::now();
        while started.elapsed() < std::time::Duration::from_millis(500) {
            for done in state.rt.drain() {
                done(&mut state, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(recovery::left_behind(&folder), notes);
        std::fs::create_dir(&drive).unwrap();
        std::fs::write(&clip, vec![7; 5000]).unwrap();
        let items = history_once_it_has_one(&mut state);
        assert_eq!(items[0].file_path, clip.to_string_lossy());
        assert_eq!(recovery::left_behind(&folder), Vec::<PathBuf>::new());
    }

    /// The app as it starts with a profile, its uploads going nowhere.
    fn started_in(profile: &std::path::Path) -> AppState {
        let env = crate::state::Env {
            profile: profile.to_path_buf(),
            qa: true,
            frozen_now: None,
            machine: "QA Mac".into(),
            system_language: "en".into(),
            system_locale: "en_US".into(),
            reduce_motion: true,
            system_dark: Some(true),
        };
        let account = modlight_core::account::AccountStore::in_memory(
            modlight_core::account::StoredAccount::default(),
            "",
        );
        let mut config = modlight_core::config::AppConfig::in_memory();
        config.set(
            "DefaultTaskSettings",
            serde_json::json!({
                "AfterCaptureJob": "SaveImageToFile, UploadImageToHost, DeleteFile",
                "GeneralSettings": { "PlaySoundAfterUpload": false }
            }),
        );
        let mut state = AppState::new(env, config, account);
        state.start_uploads();
        state
    }

    fn history_once_it_has_one(state: &mut AppState) -> Vec<modlight_core::history::HistoryItem> {
        let ctx = egui::Context::default();
        let history = state.uploads.tasks.history.clone().unwrap();
        let started = std::time::Instant::now();
        loop {
            for done in state.rt.drain() {
                done(state, &ctx);
            }
            state.pump_uploads(&ctx);
            let items = history.load().unwrap();
            if !items.is_empty() {
                return items;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "the recording never reached the history"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn recorded(area: IRect) -> Recording {
        let settings = TaskSettings::default();
        Recording::for_qa(RecorderControl::new(area, 0.0), settings, false)
    }

    /// The buttons lie where they can be seen and pressed: a recording of the whole display, or
    /// of an area down to its lower edge, had them below the display, and nothing on the screen
    /// said how to stop it; one at the side of the display lost those that stuck out.
    #[test]
    fn the_toolbar_is_on_the_display() {
        use modlight_core::capture::source::FakeSource;
        let screens = FakeSource::sample().screens();
        for (display, area) in [
            (0, IRect::new(0, 0, 1440, 900)),
            (0, IRect::new(0, 25, 1440, 800)),
            (0, IRect::new(400, 500, 600, 400)),
            (0, IRect::new(0, 300, 100, 80)),
            (0, IRect::new(1340, 300, 100, 80)),
            (1, IRect::new(1440, 0, 1280, 720)),
            (1, IRect::new(2600, 25, 120, 695)),
        ] {
            let toolbar = recorded(area).toolbar_rect(&screens);
            let room = screens[display].working_area;
            let room = Rect::from_min_size(
                pos2(room.x as f32, room.y as f32),
                vec2(room.width as f32, room.height as f32),
            );
            assert!(room.contains_rect(toolbar), "{area:?}: {toolbar:?}");
        }
        // Where there is room it is upstream's place: under the middle of the area.
        let toolbar = recorded(IRect::new(400, 100, 600, 400)).toolbar_rect(&screens);
        assert_eq!(toolbar.center_top(), pos2(700.0, 504.0));
    }

    /// The timer drags the area along while a recording waits. The way was measured inside the
    /// window that goes along: the area went half as far as the pointer, trembling; and it went
    /// off the desktop, where there is nothing to record.
    #[test]
    fn the_area_follows_the_pointer_that_drags_its_timer() {
        use modlight_core::capture::source::FakeSource;
        let source = FakeSource::sample();
        let screens = source.screens();
        let mut recording = recorded(IRect::new(400, 200, 640, 360));
        let colors = crate::qa::state(&crate::qa::Look::default(), false).colors;
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::theme::fonts());
        let start = recording.toolbar_rect(&screens).min + vec2(50.0, 20.0);
        let mut drag = |by: egui::Vec2, press: bool| {
            // Where the pointer is on the desktop, and in the window where that is now.
            let on_the_desktop = start + by;
            source.set_cursor(on_the_desktop.x as i32, on_the_desktop.y as i32);
            let window = recording.toolbar_rect(&screens);
            let pos = on_the_desktop - window.min.to_vec2();
            let mut events = vec![egui::Event::PointerMoved(pos)];
            if press {
                events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, window.size())),
                events,
                ..egui::RawInput::default()
            };
            ctx.run_ui(input, |ui| {
                recording.toolbar_ui(ui, &colors, &source);
            })
            .drop_without_applying_deltas();
            recording.control.snapshot().region
        };
        drag(vec2(0.0, 0.0), false);
        drag(vec2(0.0, 0.0), true);
        for step in 1..=10 {
            let region = drag(vec2(10.0, 5.0) * step as f32, false);
            assert_eq!((region.x, region.y), (400 + 10 * step, 200 + 5 * step));
        }
        let desktop = source.screen_bounds();
        let region = drag(vec2(-3000.0, 3000.0), false);
        assert!(desktop.contains_rect(&region), "{region:?}");
        assert_eq!((region.width, region.height), (640, 360));
    }

    /// While recording the button says upstream's `Strings.Pause` (`UpdateUI`), which
    /// in Polish is "Pauza"; `ScreenRecordWindow_Pause` ("Wstrzymaj") is only the
    /// window's text before `UpdateUI` first runs.
    #[test]
    fn the_buttons_say_what_upstream_says() {
        set_thread_language(Some(Language::Polish));
        assert_eq!(pause_label(RecordingStatus::Recording).0, "Pauza");
        assert_eq!(pause_label(RecordingStatus::Paused).0, "Ponów");
        assert_eq!(pause_label(RecordingStatus::Waiting).0, "Ponów");
        assert_eq!(start_label(RecordingStatus::Waiting).0, "Rozpocznij");
        assert_eq!(start_label(RecordingStatus::Recording).0, "Zatrzymaj");
        set_thread_language(Some(Language::English));
        assert_eq!(pause_label(RecordingStatus::Recording).0, "Pause");
        assert_eq!(start_label(RecordingStatus::Waiting).0, "Start");
        set_thread_language(None);
    }
}

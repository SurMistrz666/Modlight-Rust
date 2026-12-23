//! The windows of captures and recording, each its own native window: the region
//! overlay (one per display), the recording frame and toolbar, the after-capture window,
//! the auto-capture window, the quick task menu and the scrolling capture window.

use egui::{Rect, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};
use modlight_core::l10n::{capture as c, s, t};

use crate::app::{ModlightApp, Placement, dialog, dialog_resizable};
use crate::dialogs::after_capture::{self, AfterCaptureOutcome};
use crate::dialogs::auto_capture;
use crate::frame_strips::{Strip, strips};

/// One strip of a frame around an area (`frame_strips`): a borderless window on top that
/// the pointer goes through, painted whole, so it needs no transparency.
fn strip_viewport(
    ctx: &egui::Context,
    key: impl std::hash::Hash + std::fmt::Debug,
    title: &str,
    strip: &Strip,
    mut paint: impl FnMut(&mut egui::Ui),
) {
    let rect = strip.rect;
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_mouse_passthrough(true)
        .with_taskbar(false)
        .with_position(rect.min)
        .with_inner_size(rect.size());
    ctx.show_viewport_immediate(ViewportId::from_hash_of(key), builder, |ui, _| {
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::OuterPosition(rect.min));
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::InnerSize(rect.size()));
        paint(ui);
    });
}

/// Wait, half a second at most, until the GPU has done everything handed to it so far:
/// the region overlay's frames for `display` among it.
fn wait_for_gpu(gpu: Option<&eframe::wgpu::Device>, display: u32) {
    let Some(gpu) = gpu else {
        return;
    };
    let started = std::time::Instant::now();
    let waited = gpu.poll(eframe::wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_millis(500)),
    });
    let ms = started.elapsed().as_millis();
    match waited {
        Ok(_) => log::info!("Region overlay on display {display}: drawn by the GPU in {ms} ms"),
        Err(error) => {
            log::warn!("Region overlay on display {display}: shown after {ms} ms, {error}")
        }
    }
}

impl ModlightApp {
    pub(crate) fn capture_viewports(&mut self, ctx: &egui::Context, main: Option<Rect>) {
        self.overlay_viewports(ctx);
        self.recording_viewports(ctx);
        let state = &mut self.state;
        let colors = state.colors.clone();

        // After capture: one window per picture, oldest first.
        let mut finished = Vec::new();
        for (window, _) in state.captures.after_capture.iter_mut() {
            let key = window.key;
            let (outcome, close) = dialog_resizable(
                ctx,
                &format!("after-capture-{key}"),
                after_capture::AfterCapture::title(),
                vec2(after_capture::WIDTH, after_capture::HEIGHT),
                vec2(after_capture::MIN_WIDTH, after_capture::MIN_HEIGHT),
                Placement::screen(true),
                |ui| window.ui(ui, &colors),
            );
            if let Some(outcome) = outcome {
                finished.push((key, outcome));
            } else if close {
                finished.push((key, AfterCaptureOutcome::Cancel));
            }
        }
        for (key, outcome) in finished {
            state.after_capture_finished(key, outcome);
        }

        // Auto capture.
        if state.captures.auto_capture.window_open && !state.captures.auto_capture.hidden {
            let view = state.auto_capture_view();
            let now = state.time;
            let auto = &state.captures.auto_capture;
            let (action, close) = dialog(
                ctx,
                "auto-capture",
                t(s::AutoCaptureWindow_Title),
                vec2(auto_capture::WIDTH, auto_capture::HEIGHT),
                Placement::screen(false),
                false,
                |ui| auto_capture::ui(ui, &colors, auto, &view, now),
            );
            if let Some(action) = action {
                state.auto_capture_action(action);
            }
            if close {
                // `OnClosed`: closing stops it.
                state.stop_auto_capture();
                state.captures.auto_capture.window_open = false;
            }
        }

        // The quick task menu, at the pointer.
        if let Some((menu, _)) = state.captures.quick_menu.as_mut() {
            // `placementWindow.Activate()`: the menu takes the focus when it opens, also
            // over another app (a hotkey capture), so that a click elsewhere closes it.
            let first_frame = menu.at.is_none();
            if first_frame {
                let source = &state.captures.source;
                let (x, y) = source.cursor_position();
                menu.at = Some(pos2(x as f32, y as f32));
                menu.screen = source.active_screen().map(|screen| {
                    let area = screen.working_area;
                    Rect::from_min_size(
                        pos2(area.x as f32, area.y as f32),
                        vec2(area.width as f32, area.height as f32),
                    )
                });
            }
            let size = ctx
                .data(|d| d.get_temp::<egui::Vec2>(egui::Id::new("quick-task-menu-size")))
                .unwrap_or(vec2(260.0, 360.0));
            let builder = ViewportBuilder::default()
                .with_title("Modlight")
                .with_decorations(false)
                .with_transparent(true)
                .with_resizable(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_position(menu.position(size))
                .with_inner_size(size);
            let picked = ctx.show_viewport_immediate(
                ViewportId::from_hash_of("quick-task-menu"),
                builder,
                |ui, _| {
                    if first_frame {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                    }
                    let (command, rect) = menu.ui(ui, &colors);
                    let wanted = rect.size() + vec2(2.0, 2.0);
                    if (wanted - size).length() > 0.5 {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(egui::Id::new("quick-task-menu-size"), wanted)
                        });
                        ui.ctx()
                            .send_viewport_cmd(ViewportCommand::InnerSize(wanted));
                    }
                    let (focused, escape) = ui
                        .ctx()
                        .input(|i| (i.viewport().focused, i.key_pressed(egui::Key::Escape)));
                    (command, menu.focus_lost(focused) || escape)
                },
            );
            match picked {
                (Some(command), _) => state.push(command),
                (None, true) => state.quick_menu_finished(None),
                _ => {}
            }
        }

        // Scrolling capture.
        if let Some(window) = state.scrolling.as_mut()
            && !window.minimized
        {
            let (action, close) = dialog_resizable(
                ctx,
                "scrolling-capture",
                crate::scrolling::ScrollingWindow::title(),
                vec2(crate::scrolling::WIDTH, crate::scrolling::HEIGHT),
                vec2(crate::scrolling::MIN_WIDTH, crate::scrolling::MIN_HEIGHT),
                Placement::screen(false),
                |ui| window.ui(ui, &colors),
            );
            if let Some(action) = action {
                crate::scrolling::action(state, action);
            }
            if close {
                if let Some(window) = state.scrolling.as_ref()
                    && window.capturing
                {
                    window.stop.store(true, std::sync::atomic::Ordering::SeqCst);
                } else {
                    state.scrolling = None;
                }
            }
        }
        // The red frame around the area being scrolled (`ScrollingCaptureRegionWindow`),
        // as four strips that leave the area itself uncovered.
        if let Some(region) = state.scrolling.as_ref().and_then(|w| w.region) {
            let area = Rect::from_min_size(
                pos2(region.x as f32, region.y as f32),
                vec2(region.width as f32, region.height as f32),
            );
            for strip in strips(area, 1.0) {
                strip_viewport(
                    ctx,
                    ("scrolling-region", strip.side),
                    "Modlight - scrolling region",
                    &strip,
                    |ui| {
                        ui.painter()
                            .rect_filled(ui.max_rect(), 0.0, egui::Color32::RED);
                    },
                );
            }
        }

        // The bar of a running scrolling capture: how much there is, and "Stop".
        if let Some(window) = state.scrolling.as_ref()
            && let Some(bar) = window.bar
        {
            let builder = ViewportBuilder::default()
                .with_title(crate::scrolling::ScrollingWindow::title())
                .with_decorations(false)
                .with_resizable(false)
                .with_always_on_top()
                .with_taskbar(false)
                // The page that is scrolled has to keep the focus.
                .with_active(false)
                .with_position(bar.min)
                .with_inner_size(bar.size());
            let stop = ctx.show_viewport_immediate(
                ViewportId::from_hash_of("scrolling-bar"),
                builder,
                |ui, _| window.bar_ui(ui, &colors),
            );
            if stop {
                crate::scrolling::stop(state);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }

        // The quick task menu's editor.
        if let Some(editor) = state.captures.quick_task_editor.as_mut() {
            use crate::dialogs::quick_task_editor as e;
            let (outcome, close) = dialog_resizable(
                ctx,
                "quick-task-editor",
                e::QuickTaskEditor::title(),
                vec2(e::WIDTH, e::HEIGHT),
                vec2(e::MIN_WIDTH, e::MIN_HEIGHT),
                Placement::screen(false),
                |ui| editor.ui(ui, &colors),
            );
            state.save_quick_task_presets();
            if outcome.is_some() || close {
                state.captures.quick_task_editor = None;
            }
        }
        // One hotkey's settings: the settings shell drawn with that window in the
        // settings slot for the length of the frame.
        if state.windows.hotkey_task.is_some() {
            let hotkey = state.windows.hotkey_task.take();
            let main_settings = std::mem::replace(&mut state.windows.settings, hotkey);
            let title = state
                .windows
                .settings
                .as_ref()
                .map(|w| w.title.clone())
                .unwrap_or_default();
            let (asks, close) = dialog_resizable(
                ctx,
                "hotkey-task-settings",
                &title,
                vec2(crate::settings::WIDTH, crate::settings::HEIGHT),
                vec2(crate::settings::MIN_WIDTH, crate::settings::MIN_HEIGHT),
                Placement::owner(main),
                |ui| crate::settings::ui(ui, state),
            );
            let mut closing = close;
            let mut rest = Vec::new();
            for ask in asks {
                match ask {
                    crate::settings::SettingsAsk::Close => closing = true,
                    other => rest.push(other),
                }
            }
            crate::settings::handle(state, rest);
            let hotkey = std::mem::replace(&mut state.windows.settings, main_settings);
            state.windows.hotkey_task = hotkey;
            if closing {
                state.close_hotkey_task_settings();
            }
        }

        // First-time configuration (CenterScreen, fixed size).
        if let Some(window) = state.windows.first_run.as_mut() {
            use crate::first_run as f;
            let (asks, close) = dialog_resizable(
                ctx,
                "first-run",
                "Modlight",
                vec2(f::FIRST_RUN_SIZE.0, f::FIRST_RUN_SIZE.1),
                vec2(f::FIRST_RUN_SIZE.0, f::FIRST_RUN_SIZE.1),
                Placement::screen(true),
                |ui| f::first_run_ui(ui, window, &colors),
            );
            let mut finished = close;
            for ask in asks {
                match ask {
                    f::FirstRunAsk::Ok => finished = true,
                    f::FirstRunAsk::StartAtLogin(on) => {
                        if !state.env.qa
                            && let Some(window) = state.windows.first_run.as_mut()
                        {
                            match crate::platform::integration::set_startup(on) {
                                Ok(startup) => {
                                    window.startup = startup;
                                    window.status.clear();
                                }
                                Err(error) => {
                                    window.status = error;
                                    window.startup = crate::platform::integration::startup_state();
                                }
                            }
                        }
                    }
                    // `CreateShellContextMenuButton` / `CreateSendToMenuButton`, then the
                    // boxes show what Explorer has now.
                    #[cfg(windows)]
                    f::FirstRunAsk::ContextMenu(on) | f::FirstRunAsk::SendTo(on) => {
                        use crate::platform::integration as i;
                        if !state.env.qa
                            && let Some(window) = state.windows.first_run.as_mut()
                        {
                            let result = if matches!(ask, f::FirstRunAsk::SendTo(_)) {
                                i::set_send_to(on)
                            } else {
                                i::set_context_menu(on)
                            };
                            match result {
                                Ok(()) => window.status.clear(),
                                Err(error) => window.status = error,
                            }
                            window.explorer = crate::app_pages::ExplorerMenus {
                                context_menu: i::context_menu_enabled(),
                                send_to: i::send_to_enabled(),
                            };
                        }
                    }
                }
            }
            if finished {
                state.windows.first_run = None;
            }
        }

        // About (CenterScreen), saying what the last update check found.
        if state.windows.about.is_some() {
            let status = crate::about_window::status_of(state);
            if let Some(window) = state.windows.about.as_mut()
                && window.update != status
                && status != crate::about_window::AboutUpdate::Hidden
            {
                window.update = status;
            }
        }
        if let Some(window) = state.windows.about.as_mut() {
            use crate::about_window as a;
            let (asks, close) = dialog_resizable(
                ctx,
                "about",
                t(s::AboutWindow_Title),
                vec2(a::ABOUT_WIDTH, a::ABOUT_HEIGHT),
                vec2(a::ABOUT_MIN.0, a::ABOUT_MIN.1),
                Placement::screen(true),
                |ui| a::about_ui(ui, window, &colors),
            );
            for ask in asks {
                state.about_ask(ask);
            }
            if close {
                state.windows.about = None;
            }
        }

        // Debug log (CenterScreen).
        if let Some(window) = state.windows.debug_log.as_mut() {
            use crate::about_window as a;
            let (asks, close) = dialog_resizable(
                ctx,
                "debug-log",
                t(s::DebugLogWindow_Title),
                vec2(a::LOG_WIDTH, a::LOG_HEIGHT),
                vec2(a::LOG_MIN.0, a::LOG_MIN.1),
                Placement::screen(true),
                |ui| a::debug_log_ui(ui, window, &colors),
            );
            for ask in asks {
                match ask {
                    a::LogAsk::CopyAll(text) => state.copy_text(&text),
                    a::LogAsk::OpenLogFile => {
                        if let Some(path) = modlight_core::debug_log::file_path() {
                            state.effects.push(crate::state::Effect::OpenFile(path));
                        }
                    }
                    a::LogAsk::Upload(text) => {
                        // `UploadManager.UploadText`.
                        let settings = state.default_task_settings();
                        let task_ctx = state.uploads.ctx.clone();
                        modlight_core::tasks::upload_manager::upload_text(
                            &mut state.uploads.tasks,
                            &text,
                            &settings,
                            false,
                            &task_ctx,
                        );
                    }
                    a::LogAsk::OpenUrl(url) => state.open_url(&url),
                    a::LogAsk::OpenStartupFolder => {
                        if let Some(folder) = std::env::current_exe()
                            .ok()
                            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                        {
                            state.effects.push(crate::state::Effect::OpenFile(folder));
                        }
                    }
                }
            }
            if close {
                state.windows.debug_log = None;
            }
        }

        // The screen recording options (`FFmpegOptionsWindow`, CenterOwner).
        if let Some(window) = state.captures.ffmpeg_window.as_mut() {
            use crate::ffmpeg_window as f;
            let (asks, close) = dialog_resizable(
                ctx,
                "ffmpeg-options",
                t(c::FFmpegOptionsWindow_Title),
                vec2(f::WIDTH, f::HEIGHT),
                vec2(f::MIN_WIDTH, f::MIN_HEIGHT),
                Placement::owner(main),
                |ui| f::ui(ui, window, &colors),
            );
            for ask in asks {
                match ask {
                    f::FFmpegAsk::Refresh => state.refresh_ffmpeg_devices(),
                    f::FFmpegAsk::Browse => state.browse_for_ffmpeg(),
                }
            }
            if close {
                state.ffmpeg_options_closed();
            }
        }
    }

    /// The region capture overlay: one borderless window per display it covers.
    fn overlay_viewports(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        let Some(overlay) = state.captures.overlay.as_mut() else {
            return;
        };
        let colors = state.colors.clone();
        let now = state.time;
        // The frozen desktop goes up with the main window's frame, before any display's
        // window draws (a texture first made inside one of them left it black).
        overlay.prepare_textures(ctx);
        let screens = overlay.screens();
        let pointer = overlay.session.to_screen(overlay.session.last_point);
        let mut region_tool = false;
        for screen in &screens {
            let title = format!(
                "Modlight - {} {}",
                t(c::BaseRegionForm_InitializeComponent_Region_capture),
                screen.id
            );
            let see_through = overlay.see_through();
            let mut builder = ViewportBuilder::default()
                .with_title(title.clone())
                .with_decorations(false)
                .with_resizable(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_transparent(see_through)
                .with_position(pos2(screen.bounds.x as f32, screen.bounds.y as f32))
                .with_inner_size(vec2(
                    screen.bounds.width as f32,
                    screen.bounds.height as f32,
                ));
            if see_through {
                // Nearly nothing is drawn in it, and still the pointer is all its own; no
                // shadow follows the rectangle being drawn.
                builder = builder.with_mouse_passthrough(false).with_has_shadow(false);
            }
            let id = ViewportId::from_hash_of(("region-overlay", screen.id));
            // Per overlay: each capture opens new windows, raised and shown anew.
            let run = overlay.opened_at.to_bits();
            let raised_key = egui::Id::new(("region-overlay-raised", screen.id, run));
            let frames_key = egui::Id::new(("region-overlay-frames", screen.id, run));
            let revealed_key = egui::Id::new(("region-overlay-revealed", screen.id, run));
            let frames = ctx.data(|d| d.get_temp::<u32>(frames_key).unwrap_or(0));
            let raised = ctx.data(|d| d.get_temp::<bool>(raised_key).unwrap_or(false));
            // The window must not show before it is drawn: the frozen desktop reaches it
            // with its first frames, and a window shown at once flashed dark. Where the
            // raised window is see-through (macOS), it goes on screen with its second
            // frame and turns opaque once the GPU has drawn that one: a game keeping the
            // GPU busy held the drawing back, and the system's grey covered the display
            // meanwhile. Elsewhere it stays hidden for its first two frames.
            let veiled = crate::platform::windows::OVERLAY_VEILED && raised;
            let shown = if veiled { frames >= 1 } else { frames >= 2 };
            let mut focus = !veiled && frames == 2;
            if veiled
                && frames >= 2
                && !ctx.data(|d| d.get_temp::<bool>(revealed_key).unwrap_or(false))
            {
                wait_for_gpu(self.gpu.as_ref(), screen.id);
                crate::platform::windows::reveal_overlay(&title);
                ctx.data_mut(|d| d.insert_temp(revealed_key, true));
                focus = true;
            }
            let builder = builder.with_visible(shown);
            ctx.show_viewport_immediate(id, builder, |ui, _| {
                ui.ctx()
                    .data_mut(|d| d.insert_temp(frames_key, frames.saturating_add(1)));
                if !raised && crate::platform::windows::raise_overlay(&title) {
                    crate::platform::windows::veil_overlay(&title);
                    ui.ctx().data_mut(|d| d.insert_temp(raised_key, true));
                }
                if focus {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                overlay.input(ui, screen, now);
                overlay.ui(ui, &colors, screen);
                let here = screen.bounds.contains(pointer.0, pointer.1);
                if overlay.toolbar(ui, &colors, screen, here) {
                    region_tool = true;
                }
                if ui.ctx().input(|i| i.viewport().close_requested()) {
                    overlay.session.cancel();
                }
            });
        }
        if region_tool {
            overlay.session.region_tool_active = true;
        }
        ctx.request_repaint();
    }

    /// The recording's frame (four strips around the area, the pointer goes through them)
    /// and its toolbar.
    fn recording_viewports(&mut self, ctx: &egui::Context) {
        let state = &mut self.state;
        let Some(recording) = state.captures.recording.as_mut() else {
            return;
        };
        let colors = state.colors.clone();
        let snapshot = recording.control.snapshot();
        // `Encoding`: the window hides while the second pass runs.
        if snapshot.state == modlight_core::recording::RecordState::Encoding || snapshot.finished {
            return;
        }
        let title = t(c::ScreenRecordWindow_Title);
        for strip in recording.frame_strips() {
            strip_viewport(ctx, ("recording-frame", strip.side), title, &strip, |ui| {
                recording.strip_ui(ui, &strip)
            });
        }
        let desktop = state.captures.source.clone();
        let screens = recording.displays(desktop.as_ref());
        let toolbar = recording.toolbar_rect(&screens);
        let builder = ViewportBuilder::default()
            .with_title(t(c::ScreenRecordWindow_Title))
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_active(recording.activate)
            .with_position(toolbar.min)
            .with_inner_size(toolbar.size());
        let action = ctx.show_viewport_immediate(
            ViewportId::from_hash_of("recording-toolbar"),
            builder,
            |ui, _| {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::OuterPosition(toolbar.min));
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::InnerSize(toolbar.size()));
                recording.toolbar_ui(ui, &colors, desktop.as_ref())
            },
        );
        if let Some(action) = action {
            state.recording_action(action);
        }
    }
}

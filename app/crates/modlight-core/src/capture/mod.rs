//! Captures (`ShareX/CaptureHelpers`: `CaptureBase` and its kinds, `Screenshot`,
//! `RegionCaptureTasks`): what is taken, how it becomes a task's picture, and the last
//! region every later "last region" capture repeats.
//!
//! The non-interactive kinds run here against a [`source::CaptureSource`]; the region
//! kinds need the overlay, so they produce a [`region::RegionRequest`] the window shows
//! and hand the overlay's outcome back to [`finish_region`].

pub mod geometry;
pub mod options;
pub mod region;
pub mod scrolling;
pub mod source;

use std::sync::{Arc, Mutex};

use geometry::IRect;
use serde_json::{Value, json};

use region::{RegionKind, RegionOutcome, RegionRequest};
use source::{CaptureError, CaptureSource, LeaveOut, WindowCapture, WindowInfo};

use crate::tasks::info::TaskMetadata;
use crate::tasks::settings::{AfterCaptureTasks, TaskSettings};

/// Whether the region capture can switch to annotation tools (the image editor's,
/// drawn on the frozen desktop; the app's overlay hosts the editor).
pub const ANNOTATION_TOOLS_AVAILABLE: bool = true;

/// `CaptureType` plus the parameters some kinds carry.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureKind {
    Fullscreen,
    /// `CaptureMonitor(bounds)`.
    Monitor(IRect),
    ActiveMonitor,
    /// `CaptureWindow(handle)`.
    Window(WindowInfo),
    ActiveWindow,
    /// `CaptureRegion(type)`.
    Region(RegionKind),
    CustomRegion,
    LastRegion,
    /// `CaptureCustomWindow`: the window whose title is in the settings.
    CustomWindow,
}

impl CaptureKind {
    /// Whether the overlay is needed (a region kind without a last region to repeat).
    pub fn is_region(&self) -> bool {
        matches!(self, CaptureKind::Region(_))
    }
}

/// What earlier captures left behind (`CaptureRegion.lastRegionCaptureType`,
/// `RegionCaptureIntegration.LastRegionRectangle`, `RegionCaptureLightForm.LastScreenSelectionRectangle`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LastRegion {
    pub kind: RegionKind,
    /// The default region capture's last area, desktop points.
    pub rect: IRect,
    /// The light and transparent captures' last area, desktop points.
    pub light_rect: IRect,
}

impl LastRegion {
    /// Not upstream, which forgets the area when it closes: the member of the settings
    /// that keeps it. A place on one computer's screens, it does not travel.
    pub const MEMBER: &str = "ModlightLastRegion";

    pub fn to_value(self) -> Value {
        json!({
            "Type": self.kind.name(),
            "Region": self.rect.to_text(),
            "LightRegion": self.light_rect.to_text(),
        })
    }

    pub fn from_value(value: &Value) -> Option<LastRegion> {
        let kind = value.get("Type")?.as_str()?;
        let area = |member: &str| value.get(member).and_then(IRect::parse_value);
        Some(LastRegion {
            kind: RegionKind::ALL.into_iter().find(|k| k.name() == kind)?,
            rect: area("Region")?,
            light_rect: area("LightRegion")?,
        })
    }
}

static LAST: Mutex<LastRegion> = Mutex::new(LastRegion {
    kind: RegionKind::Default,
    rect: IRect::new(0, 0, 0, 0),
    light_rect: IRect::new(0, 0, 0, 0),
});

pub fn last_region() -> LastRegion {
    *LAST.lock().unwrap()
}

pub fn set_last_region(last: LastRegion) {
    *LAST.lock().unwrap() = last;
}

/// What a capture produced, before it becomes a task.
#[derive(Clone, Debug)]
pub struct Captured {
    pub metadata: TaskMetadata,
    /// The capture changed the picture (annotations): no annotation afterwards
    /// (`AllowAnnotation = false`).
    pub modified: bool,
    pub kind: CaptureKind,
}

/// What a capture needs next.
#[allow(clippy::large_enum_variant)]
pub enum CaptureStep {
    /// The picture is taken.
    Done(Captured),
    /// The overlay has to ask where.
    Region(RegionRequest),
    /// The kind needed something that is not there (no window with that title...).
    Message(String),
    /// Nothing was taken (cancelled, empty, refused).
    Nothing(Option<CaptureError>),
}

/// The process whose window is the desktop, which never names a capture: upstream's
/// "explorer" on Windows; Finder plays its part on macOS.
const DESKTOP_PROCESS: &str = if cfg!(windows) { "explorer" } else { "Finder" };

/// `CreateMetadata(insideRect, "explorer")`: the active window names the capture when the
/// captured area lies inside it, unless it is the desktop's.
fn metadata_for(
    source: &dyn CaptureSource,
    inside: Option<IRect>,
    ignore: Option<&str>,
) -> TaskMetadata {
    let mut metadata = TaskMetadata::default();
    if let Some(window) = source.active_window() {
        let ignored = ignore.is_some_and(|p| window.process_name.eq_ignore_ascii_case(p));
        let inside_ok = inside.is_none_or(|r| r.is_empty() || window.rect.contains_rect(&r));
        if !ignored && inside_ok {
            metadata.window_title = Some(window.title.clone());
            metadata.process_name = Some(window.process_name.clone());
        }
    }
    metadata
}

fn with_window(mut metadata: TaskMetadata, window: Option<&WindowInfo>) -> TaskMetadata {
    if let Some(window) = window {
        metadata.window_title = Some(window.title.clone());
        metadata.process_name = Some(window.process_name.clone());
    }
    metadata
}

fn done(
    kind: CaptureKind,
    metadata: TaskMetadata,
    image: image::RgbaImage,
    scale: f64,
) -> CaptureStep {
    CaptureStep::Done(Captured {
        metadata: TaskMetadata {
            image: Some(Arc::new(image)),
            scale: Some(scale),
            ..metadata
        },
        modified: false,
        kind,
    })
}

/// The overlay's starting point for choosing an area for something else than a capture
/// (`RegionCaptureTasks`: a tool's picture, a recording's or the scrolling capture's
/// area, a preconfigured region): the screen as a `new Screenshot()` takes it, without
/// the pointer.
pub fn region_request(
    kind: RegionKind,
    settings: &TaskSettings,
    source: &dyn CaptureSource,
) -> Result<RegionRequest, CaptureError> {
    request_for(kind, settings, source, false, LeaveOut::default())
}

/// The overlay's starting point for a region capture (`ExecuteRegionCaptureAvaloniaAsync`,
/// `ExecuteRegionCaptureLight`, `ExecuteRegionCaptureTransparent`), with the pointer
/// when the task shows it (`ShowCursor`).
fn capture_request(
    kind: RegionKind,
    settings: &TaskSettings,
    source: &dyn CaptureSource,
) -> Result<RegionRequest, CaptureError> {
    request_for(
        kind,
        settings,
        source,
        settings.capture_settings.show_cursor,
        without(settings),
    )
}

/// What every capture leaves out of its picture (`CaptureBase.CaptureInternalAsync`).
fn without(settings: &TaskSettings) -> LeaveOut {
    LeaveOut {
        icons: settings.capture_settings.capture_auto_hide_desktop_icons,
        ..LeaveOut::default()
    }
}

fn request_for(
    kind: RegionKind,
    settings: &TaskSettings,
    source: &dyn CaptureSource,
    show_cursor: bool,
    leave_out: LeaveOut,
) -> Result<RegionRequest, CaptureError> {
    let capture = &settings.capture_settings;
    let active_monitor = capture.surface_options.active_monitor_mode;
    let bounds = if active_monitor {
        source.active_screen().map(|s| s.bounds).unwrap_or_default()
    } else {
        source.screen_bounds()
    };
    let scale = source.scale_for(bounds);
    // What the transparent capture's overlay shows instead of the live desktop is there to
    // aim by only, so the pointer is not drawn into it.
    let show_cursor_now = show_cursor && kind != RegionKind::Transparent;
    let without_now = match kind {
        RegionKind::Transparent => LeaveOut::default(),
        _ => leave_out,
    };
    let image = if kind == RegionKind::Transparent && source.see_through_overlay() {
        None
    } else {
        // The pointer goes into the frozen desktop where it stood, so the overlay shows
        // it and the picture keeps it: the platform's own picture of it (Windows'
        // `CursorData`, which upstream inserts into the overlay's workspace), or, where
        // the platform has none to hand over (macOS), the system's in the pixels.
        let own = if show_cursor_now {
            source.cursor_image()
        } else {
            None
        };
        let with_cursor = show_cursor_now && own.is_none();
        let mut picture = source.capture_rect_without(bounds, with_cursor, without_now)?;
        if let Some((pointer, (x, y))) = own {
            image::imageops::overlay(
                &mut picture,
                &pointer,
                ((x - bounds.x) as f64 * scale).round() as i64,
                ((y - bounds.y) as f64 * scale).round() as i64,
            );
        }
        Some(Arc::new(picture))
    };
    let windows = if kind == RegionKind::Default && capture.surface_options.detect_windows {
        source
            .window_regions(capture.surface_options.detect_controls)
            .into_iter()
            .filter(|w| w.on_screen)
            .collect()
    } else {
        Vec::new()
    };
    Ok(RegionRequest {
        kind,
        screen_bounds: bounds,
        scale,
        image,
        options: capture.surface_options.clone(),
        enable_annotations: !settings.advanced_settings.region_capture_disable_annotation,
        windows,
        screens: source.screens(),
        show_cursor,
        leave_out,
        last_region: last_region().rect,
        pointer: source.cursor_position(),
    })
}

/// Run a capture as far as it goes without the overlay.
pub fn capture(
    kind: CaptureKind,
    settings: &TaskSettings,
    source: &dyn CaptureSource,
) -> CaptureStep {
    let capture = &settings.capture_settings;
    let cursor = capture.show_cursor;
    // Each with the area it is a picture of.
    let take = |rect: IRect| {
        let image = source.capture_rect_without(rect, cursor, without(settings))?;
        Ok((image, rect))
    };
    let take_window = |window: &WindowInfo| {
        let image = capture_window(source, window, settings)?;
        Ok((image, window.rect))
    };
    let result = match &kind {
        CaptureKind::Fullscreen => {
            // `CaptureFullscreen`: the whole desktop, named after the working area's owner.
            let bounds = source.screen_bounds();
            let metadata = metadata_for(source, Some(working_area(source)), Some(DESKTOP_PROCESS));
            take(bounds).map(|image| (metadata, image))
        }
        CaptureKind::Monitor(bounds) => {
            let metadata = metadata_for(source, Some(*bounds), Some(DESKTOP_PROCESS));
            take(*bounds).map(|image| (metadata, image))
        }
        CaptureKind::ActiveMonitor => {
            let screen = source.active_screen();
            let bounds = screen.as_ref().map(|s| s.bounds).unwrap_or_default();
            let area = screen.map(|s| s.working_area).unwrap_or_default();
            let metadata = metadata_for(source, Some(area), Some(DESKTOP_PROCESS));
            take(bounds).map(|image| (metadata, image))
        }
        CaptureKind::Window(window) => {
            source.activate_window(window);
            let metadata = with_window(TaskMetadata::default(), Some(window));
            take_window(window).map(|image| (metadata, image))
        }
        CaptureKind::ActiveWindow => match source.active_window() {
            Some(window) => {
                let metadata = with_window(TaskMetadata::default(), Some(&window));
                take_window(&window).map(|image| (metadata, image))
            }
            None => Err(CaptureError::Nothing),
        },
        CaptureKind::CustomWindow => {
            let title = capture.capture_custom_window.trim();
            if title.is_empty() {
                return CaptureStep::Nothing(None);
            }
            match search_window(source, title) {
                Some(window) => {
                    source.activate_window(&window);
                    let metadata = with_window(TaskMetadata::default(), Some(&window));
                    take_window(&window).map(|image| (metadata, image))
                }
                None => {
                    return CaptureStep::Message(
                        crate::l10n::t(crate::l10n::s::UnableToFindAWindowWithSpecifiedWindowTitle)
                            .to_string(),
                    );
                }
            }
        }
        CaptureKind::CustomRegion => {
            let rect = capture.capture_custom_region;
            let metadata = metadata_for(source, Some(rect), Some(DESKTOP_PROCESS));
            take(rect).map(|image| (metadata, image))
        }
        CaptureKind::LastRegion => {
            let last = last_region();
            let rect = match last.kind {
                RegionKind::Default => last.rect,
                RegionKind::Light | RegionKind::Transparent => last.light_rect,
            };
            // On a display that is not there any more it would be a picture of nothing.
            let screens = source.screens();
            let gone = |s: &source::ScreenInfo| !s.bounds.intersect(&rect).has_area();
            if rect.is_empty() || (!screens.is_empty() && screens.iter().all(gone)) {
                // Nothing to repeat yet: the capture it would repeat runs instead.
                return match capture_request(last.kind, settings, source) {
                    Ok(request) => CaptureStep::Region(request),
                    Err(error) => CaptureStep::Nothing(Some(error)),
                };
            }
            take(rect).map(|image| (TaskMetadata::default(), image))
        }
        CaptureKind::Region(region_kind) => {
            return match capture_request(*region_kind, settings, source) {
                Ok(request) => CaptureStep::Region(request),
                Err(error) => CaptureStep::Nothing(Some(error)),
            };
        }
    };
    match result {
        Ok((metadata, (image, rect))) => done(kind, metadata, image, source.scale_for(rect)),
        Err(error) => CaptureStep::Nothing(Some(error)),
    }
}

fn working_area(source: &dyn CaptureSource) -> IRect {
    let screens = source.screens();
    let mut iter = screens.iter().map(|s| s.working_area);
    let Some(first) = iter.next() else {
        return IRect::default();
    };
    iter.fold(first, |acc, r| acc.union(&r))
}

/// `CaptureWindow.Execute`'s picture: alone with its shadow and transparency when the
/// settings ask for that, else the area it covers.
///
/// On Windows the platform always takes the window itself, as upstream's
/// `Screenshot.CaptureWindow` does: it reads the window's rectangle again (a minimised
/// window picked from the menu is restored first, and its old rectangle lies off
/// screen) and honours "capture client area". On macOS a window that is not taken
/// transparently is the area it covers; the system does not tell where a window's title
/// bar ends, so "capture client area" (from a settings file made on Windows) counts for
/// nothing there.
fn capture_window(
    source: &dyn CaptureSource,
    window: &WindowInfo,
    settings: &TaskSettings,
) -> Result<image::RgbaImage, CaptureError> {
    let capture = &settings.capture_settings;
    let client_area = cfg!(windows) && capture.capture_client_area;
    let how = WindowCapture {
        transparent: capture.capture_transparent && !client_area,
        shadow: capture.capture_shadow,
        shadow_offset: capture.capture_shadow_offset.clamp(0, 1000) as i32,
        client_area,
        cursor: capture.show_cursor,
        leave_out: LeaveOut {
            taskbar: capture.capture_auto_hide_taskbar,
            ..without(settings)
        },
    };
    if cfg!(windows) || how.transparent {
        source.capture_window(window, how)
    } else {
        source.capture_rect_without(window.rect, how.cursor, how.leave_out)
    }
}

/// `NativeMethods.SearchWindow`: the exact title first, then a title containing it.
pub fn search_window(source: &dyn CaptureSource, title: &str) -> Option<WindowInfo> {
    let windows = source.windows();
    windows
        .iter()
        .find(|w| w.title == title)
        .or_else(|| {
            let needle = title.to_lowercase();
            windows
                .iter()
                .find(|w| w.title.to_lowercase().contains(&needle))
        })
        .cloned()
}

/// The picture of the area an overlay was closed on, and nothing else: an area chosen
/// for a tool is not remembered (`RegionCaptureTasks` leaves `LastRegionRectangle`
/// alone). [`CaptureError::Nothing`] when no area was chosen.
pub fn region_picture(
    request: &RegionRequest,
    outcome: &RegionOutcome,
    source: &dyn CaptureSource,
) -> Result<image::RgbaImage, CaptureError> {
    let RegionOutcome::Completed {
        image_rect,
        screen_rect,
        ..
    } = outcome
    else {
        return Err(CaptureError::Nothing);
    };
    match &request.image {
        Some(frozen) if request.kind != RegionKind::Transparent => {
            Ok(region::crop(frozen, *image_rect))
        }
        // The transparent capture takes the area after the overlay has gone, and only then is
        // it refused: that was dropped here, and the capture ended without a word.
        _ => source.capture_rect_without(*screen_rect, request.show_cursor, request.leave_out),
    }
}

/// The overlay of a capture closed: the picture, and what later captures remember.
pub fn finish_region(
    request: &RegionRequest,
    outcome: &RegionOutcome,
    source: &dyn CaptureSource,
    modified: bool,
) -> Result<Captured, CaptureError> {
    let RegionOutcome::Completed {
        screen_rect,
        window,
        ..
    } = outcome
    else {
        return Err(CaptureError::Nothing);
    };
    let image = region_picture(request, outcome, source)?;
    let scale = match &request.image {
        Some(_) if request.kind != RegionKind::Transparent => request.scale,
        _ => source.scale_for(*screen_rect),
    };
    let mut last = last_region();
    match request.kind {
        RegionKind::Default => last.rect = *screen_rect,
        RegionKind::Light | RegionKind::Transparent => last.light_rect = *screen_rect,
    }
    last.kind = request.kind;
    set_last_region(last);
    let metadata = with_window(
        TaskMetadata {
            image: Some(Arc::new(image)),
            scale: Some(scale),
            ..TaskMetadata::default()
        },
        window.as_ref(),
    );
    Ok(Captured {
        metadata,
        modified,
        kind: CaptureKind::Region(request.kind),
    })
}

/// `CaptureBase.AfterCapture`: the task settings the captured picture runs with.
pub fn after_capture_settings(captured: &Captured, settings: &TaskSettings) -> TaskSettings {
    let mut settings = settings.clone();
    if settings
        .after_capture_job
        .has(AfterCaptureTasks::AnnotateImage)
        && captured.modified
    {
        settings.after_capture_job = settings
            .after_capture_job
            .remove(AfterCaptureTasks::AnnotateImage);
    }
    let region_like = matches!(
        captured.kind,
        CaptureKind::Region(_) | CaptureKind::LastRegion
    );
    if settings.image_settings.image_effect_only_region_capture && !region_like {
        settings.after_capture_job = settings
            .after_capture_job
            .remove(AfterCaptureTasks::AddImageEffects);
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use source::{FakeSource, ScreenInfo};

    /// Tests that write the process-wide last region take turns.
    static LAST_REGION_TESTS: Mutex<()> = Mutex::new(());

    fn picture(step: CaptureStep) -> Captured {
        match step {
            CaptureStep::Done(captured) => captured,
            CaptureStep::Region(_) => panic!("asked for the overlay"),
            CaptureStep::Message(m) => panic!("message: {m}"),
            CaptureStep::Nothing(e) => panic!("nothing: {e:?}"),
        }
    }

    /// The sample desktop, telling whether each picture was asked with the pointer, and
    /// handing over a picture of the pointer of its own when given one (Windows'
    /// `CursorData`; a Mac has none and takes the pointer with the pixels).
    struct PointerSource {
        desktop: FakeSource,
        pointer: Option<(image::RgbaImage, (i32, i32))>,
        asked: Mutex<Vec<bool>>,
    }

    impl PointerSource {
        fn new(pointer: Option<(image::RgbaImage, (i32, i32))>) -> PointerSource {
            PointerSource {
                desktop: FakeSource::sample(),
                pointer,
                asked: Mutex::new(Vec::new()),
            }
        }

        fn asked(&self) -> Vec<bool> {
            std::mem::take(&mut *self.asked.lock().unwrap())
        }
    }

    impl CaptureSource for PointerSource {
        fn screens(&self) -> Vec<source::ScreenInfo> {
            self.desktop.screens()
        }
        fn cursor_position(&self) -> (i32, i32) {
            self.desktop.cursor_position()
        }
        fn windows(&self) -> Vec<WindowInfo> {
            self.desktop.windows()
        }
        fn active_window(&self) -> Option<WindowInfo> {
            self.desktop.active_window()
        }
        fn capture_rect(
            &self,
            rect: IRect,
            cursor: bool,
        ) -> Result<image::RgbaImage, CaptureError> {
            self.asked.lock().unwrap().push(cursor);
            self.desktop.capture_rect(rect, cursor)
        }
        fn capture_window(
            &self,
            window: &WindowInfo,
            how: WindowCapture,
        ) -> Result<image::RgbaImage, CaptureError> {
            self.desktop.capture_window(window, how)
        }
        fn cursor_image(&self) -> Option<(image::RgbaImage, (i32, i32))> {
            self.pointer.clone()
        }
    }

    fn overlay_request(step: CaptureStep) -> RegionRequest {
        match step {
            CaptureStep::Region(request) => request,
            _ => panic!("no overlay"),
        }
    }

    /// `ShowCursor` puts the pointer into region captures as into every other: upstream
    /// inserts its picture into the overlay's workspace (`InsertWorkspaceImageAnnotation`)
    /// so the result carries it, the light capture freezes the screen with it, and the
    /// transparent one takes the area with it (`GetScreenshot(taskSettings)`).
    #[test]
    fn region_captures_show_the_pointer_when_the_task_does() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let mut settings = TaskSettings::default();
        assert!(settings.capture_settings.show_cursor);
        let source = PointerSource::new(None);
        for kind in [RegionKind::Default, RegionKind::Light] {
            overlay_request(capture(CaptureKind::Region(kind), &settings, &source));
            assert_eq!(source.asked(), [true], "{kind:?}");
        }
        let request = overlay_request(capture(
            CaptureKind::Region(RegionKind::Transparent),
            &settings,
            &source,
        ));
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(10, 10, 40, 30),
            screen_rect: IRect::new(10, 10, 40, 30),
            window: None,
        };
        finish_region(&request, &outcome, &source, false).unwrap();
        assert_eq!(source.asked(), [true]);
        set_last_region(LastRegion::default());

        // Without it, no pointer anywhere.
        settings.capture_settings.show_cursor = false;
        for kind in [RegionKind::Default, RegionKind::Light] {
            overlay_request(capture(CaptureKind::Region(kind), &settings, &source));
            assert_eq!(source.asked(), [false], "{kind:?}");
        }
    }

    /// Not upstream: the area is kept in the settings. One on a display that has gone
    /// since is chosen again instead of giving an empty picture.
    #[test]
    fn the_last_region_is_kept_and_checked() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let last = LastRegion {
            kind: RegionKind::Light,
            rect: IRect::new(-5, 2, 30, 40),
            light_rect: IRect::new(10, 10, 40, 30),
        };
        assert_eq!(LastRegion::from_value(&last.to_value()), Some(last));
        for wrong in ["null", "{}", r#"{"Type":"Other","Region":"1, 2, 3, 4"}"#] {
            let value = serde_json::from_str(wrong).unwrap();
            assert_eq!(LastRegion::from_value(&value), None, "{wrong}");
        }

        let settings = TaskSettings::default();
        let source = PointerSource::new(None);
        set_last_region(last);
        let step = capture(CaptureKind::LastRegion, &settings, &source);
        assert!(matches!(step, CaptureStep::Done(_)));
        set_last_region(LastRegion {
            light_rect: IRect::new(90_000, 10, 40, 30),
            ..last
        });
        let step = capture(CaptureKind::LastRegion, &settings, &source);
        assert_eq!(overlay_request(step).kind, RegionKind::Light);
        set_last_region(LastRegion::default());
    }

    /// Where a window cannot be see-through (Windows), the transparent capture's overlay
    /// was a black screen and the area was chosen blind. It shows the desktop as it was
    /// now, without the pointer, and the area is still taken live, with it.
    #[test]
    fn a_transparent_capture_that_cannot_be_see_through_shows_the_desktop() {
        struct Opaque(PointerSource);
        impl CaptureSource for Opaque {
            fn screens(&self) -> Vec<source::ScreenInfo> {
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
            fn capture_rect(
                &self,
                rect: IRect,
                cursor: bool,
            ) -> Result<image::RgbaImage, CaptureError> {
                self.0.capture_rect(rect, cursor)
            }
            fn capture_window(
                &self,
                window: &WindowInfo,
                how: WindowCapture,
            ) -> Result<image::RgbaImage, CaptureError> {
                self.0.capture_window(window, how)
            }
            fn cursor_image(&self) -> Option<(image::RgbaImage, (i32, i32))> {
                self.0.cursor_image()
            }
            fn see_through_overlay(&self) -> bool {
                false
            }
        }
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let settings = TaskSettings::default();
        let kind = CaptureKind::Region(RegionKind::Transparent);
        let source = Opaque(PointerSource::new(None));
        let request = overlay_request(capture(kind.clone(), &settings, &source));
        assert!(request.image.is_some());
        assert_eq!(source.0.asked(), [false], "to aim by, without the pointer");
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(10, 10, 40, 30),
            screen_rect: IRect::new(10, 10, 40, 30),
            window: None,
        };
        finish_region(&request, &outcome, &source, false).unwrap();
        assert_eq!(source.0.asked(), [true], "taken live, not cut out");
        set_last_region(LastRegion::default());

        // A see-through overlay needs no picture, as before.
        let source = PointerSource::new(None);
        let request = overlay_request(capture(kind, &settings, &source));
        assert!(request.image.is_none());
        assert!(source.asked().is_empty());
    }

    /// Where the platform hands over the pointer's own picture, it is drawn into the
    /// frozen desktop where it stood, and so lands in the captured picture.
    #[test]
    fn the_pointers_own_picture_goes_into_the_frozen_desktop() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let red = image::Rgba([255, 0, 0, 255]);
        let pointer = image::RgbaImage::from_pixel(4, 4, red);
        let source = PointerSource::new(Some((pointer, (300, 200))));
        let request = overlay_request(capture(
            CaptureKind::Region(RegionKind::Default),
            &TaskSettings::default(),
            &source,
        ));
        assert_eq!(
            source.asked(),
            [false],
            "the pixels without the system's pointer"
        );
        let frozen = request.image.clone().unwrap();
        assert_eq!(*frozen.get_pixel(301, 201), red);
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(290, 190, 20, 20),
            screen_rect: IRect::new(290, 190, 20, 20),
            window: None,
        };
        let captured = finish_region(&request, &outcome, &source, false).unwrap();
        assert_eq!(*captured.metadata.image.unwrap().get_pixel(11, 11), red);
        set_last_region(LastRegion::default());
    }

    /// A region chosen for something else (a tool's picture, a recording's area, the
    /// scrolling capture's) is the bare screen, as `RegionCaptureTasks` takes it with a
    /// `new Screenshot()`.
    #[test]
    fn a_region_asked_for_by_a_tool_has_no_pointer() {
        let red = image::Rgba([255, 0, 0, 255]);
        let pointer = image::RgbaImage::from_pixel(4, 4, red);
        let source = PointerSource::new(Some((pointer, (300, 200))));
        let request =
            region_request(RegionKind::Default, &TaskSettings::default(), &source).unwrap();
        assert_eq!(source.asked(), [false]);
        assert_ne!(*request.image.unwrap().get_pixel(301, 201), red);
    }

    #[test]
    fn every_simple_kind_takes_its_area() {
        let source = FakeSource::sample();
        let settings = TaskSettings::default();
        let full = picture(capture(CaptureKind::Fullscreen, &settings, &source));
        assert_eq!(full.metadata.image.unwrap().dimensions(), (2720, 900));
        source.set_cursor(1500, 300);
        let monitor = picture(capture(CaptureKind::ActiveMonitor, &settings, &source));
        assert_eq!(monitor.metadata.image.unwrap().dimensions(), (1280, 720));
        let second = picture(capture(
            CaptureKind::Monitor(IRect::new(0, 0, 1440, 900)),
            &settings,
            &source,
        ));
        assert_eq!(second.metadata.image.unwrap().dimensions(), (1440, 900));
        let window = picture(capture(CaptureKind::ActiveWindow, &settings, &source));
        assert_eq!(window.metadata.window_title.as_deref(), Some("Notes"));
        assert_eq!(window.metadata.process_name.as_deref(), Some("Notes"));
        assert_eq!(window.metadata.image.unwrap().dimensions(), (640, 420));
    }

    /// A picture of the screen knows how many of its pixels made a point there: pinned, or
    /// shown anywhere else at its size, it needs that.
    #[test]
    fn a_capture_knows_the_scale_it_was_taken_at() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let screen = |id, x, scale| ScreenInfo {
            id,
            bounds: IRect::new(x, 0, 100, 100),
            working_area: IRect::new(x, 0, 100, 100),
            scale,
            primary: id == 1,
            name: String::new(),
            pixel_size: None,
        };
        let window = WindowInfo {
            id: 1,
            title: "Notes".into(),
            process_name: "Notes".into(),
            pid: 1,
            rect: IRect::new(110, 10, 50, 40),
            on_screen: true,
        };
        let source = FakeSource::new(
            image::RgbaImage::new(400, 200),
            2.0,
            vec![screen(1, 0, 2.0), screen(2, 100, 1.0)],
            vec![window.clone()],
        );
        let settings = TaskSettings::default();
        for (kind, scale) in [
            (CaptureKind::Fullscreen, 2.0),
            (CaptureKind::Monitor(IRect::new(0, 0, 100, 100)), 2.0),
            (CaptureKind::Monitor(IRect::new(100, 0, 100, 100)), 1.0),
            (CaptureKind::Window(window), 1.0),
        ] {
            let captured = picture(capture(kind.clone(), &settings, &source));
            assert_eq!(captured.metadata.scale, Some(scale), "{kind:?}");
        }
        // Cut out of one picture of both displays, taken at the higher scale.
        let region = CaptureKind::Region(RegionKind::Default);
        let request = overlay_request(capture(region, &settings, &source));
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(220, 20, 40, 30),
            screen_rect: IRect::new(110, 10, 20, 15),
            window: None,
        };
        let captured = finish_region(&request, &outcome, &source, false).unwrap();
        assert_eq!(captured.metadata.scale, Some(2.0));
        set_last_region(LastRegion::default());
    }

    #[test]
    fn windows_are_taken_by_themselves_on_windows_only_when_transparent_on_macos() {
        let source = FakeSource::sample();
        let mut settings = TaskSettings::default();
        settings.capture_settings.capture_transparent = false;
        settings.capture_settings.capture_client_area = true;
        picture(capture(CaptureKind::ActiveWindow, &settings, &source));
        let taken = source.windows_taken.lock().unwrap().clone();
        if cfg!(windows) {
            // The platform reads the rectangle again and keeps to the client area.
            assert_eq!(taken.len(), 1);
            assert_eq!(taken[0].0, "Notes");
            assert!(taken[0].1.client_area && !taken[0].1.transparent);
        } else {
            assert!(taken.is_empty(), "the area it covers: {taken:?}");
        }
        settings.capture_settings.capture_client_area = false;
        settings.capture_settings.capture_transparent = true;
        picture(capture(CaptureKind::ActiveWindow, &settings, &source));
        let taken = source.windows_taken.lock().unwrap().clone();
        let last = taken.last().unwrap();
        assert!(last.1.transparent && !last.1.client_area);
    }

    /// "Hide the desktop's icons" and "hide the task bar" were stored and nothing read
    /// them. The icons go from every capture, the task bar from those of a window, and
    /// choosing an area for a tool leaves the desktop alone (`RegionCaptureTasks`).
    #[test]
    fn pictures_are_taken_without_what_the_settings_leave_out() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let source = FakeSource::sample();
        let left_out = || std::mem::take(&mut *source.left_out.lock().unwrap());
        let mut settings = TaskSettings::default();
        let window = CaptureKind::Window(source.windows()[1].clone());
        let region = CaptureKind::Region(RegionKind::Default);
        for kind in [CaptureKind::Fullscreen, region.clone(), window.clone()] {
            capture(kind, &settings, &source);
        }
        assert!(left_out().iter().all(|l| *l == LeaveOut::default()));

        settings.capture_settings.capture_auto_hide_desktop_icons = true;
        settings.capture_settings.capture_auto_hide_taskbar = true;
        let icons = LeaveOut {
            icons: true,
            ..LeaveOut::default()
        };
        let both = LeaveOut {
            icons: true,
            taskbar: true,
            ..LeaveOut::default()
        };
        capture(CaptureKind::Fullscreen, &settings, &source);
        overlay_request(capture(region, &settings, &source));
        assert_eq!(left_out(), [icons, icons]);
        capture(window, &settings, &source);
        if cfg!(windows) {
            let taken = source.windows_taken.lock().unwrap();
            assert_eq!(taken.last().unwrap().1.leave_out, both);
        } else {
            assert_eq!(left_out(), [both]);
        }
        region_request(RegionKind::Default, &settings, &source).unwrap();
        assert_eq!(left_out(), [LeaveOut::default()]);

        // The transparent capture takes its area when the overlay has gone.
        let transparent = CaptureKind::Region(RegionKind::Transparent);
        let request = overlay_request(capture(transparent, &settings, &source));
        assert_eq!(left_out(), []);
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(10, 10, 40, 30),
            screen_rect: IRect::new(10, 10, 40, 30),
            window: None,
        };
        region_picture(&request, &outcome, &source).unwrap();
        assert_eq!(left_out(), [icons]);
    }

    #[test]
    fn custom_region_and_window_come_from_the_settings() {
        let source = FakeSource::sample();
        let mut settings = TaskSettings::default();
        settings.capture_settings.capture_custom_region = IRect::new(10, 20, 30, 40);
        let custom = picture(capture(CaptureKind::CustomRegion, &settings, &source));
        assert_eq!(custom.metadata.image.unwrap().dimensions(), (30, 40));
        settings.capture_settings.capture_custom_window = "termin".into();
        let window = picture(capture(CaptureKind::CustomWindow, &settings, &source));
        assert_eq!(window.metadata.window_title.as_deref(), Some("Terminal"));
        settings.capture_settings.capture_custom_window = "Nope".into();
        assert!(matches!(
            capture(CaptureKind::CustomWindow, &settings, &source),
            CaptureStep::Message(_)
        ));
    }

    #[test]
    fn last_region_asks_first_then_repeats() {
        let _turn = LAST_REGION_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        set_last_region(LastRegion::default());
        let source = FakeSource::sample();
        let settings = TaskSettings::default();
        let CaptureStep::Region(request) = capture(CaptureKind::LastRegion, &settings, &source)
        else {
            panic!("no overlay");
        };
        assert_eq!(request.kind, RegionKind::Default);
        assert_eq!(request.windows.len(), 3);
        let outcome = RegionOutcome::Completed {
            image_rect: IRect::new(100, 100, 50, 50),
            screen_rect: IRect::new(100, 100, 50, 50),
            window: None,
        };
        let captured = finish_region(&request, &outcome, &source, false).unwrap();
        assert_eq!(captured.metadata.image.unwrap().dimensions(), (50, 50));
        assert_eq!(last_region().rect, IRect::new(100, 100, 50, 50));
        let again = picture(capture(CaptureKind::LastRegion, &settings, &source));
        assert_eq!(again.metadata.image.unwrap().dimensions(), (50, 50));
        set_last_region(LastRegion::default());
    }

    #[test]
    fn annotation_is_dropped_after_an_annotated_capture() {
        let mut settings = TaskSettings::default();
        settings.after_capture_job = settings
            .after_capture_job
            .with(AfterCaptureTasks::AnnotateImage)
            .with(AfterCaptureTasks::AddImageEffects);
        settings.image_settings.image_effect_only_region_capture = true;
        let captured = Captured {
            metadata: TaskMetadata::default(),
            modified: true,
            kind: CaptureKind::Fullscreen,
        };
        let after = after_capture_settings(&captured, &settings);
        assert!(
            !after
                .after_capture_job
                .has(AfterCaptureTasks::AnnotateImage)
        );
        assert!(
            !after
                .after_capture_job
                .has(AfterCaptureTasks::AddImageEffects)
        );
        assert!(
            after
                .after_capture_job
                .has(AfterCaptureTasks::UploadImageToHost)
        );
    }
}

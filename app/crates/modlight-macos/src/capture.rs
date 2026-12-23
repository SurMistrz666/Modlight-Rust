//! Pictures of the screen on a Mac (the counterpart of upstream's GDI/DXGI `Screenshot`):
//! displays and the pointer from CoreGraphics, the window list from `CGWindowList`,
//! pixels from ScreenCaptureKit, and a ScreenCaptureKit stream for the recorder.
//!
//! Taking pixels needs the Screen Recording permission: the first capture makes macOS ask
//! (the prompt names the app). Nothing here is ever called by QA or automated runs; they
//! use `modlight_core::capture::source::FakeSource`.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use image::RgbaImage;
use modlight_core::capture::geometry::IRect;
use modlight_core::capture::source::{
    CaptureError, CaptureSource, LeaveOut, ScreenInfo, WindowCapture, WindowInfo,
};
use modlight_core::recording::args::FrameFormat;
use modlight_core::recording::session::FrameSource;

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2::runtime::ProtocolObject;
#[cfg(target_os = "macos")]
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
#[cfg(target_os = "macos")]
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
#[cfg(target_os = "macos")]
use objc2_core_graphics::CGImage;
#[cfg(target_os = "macos")]
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString,
};
#[cfg(target_os = "macos")]
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCScreenshotManager, SCShareableContent, SCStream,
    SCStreamConfiguration, SCStreamOutput, SCStreamOutputType, SCWindow,
};

/// How long a ScreenCaptureKit call may take before the capture gives up.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The names the app uses on every system (`platform::capture::ScreenSource`).
pub type ScreenSource = MacSource;
pub type ScreenFrames = MacFrames;

/// The Mac's screen, as the capture code sees it.
#[derive(Default)]
pub struct MacSource {
    /// The visible frame of each display (`WorkingArea`), read on the main thread.
    working_areas: Mutex<HashMap<u32, IRect>>,
    names: Mutex<HashMap<u32, String>>,
}

impl MacSource {
    pub fn new() -> Arc<MacSource> {
        let source = Arc::new(MacSource::default());
        source.refresh_on_main_thread();
        source
    }

    /// Read what only the main thread may ask AppKit for (the visible frames and the
    /// displays' names). Called when a capture starts.
    pub fn refresh_on_main_thread(&self) {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSScreen;
            use objc2_foundation::MainThreadMarker;
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            // Cocoa's y is turned around by the primary display's height
            // (`crate::windows::visible_in_desktop`), not by `mainScreen`'s: that is the
            // screen with the key window, and any display of another height put every
            // working area off by the difference.
            let (screens, _) = crate::windows::cocoa_screens(mtm);
            let frames: Vec<crate::windows::CocoaScreen> =
                screens.iter().map(|(_, s)| *s).collect();
            let mut areas = self.working_areas.lock().unwrap();
            for (index, (id, _)) in screens.iter().enumerate() {
                if *id == 0 {
                    continue;
                }
                if let Some((x, y, w, h)) = crate::windows::visible_in_desktop(&frames, index) {
                    areas.insert(
                        *id,
                        IRect::new(
                            x.round() as i32,
                            y.round() as i32,
                            w.round() as i32,
                            h.round() as i32,
                        ),
                    );
                }
            }
            let mut names = self.names.lock().unwrap();
            for screen in NSScreen::screens(mtm).iter() {
                let description = screen.deviceDescription();
                let key = NSString::from_str("NSScreenNumber");
                let Some(number) = description.objectForKey(&key) else {
                    continue;
                };
                let Ok(number) = number.downcast::<NSNumber>() else {
                    continue;
                };
                names.insert(
                    number.unsignedIntValue(),
                    screen.localizedName().to_string(),
                );
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn displays() -> Vec<(u32, IRect, f64, bool)> {
    use objc2_core_graphics::{
        CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGGetActiveDisplayList,
        CGMainDisplayID,
    };
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    // SAFETY: the buffer holds 16 ids and the count is written back.
    let error = unsafe { CGGetActiveDisplayList(16, ids.as_mut_ptr(), &mut count) };
    if error.0 != 0 {
        return Vec::new();
    }
    let main = CGMainDisplayID();
    ids[..count as usize]
        .iter()
        .map(|&id| {
            let b = CGDisplayBounds(id);
            let rect = IRect::new(
                b.origin.x.round() as i32,
                b.origin.y.round() as i32,
                b.size.width.round() as i32,
                b.size.height.round() as i32,
            );
            let mode = CGDisplayCopyDisplayMode(id);
            let scale = mode
                .as_deref()
                .map(|m| {
                    let points = CGDisplayMode::width(Some(m)).max(1) as f64;
                    CGDisplayMode::pixel_width(Some(m)) as f64 / points
                })
                .filter(|s| s.is_finite() && *s > 0.0)
                .unwrap_or(1.0);
            (id, rect, scale, id == main)
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn displays() -> Vec<(u32, IRect, f64, bool)> {
    Vec::new()
}

/// A CoreFoundation number in a window description.
#[cfg(target_os = "macos")]
fn number(dict: &NSDictionary<NSString, objc2::runtime::AnyObject>, key: &str) -> Option<f64> {
    let value = dict.objectForKey(&NSString::from_str(key))?;
    value.downcast::<NSNumber>().ok().map(|n| n.doubleValue())
}

#[cfg(target_os = "macos")]
fn text(dict: &NSDictionary<NSString, objc2::runtime::AnyObject>, key: &str) -> String {
    dict.objectForKey(&NSString::from_str(key))
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Every normal window on screen, front to back (`WindowsList.GetVisibleWindowsList`).
#[cfg(target_os = "macos")]
fn window_list() -> Vec<(WindowInfo, i64)> {
    use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID};
    let Some(array) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return Vec::new();
    };
    // SAFETY: CFArray of CFDictionary is toll-free bridged to NSArray of NSDictionary.
    let array: &NSArray<NSDictionary<NSString, objc2::runtime::AnyObject>> = unsafe {
        &*(CFRetained::as_ptr(&array).as_ptr()
            as *const NSArray<NSDictionary<NSString, objc2::runtime::AnyObject>>)
    };
    let own = std::process::id() as i32;
    let mut windows = Vec::new();
    for dict in array.iter() {
        let layer = number(&dict, "kCGWindowLayer").unwrap_or(0.0) as i64;
        let pid = number(&dict, "kCGWindowOwnerPID").unwrap_or(0.0) as i32;
        if pid == own {
            continue;
        }
        let Some(bounds) = dict
            .objectForKey(&NSString::from_str("kCGWindowBounds"))
            .and_then(|b| b.downcast::<NSDictionary>().ok())
        else {
            continue;
        };
        // SAFETY: the bounds dictionary holds NSString keys and NSNumber values.
        let bounds: Retained<NSDictionary<NSString, objc2::runtime::AnyObject>> =
            unsafe { Retained::cast_unchecked(bounds) };
        let rect = IRect::new(
            number(&bounds, "X").unwrap_or(0.0).round() as i32,
            number(&bounds, "Y").unwrap_or(0.0).round() as i32,
            number(&bounds, "Width").unwrap_or(0.0).round() as i32,
            number(&bounds, "Height").unwrap_or(0.0).round() as i32,
        );
        if rect.width < 2 || rect.height < 2 {
            continue;
        }
        windows.push((
            WindowInfo {
                id: number(&dict, "kCGWindowNumber").unwrap_or(0.0) as u32,
                title: text(&dict, "kCGWindowName"),
                process_name: text(&dict, "kCGWindowOwnerName"),
                pid,
                rect,
                on_screen: true,
            },
            layer,
        ));
    }
    windows
}

#[cfg(not(target_os = "macos"))]
fn window_list() -> Vec<(WindowInfo, i64)> {
    Vec::new()
}

/// Wait for a ScreenCaptureKit completion handler.
fn wait<T>(rx: mpsc::Receiver<T>) -> Option<T> {
    rx.recv_timeout(TIMEOUT).ok()
}

#[cfg(target_os = "macos")]
fn shareable_content() -> Result<Retained<SCShareableContent>, CaptureError> {
    let (tx, rx) = mpsc::channel();
    let block = block2::RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = if content.is_null() {
                Err(error_of(error))
            } else {
                // SAFETY: a non-null content object handed to the handler; retain it.
                Ok(unsafe { Retained::retain(content) }.unwrap())
            };
            let _ = tx.send(result);
        },
    );
    // SAFETY: the block outlives the call; the handler sends one result.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    wait(rx).unwrap_or(Err(CaptureError::Failed(
        "ScreenCaptureKit did not answer".into(),
    )))
}

#[cfg(target_os = "macos")]
fn error_of(error: *mut NSError) -> CaptureError {
    if error.is_null() {
        return CaptureError::Failed("unknown error".into());
    }
    // SAFETY: a non-null error handed to the handler.
    let error = unsafe { &*error };
    // SCStreamErrorUserDeclined is -3801.
    if error.code() == -3801 {
        CaptureError::NotPermitted
    } else {
        CaptureError::Failed(error.localizedDescription().to_string())
    }
}

/// Ask for the colours as sRGB numbers, which is what a PNG without a profile, the
/// clipboard, a web page and ffmpeg take them for. Left to itself ScreenCaptureKit gives the
/// display's own numbers, and every newer Mac has a display wider than sRGB: #FF0000 on
/// the screen was #EE3C1B in the picture and in the screen colour picker.
#[cfg(target_os = "macos")]
fn in_srgb(config: &SCStreamConfiguration) {
    // SAFETY: a plain setter; the name is a constant that is never freed.
    unsafe { config.setColorSpaceName(objc2_core_graphics::kCGColorSpaceSRGB) };
}

#[cfg(target_os = "macos")]
fn capture_image(
    filter: &SCContentFilter,
    config: &SCStreamConfiguration,
) -> Result<RgbaImage, CaptureError> {
    let (tx, rx) = mpsc::channel();
    let block = block2::RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let result = if image.is_null() {
            Err(error_of(error))
        } else {
            // SAFETY: a valid CGImage for the duration of the handler.
            to_rgba(unsafe { &*image })
        };
        let _ = tx.send(result);
    });
    // SAFETY: filter and configuration are valid; the handler sends one result.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            filter,
            config,
            Some(&block),
        )
    };
    wait(rx).unwrap_or(Err(CaptureError::Failed(
        "ScreenCaptureKit did not answer".into(),
    )))
}

/// A line of BGRA as RGBA, when every pixel of it is opaque; otherwise false, and
/// `target` is to be written again.
fn opaque_bgra_to_rgba(line: &[u8], target: &mut [u8], has_alpha: bool) -> bool {
    let mut alpha = 255;
    let (to, from) = (target.as_chunks_mut::<4>().0, line.as_chunks::<4>().0);
    for (to, from) in to.iter_mut().zip(from) {
        alpha &= from[3];
        *to = [from[2], from[1], from[0], 255];
    }
    alpha == 255 || !has_alpha
}

/// `image` drawn in sRGB, when its colours are the numbers of another space; `None` when
/// they are sRGB already (what [`in_srgb`] asks for) or do not say what they are.
#[cfg(target_os = "macos")]
fn drawn_in_srgb(image: &CGImage) -> Option<objc2_core_foundation::CFRetained<CGImage>> {
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext,
        CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
    };
    let space = CGImage::color_space(Some(image))?;
    // SAFETY: a constant of the system's.
    let srgb = unsafe { kCGColorSpaceSRGB };
    if CGColorSpace::name(Some(&space)).is_some_and(|name| *name == *srgb) {
        return None;
    }
    let srgb = CGColorSpace::with_name(Some(srgb))?;
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    let layout = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: the context allocates its own memory for the size and layout given.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            width,
            height,
            8,
            0,
            Some(&srgb),
            layout,
        )
    }?;
    let whole = cg_rect(0.0, 0.0, width as f64, height as f64);
    CGContext::draw_image(Some(&context), whole, Some(image));
    CGBitmapContextCreateImage(Some(&context))
}

/// A CGImage's pixels as straight RGBA, sRGB. ScreenCaptureKit's SDR pictures are 32-bit
/// BGRA (premultiplied alpha first, little endian); other 32-bit layouts are read too.
#[cfg(target_os = "macos")]
fn to_rgba(image: &CGImage) -> Result<RgbaImage, CaptureError> {
    let drawn = drawn_in_srgb(image);
    let image = drawn.as_deref().unwrap_or(image);
    use objc2_core_graphics::{CGBitmapInfo, CGDataProvider, CGImageAlphaInfo};
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    let bpp = CGImage::bits_per_pixel(Some(image));
    let row = CGImage::bytes_per_row(Some(image));
    if bpp != 32 || width == 0 || height == 0 {
        return Err(CaptureError::Failed(format!(
            "unsupported picture: {bpp} bits per pixel"
        )));
    }
    let info = CGImage::bitmap_info(Some(image));
    let alpha = CGImage::alpha_info(Some(image));
    let provider = CGImage::data_provider(Some(image)).ok_or(CaptureError::Nothing)?;
    let data = CGDataProvider::data(Some(&provider)).ok_or(CaptureError::Nothing)?;
    // SAFETY: `data` is ours and nothing changes it while the pixels are read.
    let bytes = unsafe { data.as_bytes_unchecked() };
    let little = (info.0 & CGBitmapInfo::ByteOrderInfoMask.0)
        == objc2_core_graphics::CGImageByteOrderInfo::Order32Little.0;
    let alpha_first = matches!(
        alpha,
        CGImageAlphaInfo::PremultipliedFirst
            | CGImageAlphaInfo::First
            | CGImageAlphaInfo::NoneSkipFirst
    );
    let premultiplied = matches!(
        alpha,
        CGImageAlphaInfo::PremultipliedFirst | CGImageAlphaInfo::PremultipliedLast
    );
    let has_alpha = !matches!(
        alpha,
        CGImageAlphaInfo::NoneSkipFirst | CGImageAlphaInfo::NoneSkipLast | CGImageAlphaInfo::None
    );
    let mut out = RgbaImage::new(width as u32, height as u32);
    for y in 0..height {
        let line = &bytes[y * row..(y * row + width * 4).min(bytes.len())];
        // What ScreenCaptureKit gives, and a screen has no see-through pixels.
        if little && alpha_first && line.len() == width * 4 {
            let target = &mut out.as_mut()[y * width * 4..][..width * 4];
            if opaque_bgra_to_rgba(line, target, has_alpha) {
                continue;
            }
        }
        for x in 0..width.min(line.len() / 4) {
            let p = &line[x * 4..x * 4 + 4];
            // Memory order to A, R, G, B.
            let (a, r, g, b) = match (little, alpha_first) {
                (true, true) => (p[3], p[2], p[1], p[0]),
                (true, false) => (p[0], p[3], p[2], p[1]),
                (false, true) => (p[0], p[1], p[2], p[3]),
                (false, false) => (p[3], p[0], p[1], p[2]),
            };
            let a = if has_alpha { a } else { 255 };
            let un = |c: u8| -> u8 {
                if premultiplied && a > 0 && a < 255 {
                    ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
                } else {
                    c
                }
            };
            out.put_pixel(x as u32, y as u32, image::Rgba([un(r), un(g), un(b), a]));
        }
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
fn cg_rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(w, h))
}

#[cfg(target_os = "macos")]
fn display_for(content: &SCShareableContent, id: u32) -> Option<Retained<SCDisplay>> {
    // SAFETY: plain property reads.
    unsafe { content.displays() }
        .iter()
        .find(|d| unsafe { d.displayID() } == id)
}

/// Whether a window is one that `leave_out` names: Finder draws the desktop's icons in a
/// window of its own on each display, at the level made for them, and so does the Dock.
#[cfg(target_os = "macos")]
fn is_left_out(leave_out: LeaveOut, layer: i64, app: &str) -> bool {
    use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
    let level = |key| CGWindowLevelForKey(key) as i64;
    (leave_out.icons
        && app == "com.apple.finder"
        && layer == level(CGWindowLevelKey::DesktopIconWindowLevelKey))
        || (leave_out.taskbar
            && app == "com.apple.dock"
            && layer == level(CGWindowLevelKey::DockWindowLevelKey))
}

/// The windows a picture is taken without. Nothing is hidden on the screen for it, which
/// is what upstream has to do on Windows: ScreenCaptureKit leaves them out.
#[cfg(target_os = "macos")]
fn left_out(content: &SCShareableContent, leave_out: LeaveOut) -> Retained<NSArray<SCWindow>> {
    if leave_out == LeaveOut::default() {
        return NSArray::new();
    }
    // SAFETY: plain property reads.
    let windows: Vec<Retained<SCWindow>> = unsafe { content.windows() }
        .iter()
        .filter(|window| {
            let layer = unsafe { window.windowLayer() } as i64;
            let Some(app) = (unsafe { window.owningApplication() }) else {
                return false;
            };
            let own = unsafe { app.processID() } as u32 == std::process::id();
            let app = unsafe { app.bundleIdentifier() }.to_string();
            // The app's ordinary windows stay: they can be what is captured.
            (leave_out.own_floating && own && layer > 0) || is_left_out(leave_out, layer, &app)
        })
        .collect();
    NSArray::from_retained_slice(&windows)
}

impl MacSource {
    /// One display's part of a desktop rectangle, at `scale` pixels per point.
    #[cfg(target_os = "macos")]
    #[allow(clippy::too_many_arguments)]
    fn capture_display_part(
        &self,
        content: &SCShareableContent,
        id: u32,
        display_bounds: IRect,
        part: IRect,
        scale: f64,
        cursor: bool,
        without: &NSArray<SCWindow>,
    ) -> Result<RgbaImage, CaptureError> {
        let display = display_for(content, id).ok_or(CaptureError::Nothing)?;
        // SAFETY: a valid display and windows of the same content.
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                without,
            )
        };
        // SAFETY: plain setters on a fresh configuration.
        let config = unsafe { SCStreamConfiguration::new() };
        let width = (part.width as f64 * scale).round().max(1.0) as usize;
        let height = (part.height as f64 * scale).round().max(1.0) as usize;
        in_srgb(&config);
        unsafe {
            config.setWidth(width);
            config.setHeight(height);
            config.setSourceRect(cg_rect(
                (part.x - display_bounds.x) as f64,
                (part.y - display_bounds.y) as f64,
                part.width as f64,
                part.height as f64,
            ));
            config.setShowsCursor(cursor);
            config.setScalesToFit(false);
            config.setPixelFormat(objc2_core_video::kCVPixelFormatType_32BGRA);
        }
        capture_image(&filter, &config)
    }
}

impl CaptureSource for MacSource {
    fn screens(&self) -> Vec<ScreenInfo> {
        let areas = self.working_areas.lock().unwrap().clone();
        let names = self.names.lock().unwrap().clone();
        displays()
            .into_iter()
            .map(|(id, bounds, scale, primary)| ScreenInfo {
                id,
                bounds,
                working_area: areas.get(&id).copied().unwrap_or(bounds),
                scale,
                primary,
                name: names.get(&id).cloned().unwrap_or_default(),
                // A Mac's menus give sizes in points, as the system's own settings do.
                pixel_size: None,
            })
            .collect()
    }

    fn cursor_position(&self) -> (i32, i32) {
        #[cfg(target_os = "macos")]
        {
            use objc2_core_graphics::CGEvent;
            let event = CGEvent::new(None);
            let point = CGEvent::location(event.as_deref());
            (point.x.round() as i32, point.y.round() as i32)
        }
        #[cfg(not(target_os = "macos"))]
        (0, 0)
    }

    fn windows(&self) -> Vec<WindowInfo> {
        window_list()
            .into_iter()
            .filter(|(_, layer)| *layer == 0)
            .map(|(w, _)| w)
            .collect()
    }

    fn active_window(&self) -> Option<WindowInfo> {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSWorkspace;
            let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
            let pid = app.processIdentifier();
            self.windows().into_iter().find(|w| w.pid == pid)
        }
        #[cfg(not(target_os = "macos"))]
        None
    }

    fn capture_rect(&self, rect: IRect, cursor: bool) -> Result<RgbaImage, CaptureError> {
        self.capture_rect_without(rect, cursor, LeaveOut::default())
    }

    fn capture_rect_without(
        &self,
        rect: IRect,
        cursor: bool,
        leave_out: LeaveOut,
    ) -> Result<RgbaImage, CaptureError> {
        #[cfg(target_os = "macos")]
        {
            let rect = rect.intersect(&self.screen_bounds());
            if !rect.has_area() {
                return Err(CaptureError::Nothing);
            }
            let scale = self.scale_for(rect);
            let content = shareable_content()?;
            let without = left_out(&content, leave_out);
            let mut out = RgbaImage::new(
                (rect.width as f64 * scale).round() as u32,
                (rect.height as f64 * scale).round() as u32,
            );
            for (id, bounds, display_scale, _) in displays() {
                let part = bounds.intersect(&rect);
                if !part.has_area() {
                    continue;
                }
                let mut picture = self.capture_display_part(
                    &content,
                    id,
                    bounds,
                    part,
                    display_scale,
                    cursor,
                    &without,
                )?;
                let (w, h) = (
                    (part.width as f64 * scale).round() as u32,
                    (part.height as f64 * scale).round() as u32,
                );
                if picture.dimensions() != (w, h) {
                    picture = image::imageops::resize(
                        &picture,
                        w,
                        h,
                        image::imageops::FilterType::Triangle,
                    );
                }
                let x = ((part.x - rect.x) as f64 * scale).round() as i64;
                let y = ((part.y - rect.y) as f64 * scale).round() as i64;
                if (x, y) == (0, 0) && picture.dimensions() == out.dimensions() {
                    // One display holds it all.
                    out = picture;
                    continue;
                }
                image::imageops::replace(&mut out, &picture, x, y);
            }
            Ok(out)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (rect, cursor, leave_out);
            Err(CaptureError::NotPermitted)
        }
    }

    fn capture_window(
        &self,
        window: &WindowInfo,
        how: WindowCapture,
    ) -> Result<RgbaImage, CaptureError> {
        #[cfg(target_os = "macos")]
        {
            let content = shareable_content()?;
            // SAFETY: plain property reads.
            let sc_window = unsafe { content.windows() }
                .iter()
                .find(|w| unsafe { w.windowID() } == window.id)
                .ok_or(CaptureError::Nothing)?;
            // SAFETY: a valid window.
            let filter = unsafe {
                SCContentFilter::initWithDesktopIndependentWindow(
                    SCContentFilter::alloc(),
                    &sc_window,
                )
            };
            // SAFETY: plain reads and setters.
            let (rect, scale) = unsafe { (filter.contentRect(), filter.pointPixelScale() as f64) };
            let config = unsafe { SCStreamConfiguration::new() };
            in_srgb(&config);
            unsafe {
                config.setWidth((rect.size.width * scale).round().max(1.0) as usize);
                config.setHeight((rect.size.height * scale).round().max(1.0) as usize);
                config.setShowsCursor(how.cursor);
                config.setIgnoreShadowsSingleWindow(!how.shadow);
                config.setShouldBeOpaque(!how.transparent);
                config.setPixelFormat(objc2_core_video::kCVPixelFormatType_32BGRA);
            }
            capture_image(&filter, &config)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (window, how);
            Err(CaptureError::NotPermitted)
        }
    }

    fn activate_window(&self, window: &WindowInfo) {
        // Raising one particular window needs the Accessibility permission; the app is
        // brought forward instead, which raises its windows.
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
            if let Some(app) =
                NSRunningApplication::runningApplicationWithProcessIdentifier(window.pid)
            {
                app.activateWithOptions(NSApplicationActivationOptions::empty());
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = window;
    }
}

// ---------------------------------------------------------------- the recorder's frames

#[cfg(target_os = "macos")]
struct OutputIvars {
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    size: (u32, u32),
    format: FrameFormat,
    /// The frame before the last one, written over once the recorder has let go of it.
    spare: Mutex<Option<Arc<Vec<u8>>>>,
}

#[cfg(target_os = "macos")]
define_class!(
    // SAFETY: NSObject has no subclassing requirements; the ivars are Send + Sync.
    #[unsafe(super(NSObject))]
    #[name = "ModlightStreamOutput"]
    #[ivars = OutputIvars]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn did_output(
            &self,
            _stream: &SCStream,
            sample: &objc2_core_media::CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            // SAFETY: a valid sample buffer for the duration of the call.
            let Some(buffer) = (unsafe { sample.image_buffer() }) else {
                return;
            };
            let ivars = self.ivars();
            let spare = ivars.spare.lock().unwrap().take();
            let room = spare
                .and_then(|frame| Arc::try_unwrap(frame).ok())
                .unwrap_or_default();
            if let Some(frame) = copy_frame(&buffer, ivars.size, ivars.format, room) {
                let before = ivars.latest.lock().unwrap().replace(Arc::new(frame));
                *ivars.spare.lock().unwrap() = before;
            }
        }
    }
);

#[cfg(target_os = "macos")]
impl StreamOutput {
    fn new(
        latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
        size: (u32, u32),
        format: FrameFormat,
    ) -> Retained<StreamOutput> {
        let this = StreamOutput::alloc().set_ivars(OutputIvars {
            latest,
            size,
            format,
            spare: Mutex::new(None),
        });
        // SAFETY: NSObject's init on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The pixels of a frame, tightly packed and of the expected size, in `room` (tens of
/// megabytes for a large screen, thirty times a second: not a new buffer each time).
#[cfg(target_os = "macos")]
fn copy_frame(
    buffer: &objc2_core_video::CVImageBuffer,
    size: (u32, u32),
    format: FrameFormat,
    room: Vec<u8>,
) -> Option<Vec<u8>> {
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBaseAddressOfPlane,
        CVPixelBufferGetBytesPerRow, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
        CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress,
        CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    let (w, h) = (size.0 as usize, size.1 as usize);
    // SAFETY: the buffer is locked for reading while its bytes are copied.
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0 {
            return None;
        }
        // Where each part of the frame begins, how far apart its lines are, how long the
        // wanted piece of a line is and how many there are.
        let parts = match format {
            FrameFormat::Bgra => vec![(
                CVPixelBufferGetBaseAddress(buffer) as *const u8,
                CVPixelBufferGetBytesPerRow(buffer),
                w * 4,
                h,
            )],
            FrameFormat::Nv12 if CVPixelBufferGetPlaneCount(buffer) == 2 => {
                let plane = |index, lines| {
                    (
                        CVPixelBufferGetBaseAddressOfPlane(buffer, index) as *const u8,
                        CVPixelBufferGetBytesPerRowOfPlane(buffer, index),
                        w,
                        lines,
                    )
                };
                vec![plane(0, h), plane(1, h / 2)]
            }
            // Not what was asked for.
            FrameFormat::Nv12 => Vec::new(),
        };
        let whole = CVPixelBufferGetWidth(buffer) >= w && CVPixelBufferGetHeight(buffer) >= h;
        let there = !parts.is_empty() && parts.iter().all(|(base, ..)| !base.is_null());
        let mut out = None;
        if whole && there {
            let mut frame = room;
            frame.resize(format.bytes(size), 0);
            let mut lines = frame.as_mut_slice();
            for (base, row, length, count) in parts {
                for y in 0..count {
                    let (line, rest) = lines.split_at_mut(length);
                    line.copy_from_slice(std::slice::from_raw_parts(base.add(y * row), length));
                    lines = rest;
                }
            }
            out = Some(frame);
        }
        CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
        out
    }
}

/// The recorder's frames: a ScreenCaptureKit stream of one display's part of the area,
/// without this app's own windows (the recording frame and toolbar stay out of the video).
pub struct MacFrames {
    region: IRect,
    cursor: bool,
    fps: i64,
    size: (u32, u32),
    format: FrameFormat,
    latest: Arc<Mutex<Option<Arc<Vec<u8>>>>>,
    #[cfg(target_os = "macos")]
    stream: Option<(Retained<SCStream>, Retained<StreamOutput>)>,
}

// SAFETY: the stream objects are only touched by the recording thread that owns this.
unsafe impl Send for MacFrames {}

/// An area dragged off every display goes to the nearest edge of `bounds`. Nothing of it
/// was on the screen, and an empty part stands for the whole display.
fn onto_display(region: IRect, bounds: IRect) -> IRect {
    if bounds.intersect(&region).has_area() {
        return region;
    }
    let along = |at: i32, length: i32, from: i32, whole: i32| {
        at.clamp(from, from + (whole - length).max(0))
    };
    IRect::new(
        along(region.x, region.width, bounds.x, bounds.width),
        along(region.y, region.height, bounds.y, bounds.height),
        region.width,
        region.height,
    )
}

impl MacFrames {
    /// The display that holds most of `region` decides the scale (like upstream's
    /// `ddagrab`, which records the monitor with the largest intersection).
    pub fn new(mut region: IRect, cursor: bool, fps: i64) -> MacFrames {
        let scale = displays()
            .into_iter()
            .max_by_key(|(_, bounds, _, _)| {
                let part = bounds.intersect(&region);
                part.width as i64 * part.height as i64
            })
            .map(|(_, bounds, scale, _)| {
                region = onto_display(region, bounds);
                scale
            })
            .unwrap_or(1.0);
        let even = |v: f64| ((v.round() as u32) / 2 * 2).max(2);
        MacFrames {
            region,
            cursor,
            fps,
            size: (
                even(region.width as f64 * scale),
                even(region.height as f64 * scale),
            ),
            format: FrameFormat::Bgra,
            latest: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            stream: None,
        }
    }
}

impl FrameSource for MacFrames {
    /// `setScalesToFit` fits the area into whatever size is asked for.
    fn scale_to(&mut self, size: (u32, u32)) {
        if size.0 >= 2 && size.1 >= 2 {
            self.size = size;
        }
    }

    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn prefer(&mut self, format: FrameFormat) {
        self.format = format;
    }

    fn format(&self) -> FrameFormat {
        self.format
    }

    fn start(&mut self) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            let content = shareable_content().map_err(|e| e.to_string())?;
            let (id, bounds, _, _) = displays()
                .into_iter()
                .max_by_key(|(_, bounds, _, _)| {
                    let part = bounds.intersect(&self.region);
                    part.width as i64 * part.height as i64
                })
                .ok_or("no display")?;
            let part = bounds.intersect(&self.region);
            let display = display_for(&content, id).ok_or("display gone")?;
            let own = std::process::id() as i32;
            // SAFETY: plain property reads.
            let apps: Vec<_> = unsafe { content.applications() }
                .iter()
                .filter(|a| unsafe { a.processID() } == own)
                .collect();
            let apps = NSArray::from_retained_slice(&apps);
            let none: Retained<NSArray<SCWindow>> = NSArray::new();
            // SAFETY: valid display and lists.
            let filter = unsafe {
                SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &apps,
                    &none,
                )
            };
            let config = unsafe { SCStreamConfiguration::new() };
            in_srgb(&config);
            unsafe {
                config.setWidth(self.size.0 as usize);
                config.setHeight(self.size.1 as usize);
                config.setSourceRect(cg_rect(
                    (part.x - bounds.x) as f64,
                    (part.y - bounds.y) as f64,
                    part.width as f64,
                    part.height as f64,
                ));
                config.setShowsCursor(self.cursor);
                config.setScalesToFit(true);
                match self.format {
                    FrameFormat::Bgra => {
                        config.setPixelFormat(objc2_core_video::kCVPixelFormatType_32BGRA);
                    }
                    FrameFormat::Nv12 => {
                        config.setPixelFormat(
                            objc2_core_video::kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
                        );
                        config.setColorMatrix(
                            objc2_core_video::kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                        );
                    }
                }
                config.setQueueDepth(5);
                config.setMinimumFrameInterval(objc2_core_media::CMTime::with_seconds(
                    1.0 / self.fps.max(1) as f64,
                    600,
                ));
            }
            // SAFETY: valid filter and configuration, no delegate.
            let stream = unsafe {
                SCStream::initWithFilter_configuration_delegate(
                    SCStream::alloc(),
                    &filter,
                    &config,
                    None,
                )
            };
            let output = StreamOutput::new(self.latest.clone(), self.size, self.format);
            let queue = dispatch2::DispatchQueue::new("org.modlight.recorder", None);
            // SAFETY: the output object outlives the stream (both kept in self).
            unsafe {
                stream
                    .addStreamOutput_type_sampleHandlerQueue_error(
                        ProtocolObject::from_ref(&*output),
                        SCStreamOutputType::Screen,
                        Some(&queue),
                    )
                    .map_err(|e| e.localizedDescription().to_string())?;
            }
            let (tx, rx) = mpsc::channel();
            let block = block2::RcBlock::new(move |error: *mut NSError| {
                let _ = tx.send(if error.is_null() {
                    Ok(())
                } else {
                    Err(error_of(error).to_string())
                });
            });
            // SAFETY: the handler sends one result.
            unsafe { stream.startCaptureWithCompletionHandler(Some(&block)) };
            wait(rx).unwrap_or(Err("ScreenCaptureKit did not start".into()))?;
            self.stream = Some((stream, output));
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        Err("screen recording needs macOS".into())
    }

    fn latest(&mut self) -> Option<Arc<Vec<u8>>> {
        self.latest.lock().unwrap().clone()
    }

    fn stop(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some((stream, _output)) = self.stream.take() {
            let (tx, rx) = mpsc::channel();
            let block = block2::RcBlock::new(move |_error: *mut NSError| {
                let _ = tx.send(());
            });
            // SAFETY: the handler signals once.
            unsafe { stream.stopCaptureWithCompletionHandler(Some(&block)) };
            let _ = wait(rx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only Finder's window with the desktop's icons goes, not its folders, and only the
    /// Dock itself, not what the Dock puts over the screen (Mission Control, Launchpad).
    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_icons_and_the_dock_are_left_out() {
        use objc2_core_graphics::{CGWindowLevelForKey, CGWindowLevelKey};
        let icons = CGWindowLevelForKey(CGWindowLevelKey::DesktopIconWindowLevelKey) as i64;
        let dock = CGWindowLevelForKey(CGWindowLevelKey::DockWindowLevelKey) as i64;
        let all = LeaveOut {
            icons: true,
            taskbar: true,
            ..LeaveOut::default()
        };
        assert!(is_left_out(all, icons, "com.apple.finder"));
        assert!(is_left_out(all, dock, "com.apple.dock"));
        assert!(!is_left_out(all, 0, "com.apple.finder"));
        assert!(!is_left_out(all, 18, "com.apple.dock"));
        assert!(!is_left_out(all, icons, "com.example.wallpaper"));
        let only_icons = LeaveOut {
            icons: true,
            ..LeaveOut::default()
        };
        assert!(!is_left_out(only_icons, dock, "com.apple.dock"));
        assert!(!is_left_out(LeaveOut::default(), icons, "com.apple.finder"));
    }

    #[test]
    fn an_area_off_the_screens_comes_back_to_one() {
        let screen = IRect::new(0, 0, 1000, 800);
        let area = |x, y| onto_display(IRect::new(x, y, 200, 100), screen);
        assert_eq!(area(300, 200), IRect::new(300, 200, 200, 100));
        assert_eq!(
            area(900, 750),
            IRect::new(900, 750, 200, 100),
            "partly on it"
        );
        assert_eq!(area(5000, -300), IRect::new(800, 0, 200, 100));
    }

    /// A picture of 2 x 1 pixels of one colour, whose numbers are those of `space`.
    #[cfg(target_os = "macos")]
    fn picture_in(space: &objc2_core_foundation::CFString, bgra: [u8; 4]) -> CFRetained<CGImage> {
        use objc2_core_foundation::CFData;
        use objc2_core_graphics::{
            CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImageAlphaInfo,
            CGImageByteOrderInfo,
        };
        let space = CGColorSpace::with_name(Some(space)).unwrap();
        let data = CFData::from_bytes(&bgra.repeat(2));
        let provider = CGDataProvider::with_cf_data(Some(&data)).unwrap();
        let layout = CGBitmapInfo(
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        );
        // SAFETY: the layout describes the data given, and there is no decode array.
        unsafe {
            CGImage::new(
                2,
                1,
                8,
                32,
                8,
                Some(&space),
                layout,
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .unwrap()
    }

    /// The red of a web page, #FF0000, is (234, 51, 35) in the numbers of a MacBook's
    /// display. Those numbers were the picture, which has no way to say whose they are.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_picture_in_the_displays_numbers_becomes_srgb() {
        use objc2_core_graphics::{kCGColorSpaceDisplayP3, kCGColorSpaceSRGB};
        // SAFETY: constants of the system's.
        let (wide, srgb) = unsafe { (kCGColorSpaceDisplayP3, kCGColorSpaceSRGB) };
        let picture = to_rgba(&picture_in(wide, [35, 51, 234, 255])).unwrap();
        let [r, g, b, a] = picture.get_pixel(1, 0).0;
        assert!(r >= 253 && g <= 3 && b <= 3 && a == 255, "{r} {g} {b} {a}");
        // What is sRGB already, as asked of ScreenCaptureKit, stays as it is.
        let picture = to_rgba(&picture_in(srgb, [35, 51, 234, 255])).unwrap();
        assert_eq!(picture.get_pixel(0, 0).0, [234, 51, 35, 255]);
    }

    /// A frame's lines are longer in memory than the picture is wide; both kinds are
    /// packed tight, and the room of an earlier frame is used again.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_frame_is_copied_line_by_line() {
        use objc2_core_video::{
            CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
            CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow,
            CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferLockBaseAddress,
            CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        };
        let (w, h) = (6usize, 4usize);
        let made = |kind| {
            let mut buffer: *mut CVPixelBuffer = std::ptr::null_mut();
            // SAFETY: CoreVideo writes one new buffer to `buffer`.
            unsafe {
                let to = std::ptr::NonNull::from(&mut buffer);
                assert_eq!(CVPixelBufferCreate(None, w, h, kind, None, to), 0);
                CFRetained::from_raw(std::ptr::NonNull::new(buffer).unwrap())
            }
        };
        // Every byte of the picture tells its place; what lies between the lines is 255.
        let fill = |base: *mut u8, row: usize, length: usize, lines: usize, first: u8| {
            for y in 0..lines {
                for x in 0..row {
                    let byte = if x < length {
                        first + (y * length + x) as u8
                    } else {
                        255
                    };
                    // SAFETY: inside the locked plane.
                    unsafe { *base.add(y * row + x) = byte };
                }
            }
        };
        let none = CVPixelBufferLockFlags(0);
        let bgra = made(kCVPixelFormatType_32BGRA);
        let nv12 = made(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange);
        // SAFETY: both buffers are locked while they are written.
        unsafe {
            CVPixelBufferLockBaseAddress(&bgra, none);
            let base = CVPixelBufferGetBaseAddress(&bgra) as *mut u8;
            let row = CVPixelBufferGetBytesPerRow(&bgra);
            fill(base, row, w * 4, h, 0);
            CVPixelBufferUnlockBaseAddress(&bgra, none);
            CVPixelBufferLockBaseAddress(&nv12, none);
            for (plane, lines, first) in [(0, h, 0), (1, h / 2, 24)] {
                let base = CVPixelBufferGetBaseAddressOfPlane(&nv12, plane) as *mut u8;
                let row = CVPixelBufferGetBytesPerRowOfPlane(&nv12, plane);
                assert!(row > w, "nothing between the lines to leave out");
                fill(base, row, w, lines, first);
            }
            CVPixelBufferUnlockBaseAddress(&nv12, none);
        }
        let size = (w as u32, h as u32);
        let frame = copy_frame(&bgra, size, FrameFormat::Bgra, vec![9; 500]).unwrap();
        assert_eq!(frame, (0..96).collect::<Vec<u8>>());
        let frame = copy_frame(&nv12, size, FrameFormat::Nv12, frame).unwrap();
        assert_eq!(frame, (0..36).collect::<Vec<u8>>());
        // A frame of the other kind is not taken for one.
        assert!(copy_frame(&bgra, size, FrameFormat::Nv12, Vec::new()).is_none());
    }

    #[test]
    fn only_a_line_without_see_through_pixels_is_taken_whole() {
        let mut out = [0; 8];
        let opaque = [1, 2, 3, 255, 4, 5, 6, 255];
        assert!(opaque_bgra_to_rgba(&opaque, &mut out, true));
        assert_eq!(out, [3, 2, 1, 255, 6, 5, 4, 255]);
        let clear = [1, 2, 3, 255, 4, 5, 6, 254];
        assert!(!opaque_bgra_to_rgba(&clear, &mut out, true));
        assert!(opaque_bgra_to_rgba(&clear, &mut out, false));
        assert_eq!(out, [3, 2, 1, 255, 6, 5, 4, 255]);
    }
}

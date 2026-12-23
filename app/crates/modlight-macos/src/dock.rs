//! The progress of the uploads on the Dock icon, which plays the part of upstream's task
//! bar button (`TaskbarManager`, `TaskbarProgressEnabled`).

use image::{Rgba, RgbaImage};

/// The side of the picture the bar is drawn in; the Dock scales it to its icons.
const SIDE: u32 = 256;

/// The bar over an icon: a track along the lower edge, filled from the left up to the
/// percentage. Everything else is see-through.
pub fn progress_bar(percentage: i32) -> RgbaImage {
    let (left, right) = (30.0f32, SIDE as f32 - 30.0);
    let (top, bottom) = (196.0f32, 222.0f32);
    let border = 4.0;
    let radius = (bottom - top) / 2.0;
    let filled =
        left + border + (right - left - 2.0 * border) * percentage.clamp(0, 100) as f32 / 100.0;
    // How much of the pixel a bar with round ends covers, from its distance to the edge.
    let cover = |x: f32, y: f32, inset: f32| {
        let r = radius - inset;
        let cx = x.clamp(left + radius, right - radius);
        let distance = ((x - cx).powi(2) + (y - (top + radius)).powi(2)).sqrt();
        (r - distance + 0.5).clamp(0.0, 1.0)
    };
    RgbaImage::from_fn(SIDE, SIDE, |x, y| {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let outside = cover(x, y, 0.0);
        if outside <= 0.0 {
            return Rgba([0, 0, 0, 0]);
        }
        let inside = cover(x, y, border);
        let color = if x <= filled { FILL } else { TRACK };
        let mix = |c: usize| (FRAME[c] as f32 * (1.0 - inside) + color[c] as f32 * inside) as u8;
        Rgba([mix(0), mix(1), mix(2), (outside * 255.0).round() as u8])
    })
}

/// The colours of the menu bar's progress on Windows (accent and surface), and a frame
/// that keeps the bar apart from any icon.
const FILL: [u8; 3] = [59, 130, 246];
const TRACK: [u8; 3] = [23, 23, 23];
const FRAME: [u8; 3] = [255, 255, 255];

/// Show the percentage on the Dock icon, or the plain icon again (`None`). On the main
/// thread; anywhere else it does nothing. Cheap when nothing changed.
#[cfg(target_os = "macos")]
pub fn show_progress(progress: Option<i32>) {
    use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSImage, NSImageScaling, NSImageView};
    use objc2_core_foundation::{CGPoint, CGRect};
    use objc2_foundation::NSData;
    use std::cell::Cell;

    thread_local! {
        static SHOWN: Cell<Option<i32>> = const { Cell::new(None) };
    }
    let progress = progress.map(|p| p.clamp(0, 100));
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    if SHOWN.replace(progress) == progress {
        return;
    }
    let app = NSApplication::sharedApplication(main);
    let tile = app.dockTile();
    let picture = |image: &NSImage| {
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), tile.size());
        let view = NSImageView::initWithFrame(NSImageView::alloc(main), frame);
        view.setImage(Some(image));
        view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        view
    };
    let view = progress.and_then(|percentage| {
        let mut png = std::io::Cursor::new(Vec::new());
        progress_bar(percentage)
            .write_to(&mut png, image::ImageFormat::Png)
            .ok()?;
        let bar = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png.get_ref()))?;
        let icon = picture(&*app.applicationIconImage()?);
        icon.addSubview(&picture(&bar));
        Some(icon)
    });
    tile.setContentView(view.as_deref().map(|view| &***view));
    tile.display();
}

#[cfg(not(target_os = "macos"))]
pub fn show_progress(_progress: Option<i32>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_fills_from_the_left() {
        let filled = |percentage| {
            let bar = progress_bar(percentage);
            (0..SIDE)
                .filter(|&x| bar.get_pixel(x, 209).0[..3] == FILL)
                .count()
        };
        assert_eq!(filled(0), 0);
        let (half, full) = (filled(50), filled(100));
        assert!(full > 180, "{full}");
        assert!((half as i32 * 2 - full as i32).abs() <= 6, "{half} {full}");
        assert_eq!(filled(300), full);
        // The icon shows through everywhere else.
        assert_eq!(progress_bar(50).get_pixel(128, 100).0[3], 0);
        assert_eq!(progress_bar(50).get_pixel(5, 209).0[3], 0);
    }

    /// Off the main thread, where tests run, no icon is touched.
    #[test]
    fn only_the_main_thread_changes_the_icon() {
        show_progress(Some(10));
        show_progress(None);
    }
}

//! Scrolling capture's stitching (`ScrollingCaptureManager.CombineImages`,
//! `ImageHelpers.CompareImages`): each new picture of the scrolled area is matched
//! against the bottom of the result row by row, and only the rows it adds are appended.

use image::RgbaImage;

use super::source::LeaveOut;

/// `ScrollingCaptureStatus`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollingStatus {
    #[default]
    Failed,
    PartiallySuccessful,
    Successful,
}

/// The stitcher's memory between pictures (`bestMatchCount`, `bestMatchIndex`,
/// `bestIgnoreBottomOffset`, `status`).
#[derive(Clone, Debug, Default)]
pub struct Stitcher {
    pub result: Option<RgbaImage>,
    /// The picture before this one, as it was taken.
    previous: Option<RgbaImage>,
    pub status: ScrollingStatus,
    best_match_count: usize,
    best_match_index: usize,
    best_ignore_bottom_offset: usize,
    /// How many rows the page moved with the last scroll.
    last_step: usize,
    pub auto_ignore_bottom_edge: bool,
}

/// `ImageHelpers.CompareImages`: same size, same bytes.
pub fn same_image(a: &RgbaImage, b: &RgbaImage) -> bool {
    a.dimensions() == b.dimensions() && a.as_raw() == b.as_raw()
}

/// Whether the page stands where it stood in the picture before, though something on it moves:
/// most of what is drawn there is as it was. Drawn is a pixel unlike the one beside it and the
/// one above it, which leaves out the lines of a table and the edges of columns: they are at the
/// same place on a page that moved too.
fn stands_still(before: &RgbaImage, now: &RgbaImage) -> bool {
    if before.dimensions() != now.dimensions() || now.width() == 0 {
        return false;
    }
    let width = now.width() as usize;
    let (before, now) = (
        before.as_raw().as_chunks::<4>().0,
        now.as_raw().as_chunks::<4>().0,
    );
    let (mut drawn, mut same) = (0usize, 0usize);
    for i in width..now.len() {
        if i % width != 0 && now[i] != now[i - 1] && now[i] != now[i - width] {
            drawn += 1;
            same += usize::from(now[i] == before[i]);
        }
    }
    drawn > 0 && same * 2 >= drawn
}

fn row(image: &RgbaImage, y: usize, from: usize, len: usize) -> &[u8] {
    let stride = image.width() as usize * 4;
    let start = y * stride + from * 4;
    &image.as_raw()[start..start + len * 4]
}

impl Stitcher {
    pub fn new(auto_ignore_bottom_edge: bool) -> Stitcher {
        Stitcher {
            auto_ignore_bottom_edge,
            ..Stitcher::default()
        }
    }

    /// `CombineImages`: append `current` to the result. False when nothing matched (the
    /// capture stops there).
    pub fn add(&mut self, current: &RgbaImage) -> bool {
        let Some(result) = self.result.as_ref() else {
            self.status = ScrollingStatus::Successful;
            self.result = Some(current.clone());
            return true;
        };
        if result.width() != current.width() || current.height() == 0 {
            self.status = ScrollingStatus::Failed;
            return false;
        }
        let width = current.width() as usize;
        let height = current.height() as usize;
        let result_height = result.height() as usize;
        let match_limit = height / 2;
        let ignore_side = (width / 20).max(50).min(width / 3);
        let compare_width = width.saturating_sub(ignore_side * 2);
        // `rect`: from the result's height minus the picture's.
        let rect_top = result_height as i64 - height as i64;

        let ignore_max = height / 3;
        let mut ignore_bottom = (height / 10).max(50);
        if self.auto_ignore_bottom_edge {
            for i in 0..=ignore_max {
                if i >= height || i >= result_height {
                    break;
                }
                if row(result, result_height - 1 - i, ignore_side, compare_width)
                    != row(current, height - 1 - i, ignore_side, compare_width)
                {
                    ignore_bottom += i;
                    break;
                }
            }
            ignore_bottom = ignore_bottom.max(self.best_ignore_bottom_offset);
        }
        let ignore_bottom = ignore_bottom.min(ignore_max);
        let rect_bottom = rect_top + height as i64 - ignore_bottom as i64 - 1;

        // How many rows match with the result's end at this row of the picture.
        let matches_at = |current_y: i64| -> usize {
            let mut count = 0usize;
            let mut y = 0i64;
            while current_y - y >= 0 && count < match_limit {
                let result_row = rect_bottom - y;
                if result_row < 0 || result_row as usize >= result_height {
                    break;
                }
                if row(result, result_row as usize, ignore_side, compare_width)
                    == row(
                        current,
                        (current_y - y) as usize,
                        ignore_side,
                        compare_width,
                    )
                {
                    count += 1;
                    y += 1;
                } else {
                    break;
                }
            }
            count
        };
        let mut match_count = 0usize;
        let mut match_index = 0usize;
        // Not upstream, which looks from the picture's last row: the rows below this one
        // would be a page that scrolled back.
        let not_moved = height as i64 - 1 - ignore_bottom as i64;
        let mut current_y = not_moved;
        while current_y >= 0 && match_count < match_limit {
            let count = matches_at(current_y);
            if count > match_count {
                match_count = count;
                match_index = current_y as usize;
            }
            current_y -= 1;
        }
        // Nor is this: where the rows are all alike (white space, an empty table) many
        // places match as well as can be, and the page moved as far as the last time.
        let as_before = not_moved - self.last_step as i64;
        if match_count > 0 && as_before >= 0 && matches_at(as_before) >= match_count {
            match_index = as_before as usize;
        }

        let mut best_guess = false;
        let mut ignore_bottom = ignore_bottom;
        if match_count == 0 && self.best_match_count > 0 {
            // Not upstream, which added as much as the best match had, picture after picture,
            // when something moved near the lower edge at the end of the page.
            let before = self.previous.as_ref();
            if before.is_some_and(|before| stands_still(before, current)) {
                return true;
            }
            match_count = self.best_match_count;
            match_index = self.best_match_index;
            ignore_bottom = self.best_ignore_bottom_offset;
            best_guess = true;
        }
        if match_count > 0 {
            let match_height = height as i64 - match_index as i64 - 1;
            if match_height > 0 {
                let match_height = match_height as usize;
                if match_count > self.best_match_count {
                    self.best_match_count = match_count;
                    self.best_match_index = match_index;
                    self.best_ignore_bottom_offset = ignore_bottom;
                }
                let keep = result_height - ignore_bottom.min(result_height);
                let mut combined = RgbaImage::new(result.width(), (keep + match_height) as u32);
                let stride = width * 4;
                let raw = combined.as_mut();
                raw[..keep * stride].copy_from_slice(&result.as_raw()[..keep * stride]);
                let from = (match_index + 1) * stride;
                raw[keep * stride..]
                    .copy_from_slice(&current.as_raw()[from..from + match_height * stride]);
                if !best_guess && (match_index as i64) < not_moved {
                    self.last_step = (not_moved - match_index as i64) as usize;
                }
                if best_guess {
                    self.status = ScrollingStatus::PartiallySuccessful;
                } else if self.status != ScrollingStatus::PartiallySuccessful {
                    self.status = ScrollingStatus::Successful;
                }
                self.result = Some(combined);
                return true;
            }
        }
        self.status = ScrollingStatus::Failed;
        false
    }
}

/// What moves the page (`InputHelpers.SendMouseWheel`, `SendKeyPress`): `SendInput` on
/// Windows as upstream, synthetic input on a Mac (it needs the Accessibility
/// permission), a fake in tests.
pub trait Scroller: Send + Sync {
    /// Bring the window forward (`selectedWindow.Activate()`).
    fn activate(&self, window: Option<&super::source::WindowInfo>);
    /// `Home` (`AutoScrollTop`).
    fn scroll_to_top(&self);
    /// One step of `ScrollMethod`.
    fn scroll(&self, method: super::options::ScrollMethod, amount: i64);
}

/// How many pictures in a row bring nothing new at the end of a page. Not upstream, which ends at
/// the first that is like the one before, also where the page only took its time once, and never
/// where something on it moves.
const NOTHING_NEW: u32 = 3;

/// Wait, but only until the capture is stopped.
fn wait(long: std::time::Duration, stop: &std::sync::atomic::AtomicBool) {
    let until = std::time::Instant::now() + long;
    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(std::time::Duration::from_millis(50)));
    }
}

/// `ScrollingCaptureManager.StartCapture`'s loop: capture, stop when the pictures bring nothing
/// new, scroll, stitch, wait. `stop` ends it early; `rows` is how tall the result is so far.
pub fn run(
    source: &dyn super::source::CaptureSource,
    scroller: &dyn Scroller,
    rect: super::geometry::IRect,
    window: Option<&super::source::WindowInfo>,
    options: &super::options::ScrollingCaptureOptions,
    stop: &std::sync::atomic::AtomicBool,
    rows: &std::sync::atomic::AtomicU32,
) -> (Option<RgbaImage>, ScrollingStatus) {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    let mut stitcher = Stitcher::new(options.auto_ignore_bottom_edge);
    scroller.activate(window);
    wait(
        Duration::from_millis(options.start_delay.max(0) as u64),
        stop,
    );
    let delay = Duration::from_millis(options.scroll_delay.max(0) as u64);
    if options.auto_scroll_top && !stop.load(Ordering::SeqCst) {
        scroller.scroll_to_top();
        wait(delay, stop);
    }
    let mut nothing_new = 0;
    let without = LeaveOut {
        own_floating: true,
        ..LeaveOut::default()
    };
    while !stop.load(Ordering::SeqCst) {
        let Ok(last) = source.capture_rect_without(rect, false, without) else {
            break;
        };
        let started = Instant::now();
        let previous = stitcher.previous.as_ref();
        let before = stitcher.result.as_ref().map_or(0, RgbaImage::height);
        // A page that has not moved yet is not scrolled again: it would go two steps at once.
        if !previous.is_some_and(|p| same_image(p, &last)) {
            scroller.scroll(options.scroll_method, options.scroll_amount);
            if !stitcher.add(&last) {
                break;
            }
            stitcher.previous = Some(last);
        }
        let now = stitcher.result.as_ref().map_or(0, RgbaImage::height);
        rows.store(now, Ordering::SeqCst);
        nothing_new = if now > before { 0 } else { nothing_new + 1 };
        if nothing_new == NOTHING_NEW || stop.load(Ordering::SeqCst) {
            break;
        }
        if let Some(rest) = delay.checked_sub(started.elapsed()) {
            wait(rest, stop);
        }
    }
    let status = stitcher.status;
    (stitcher.result, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// A long page with a distinct pattern on every row, and a fixed footer.
    fn page(height: u32) -> RgbaImage {
        RgbaImage::from_fn(300, height, |x, y| {
            Rgba([
                (y % 251) as u8,
                ((y / 251) * 40 % 255) as u8,
                ((x * 7 + y * 13) % 256) as u8,
                255,
            ])
        })
    }

    fn view(page: &RgbaImage, top: u32, height: u32) -> RgbaImage {
        image::imageops::crop_imm(page, 0, top, page.width(), height).to_image()
    }

    #[test]
    fn scrolled_views_stitch_back_into_the_page() {
        let page = page(1200);
        let mut stitcher = Stitcher::new(false);
        let mut top = 0;
        let mut previous: Option<RgbaImage> = None;
        loop {
            let shot = view(&page, top.min(1200 - 400), 400);
            if previous.as_ref().is_some_and(|p| same_image(p, &shot)) {
                break;
            }
            assert!(stitcher.add(&shot));
            previous = Some(shot);
            top += 150;
        }
        assert_eq!(stitcher.status, ScrollingStatus::Successful);
        let result = stitcher.result.unwrap();
        // The first view minus its ignored bottom, then what each scroll added.
        assert!(result.height() >= 1100, "{}", result.height());
        let ignored = 50;
        assert_eq!(
            view(&result, 0, 400 - ignored).as_raw(),
            view(&page, 0, 400 - ignored).as_raw()
        );
    }

    #[test]
    fn a_fixed_footer_is_ignored() {
        let mut page = page(1000);
        let mut stitcher = Stitcher::new(true);
        // Footer: the bottom 30 rows of every view are the same.
        let footer = RgbaImage::from_pixel(300, 30, Rgba([9, 9, 9, 255]));
        let mut shots = Vec::new();
        for top in [0u32, 120, 240] {
            let mut shot = view(&page, top, 400);
            image::imageops::replace(&mut shot, &footer, 0, 370);
            shots.push(shot);
        }
        for shot in &shots {
            assert!(stitcher.add(shot));
        }
        assert_eq!(stitcher.status, ScrollingStatus::Successful);
        let result = stitcher.result.as_ref().unwrap();
        assert!(result.height() > 400);
        page.put_pixel(0, 0, Rgba([0, 0, 0, 255]));
    }

    /// A fake window over a long page: each scroll moves it down 150 rows.
    struct FakePage {
        page: RgbaImage,
        top: std::sync::Mutex<u32>,
        height: u32,
    }

    impl Scroller for FakePage {
        fn activate(&self, _window: Option<&crate::capture::source::WindowInfo>) {}
        fn scroll_to_top(&self) {
            *self.top.lock().unwrap() = 0;
        }
        fn scroll(&self, _method: crate::capture::options::ScrollMethod, amount: i64) {
            let mut top = self.top.lock().unwrap();
            *top = (*top + 75 * amount as u32).min(self.page.height() - self.height);
        }
    }

    impl crate::capture::source::CaptureSource for FakePage {
        fn screens(&self) -> Vec<crate::capture::source::ScreenInfo> {
            Vec::new()
        }
        fn cursor_position(&self) -> (i32, i32) {
            (0, 0)
        }
        fn windows(&self) -> Vec<crate::capture::source::WindowInfo> {
            Vec::new()
        }
        fn active_window(&self) -> Option<crate::capture::source::WindowInfo> {
            None
        }
        fn capture_rect(
            &self,
            _rect: crate::capture::geometry::IRect,
            _cursor: bool,
        ) -> Result<RgbaImage, crate::capture::source::CaptureError> {
            Ok(view(&self.page, *self.top.lock().unwrap(), self.height))
        }
        fn capture_window(
            &self,
            _window: &crate::capture::source::WindowInfo,
            _how: crate::capture::source::WindowCapture,
        ) -> Result<RgbaImage, crate::capture::source::CaptureError> {
            Err(crate::capture::source::CaptureError::Nothing)
        }
    }

    #[test]
    fn the_loop_scrolls_to_the_end_and_stops() {
        let fake = FakePage {
            page: page(1000),
            top: std::sync::Mutex::new(300),
            height: 400,
        };
        let options = crate::capture::options::ScrollingCaptureOptions {
            start_delay: 0,
            scroll_delay: 0,
            auto_scroll_top: true,
            auto_ignore_bottom_edge: false,
            ..Default::default()
        };
        let stop = std::sync::atomic::AtomicBool::new(false);
        let rows = std::sync::atomic::AtomicU32::new(0);
        let (result, status) = run(
            &fake,
            &fake,
            crate::capture::geometry::IRect::new(0, 0, 300, 400),
            None,
            &options,
            &stop,
            &rows,
        );
        assert_eq!(status, ScrollingStatus::Successful);
        let result = result.unwrap();
        assert!(result.height() > 900, "{}", result.height());
        assert_eq!(rows.into_inner(), result.height(), "what the bar says");
    }

    /// A page on which something happens: given how many pictures were taken before, `shown` says
    /// how far down it is on the screen, and `paint` draws over what is seen there.
    struct LivePage<S, P> {
        page: FakePage,
        taken: std::sync::atomic::AtomicU32,
        stop: std::sync::atomic::AtomicBool,
        shown: S,
        paint: P,
    }

    impl<S: Send + Sync, P: Send + Sync> Scroller for LivePage<S, P> {
        fn activate(&self, _window: Option<&crate::capture::source::WindowInfo>) {}
        fn scroll_to_top(&self) {
            self.page.scroll_to_top();
        }
        fn scroll(&self, method: crate::capture::options::ScrollMethod, amount: i64) {
            self.page.scroll(method, amount);
        }
    }

    impl<S, P> crate::capture::source::CaptureSource for LivePage<S, P>
    where
        S: Fn(u32, u32) -> u32 + Send + Sync,
        P: Fn(u32, u32, &mut RgbaImage) + Send + Sync,
    {
        fn screens(&self) -> Vec<crate::capture::source::ScreenInfo> {
            Vec::new()
        }
        fn cursor_position(&self) -> (i32, i32) {
            (0, 0)
        }
        fn windows(&self) -> Vec<crate::capture::source::WindowInfo> {
            Vec::new()
        }
        fn active_window(&self) -> Option<crate::capture::source::WindowInfo> {
            None
        }
        fn capture_rect(
            &self,
            _rect: crate::capture::geometry::IRect,
            _cursor: bool,
        ) -> Result<RgbaImage, crate::capture::source::CaptureError> {
            use std::sync::atomic::Ordering;
            let taken = self.taken.fetch_add(1, Ordering::SeqCst);
            // Whoever waits for the end of it would wait for ever.
            self.stop.store(taken >= 60, Ordering::SeqCst);
            let top = (self.shown)(taken, *self.page.top.lock().unwrap());
            let mut shot = view(&self.page.page, top, self.page.height);
            (self.paint)(taken, top, &mut shot);
            Ok(shot)
        }
        fn capture_window(
            &self,
            _window: &crate::capture::source::WindowInfo,
            _how: crate::capture::source::WindowCapture,
        ) -> Result<RgbaImage, crate::capture::source::CaptureError> {
            Err(crate::capture::source::CaptureError::Nothing)
        }
    }

    /// Runs the loop over a page of `rows` seen through 400, and says how many pictures it took.
    fn over_a_live_page(
        rows: u32,
        shown: impl Fn(u32, u32) -> u32 + Send + Sync,
        paint: impl Fn(u32, u32, &mut RgbaImage) + Send + Sync,
    ) -> (RgbaImage, ScrollingStatus, u32) {
        let live = LivePage {
            page: FakePage {
                page: page(rows),
                top: std::sync::Mutex::new(0),
                height: 400,
            },
            taken: Default::default(),
            stop: Default::default(),
            shown,
            paint,
        };
        let options = crate::capture::options::ScrollingCaptureOptions {
            start_delay: 0,
            scroll_delay: 0,
            ..Default::default()
        };
        let rect = crate::capture::geometry::IRect::new(0, 0, 300, 400);
        let rows = Default::default();
        let (result, status) = run(&live, &live, rect, None, &options, &live.stop, &rows);
        let taken = live.taken.load(std::sync::atomic::Ordering::SeqCst);
        (result.unwrap(), status, taken)
    }

    /// A film in the rows `at` of what is seen, right of the first 60 columns.
    fn film(shot: &mut RgbaImage, at: std::ops::Range<i64>, taken: u32) {
        for (x, y, pixel) in shot.enumerate_pixels_mut() {
            if at.contains(&(y as i64)) && x > 60 {
                *pixel = Rgba([(taken * 37) as u8, (x * 3) as u8, (y * 5) as u8, 255]);
            }
        }
    }

    /// Something on the page moves by itself (an animated picture, a film): no two pictures of it
    /// are ever the same, and the capture went on for ever at the end of the page.
    #[test]
    fn a_moving_part_does_not_keep_the_capture_going() {
        // It keeps its place in the window, 100 rows down.
        let (result, status, taken) = over_a_live_page(
            1000,
            |_, top| top,
            |taken, _, shot| film(shot, 100..160, taken),
        );
        assert!(taken < 20, "{taken} pictures");
        assert_eq!(status, ScrollingStatus::Successful);
        assert_eq!(result.height(), 1000);
    }

    /// The same near the lower edge, where the pictures are compared: the last rows of the page
    /// were added again with every picture, until the memory was full.
    #[test]
    fn a_moving_part_near_the_lower_edge_adds_nothing_at_the_end() {
        // A film at the foot of the page, which ends with a whole step and with a part of one.
        for rows in [1000, 1060] {
            let (result, _, taken) = over_a_live_page(
                rows,
                |_, top| top,
                |taken, top, shot| {
                    let from = rows as i64 - 140 - top as i64;
                    film(shot, from..from + 100, taken);
                },
            );
            assert!(taken < 20, "{taken} pictures");
            // Where nothing matches, a step is taken to be as long as those before.
            let height = result.height();
            assert!((rows..rows + 150).contains(&height), "{height} of {rows}");
        }
    }

    /// The page took its time once, and showed the same twice: that was taken for its end, and
    /// the first screenful for all of it, "successful".
    #[test]
    fn a_page_that_is_slow_once_is_captured_to_its_end() {
        let (result, status, _) = over_a_live_page(
            1000,
            |taken, top| if taken == 1 { 0 } else { top },
            |_, _, _| {},
        );
        assert_eq!(status, ScrollingStatus::Successful);
        assert_eq!(result.height(), 1000);
        assert!(same_image(&result, &page(1000)));
    }

    #[test]
    fn unrelated_pictures_do_not_stitch() {
        let mut stitcher = Stitcher::new(false);
        assert!(stitcher.add(&RgbaImage::from_pixel(300, 200, Rgba([1, 2, 3, 255]))));
        let other = RgbaImage::from_fn(300, 200, |x, y| {
            Rgba([(x % 256) as u8, (y % 256) as u8, 77, 255])
        });
        assert!(!stitcher.add(&other));
        assert_eq!(stitcher.status, ScrollingStatus::Failed);
        assert!(
            !stitcher.add(&RgbaImage::new(100, 200)),
            "a different width never stitches"
        );
    }

    /// White space between two chapters, taller than most of the view: the rows there are
    /// all alike, so the pictures match at any place. The capture went no further and said
    /// that it had failed.
    #[test]
    fn a_blank_part_of_the_page_does_not_end_the_capture() {
        let mut page = page(1800);
        for y in 600..1200 {
            for x in 0..page.width() {
                page.put_pixel(x, y, Rgba([255, 255, 255, 255]));
            }
        }
        for step in [150, 100, 60] {
            let mut stitcher = Stitcher::new(true);
            let mut top = 0;
            loop {
                assert!(
                    stitcher.add(&view(&page, top, 400)),
                    "step {step}, at {top}"
                );
                if top == 1400 {
                    break;
                }
                top = (top + step).min(1400);
            }
            assert_eq!(stitcher.status, ScrollingStatus::Successful);
            let result = stitcher.result.unwrap();
            assert_eq!(result.height(), 1800, "step {step}");
            assert!(same_image(&result, &page), "step {step}");
        }
    }
}

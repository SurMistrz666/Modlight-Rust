//! Not upstream: the downloads from My space while they are under way, in the corner of the
//! window under the notices: how far they are, how long they will take yet, and "Cancel".
//! Upstream said "Downloading ..." for six seconds, and "Saved" whenever it was. Of a film of
//! two gigabytes nothing showed between the two, and nothing but quitting stopped it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use egui::{Id, Order, Rect, Ui, pos2, vec2};
use modlight_api::Progress;
use modlight_core::format::local_size;
use modlight_core::icons;
use modlight_core::l10n::{Arg, avalonia, format, port, s, t};
use modlight_core::upload::progress::ProgressManager;
use tokio_util::sync::CancellationToken;

use crate::shell::notice_paper;
use crate::state::AppState;
use crate::theme::Weight;
use crate::upload_tab::{SEPARATOR, transfer_detail};
use crate::widgets::{
    Content, Look, button_at, button_width, icon_galley, layout, paint_progress, trimmed,
};

/// A shorter one says only that the file is there.
const SHOWN_AFTER: f64 = 0.4;
/// Whoever waited longer than this for it is told outside the window too.
const LONG: f64 = 10.0;
/// How often the card is drawn anew.
const EVERY: Duration = Duration::from_millis(250);

struct Fetch {
    id: u64,
    name: String,
    since: f64,
    progress: Arc<Progress>,
    stop: CancellationToken,
}

/// The downloads that are under way.
#[derive(Default)]
pub struct Fetches {
    all: Vec<Fetch>,
    counter: u64,
    sum: Option<Sum>,
    /// QA renders: nothing moves.
    still: bool,
}

/// All of them as one. The speed is measured anew when one begins, ends or says how much of it
/// there is.
struct Sum {
    of: Vec<(u64, Option<u64>)>,
    manager: ProgressManager,
}

/// What a download needs of its entry here.
pub(crate) struct Ticket {
    pub id: u64,
    pub progress: Arc<Progress>,
    pub stop: CancellationToken,
}

impl Fetches {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    pub(crate) fn begin(&mut self, name: &str, now: f64) -> Ticket {
        self.begin_at(name, now, Progress::default())
    }

    fn begin_at(&mut self, name: &str, now: f64, progress: Progress) -> Ticket {
        self.counter += 1;
        let fetch = Fetch {
            id: self.counter,
            name: name.to_string(),
            since: now,
            progress: Arc::new(progress),
            stop: CancellationToken::new(),
        };
        let ticket = Ticket {
            id: fetch.id,
            progress: fetch.progress.clone(),
            stop: fetch.stop.clone(),
        };
        self.all.push(fetch);
        ticket
    }

    /// It ended, in whatever way. How long it took.
    pub(crate) fn end(&mut self, id: u64, now: f64) -> f64 {
        let since = self.all.iter().find(|fetch| fetch.id == id);
        let took = since.map_or(0.0, |fetch| now - fetch.since);
        self.all.retain(|fetch| fetch.id != id);
        took
    }

    /// Call them all off. What there is of the files goes.
    pub fn stop(&mut self) {
        for fetch in self.all.drain(..) {
            fetch.stop.cancel();
        }
    }

    /// How far all of them are together, and whether the server said how much there is.
    fn measure(&mut self) -> (&ProgressManager, bool) {
        let of = self.all.iter().map(|f| (f.id, f.progress.total()));
        let of: Vec<(u64, Option<u64>)> = of.collect();
        let received: u64 = self.all.iter().map(|f| f.progress.received()).sum();
        let received = received as i64;
        let total: Option<u64> = of.iter().map(|(_, total)| *total).sum();
        // Without it there is always more to come.
        let length = total.map_or(i64::MAX, |total| total as i64);
        let sum = self.sum.take().filter(|sum| sum.of == of);
        let sum = self.sum.insert(sum.unwrap_or_else(|| Sum {
            of,
            manager: ProgressManager::new(length, received),
        }));
        if !self.still {
            let more = received - sum.manager.position();
            sum.manager.update_progress(more);
        }
        (&sum.manager, total.is_some())
    }

    /// How far they are, in percent: for the Dock and the taskbar.
    pub fn percentage(&mut self) -> Option<f64> {
        if self.all.is_empty() {
            return None;
        }
        let (sum, known) = self.measure();
        known.then(|| sum.percentage())
    }

    /// QA renders: this is on its way, with a speed.
    pub fn qa(&mut self, name: &str, received: u64, total: u64) {
        self.begin_at(name, -60.0, Progress::at(received, total));
        let start = std::time::Instant::now();
        let step = Duration::from_millis(300);
        let last = (24_600_000.0 * step.as_secs_f64()) as i64;
        let length = if total == 0 { i64::MAX } else { total as i64 };
        let mut manager = ProgressManager::starting_at(length, received as i64 - last, start);
        manager.update_progress_at(last, start + step);
        let total = Some(total).filter(|total| *total > 0);
        self.sum = Some(Sum {
            of: vec![(self.counter, total)],
            manager,
        });
        self.still = true;
    }
}

impl AppState {
    /// A download is on the disk.
    pub(crate) fn file_saved(&mut self, path: &Path, took: f64) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let text = format(t(s::MySpace_DownloadSaved), &[Arg::from(name.as_ref())]);
        self.notice(icons::CIRCLE_CHECK, &text, "", false);
        if let Some(notice) = self.toasts.first_mut() {
            notice.shows = Some(path.to_path_buf());
            notice.expires = self.time + crate::state::UNDO_TOAST_SECONDS;
        }
        // Nobody waits in front of a window for a film.
        if took > LONG && !self.looked_at {
            self.show_notification_tip(&text, "Modlight", None);
        }
    }
}

/// The card of the downloads at the bottom right. Where the notices above it end.
pub(crate) fn card(ui: &mut Ui, state: &mut AppState, full: Rect) -> f32 {
    let bottom = full.bottom() - 18.0;
    let now = state.time;
    let shown = |fetch: &Fetch| now - fetch.since >= SHOWN_AFTER;
    if state.fetches.is_empty() {
        return bottom;
    }
    let ctx = ui.ctx().clone();
    ctx.request_repaint_after(EVERY);
    if !state.fetches.all.iter().any(shown) {
        return bottom;
    }
    let colors = state.colors.clone();
    let binary = state.app_upload_settings().binary_units;
    let count = state.fetches.all.len();
    let title = match state.fetches.all.as_slice() {
        [one] => format(t(s::MySpace_DownloadStarted), &[Arg::from(&*one.name)]),
        _ => format(t(port::MySpaceFetches), &[Arg::from(count)]),
    };
    let (sum, known) = state.fetches.measure();
    let fraction = known.then(|| (sum.percentage() / 100.0) as f32);
    let detail = if sum.position() == 0 {
        t(port::MySpaceFetchWaits).to_string()
    } else if known {
        transfer_detail(sum, binary)
    } else {
        let size = |bytes: i64| local_size(bytes, binary, 1);
        format!(
            "{}{SEPARATOR}{}/s",
            size(sum.position()),
            size(sum.speed() as i64)
        )
    };

    let size = vec2(352.0, 88.0);
    let corner = pos2(full.right() - 18.0 - size.x, bottom - size.y);
    let rect = Rect::from_min_size(corner, size);
    let mut called_off = false;
    egui::Area::new(Id::new("downloads-from-my-space"))
        .order(Order::Foreground)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(&ctx, |ui| {
            notice_paper(ui, &colors, rect, "downloads-from-my-space");
            let painter = ui.painter().clone();
            let inner = rect.shrink2(vec2(14.0, 12.0));
            let blue = colors.continue_border();
            let icon = icon_galley(ui, icons::DOWNLOAD, 18.0, blue);
            let left = inner.left() + icon.size().x + 11.0;
            painter.galley(pos2(inner.left(), inner.top() + 4.0), icon, blue);

            let look = Look::compact(&colors)
                .height(26.0)
                .radius(6.0)
                .font(12.0, Weight::Normal);
            let cancel = Content::label(if count == 1 {
                t(avalonia::MessageBox_Cancel)
            } else {
                t(port::DownloadsCancelAll)
            });
            let button = vec2(button_width(ui, &look, cancel), look.height);
            let at = pos2(inner.right() - button.x, inner.top());
            let at = Rect::from_min_size(at, button);
            called_off = button_at(ui, &colors, &look, cancel, true, at).clicked();

            let width = at.left() - 11.0 - left;
            let title = trimmed(&title, 13.0, Weight::SemiBold, colors.text(), width, 1);
            let title = layout(ui, title);
            let top = at.center().y - title.size().y / 2.0;
            painter.galley(pos2(left, top), title, colors.text());

            let bar = pos2(left, at.bottom() + 8.0);
            let bar = Rect::from_min_max(bar, pos2(inner.right(), bar.y + 4.0));
            paint_progress(ui, &colors, bar, fraction);
            let quiet = colors.text_secondary();
            let detail = trimmed(&detail, 12.0, Weight::Normal, quiet, bar.width(), 1);
            let detail = layout(ui, detail);
            painter.galley(pos2(left, bar.bottom() + 8.0), detail, quiet);
        });
    if called_off {
        state.fetches.stop();
    }
    rect.top() - 8.0
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::sync::mpsc::{Sender, channel};

    use super::*;
    use crate::commands::Command;
    use crate::myspace::actions::tests::{listing, settle, state_on};
    use crate::state::Effect;
    use crate::tools::tests::click_on;

    /// Promises a thousand bytes to whoever asks and sends ten; the others when it is told.
    fn server() -> (String, Sender<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let (tell, told) = channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let head = "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&[7; 10]);
                if told.recv().is_err() {
                    return;
                }
                let _ = stream.write_all(&[7; 990]);
            }
        });
        (host, tell)
    }

    /// The file "a.png" on its way into `profile`, ten bytes of it there.
    fn under_way(host: &str, profile: &Path) -> AppState {
        let mut state = state_on(host);
        state.env.profile = profile.to_path_buf();
        listing(&mut state, 1, 30, 1, &["a"]);
        state.download("a", None);
        settle(&mut state, |s| {
            s.fetches.all.iter().any(|f| f.progress.received() == 10)
        });
        assert_eq!(state.fetches.percentage(), Some(1.0));
        state
    }

    fn files(profile: &Path) -> usize {
        std::fs::read_dir(profile.join("Downloads"))
            .unwrap()
            .count()
    }

    /// Of a large file nothing showed until it was there, and nothing stopped it.
    #[test]
    fn a_download_shows_how_far_it_is_and_can_be_stopped() {
        let (host, _tell) = server();
        let profile = tempfile::tempdir().unwrap();
        let mut state = under_way(&host, profile.path());
        assert_eq!(files(profile.path()), 1, "what there is of it, hidden");
        state.time += 1.0;

        let mut window = crate::media::render(state, |ui, state| {
            card(ui, state, ui.max_rect());
        });
        let texts = crate::qa_words::texts(&window.output().shapes);
        assert!(texts.contains(&"Downloading a.png...".into()), "{texts:?}");
        assert!(
            texts.iter().any(|t| t.starts_with("10 B of 1")),
            "{texts:?}"
        );
        click_on(&mut window, t(avalonia::MessageBox_Cancel));
        window.run_steps(2);

        let state = window.state_mut();
        assert!(state.fetches.is_empty());
        settle(state, |_| files(profile.path()) == 0);
        assert_eq!(files(profile.path()), 0);
        assert!(state.toasts.is_empty(), "{:?}", state.toasts);
    }

    /// It is there: where, a button shows.
    #[test]
    fn a_file_that_was_saved_can_be_shown() {
        let (host, tell) = server();
        let profile = tempfile::tempdir().unwrap();
        let mut state = under_way(&host, profile.path());
        tell.send(()).unwrap();
        settle(&mut state, |s| s.fetches.is_empty());
        let path = profile.path().join("Downloads").join("a.png");
        assert_eq!(std::fs::read(&path).unwrap(), [7; 1000]);
        assert_eq!(files(profile.path()), 1);
        let shows = state.toasts[0].shows.clone();
        assert_eq!(shows.as_ref(), Some(&path));
        assert!(state.windows.notification.is_none(), "it was quick");
        state.run(Command::ShowInFolder(path.clone()), &Default::default());
        assert!(state.effects.contains(&Effect::Reveal(path.clone())));

        // One that took long, with another program in front.
        state.looked_at = false;
        state.file_saved(&path, 60.0);
        assert!(state.windows.notification.is_some());
    }

    /// Several are one card, which knows how far they are when the server says it of each.
    #[test]
    fn several_downloads_are_one() {
        let mut all = Fetches::default();
        let first = all.begin_at("a", 0.0, Progress::at(30, 100));
        assert_eq!(all.percentage(), Some(30.0));
        let packed = all.begin_at("b.zip", 0.0, Progress::at(10, 0));
        assert_eq!(all.percentage(), None);
        assert_eq!(all.measure().0.position(), 40);
        all.end(packed.id, 1.0);
        all.begin_at("c", 0.0, Progress::at(0, 200));
        assert_eq!(all.percentage(), Some(10.0));
        assert_eq!(all.end(first.id, 5.0), 5.0);
        assert_eq!(all.percentage(), Some(0.0));
        all.stop();
        assert_eq!(all.percentage(), None);
    }

    /// Quitting stopped it without a word.
    #[test]
    fn quitting_over_a_download_is_asked_for_twice() {
        let (host, _tell) = server();
        let profile = tempfile::tempdir().unwrap();
        let mut state = under_way(&host, profile.path());
        let ctx = egui::Context::default();
        assert!(state.quit_has_to_wait());
        assert!(!state.quit_step(true, &ctx), "closed over the download");
        let said = state.windows.notification.as_ref().map(|n| n.text.clone());
        assert_eq!(said.as_deref(), Some(t(port::QuitStopsDownload)));
        assert!(!state.fetches.is_empty(), "it goes on");
        assert!(!state.quit_step(true, &ctx), "a moment to clean up");
        settle(&mut state, |_| files(profile.path()) == 0);
        assert!(state.quit_step(false, &ctx));
        assert_eq!(files(profile.path()), 0);
    }
}

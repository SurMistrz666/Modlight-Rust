//! Not upstream, whose Download tab fetches the first video of a list: the window with the
//! videos behind the address of a YouTube list or channel. They come in as yt-dlp reads the
//! list (`modlight_core::download::listing`), and each chosen one gets a row of its own in the
//! tab.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use egui::{Align2, Id, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_core::config::AppConfig;
use modlight_core::download::error::Failure;
use modlight_core::download::listing::{
    self, Found, LONGEST, ListSpec, ListedVideo, Live, Tab, folder_name,
};
use modlight_core::download::{Destination, DownloadLink, settings};
use modlight_core::icons;
use modlight_core::l10n::{Arg, avalonia, format, port, s, t};
use modlight_core::names::helpers::fold;
use tokio_util::sync::CancellationToken;

use crate::dialogs::chrome::{enter_is_for_the_default, escape_is_for_the_window};
use crate::dialogs::{background, footer_at};
use crate::state::AppState;
use crate::theme::{Colors, Weight};
use crate::widgets::{
    Content, Field, Look, button_at, button_width, job, layout, paint_checkbox, paint_icon,
    paint_progress, paint_text_left, trimmed, wrapped,
};

pub const WIDTH: f32 = 720.0;
pub const HEIGHT: f32 = 640.0;
pub const MIN_WIDTH: f32 = 560.0;
pub const MIN_HEIGHT: f32 = 420.0;

const ROW: f32 = 34.0;
const MARGIN: f32 = 18.0;
const FOOTER: f32 = 64.0;
/// A choice in the footer. With two of them it is higher.
const OPTION: f32 = 28.0;

#[derive(Clone, Debug)]
pub struct Row {
    pub video: ListedVideo,
    pub wanted: bool,
}

impl Row {
    /// Whether it is chosen together with others: a stream that goes on is recorded until its
    /// end, and what is not out yet cannot be fetched at all.
    fn goes_with_others(&self) -> bool {
        self.video.live == Live::No
    }
}

/// A line of what is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    /// Over one of a channel's lists.
    Tab(Tab),
    /// A row, by its place, and its number in its list.
    Video(usize, usize),
}

pub struct ListWindow {
    pub link: DownloadLink,
    pub rows: Vec<Row>,
    /// Those nobody can watch any more.
    pub gone: usize,
    pub reading: bool,
    pub failure: Option<Failure>,
    pub filter: String,
    pub into_folder: bool,
    pub numbered: bool,
    /// Whether what is still to come is wanted.
    take_new: bool,
    /// What the list shows now, and for what filter and how many rows that was made.
    lines: Vec<Line>,
    made_for: (String, usize),
    /// The row that was clicked last: Shift reaches from there.
    clicked: Option<usize>,
    /// The search had the keyboard when it was drawn last: the Escape that takes it away from
    /// there is for the search.
    searching: bool,
    /// Asked for again while it was open.
    pub come_forward: bool,
    heard: Arc<Mutex<Vec<Found>>>,
    cancel: CancellationToken,
}

/// Closed in any way, it wants to hear no more.
impl Drop for ListWindow {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// What a click asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Take,
    Again,
    SignIn,
    Close,
}

impl ListWindow {
    pub fn new(link: DownloadLink, config: &AppConfig) -> ListWindow {
        ListWindow {
            take_new: !listing::is_endless(&link),
            link,
            rows: Vec::new(),
            gone: 0,
            reading: true,
            failure: None,
            filter: String::new(),
            into_folder: settings::list_in_folder(config),
            numbered: settings::list_numbered(config),
            lines: Vec::new(),
            made_for: (String::new(), 0),
            clicked: None,
            searching: false,
            come_forward: false,
            heard: Arc::default(),
            cancel: CancellationToken::new(),
        }
    }

    /// The name of the list, once a video of it is known.
    pub fn name(&self) -> &str {
        self.rows.first().map_or("", |row| &row.video.list)
    }

    /// Whether the place of a video says something: a channel begins with its newest.
    fn has_an_order(&self) -> bool {
        !listing::is_endless(&self.link)
    }

    /// The videos to fetch, in the order of the list.
    pub fn chosen(&self) -> impl Iterator<Item = &ListedVideo> {
        self.rows
            .iter()
            .filter(|row| row.wanted)
            .map(|row| &row.video)
    }

    /// What yt-dlp said since the last frame.
    fn take_in(&mut self) {
        let heard = self.heard.lock().map(|mut all| std::mem::take(&mut *all));
        self.add(heard.unwrap_or_default());
    }

    pub fn add(&mut self, found: Vec<Found>) {
        if found.is_empty() {
            return;
        }
        let rows = self.rows.iter().map(|row| row.video.link.url.clone());
        let mut known: HashSet<String> = rows.collect();
        for one in found {
            match one {
                Found::Gone => self.gone += 1,
                // A list can hold a video twice, and a channel a stream among its videos.
                Found::Video(video) if known.insert(video.link.url.clone()) => {
                    let mut row = Row {
                        video,
                        wanted: false,
                    };
                    row.wanted = self.take_new && row.goes_with_others();
                    self.rows.push(row);
                }
                Found::Video(_) => {}
            }
        }
    }

    /// The lines for the filter as it is now.
    fn make_lines(&mut self) {
        let made_for = (self.filter.clone(), self.rows.len());
        if self.made_for == made_for {
            return;
        }
        let filter = fold(&self.filter);
        let words: Vec<&str> = filter.split_whitespace().collect();
        // One list needs no heading.
        let tabs = self.rows.first().zip(self.rows.last());
        let tabs = tabs.is_some_and(|(first, last)| first.video.tab != last.video.tab);
        self.lines.clear();
        let (mut tab, mut number, mut headed) = (None, 0, None);
        for (at, row) in self.rows.iter().enumerate() {
            if row.video.tab != tab {
                (tab, number) = (row.video.tab, 0);
            }
            number += 1;
            let title = fold(&row.video.title);
            if !words.iter().all(|word| title.contains(word)) {
                continue;
            }
            if let Some(tab) = tab.filter(|tab| tabs && headed != Some(*tab)) {
                self.lines.push(Line::Tab(tab));
                headed = Some(tab);
            }
            self.lines.push(Line::Video(at, number));
        }
        self.made_for = made_for;
    }

    /// The rows on show that are chosen together, or those of one of a channel's lists.
    fn shown(&self, of: Option<Tab>) -> Vec<usize> {
        let rows = self.lines.iter().filter_map(|line| match line {
            Line::Video(at, _) => Some(*at),
            Line::Tab(_) => None,
        });
        let is = |row: &Row| row.goes_with_others() && (of.is_none() || row.video.tab == of);
        rows.filter(|at| is(&self.rows[*at])).collect()
    }

    fn all_wanted(&self, rows: &[usize]) -> bool {
        !rows.is_empty() && rows.iter().all(|at| self.rows[*at].wanted)
    }

    fn want(&mut self, rows: &[usize], wanted: bool) {
        for at in rows {
            self.rows[*at].wanted = wanted;
        }
    }

    /// A click on a row, or with Shift on all from the last one clicked to it.
    fn click(&mut self, at: usize, reach: bool) {
        let wanted = !self.rows[at].wanted;
        self.rows[at].wanted = wanted;
        if let Some(from) = self.clicked.replace(at).filter(|_| reach) {
            let mut rows = self.shown(None);
            rows.retain(|row| (from.min(at)..=from.max(at)).contains(row));
            self.want(&rows, wanted);
        }
    }

    /// What is known of the list, in one line.
    fn summary(&self) -> String {
        if self.rows.is_empty() {
            return self.link.url.clone();
        }
        let count = |key, number: usize| format(t(key), &[Arg::from(number)]);
        let mut parts = vec![count(port::DownloadListCount, self.rows.len())];
        let (chosen, seconds) = self.chosen().fold((0, 0), |(count, seconds), video| {
            (count + 1, seconds + i64::from(video.seconds.unwrap_or(0)))
        });
        if chosen > 0 {
            let mut chosen = count(port::DownloadListChosen, chosen);
            if seconds > 0 {
                chosen += &format!(" ({})", length(seconds));
            }
            parts.push(chosen);
        }
        if self.gone > 0 {
            parts.push(count(port::DownloadListGone, self.gone));
        }
        let of = |tab| self.rows.iter().filter(|row| row.video.tab == tab).count();
        let tabs = [
            None,
            Some(Tab::Videos),
            Some(Tab::Streams),
            Some(Tab::Shorts),
        ];
        if tabs.into_iter().any(|tab| of(tab) + self.gone >= LONGEST) {
            parts.push(count(port::DownloadListCut, LONGEST));
        }
        parts.join(" · ")
    }
}

fn length(seconds: i64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn tab_name(tab: Tab) -> &'static str {
    t(match tab {
        Tab::Videos => port::DownloadListVideos,
        Tab::Streams => port::DownloadListStreams,
        Tab::Shorts => port::DownloadListShorts,
    })
}

// ------------------------------------------------------------------ what it does

impl AppState {
    /// The videos of the list at `link`, to choose from.
    pub fn downloads_open_list(&mut self, link: DownloadLink) {
        let mut window = ListWindow::new(link, &self.config);
        window.come_forward = self.downloads.list.is_some();
        self.downloads.list = Some(window);
        self.downloads_read_list();
    }

    /// Read the list of the open window, from its beginning.
    pub fn downloads_read_list(&mut self) {
        let Some(window) = &mut self.downloads.list else {
            return;
        };
        window.cancel.cancel();
        window.cancel = CancellationToken::new();
        window.heard = Arc::default();
        window.rows.clear();
        window.clicked = None;
        (window.gone, window.reading, window.failure) = (0, true, None);
        let (cancel, heard) = (window.cancel.clone(), window.heard.clone());
        let link = window.link.clone();
        if self.mode == crate::app::Mode::Shot {
            return;
        }
        let Some(tool) = self.downloads_tool() else {
            self.downloads.list = None;
            return;
        };
        let spec = ListSpec {
            tool,
            cookies: self.cookies().file_for(&link),
            link,
        };
        let (profile, waker) = (self.env.profile.clone(), self.rt.waker());
        self.rt.spawn(async move {
            let said = heard.clone();
            let found = move |one| {
                if let Ok(mut all) = said.lock() {
                    all.push(one);
                }
                waker();
            };
            let ended = listing::read(&spec, &profile, found, &cancel).await;
            move |state: &mut AppState, _: &egui::Context| {
                let window = state.downloads.list.as_mut();
                // Closed, or reading another list since.
                let Some(window) = window.filter(|window| Arc::ptr_eq(&window.heard, &heard))
                else {
                    return;
                };
                window.take_in();
                window.reading = false;
                window.failure = ended.err();
            }
        });
    }

    /// A session was captured: a list that could not be read without one is read again.
    pub fn downloads_list_signed_in(&mut self) {
        let failure = |window: &ListWindow| window.failure.as_ref().map(|f| f.needs_sign_in);
        if self.downloads.list.as_ref().and_then(failure) == Some(true) {
            self.downloads_read_list();
        }
    }

    pub fn downloads_list_answered(&mut self, answer: Answer) {
        match answer {
            Answer::Take => self.downloads_take_chosen(),
            Answer::Again => self.downloads_read_list(),
            Answer::SignIn => self.downloads_sign_in(),
            Answer::Close => self.downloads.list = None,
        }
    }

    /// A row for each of the chosen videos.
    fn downloads_take_chosen(&mut self) {
        // The window stays when the choice of a folder is closed.
        let Some(folder) = self.downloads_folder() else {
            return;
        };
        let Some(window) = self.downloads.list.take() else {
            return;
        };
        let own = folder_name(window.name()).filter(|_| window.into_folder);
        let own = own.unwrap_or_default();
        let folder = folder.join(&own);
        // One alone is as any other: its notice names it.
        let alone = window.chosen().nth(1).is_none();
        let digits = window.rows.len().to_string().len().max(2);
        let numbered = window.numbered && window.has_an_order();
        let destination = settings::destination(&self.config);
        let format = settings::current_format(&self.config);
        let mut count = 0;
        for (at, Row { video, .. }) in window.rows.iter().enumerate().filter(|(_, r)| r.wanted) {
            let queue = &self.downloads.queue;
            if queue.has(&video.link, &folder, destination, format) {
                continue;
            }
            let id = self.downloads_add(video.link.clone(), &folder);
            if let Some(item) = self.downloads.queue.get_mut(id) {
                item.named(&video.title);
                if !alone {
                    item.list.name = window.name().to_string();
                }
                if numbered {
                    item.list.prefix = format!("{:0digits$} - ", at + 1);
                }
                item.list.folder = own.clone();
            }
            count += 1;
        }
        self.downloads.queue.stand_as_a_list(count);
        self.downloads_asked();
    }

    /// The last video of a list is there: one notice for all of them.
    pub fn downloads_list_done(&mut self, id: u64) {
        use modlight_core::download::item::State;
        let queue = &self.downloads.queue;
        let Some(item) = queue.get(id).filter(|item| !item.list.name.is_empty()) else {
            return;
        };
        if queue
            .others_of_its_list(id)
            .any(|other| !other.is_finished())
        {
            return;
        }
        let all = || queue.others_of_its_list(id).chain([item]);
        let count = |state| all().filter(|item| item.state == state).count();
        if count(State::Completed) == 0 || item.destination != Destination::Disk {
            return;
        }
        let text = match count(State::Failed) {
            0 => item.list.name.clone(),
            failed => format(
                t(port::DownloadListSavedSome),
                &[Arg::from(item.list.name.as_str()), Arg::from(failed)],
            ),
        };
        let folder = item.folder.clone();
        self.download_list_notice(&folder, text);
    }
}

// ------------------------------------------------------------------ drawing

/// The whole window. Returns what a click asked for.
pub fn window_ui(ui: &mut Ui, state: &mut AppState) -> Option<Answer> {
    let colors = state.colors.clone();
    let signing_in = state.downloads.signing_in;
    let window = state.downloads.list.as_mut()?;
    window.take_in();
    let mut answer = None;
    if escape_is_for_the_window(ui) {
        if window.searching && !window.filter.is_empty() {
            window.filter.clear();
        } else {
            answer = Some(Answer::Close);
        }
    }
    background(ui, &colors);
    let full = ui.max_rect();
    let (left, right) = (full.left() + MARGIN, full.right() - MARGIN);
    let width = right - left;
    let painter = ui.painter().clone();
    let mut y = full.top() + 16.0;

    // --- the list's name and what is known of it
    let title = match window.name() {
        "" if window.reading => t(port::DownloadListReading),
        "" => t(port::DownloadListTitle),
        name => name,
    };
    let line = trimmed(title, 19.0, Weight::SemiBold, colors.heading(), width, 1);
    let title = layout(ui, line);
    let height = title.size().y;
    painter.galley(pos2(left, y), title, colors.heading());
    y += height + 3.0;
    let color = colors.text_secondary();
    let line = wrapped(&window.summary(), 13.0, Weight::Normal, color, width);
    let summary = layout(ui, line);
    let height = summary.size().y;
    painter.galley(pos2(left, y), summary, color);
    y += height + 8.0;
    if window.reading {
        let bar = Rect::from_min_size(pos2(left, y), vec2(width, 4.0));
        paint_progress(ui, &colors, bar, None);
        // The bar moves.
        ui.ctx().request_repaint();
    }
    y += 4.0 + 8.0;

    let folder = folder_name(window.name());
    let numbers = !window.rows.is_empty() && window.has_an_order();
    let options = usize::from(folder.is_some()) + usize::from(numbers);
    let options = OPTION * options as f32;
    let footer = FOOTER.max(options + 28.0);
    let bar = Rect::from_min_max(pos2(full.left(), full.bottom() - footer), full.max);
    let mut area = Rect::from_min_max(pos2(left, y), pos2(right, bar.top() - 14.0));
    let mut found = false;
    if window.rows.is_empty() {
        answer = answer.or(nothing(ui, &colors, window, area, signing_in));
    } else {
        if let Some(failure) = &window.failure {
            // What was read before it is there.
            let text = format(
                t(port::DownloadListBroken),
                &[Arg::from(failure.message.as_str())],
            );
            let look = Look::chip(&colors);
            let again = Content::both(icons::ROTATE_CW, t(s::Download_Retry));
            let button = vec2(button_width(ui, &look, again), 40.0);
            let color = colors.cancel_border();
            let room = width - button.x - 12.0;
            let text = layout(ui, wrapped(&text, 13.0, Weight::Normal, color, room));
            let height = text.size().y.max(button.y);
            let at = pos2(left, area.top() + (height - text.size().y) / 2.0);
            painter.galley(at, text, color);
            let at = Rect::from_min_size(pos2(right - button.x, area.top()), button);
            let again = Content::both(icons::ROTATE_CW, t(s::Download_Retry));
            if button_at(ui, &colors, &look, again, true, at).clicked() {
                answer = Some(Answer::Again);
            }
            area.min.y += height + 10.0;
        }
        found = window.videos(ui, &colors, area);
    }

    // --- the footer
    footer_at(ui, &colors, bar);
    let count = window.chosen().count();
    let (plain, primary) = (Look::compact(&colors), Look::primary(&colors));
    let take = match count {
        0 => t(s::Download_Start).to_string(),
        count => format(t(port::DownloadListTake), &[Arg::from(count)]),
    };
    let take = Content::both(icons::DOWNLOAD, &take);
    let cancel = Content::label(t(avalonia::MessageBox_Cancel));
    let mut x = right;
    let mut place = |width: f32| {
        x -= width + 8.0;
        Rect::from_min_size(pos2(x + 8.0, bar.center().y - 20.0), vec2(width, 40.0))
    };
    // Before there is a video there is nothing to fetch.
    let take_at = (!window.rows.is_empty()).then(|| place(button_width(ui, &primary, take)));
    let cancel_at = place(button_width(ui, &plain, cancel));
    let mut y = bar.center().y - options / 2.0;
    let mut option = |text: &str, wanted: &mut bool| {
        let room = (cancel_at.left() - 12.0 - left - 28.0).max(20.0);
        let color = colors.text();
        let line = layout(ui, trimmed(text, 13.0, Weight::Normal, color, room, 1));
        let at = Rect::from_min_size(pos2(left, y), vec2(28.0 + line.size().x, OPTION));
        let id = Id::new(("download-list-option", text));
        let mut response = check_line(ui, &colors, at, id, *wanted, text);
        if line.elided {
            response = response.on_hover_text(text);
        }
        *wanted ^= response.clicked();
        paint_text_left(&painter, at.left() + 28.0, at.center().y, line, color);
        y += OPTION;
    };
    if let Some(folder) = folder {
        let text = format(t(port::DownloadListFolder), &[Arg::from(folder.as_str())]);
        option(&text, &mut window.into_folder);
    }
    if numbers {
        option(t(port::DownloadListNumbers), &mut window.numbered);
    }
    if button_at(ui, &colors, &plain, cancel, true, cancel_at).clicked() {
        answer = Some(Answer::Close);
    }
    let pressed =
        take_at.is_some_and(|at| button_at(ui, &colors, &primary, take, count > 0, at).clicked());
    let entered = answer.is_none() && !found && enter_is_for_the_default(ui);
    if pressed || (count > 0 && entered) {
        answer = Some(Answer::Take);
    }

    let (into_folder, numbered) = (window.into_folder, window.numbered);
    let config = &mut state.config;
    if into_folder != settings::list_in_folder(config) {
        settings::set_list_in_folder(config, into_folder);
        state.config_dirty = true;
    }
    if numbered != settings::list_numbered(config) {
        settings::set_list_numbered(config, numbered);
        state.config_dirty = true;
    }
    answer
}

/// A box and the room for words after it, clicked as one. `None` cannot be checked.
fn check_line(
    ui: &Ui,
    colors: &Colors,
    rect: Rect,
    id: Id,
    checked: impl Into<Option<bool>>,
    label: &str,
) -> Response {
    let checked = checked.into();
    let (enabled, checked) = (checked.is_some(), checked.unwrap_or(false));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, checked, label)
    });
    let at = pos2(rect.left(), rect.center().y - 10.0);
    let square = Rect::from_min_size(at, vec2(20.0, 20.0));
    paint_checkbox(ui, colors, square, checked, response.hovered(), enabled);
    if response.has_focus() {
        let ring = Stroke::new(2.0, colors.focus());
        let around = square.expand(1.0);
        ui.painter()
            .rect_stroke(around, 5.0, ring, StrokeKind::Outside);
    }
    response
}

/// In place of the list: it is being read, could not be, or is of no videos.
fn nothing(
    ui: &mut Ui,
    colors: &Colors,
    window: &ListWindow,
    area: Rect,
    signing_in: bool,
) -> Option<Answer> {
    if window.reading {
        return None;
    }
    let mut buttons = vec![(icons::ROTATE_CW, t(s::Download_Retry), Answer::Again)];
    let (text, color) = match &window.failure {
        Some(failure) => {
            if failure.needs_sign_in && !signing_in {
                buttons.push((icons::LOG_IN, t(s::Download_SignIn), Answer::SignIn));
            }
            (failure.message.as_str(), colors.cancel_border())
        }
        None => (t(port::DownloadListNothing), colors.text_secondary()),
    };
    let width = (area.width() - 40.0).min(460.0);
    let mut line = wrapped(text, 14.0, Weight::Normal, color, width);
    line.halign = egui::Align::Center;
    let text = layout(ui, line);
    let top = area.center().y - (text.size().y + 16.0 + 40.0) / 2.0;
    let below = top + text.size().y + 16.0;
    ui.painter().galley(pos2(area.center().x, top), text, color);
    let look = Look::chip(colors);
    let width = |icon, label| button_width(ui, &look, Content::both(icon, label));
    let widths: Vec<f32> = (buttons.iter())
        .map(|(icon, label, _)| width(*icon, label))
        .collect();
    let all = widths.iter().sum::<f32>() + 8.0 * (widths.len() as f32 - 1.0);
    let mut x = area.center().x - all / 2.0;
    let mut asked = None;
    for ((icon, label, answer), width) in buttons.into_iter().zip(widths) {
        let at = Rect::from_min_size(pos2(x, below), vec2(width, 40.0));
        if button_at(ui, colors, &look, Content::both(icon, label), true, at).clicked() {
            asked = Some(answer);
        }
        x += width + 8.0;
    }
    asked
}

impl ListWindow {
    /// The box for all, the search, and the videos. Returns whether Enter was pressed in the
    /// search.
    fn videos(&mut self, ui: &mut Ui, colors: &Colors, area: Rect) -> bool {
        let field = Rect::from_min_size(
            pos2(area.right() - (area.width() * 0.45).min(280.0), area.top()),
            vec2((area.width() * 0.45).min(280.0), 34.0),
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field));
        let search = Id::new("download-list-search");
        if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
            ui.memory_mut(|m| m.request_focus(search));
        }
        let response = Field {
            hint: t(port::DownloadListSearch),
            height: field.height(),
            width: Some(field.width()),
            padding_x: 10.0,
            id: Some(search),
            ..Field::new(&mut self.filter)
        }
        .show(&mut child, colors);
        self.searching = response.has_focus();
        let entered = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        self.make_lines();

        let shown = self.shown(None);
        let all = self.all_wanted(&shown);
        let key = match self.filter.trim() {
            "" => port::DownloadListAll,
            _ => port::DownloadListAllFound,
        };
        let label = format(t(key), &[Arg::from(shown.len())]);
        let line = layout(ui, job(&label, 13.0, Weight::SemiBold, colors.text()));
        let at = Rect::from_min_size(
            pos2(area.left() + 11.0, area.top()),
            vec2(28.0 + line.size().x, field.height()),
        );
        if check_line(ui, colors, at, Id::new("download-list-all"), all, &label).clicked() {
            self.want(&shown, !all);
            if self.filter.trim().is_empty() {
                self.take_new = !all;
            }
        }
        let y = at.center().y;
        paint_text_left(ui.painter(), at.left() + 28.0, y, line, colors.text());

        let list = Rect::from_min_max(pos2(area.left(), field.bottom() + 10.0), area.max);
        let painter = ui.painter().clone();
        painter.rect_filled(list, 10.0, colors.background_panel());
        let border = Stroke::new(1.0, colors.border());
        painter.rect_stroke(list, 10.0, border, StrokeKind::Inside);
        if self.lines.is_empty() {
            let text = t(port::DownloadListNoMatch);
            let line = layout(ui, job(text, 13.0, Weight::Normal, colors.text_secondary()));
            let at = Align2::CENTER_CENTER.anchor_size(list.center(), line.size());
            painter.galley(at.min, line, colors.text_secondary());
            return entered;
        }
        let list = Rect::from_min_max(list.min + vec2(1.0, 5.0), list.max - vec2(3.0, 5.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
        child.spacing_mut().item_spacing.y = 0.0;
        child.set_clip_rect(list.intersect(ui.clip_rect()));
        let mut click = None;
        egui::ScrollArea::vertical()
            .id_salt(("download-list", &self.filter))
            .auto_shrink([false, false])
            .show_rows(&mut child, ROW, self.lines.len(), |ui, range| {
                for line in &self.lines[range] {
                    let (rect, _) = ui.allocate_exact_size(vec2(list.width(), ROW), Sense::hover());
                    if self.line(ui, colors, *line, rect).clicked() {
                        click = Some((*line, ui.input(|i| i.modifiers.shift)));
                    }
                }
            });
        match click {
            Some((Line::Video(at, _), reach)) => self.click(at, reach),
            Some((Line::Tab(tab), _)) => {
                let rows = self.shown(Some(tab));
                self.want(&rows, !self.all_wanted(&rows));
            }
            None => {}
        }
        entered
    }

    fn line(&self, ui: &Ui, colors: &Colors, line: Line, rect: Rect) -> Response {
        let inner = rect.shrink2(vec2(10.0, 0.0));
        let y = rect.center().y;
        let text = |text: &str, size, weight, color, width: f32| {
            layout(ui, trimmed(text, size, weight, color, width.max(20.0), 1))
        };
        let (at, number) = match line {
            Line::Tab(tab) => {
                let label = tab_name(tab);
                let all = self.all_wanted(&self.shown(Some(tab)));
                let id = Id::new(("download-list-tab", label));
                let response = check_line(ui, colors, inner, id, all, label);
                let color = colors.text();
                let label = text(label, 13.0, Weight::SemiBold, color, inner.width() - 28.0);
                paint_text_left(ui.painter(), inner.left() + 28.0, y, label, color);
                return response;
            }
            Line::Video(at, number) => (at, number),
        };
        let Row { video, wanted } = &self.rows[at];
        if ui.rect_contains_pointer(rect) {
            let hover = colors.control_background_hover();
            ui.painter()
                .rect_filled(rect.shrink2(vec2(4.0, 0.0)), 6.0, hover);
        }
        let id = Id::new(("download-list-video", at));
        // What is not out yet cannot be fetched.
        let wanted = (video.live != Live::Later).then_some(*wanted);
        let response = check_line(ui, colors, inner, id, wanted, &video.title);
        let painter = ui.painter();
        let dim = colors.text_secondary();
        let mut right = inner.right() - 4.0;
        let time = video
            .seconds
            .map(|seconds| length(seconds.into()))
            .unwrap_or_default();
        let time = text(&time, 12.0, Weight::Normal, dim, 80.0);
        right -= time.size().x;
        paint_text_left(painter, right, y, time, dim);
        let tag = match video.live {
            Live::No => None,
            Live::Now => Some((icons::RADIO, port::DownloadListLive)),
            Live::Later => Some((icons::CLOCK, port::DownloadListLater)),
        };
        if let Some((icon, key)) = tag {
            let ink = colors.accent_ink();
            let tag = text(t(key), 12.0, Weight::SemiBold, ink, 160.0);
            right -= 10.0 + tag.size().x;
            paint_text_left(painter, right, y, tag, ink);
            right -= 5.0 + 14.0;
            paint_icon(ui, painter, pos2(right + 7.0, y), icon, 14.0, ink);
        }
        let count = |number: usize| text(&number.to_string(), 12.0, Weight::Normal, dim, 60.0);
        // Room for the last number too: the titles stand in one line below each other.
        let left = inner.left() + 30.0 + count(self.rows.len()).size().x;
        let number = count(number);
        paint_text_left(painter, left - number.size().x, y, number, dim);
        let color = colors.text();
        let left = left + 10.0;
        let title = text(
            &video.title,
            13.0,
            Weight::Normal,
            color,
            right - 12.0 - left,
        );
        let cut = title.elided;
        paint_text_left(painter, left, y, title, color);
        if cut {
            return response.on_hover_text(&video.title);
        }
        response
    }
}

/// QA: a window that has read `found`.
pub fn qa_window(url: &str, found: Vec<Found>, reading: bool) -> ListWindow {
    let link = DownloadLink::parse(url).expect("a fixture address");
    let mut window = ListWindow::new(link, &AppConfig::default());
    window.add(found);
    window.reading = reading;
    window
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qa_words::texts;
    use crate::tools::tests::click_on;
    use egui_kittest::Harness;

    const LIST: &str = "https://www.youtube.com/playlist?list=PL1";

    fn video(title: &str, tab: Option<Tab>, live: Live) -> Found {
        let id: String = title.chars().filter(char::is_ascii_alphanumeric).collect();
        Found::Video(ListedVideo {
            link: DownloadLink::parse(&format!("https://youtu.be/{id}")).unwrap(),
            title: title.into(),
            seconds: Some(60),
            live,
            list: "A list".into(),
            tab,
        })
    }

    fn list(titles: &[&str]) -> Vec<Found> {
        let videos = titles.iter().map(|title| video(title, None, Live::No));
        videos.collect()
    }

    fn chosen(window: &ListWindow) -> Vec<&str> {
        window.chosen().map(|video| video.title.as_str()).collect()
    }

    /// The window drawn, and what it answered last.
    fn drawn(window: ListWindow) -> Harness<'static, (AppState, Option<Answer>)> {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.downloads.list = Some(window);
        crate::media::render((state, None), |ui, (state, answer)| {
            *answer = window_ui(ui, state).or(*answer);
        })
    }

    fn window<'a>(harness: &'a Harness<'static, (AppState, Option<Answer>)>) -> &'a ListWindow {
        harness.state().0.downloads.list.as_ref().unwrap()
    }

    #[test]
    fn the_videos_of_a_list_are_chosen_as_a_person_does() {
        let mut found = list(&["one", "two", "three", "four", "five"]);
        found.push(Found::Gone);
        found.extend(list(&["two"]));
        let mut all = qa_window(LIST, found, true);
        all.make_lines();
        assert_eq!(chosen(&all), ["one", "two", "three", "four", "five"]);
        assert!(all.summary().contains("5:00"), "{}", all.summary());
        assert_eq!((all.gone, all.name()), (1, "A list"));

        // Shift reaches from the row clicked before, in both directions.
        all.click(1, false);
        all.click(3, true);
        assert_eq!(chosen(&all), ["one", "five"]);
        all.click(2, true);
        assert_eq!(chosen(&all), ["one", "three", "four", "five"]);
        // Once all are taken off, what is still read is not wanted either.
        all.take_new = false;
        all.add(list(&["six"]));
        all.make_lines();
        assert_eq!(chosen(&all).last(), Some(&"five"));
        assert_eq!(all.lines.last(), Some(&Line::Video(5, 6)));

        // What is searched for keeps its number, and "all" are those that were found.
        all.filter = "O".into();
        all.make_lines();
        let lines = [(0, 1), (1, 2), (3, 4)].map(|(at, number)| Line::Video(at, number));
        assert_eq!(all.lines, lines);
        let shown = all.shown(None);
        all.want(&shown, false);
        assert_eq!(chosen(&all), ["three", "five"]);
    }

    /// A channel is thousands of videos: nothing of it is wanted until it is chosen, and with
    /// others never a stream that goes on, which would be recorded to its end.
    #[test]
    fn of_a_channel_nothing_is_wanted_at_first() {
        let (videos, streams) = (Some(Tab::Videos), Some(Tab::Streams));
        let found = vec![
            video("first", videos, Live::No),
            video("second", videos, Live::No),
            video("now", streams, Live::Now),
            video("later", streams, Live::Later),
            video("last week", streams, Live::No),
        ];
        let channel = qa_window("https://www.youtube.com/@someone", found, false);
        assert!(chosen(&channel).is_empty());
        let mut harness = drawn(channel);
        let words = |harness: &Harness<_>| texts(&harness.output().shapes).join("\n");
        for text in [t(port::DownloadListVideos), t(port::DownloadListStreams)] {
            assert!(words(&harness).contains(text), "{text}");
        }
        click_on(&mut harness, t(port::DownloadListStreams));
        assert_eq!(chosen(window(&harness)), ["last week"]);
        click_on(&mut harness, &format(t(port::DownloadListAll), &[3.into()]));
        assert_eq!(chosen(window(&harness)), ["first", "second", "last week"]);
        click_on(&mut harness, "now");
        assert_eq!(chosen(window(&harness)).len(), 4);
        click_on(&mut harness, "later");
        assert_eq!(
            chosen(window(&harness)).len(),
            4,
            "there is nothing to fetch"
        );
        click_on(&mut harness, &format(t(port::DownloadListAll), &[3.into()]));
        assert_eq!(chosen(window(&harness)), ["now"]);
    }

    /// Enter fetches and Escape closes, but in the search they are for the search.
    #[test]
    fn the_keys_of_the_search_are_its_own() {
        let mut harness = drawn(qa_window(LIST, list(&["one", "two"]), false));
        let press = |harness: &mut Harness<'static, (AppState, Option<Answer>)>, key| {
            harness.key_press(key);
            harness.run_steps(3);
            harness.state_mut().1.take()
        };
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(2);
        harness.event(egui::Event::Text("tw".into()));
        harness.run_steps(2);
        assert_eq!(window(&harness).lines, [Line::Video(1, 2)]);
        assert_eq!(press(&mut harness, egui::Key::Enter), None);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::F);
        harness.run_steps(2);
        assert_eq!(press(&mut harness, egui::Key::Escape), None);
        assert_eq!(window(&harness).lines.len(), 2);
        assert_eq!(press(&mut harness, egui::Key::Enter), Some(Answer::Take));
        assert_eq!(press(&mut harness, egui::Key::Escape), Some(Answer::Close));

        // Nothing chosen, nothing to fetch.
        harness
            .state_mut()
            .0
            .downloads
            .list
            .as_mut()
            .unwrap()
            .rows
            .clear();
        assert_eq!(press(&mut harness, egui::Key::Enter), None);
    }

    /// The videos of a list that are for Modlight had no folder there.
    #[test]
    fn a_list_has_its_folder_on_modlight_too() {
        use crate::myspace::actions::tests::{Shelf, settle};
        let dir = tempfile::tempdir().unwrap();
        let (mut state, shelf) = Shelf::new(&[], &[]).serve();
        state.mode = crate::app::Mode::Shot;
        settings::set_destination(&mut state.config, Destination::Modlight);
        let mut window = qa_window(LIST, list(&["one", "two"]), false);
        window.into_folder = true;
        state.downloads.list = Some(window);
        state.downloads_list_answered(Answer::Take);
        let ids: Vec<u64> = state.downloads.queue.items().iter().map(|i| i.id).collect();
        for (count, id) in ids.into_iter().enumerate() {
            let file = dir.path().join(format!("{count}.mp4"));
            std::fs::write(&file, "video").unwrap();
            state.download_upload(id, &file);
            settle(&mut state, |s| s.uploads.tasks.tasks.len() > count);
        }
        // (Of the stand-in server, a folder's id is its name.)
        let tasks = state.uploads.tasks.tasks.iter();
        let folders: Vec<_> = tasks
            .map(|task| task.info().settings.modlight_folder_id.clone())
            .collect();
        assert_eq!(folders, [Some("A list".to_string()), Some("A list".into())]);
        let asked = &shelf.lock().unwrap().asked;
        let made = asked.iter().filter(|a| a.starts_with("POST /api/folders"));
        assert_eq!(made.count(), 1, "{asked:?}");
    }

    /// The address of a list fetched its first video.
    #[cfg(unix)]
    #[test]
    fn the_address_of_a_list_becomes_a_row_for_each_video() {
        use crate::download_tab::tests::{app, stand_in, until};
        use modlight_core::download::item::State;
        let profile = tempfile::tempdir().unwrap();
        let say = |id: &str, title: &str| {
            format!(
                r#"echo '@MV|{{"ie_key": "Youtube", "url": "https://www.youtube.com/watch?v={id}", "title": "{title}", "playlist_title": "Kurs: część 1"}}'; "#
            )
        };
        let videos: String = [("aaaaaaaaaaa", "First"), ("bbbbbbbbbbb", "Second")]
            .iter()
            .chain([("ccccccccccc", "Third"), ("ddddddddddd", "Fourth")].iter())
            .map(|(id, title)| say(id, title))
            .collect();
        // The third one cannot be fetched.
        stand_in(
            profile.path(),
            &format!(
                "case \"$*\" in\n*--flat-playlist*) {videos} exit 0;;\n\
                 *ccccccccccc*) echo 'ERROR: [youtube] No.' >&2; exit 1;;\nesac\n\
                 for url in \"$@\"; do id=\"${{url##*=}}\"; done\n\
                 echo v > \"$folder/$id.mp4\"\necho \"@MF|$folder/$id.mp4\""
            ),
        );
        let mut app = app(profile.path());
        app.downloads_refresh_tools();
        app.downloads.tools.ffmpeg = Some("/bin/ffmpeg".into());
        app.downloads.url_text = LIST.into();
        app.downloads_start();
        until(&mut app, |app| {
            let window = app.downloads.list.as_mut().expect("it is read");
            window.take_in();
            !window.reading
        });
        let window = app.downloads.list.as_mut().unwrap();
        assert!(window.failure.is_none());
        assert_eq!(chosen(window), ["First", "Second", "Third", "Fourth"]);
        window.click(1, false);
        window.numbered = true;
        app.downloads_list_answered(Answer::Take);
        assert!(app.downloads.list.is_none() && app.downloads.url_text.is_empty());
        let rows = |app: &AppState| -> Vec<(String, State)> {
            let rows = app.downloads.queue.items().iter();
            rows.map(|row| (row.title.clone(), row.state)).collect()
        };
        assert_eq!(
            rows(&app)
                .iter()
                .map(|row| row.0.as_str())
                .collect::<Vec<_>>(),
            ["First", "Third", "Fourth"]
        );
        until(&mut app, |app| {
            // One notice, when the last one is there.
            let done = app
                .downloads
                .queue
                .items()
                .iter()
                .all(|row| row.is_finished());
            assert!(done || app.windows.notification.is_none());
            done && app.windows.notification.is_some()
        });
        let states: Vec<State> = rows(&app).into_iter().map(|row| row.1).collect();
        assert_eq!(states, [State::Completed, State::Failed, State::Completed]);
        // By their places in the list, not among those that were chosen.
        let items = app.downloads.queue.items().iter();
        let prefixes: Vec<&str> = items.map(|row| row.list.prefix.as_str()).collect();
        assert_eq!(prefixes, ["01 - ", "03 - ", "04 - "]);
        let folder = profile.path().join("Downloads").join("Kurs część 1");
        assert!(folder.join("aaaaaaaaaaa.mp4").is_file());
        assert!(!folder.join("bbbbbbbbbbb.mp4").exists());
        let notice = app.windows.notification.as_ref().unwrap();
        assert_eq!(notice.title, t(port::DownloadListSaved));
        assert!(notice.text.contains("Kurs: część 1") && notice.text.contains('1'));
        assert_eq!(notice.file_path, folder.display().to_string());

        // A channel begins with its newest video: a place in it says nothing.
        app.mode = crate::app::Mode::Shot;
        app.downloads.queue.clear_finished();
        let mut channel = qa_window("https://www.youtube.com/@someone", list(&["aaa"]), false);
        (channel.numbered, channel.rows[0].wanted) = (true, true);
        app.downloads.list = Some(channel);
        app.downloads_list_answered(Answer::Take);
        assert_eq!(app.downloads.queue.items()[0].list.prefix, "");
        app.downloads.queue.cancel_all();
        app.downloads.queue.discard_canceled();

        // Asked for again while they wait: not a second time.
        let found = list(&["aaa", "bbb"]);
        for expected in [2, 2] {
            app.downloads.queue.clear_finished();
            app.downloads.tools = Default::default();
            app.mode = crate::app::Mode::Shot;
            app.downloads.list = Some(qa_window(LIST, found.clone(), false));
            app.downloads_list_answered(Answer::Take);
            assert_eq!(rows(&app).len(), expected);
        }
    }

    /// A list that needs a session is read again when there is one.
    #[cfg(unix)]
    #[test]
    fn a_list_that_was_refused_is_read_again() {
        use crate::download_tab::tests::{app, stand_in, until};
        let profile = tempfile::tempdir().unwrap();
        let refusal = "echo 'ERROR: [youtube:tab] PL1: Sign in to confirm you are not a bot. Use \
                       --cookies-from-browser' >&2; exit 1";
        stand_in(profile.path(), refusal);
        let mut app = app(profile.path());
        app.downloads_refresh_tools();
        let ended = |app: &mut AppState| {
            let window = app.downloads.list.as_ref();
            window.is_none_or(|window| !window.reading)
        };
        app.downloads_open_list(DownloadLink::parse(LIST).unwrap());
        until(&mut app, ended);
        let failure = app.downloads.list.as_ref().unwrap().failure.clone();
        assert!(failure.is_some_and(|failure| failure.needs_sign_in));
        stand_in(profile.path(), "exit 0");
        app.downloads_list_signed_in();
        assert!(app.downloads.list.as_ref().unwrap().reading);
        until(&mut app, ended);
        let window = app.downloads.list.as_ref().unwrap();
        assert!(window.failure.is_none() && window.rows.is_empty());

        // Closed in between: what is heard of it later is for nobody.
        stand_in(profile.path(), "exec sleep 100");
        app.downloads_read_list();
        let cancel = app.downloads.list.as_ref().unwrap().cancel.clone();
        app.downloads_list_answered(Answer::Close);
        assert!(cancel.is_cancelled());
    }
}

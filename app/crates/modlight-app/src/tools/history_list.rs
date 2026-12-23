//! `HistoryWindow`: every upload in History.db as a list (icon, date, file name, address),
//! newest first; search by name and tags (or the advanced filters: name, address, type,
//! host, date range), favourites, statistics, folder import, the preview of the selected
//! picture (its file, else its address), and the context menu and keys of
//! `history.rs`. The date fields of the advanced filters are text in the culture's short
//! date (Avalonia's date pickers have no egui counterpart).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::NaiveDate;
use egui::{Align2, Id, Rect, Sense, TextureHandle, Ui, pos2, vec2};
use modlight_core::history::{HistoryItem, HistoryStore};
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, history as hl, t};
use modlight_core::names::file_helpers;
use modlight_tools::history::{self as logic, Filter};
use modlight_tools::settings::HistorySettings;

use super::history::{self as shared, Act, HistoryData, HistoryHost, Modal};
use super::kit::{self, Track};
use super::{ToolWindow, WindowSpec};
use crate::state::AppState;
use crate::theme::Weight;

/// What the preview shows.
#[derive(Clone)]
pub enum Preview {
    NoSelection,
    Loading,
    /// A picture file read while the next frame is drawn (QA renders, which draw once).
    Pending(String),
    Image(TextureHandle),
    Unavailable,
}

/// The advanced filters' fields.
#[derive(Clone, Debug, PartialEq)]
pub struct Advanced {
    pub file_name: String,
    pub url: String,
    pub type_on: bool,
    pub kind: Option<usize>,
    pub host_on: bool,
    pub host: String,
    pub date_on: bool,
    pub from: String,
    pub to: String,
}

/// A date in the culture's short pattern ("M/d/yyyy" or "dd.MM.yyyy").
pub fn short_date(date: NaiveDate) -> String {
    use chrono::Datelike;
    if modlight_core::culture::Culture::current().decimal == ',' {
        format!("{:02}.{:02}.{}", date.day(), date.month(), date.year())
    } else {
        format!("{}/{}/{}", date.month(), date.day(), date.year())
    }
}

/// Read a short date back (either pattern, or ISO).
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    for pattern in ["%m/%d/%Y", "%d.%m.%Y", "%Y-%m-%d"] {
        if let Ok(date) = NaiveDate::parse_from_str(text, pattern) {
            return Some(date);
        }
    }
    None
}

fn today() -> NaiveDate {
    if modlight_core::culture::thread_utc() {
        chrono::Utc::now().date_naive()
    } else {
        chrono::Local::now().date_naive()
    }
}

impl Advanced {
    fn new() -> Advanced {
        let today = short_date(today());
        Advanced {
            file_name: String::new(),
            url: String::new(),
            type_on: false,
            kind: None,
            host_on: false,
            host: String::new(),
            date_on: false,
            from: today.clone(),
            to: today,
        }
    }
}

pub struct HistoryWindow {
    pub key: u64,
    pub data: HistoryData,
    pub settings: HistorySettings,
    pub search: String,
    pub advanced: bool,
    pub adv: Advanced,
    pub types: Vec<String>,
    pub hosts: Vec<String>,
    /// Indices into `data.items`.
    pub filtered: Vec<usize>,
    pub selected: Vec<i64>,
    /// The entry a Shift+click selects from (its row changes with the filter).
    anchor: Option<i64>,
    /// The entry the keys go on from: the one clicked or reached last.
    cursor: Option<i64>,
    /// How many rows fit in the list.
    page: usize,
    pub list_width: f32,
    pending_filter: Option<f64>,
    pub preview: Preview,
    preview_for: Option<i64>,
    preview_version: u64,
    started: bool,
    /// The settings dialog's toggles while it is open.
    draft: (bool, bool),
    scroll_to: Option<usize>,
    /// The size, place and state remembered when the window opened.
    opened: Option<modlight_tools::settings::WindowState>,
}

impl HistoryWindow {
    pub fn new(
        key: u64,
        store: Option<Arc<HistoryStore>>,
        settings: HistorySettings,
    ) -> HistoryWindow {
        let search = if settings.remember_search_text {
            settings.search_text.clone()
        } else {
            String::new()
        };
        let list_width = if settings.remember_window_state {
            settings.history_list_width.max(500.0) as f32
        } else {
            650.0
        };
        HistoryWindow {
            key,
            data: HistoryData::new(store, false),
            search,
            advanced: false,
            adv: Advanced::new(),
            types: Vec::new(),
            hosts: Vec::new(),
            filtered: Vec::new(),
            selected: Vec::new(),
            anchor: None,
            cursor: None,
            page: 1,
            list_width,
            pending_filter: None,
            preview: Preview::NoSelection,
            preview_for: None,
            preview_version: 0,
            started: false,
            draft: (false, false),
            scroll_to: None,
            opened: settings
                .remember_window_state
                .then(|| settings.window_state.clone()),
            settings,
        }
    }

    /// QA renders: rows given, the first selected.
    pub fn qa_load(&mut self, state: &mut AppState, items: Vec<HistoryItem>) {
        self.started = true;
        self.data.set_items(items);
        self.refilter(state);
    }

    /// `CreateCurrentFilter`.
    fn filter(&self) -> Filter {
        if !self.advanced {
            return Filter {
                file_name: self.search.clone(),
                favorites: self.settings.favorites,
                ..Filter::default()
            };
        }
        Filter {
            file_name: self.adv.file_name.clone(),
            url: self.adv.url.clone(),
            filter_type: self.adv.type_on,
            kind: self.adv.kind.and_then(|i| self.types.get(i).cloned()),
            filter_host: self.adv.host_on,
            host: self.adv.host.clone(),
            filter_date: self.adv.date_on,
            from_date: Some(parse_date(&self.adv.from).unwrap_or_else(today)),
            to_date: Some(parse_date(&self.adv.to).unwrap_or_else(today)),
            // Not upstream, where "Favorites" stays lit and does nothing.
            favorites: self.settings.favorites,
            ..Filter::default()
        }
    }

    /// Where the list keeps how far it is scrolled.
    fn offset(&self) -> Id {
        Id::new(("history-list-offset", self.key))
    }

    fn item_at(&self, row: usize) -> Option<&HistoryItem> {
        self.filtered.get(row).and_then(|i| self.data.items.get(*i))
    }

    fn row_of(&self, id: i64) -> Option<usize> {
        self.filtered
            .iter()
            .position(|i| self.data.items.get(*i).is_some_and(|item| item.id == id))
    }

    fn select_only(&mut self, state: &mut AppState, row: usize) {
        if let Some(item) = self.item_at(row) {
            self.selected = vec![item.id];
            self.anchor = self.selected.first().copied();
            self.cursor = self.anchor;
            self.update_preview(state);
        }
    }

    /// The keys that move through a list (`SelectionMode="Multiple"`): the arrows, a page,
    /// the ends; with Shift the selection stretches from where it began.
    fn move_by_key(&mut self, ui: &Ui, state: &mut AppState) {
        use egui::Key;
        let Some(last) = self.filtered.len().checked_sub(1) else {
            return;
        };
        let at = self.cursor.and_then(|id| self.row_of(id));
        let at = at.or_else(|| self.selected.first().and_then(|id| self.row_of(*id)));
        let (row, shift) = ui.input(|i| {
            let row = [
                (Key::ArrowUp, at.map_or(0, |at| at.saturating_sub(1))),
                (Key::ArrowDown, at.map_or(0, |at| at + 1)),
                (Key::PageUp, at.map_or(0, |at| at.saturating_sub(self.page))),
                (Key::PageDown, at.map_or(0, |at| at + self.page)),
                (Key::Home, 0),
                (Key::End, last),
            ]
            .into_iter()
            .find(|(key, _)| i.key_pressed(*key));
            (row.map(|(_, row)| row.min(last)), i.modifiers.shift)
        });
        let Some(row) = row else { return };
        if shift {
            self.click_row(state, row, egui::Modifiers::SHIFT);
        } else {
            self.select_only(state, row);
        }
        self.scroll_to = Some(row);
    }

    /// `UpdatePreviewAsync` for the first selected row.
    fn update_preview(&mut self, state: &mut AppState) {
        let first = self.selected.first().copied();
        if first == self.preview_for && !matches!(self.preview, Preview::Loading) {
            return;
        }
        self.preview_for = first;
        self.preview_version += 1;
        let Some(item) = first.and_then(|id| self.data.find(id)).cloned() else {
            self.preview = Preview::NoSelection;
            return;
        };
        let local = modlight_core::image_decode::is_picture_file(&item.file_path);
        let remote = file_helpers::is_image_file(&item.url);
        if !local && !remote {
            self.preview = Preview::Unavailable;
            return;
        }
        if state.env.qa || state.mode != crate::app::Mode::Normal {
            let is_there = local && PathBuf::from(&item.file_path).is_file();
            self.preview = if is_there {
                Preview::Pending(item.file_path.clone())
            } else {
                Preview::Unavailable
            };
            return;
        }
        self.preview = Preview::Loading;
        let (key, version) = (self.key, self.preview_version);
        let done = move |image: Option<image::RgbaImage>| {
            move |state: &mut AppState, ctx: &egui::Context| {
                super::with_window::<HistoryWindow, _>(state, key, |window, _| {
                    if window.preview_version != version {
                        return;
                    }
                    window.preview = match image {
                        Some(image) => Preview::Image(kit::texture(
                            ctx,
                            &format!("history-preview-{key}"),
                            &image,
                            false,
                        )),
                        None => Preview::Unavailable,
                    };
                });
            }
        };
        state.rt.spawn(async move {
            // The file's picture, or the one behind the link of a file that is not there.
            let path = PathBuf::from(&item.file_path);
            let read = move || {
                let is_there = local && path.is_file();
                is_there.then(|| super::files::load_image(&path).map(fit_texture))
            };
            let image = match tokio::task::spawn_blocking(read).await {
                Ok(Some(image)) => image,
                _ if remote => logic::fetch_preview(&item.url).await.map(fit_texture),
                _ => None,
            };
            done(image)
        });
    }

    /// Shift and Cmd clicks (`SelectionMode="Multiple"`).
    fn click_row(&mut self, state: &mut AppState, row: usize, modifiers: egui::Modifiers) {
        let Some(id) = self.item_at(row).map(|i| i.id) else {
            return;
        };
        if modifiers.shift
            && let Some(anchor) = self.anchor.and_then(|id| self.row_of(id))
        {
            let (a, b) = (anchor.min(row), anchor.max(row));
            self.selected = (a..=b)
                .filter_map(|r| self.item_at(r).map(|i| i.id))
                .collect();
            self.cursor = Some(id);
        } else if modifiers.command {
            if let Some(at) = self.selected.iter().position(|s| *s == id) {
                self.selected.remove(at);
            } else {
                self.selected.push(id);
            }
            self.anchor = Some(id);
            self.cursor = self.anchor;
        } else {
            self.select_only(state, row);
            return;
        }
        // The window's order, first row first.
        let chosen: HashSet<i64> = self.selected.drain(..).collect();
        self.selected = self.listed_ids();
        self.selected.retain(|id| chosen.contains(id));
        self.update_preview(state);
    }

    fn save_settings(&self, state: &mut AppState) {
        state.save_app_options("HistorySettings", &self.settings);
    }

    fn settings_dialog(&mut self, ui: &mut Ui, state: &mut AppState, full: Rect) {
        let colors = state.colors.clone();
        let card = Rect::from_center_size(
            full.center(),
            vec2(440.0, 18.0 * 2.0 + 20.0 + 30.0 * 2.0 + 40.0 + 14.0 * 3.0),
        );
        kit::panel(ui, &colors, card);
        let inner = card.shrink(18.0);
        let rows = kit::rows(
            inner,
            &[
                Track::Px(20.0),
                Track::Px(30.0),
                Track::Px(30.0),
                Track::Px(40.0),
            ],
            14.0,
        );
        kit::heading(ui, &colors, rows[0], t(hl::HistoryWindows_History_settings));
        for (row, label, value) in [
            (
                rows[1],
                t(hl::HistoryWindows_Remember_search_text),
                &mut self.draft.0,
            ),
            (
                rows[2],
                t(hl::HistoryWindows_Remember_window_size_and_position),
                &mut self.draft.1,
            ),
        ] {
            kit::text_at(
                ui,
                row,
                Align2::LEFT_CENTER,
                label,
                13.0,
                Weight::Normal,
                colors.text(),
            );
            kit::toggle_at(
                ui,
                &colors,
                row,
                Id::new(("history-setting", self.key, label)),
                value,
                true,
            );
        }
        let done = t(hl::HistoryWindows_Done);
        let r = kit::right_aligned(ui, &colors, rows[3], &[(None, Some(done))], 8.0)[0];
        if kit::button_at(ui, &colors, r, None, Some(done), true).clicked() {
            // `OnSaveSettingsClick`.
            self.settings.remember_search_text = self.draft.0;
            self.settings.remember_window_state = self.draft.1;
            self.settings.search_text = if self.settings.remember_search_text {
                self.search.clone()
            } else {
                String::new()
            };
            self.save_settings(state);
            self.data.modal = None;
        }
    }

    fn advanced_panel(&mut self, ui: &mut Ui, state: &mut AppState, rect: Rect) -> bool {
        let colors = state.colors.clone();
        let mut changed = false;
        let inner = rect.shrink(12.0);
        let mut y = inner.top();
        let line =
            |y: f32, h: f32| Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), h));
        let head = line(y, 32.0);
        kit::heading(ui, &colors, head, t(hl::HistoryWindows_Advanced_filters));
        let reset = Rect::from_min_size(pos2(head.right() - 32.0, head.top()), vec2(32.0, 32.0));
        if kit::button_at(ui, &colors, reset, Some(icons::ROTATE_CCW), None, true)
            .on_hover_text(t(hl::HistoryWindows_Reset_filters))
            .clicked()
        {
            self.adv = Advanced::new();
            changed = true;
        }
        y += 32.0 + 8.0;
        let key = self.key;
        changed |= kit::text_box_at(
            ui,
            &colors,
            line(y, 40.0),
            Id::new(("history-adv-name", key)),
            &mut self.adv.file_name,
            t(hl::HistoryWindows_File_name),
            true,
            false,
        )
        .changed();
        y += 48.0;
        changed |= kit::text_box_at(
            ui,
            &colors,
            line(y, 40.0),
            Id::new(("history-adv-url", key)),
            &mut self.adv.url,
            t(hl::HistoryWindows_URL),
            true,
            false,
        )
        .changed();
        y += 48.0;
        let type_label = t(hl::HistoryWindows_Type);
        let c = kit::columns(
            line(y, 40.0),
            &[
                Track::Px(kit::radio_width(ui, type_label) + 8.0),
                Track::Star(1.0),
            ],
            8.0,
        );
        changed |= kit::check_normal_at(ui, &colors, c[0], &mut self.adv.type_on, type_label, true);
        // The types are kept in English ("Image", "File"): upstream shows them so.
        let types: Vec<(usize, String)> = self
            .types
            .iter()
            .map(|kind| match kind.to_lowercase().as_str() {
                "image" => t(hl::HistoryWindows_Image).to_string(),
                "text" => t(hl::HistoryWindows_Text).to_string(),
                "file" => t(hl::HistoryWindows_File).to_string(),
                _ => kind.clone(),
            })
            .enumerate()
            .collect();
        let current = self.adv.kind.unwrap_or(usize::MAX);
        if let Some(i) = kit::combo_at(
            ui,
            &colors,
            c[1],
            &format!("history-adv-type-{key}"),
            &current,
            &types,
            true,
        ) {
            self.adv.kind = Some(i);
            changed = true;
        }
        // The box's own text, clear of its arrow.
        let in_box = |rect: Rect, left: f32| {
            Rect::from_min_max(
                rect.min + vec2(left, 0.0),
                pos2(rect.right() - 30.0, rect.bottom()),
            )
        };
        if self.adv.kind.is_none() {
            kit::text_at(
                ui,
                in_box(c[1], 12.0),
                Align2::LEFT_CENTER,
                t(hl::HistoryWindows_All_types),
                13.0,
                Weight::Normal,
                colors.text_secondary().gamma_multiply(0.75),
            );
        }
        y += 48.0;
        let host_label = t(hl::HistoryWindows_Host);
        let c = kit::columns(
            line(y, 40.0),
            &[
                Track::Px(kit::radio_width(ui, host_label) + 8.0),
                Track::Star(1.0),
            ],
            8.0,
        );
        changed |= kit::check_normal_at(ui, &colors, c[0], &mut self.adv.host_on, host_label, true);
        changed |= kit::editable_combo_at(
            ui,
            &colors,
            c[1],
            Id::new(("history-adv-host", key)),
            &mut self.adv.host,
            &self.hosts,
            true,
        );
        if self.adv.host.is_empty() {
            kit::text_at(
                ui,
                in_box(c[1], 8.0),
                Align2::LEFT_CENTER,
                t(hl::HistoryWindows_All_hosts),
                13.0,
                Weight::Normal,
                colors.text_secondary().gamma_multiply(0.75),
            );
        }
        y += 48.0;
        changed |= kit::check_normal_at(
            ui,
            &colors,
            line(y, 30.0),
            &mut self.adv.date_on,
            t(hl::HistoryWindows_Date_range),
            true,
        );
        y += 38.0;
        for (index, value) in [&mut self.adv.from, &mut self.adv.to]
            .into_iter()
            .enumerate()
        {
            let r = line(y, 40.0);
            if kit::text_box_at(
                ui,
                &colors,
                r,
                Id::new(("history-adv-date", key, index)),
                value,
                "",
                true,
                false,
            )
            .changed()
                && parse_date(value).is_some()
            {
                changed = true;
            }
            crate::widgets::paint_icon(
                ui,
                ui.painter(),
                pos2(r.right() - 18.0, r.center().y),
                icons::CALENDAR,
                14.0,
                colors.text_secondary(),
            );
            y += 48.0;
        }
        changed
    }

    /// The advanced panel's height.
    fn advanced_height() -> f32 {
        12.0 * 2.0 + 32.0 + 8.0 + 48.0 * 4.0 + 38.0 + 48.0 * 2.0 - 8.0
    }
}

/// A preview the GPU can take (at most 2048 on a side).
fn fit_texture(image: image::RgbaImage) -> image::RgbaImage {
    let max = 2048u32;
    if image.width() <= max && image.height() <= max {
        return image;
    }
    let scale = max as f32 / image.width().max(image.height()) as f32;
    image::imageops::thumbnail(
        &image,
        ((image.width() as f32 * scale) as u32).max(1),
        ((image.height() as f32 * scale) as u32).max(1),
    )
}

impl HistoryHost for HistoryWindow {
    fn data(&mut self) -> &mut HistoryData {
        &mut self.data
    }

    /// `ApplyFilterAsync` (plus the type and host lists after a load).
    fn refilter(&mut self, state: &mut AppState) {
        self.preview_for = None;
        self.add(state, Vec::new());
    }

    fn add(&mut self, state: &mut AppState, items: Vec<HistoryItem>) {
        self.data.items.splice(0..0, items);
        let (types, hosts) = logic::types_and_hosts(&self.data.items);
        if types != self.types {
            self.adv.kind = self
                .adv
                .kind
                .and_then(|i| self.types.get(i))
                .and_then(|k| types.iter().position(|t| t == k));
            self.types = types;
        }
        self.hosts = hosts;
        self.look(state);
        self.update_preview(state);
    }

    fn deleted(&mut self, state: &mut AppState, next: Option<i64>) {
        self.selected = next.into_iter().collect();
        self.anchor = next;
        self.cursor = next;
        self.refilter(state);
        self.scroll_to = next.and_then(|id| self.row_of(id));
    }

    fn others_deleted(&mut self, state: &mut AppState) {
        self.refilter(state);
    }

    fn selected_ids(&self) -> Vec<i64> {
        self.selected.clone()
    }

    fn listed_ids(&self) -> Vec<i64> {
        self.filtered
            .iter()
            .filter_map(|i| self.data.items.get(*i).map(|item| item.id))
            .collect()
    }

    fn key(&self) -> u64 {
        self.key
    }
}

impl ToolWindow for HistoryWindow {
    fn spec(&self) -> WindowSpec {
        let title = if self.data.loaded {
            format!(
                "{} ({})",
                t(hl::HistoryWindows_ShareX_History),
                format(
                    t(hl::HistoryWindow_ItemsFormat),
                    &[Arg::Int(self.filtered.len() as i64)]
                )
            )
        } else {
            t(hl::HistoryWindows_ShareX_History).to_string()
        };
        shared::remembered_spec(
            title,
            vec2(1300.0, 700.0),
            vec2(850.0, 560.0),
            self.opened.as_ref(),
        )
    }

    fn ui(&mut self, ui: &mut Ui, state: &mut AppState) -> bool {
        let colors = state.colors.clone();
        let now = state.time;
        if !self.started {
            self.started = true;
            shared::refresh(self, state);
        }
        shared::track_window(
            ui,
            &mut self.settings.window_state,
            self.settings.remember_window_state,
        );
        if let Some(at) = self.pending_filter {
            if now >= at {
                self.pending_filter = None;
                self.refilter(state);
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        shared::take_in(self, ui, state, self.offset());
        if state.pictures_read_since(&self.data.found, ui) {
            self.look(state);
            self.update_preview(state);
        }
        kit::fill(ui, &colors);
        let modal_open = self.data.modal.is_some();
        let mut close = false;
        if !modal_open {
            // An open menu or list takes the key itself, as Avalonia's do.
            let escape = crate::dialogs::chrome::escape_is_for_the_window(ui);
            let (f5, select_all) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::F5),
                    i.key_pressed(egui::Key::A) && i.modifiers.command,
                )
            });
            if f5 {
                shared::refresh(self, state);
            }
            if escape {
                close = true;
            }
            if !shared::typing(ui) {
                if select_all {
                    self.selected = self.listed_ids();
                }
                if let Some(act) = shared::key_act(ui) {
                    shared::run(self, state, act);
                } else if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if let Some(item) = self.selected.first().and_then(|id| self.data.find(*id)) {
                        match logic::open_target(item) {
                            Some(logic::OpenTarget::Url(url)) => state.open_url(&url),
                            Some(logic::OpenTarget::File(path)) => state
                                .effects
                                .push(crate::state::Effect::OpenFile(path.into())),
                            None => {}
                        }
                    }
                } else if shared::pressed_once(ui, egui::Key::Space) {
                    // As in the Finder; the viewer closes with it too.
                    shared::run(self, state, Act::ShowImage);
                } else {
                    self.move_by_key(ui, state);
                }
            }
        }

        let full = ui.max_rect();
        let body = Rect::from_min_max(
            pos2(full.left() + 10.0, full.top()),
            pos2(full.right() - 10.0, full.bottom() - 10.0),
        );
        // The toolbar.
        let bar = Rect::from_min_size(body.min, vec2(body.width(), 12.0 * 2.0 + 40.0));
        kit::panel(ui, &colors, bar);
        let inner = bar.shrink(12.0);
        let items = [
            (Some(icons::FILTER), Some(t(hl::HistoryWindows_Advanced))),
            (Some(icons::STAR), Some(t(hl::HistoryWindows_Favorites))),
            (Some(icons::CHART_BAR), Some(t(hl::HistoryWindows_Stats))),
            (
                Some(icons::FOLDER_SEARCH),
                Some(t(hl::HistoryWindows_Import)),
            ),
            (Some(icons::SETTINGS), Some(t(hl::HistoryWindows_Settings))),
        ];
        let (search, rects) = shared::toolbar(ui, &colors, inner, 250.0, &items);
        if shared::search_box(
            ui,
            &colors,
            search,
            Id::new(("history-search", self.key)),
            &mut self.search,
            state.reads_pictures(),
        ) {
            if self.settings.remember_search_text {
                self.settings.search_text = self.search.clone();
            }
            self.pending_filter = Some(now + 0.22);
        }
        if shared::toggle_button(
            ui,
            &colors,
            rects[0],
            icons::FILTER,
            items[0].1.unwrap_or(""),
            self.advanced,
        ) {
            self.advanced = !self.advanced;
            self.refilter(state);
        }
        if shared::toggle_button(
            ui,
            &colors,
            rects[1],
            icons::STAR,
            items[1].1.unwrap_or(""),
            self.settings.favorites,
        ) {
            self.settings.favorites = !self.settings.favorites;
            self.save_settings(state);
            self.refilter(state);
        }
        if kit::button_at(ui, &colors, rects[2], items[2].0, items[2].1, true).clicked() {
            shared::open_stats(self, state);
        }
        if kit::button_at(ui, &colors, rects[3], items[3].0, items[3].1, true).clicked() {
            shared::open_import(self, false);
        }
        if kit::button_at(ui, &colors, rects[4], items[4].0, items[4].1, true).clicked() {
            self.draft = (
                self.settings.remember_search_text,
                self.settings.remember_window_state,
            );
            self.data.modal = Some(Modal::Settings);
        }
        shared::pictures_left(ui, state, bar, &rects);

        // The list, the splitter, the preview.
        let main = Rect::from_min_max(pos2(body.left(), bar.bottom() + 10.0), body.max);
        let list_w = self
            .list_width
            .clamp(300.0, (main.width() - 250.0).max(300.0));
        let list = Rect::from_min_size(main.min, vec2(list_w, main.height()));
        let splitter =
            Rect::from_min_size(pos2(list.right(), main.top()), vec2(10.0, main.height()));
        let right = Rect::from_min_max(pos2(splitter.right(), main.top()), main.max);
        let drag = ui.interact(
            splitter,
            Id::new(("history-splitter", self.key)),
            Sense::drag(),
        );
        if drag.hovered() || drag.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if drag.dragged() {
            self.list_width = (list_w + drag.drag_delta().x).max(300.0);
        }
        if drag.drag_stopped() {
            self.settings.history_list_width = self.list_width.max(500.0) as f64;
        }
        self.list(ui, state, list);

        // Right: the advanced filters over the preview.
        let mut preview_area = right;
        if self.advanced {
            let h = Self::advanced_height().min(right.height() - 60.0);
            let panel = Rect::from_min_size(right.min, vec2(right.width(), h));
            if self.advanced_panel(ui, state, panel) {
                self.pending_filter = Some(now + 0.22);
            }
            ui.painter().hline(
                panel.x_range(),
                panel.bottom(),
                egui::Stroke::new(1.0, colors.border()),
            );
            preview_area = Rect::from_min_max(pos2(right.left(), panel.bottom() + 1.0), right.max);
        }
        if let Preview::Pending(path) = &self.preview {
            self.preview =
                match super::files::load_image(std::path::Path::new(path)).map(fit_texture) {
                    Some(image) => Preview::Image(kit::texture(
                        ui.ctx(),
                        &format!("history-preview-{}", self.key),
                        &image,
                        false,
                    )),
                    None => Preview::Unavailable,
                };
        }
        match &self.preview {
            Preview::NoSelection => kit::placeholder(
                ui,
                &colors,
                preview_area,
                icons::MOUSE_POINTER_CLICK,
                t(hl::HistoryWindows_Select_an_item_to_preview),
                40.0,
            ),
            other => {
                kit::paint_checkered_big(ui, &colors, preview_area);
                ui.painter().rect_stroke(
                    preview_area,
                    4.0,
                    egui::Stroke::new(1.0, colors.border()),
                    egui::StrokeKind::Inside,
                );
                match other {
                    Preview::Image(texture) => {
                        kit::image_uniform(ui, texture, preview_area.shrink(1.0), false);
                        let click = ui.interact(
                            preview_area,
                            Id::new(("history-preview", self.key)),
                            Sense::click(),
                        );
                        if click.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if click.clicked() {
                            shared::run(self, state, Act::ShowImage);
                        }
                    }
                    _ => kit::placeholder(
                        ui,
                        &colors,
                        preview_area,
                        icons::FILE,
                        t(hl::HistoryWindows_No_image_preview),
                        38.0,
                    ),
                }
            }
        }

        if modal_open {
            let mut child = kit::child(ui, full);
            shared::modals(self, &mut child, state, |window, ui, state, full| {
                window.settings_dialog(ui, state, full)
            });
        }
        close
    }

    fn closed(&mut self, state: &mut AppState) {
        self.preview_version += 1;
        if self.settings.remember_window_state {
            self.settings.history_list_width = self.list_width.max(500.0) as f64;
        }
        self.save_settings(state);
        state.history_window_closed();
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl HistoryWindow {
    /// The entries that answer the filters.
    fn look(&mut self, state: &AppState) {
        // The field of the advanced ones is for the name of the file.
        let (none, typed) = (
            Default::default(),
            if self.advanced { "" } else { &self.search },
        );
        let texts = if self.advanced {
            &none
        } else {
            &state.tools.texts.known
        };
        self.filtered = self.filter().apply(&self.data.items, texts);
        self.data.found.look(typed, state);
        // Kept rows stay selected; else the first row (`SelectedIndex = 0`).
        let listed = self.listed_ids();
        let still: HashSet<i64> = listed.iter().copied().collect();
        self.selected.retain(|id| still.contains(id));
        if self.selected.is_empty()
            && let Some(first) = listed.first()
        {
            self.selected = vec![*first];
            self.anchor = Some(*first);
            self.cursor = self.anchor;
        }
    }

    /// The list panel: column headers, rows (only the visible ones are laid out).
    fn list(&mut self, ui: &mut Ui, state: &mut AppState, rect: Rect) {
        let colors = state.colors.clone();
        kit::panel(ui, &colors, rect);
        let header = Rect::from_min_size(rect.min + vec2(1.0, 1.0), vec2(rect.width() - 2.0, 36.0));
        ui.painter().rect_filled(
            header,
            egui::CornerRadius {
                nw: 4,
                ne: 4,
                sw: 0,
                se: 0,
            },
            colors.control_background(),
        );
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            egui::Stroke::new(1.0, colors.border()),
        );
        // Not upstream, whose 105 are too few for the time of the day.
        let long = chrono::NaiveDate::from_ymd_opt(2028, 10, 28)
            .and_then(|day| day.and_hms_opt(22, 58, 0))
            .unwrap_or_default();
        let long = modlight_core::culture::Culture::current().short_date_time(&long.and_utc());
        let dates = kit::label_width(ui, 105.0, &[&long]) + 4.0;
        let columns = |r: Rect| {
            kit::columns(
                r.shrink2(vec2(10.0, 0.0)),
                &[
                    Track::Px(18.0),
                    Track::Px(dates),
                    Track::Star(0.9),
                    Track::Star(1.5),
                ],
                8.0,
            )
        };
        let heads = columns(header);
        for (index, label) in [
            t(hl::HistoryWindows_Date),
            t(hl::HistoryWindows_File_name),
            t(hl::HistoryWindows_URL),
        ]
        .iter()
        .enumerate()
        {
            kit::text_at(
                ui,
                heads[index + 1],
                Align2::LEFT_CENTER,
                label,
                13.0,
                Weight::SemiBold,
                colors.text_secondary(),
            );
        }
        let body = Rect::from_min_max(
            pos2(rect.left() + 1.0, header.bottom() + 1.0),
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
        );
        if !self.data.loaded {
            shared::state_message(
                ui,
                &colors,
                body,
                icons::LOADER_CIRCLE,
                t(hl::HistoryWindows_Loading),
                true,
            );
            return;
        }
        if self.filtered.is_empty() {
            let text = if let Some(error) = &self.data.load_error {
                error
            } else if self.data.items.is_empty() {
                t(hl::HistoryWindows_No_history_items)
            } else {
                t(hl::HistoryWindow_NoItemsMatchCurrentFilters)
            };
            shared::state_message(ui, &colors, body, icons::HISTORY, text, false);
            ui.data_mut(|d| d.insert_temp(self.offset(), 0.0_f32));
            return;
        }
        self.page = ((body.height() / 34.0) as usize).max(1);
        let mut area = kit::column(ui, body);
        area.set_clip_rect(body.intersect(ui.clip_rect()));
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt(("history-list", self.key))
            .auto_shrink([false, false]);
        if let Some(row) = self.scroll_to.take() {
            // Keep the moved-to row in view.
            let top = row as f32 * 34.0;
            let offset = area
                .ctx()
                .data(|d| d.get_temp::<f32>(self.offset()))
                .unwrap_or(0.0);
            let visible = body.height();
            if top < offset {
                scroll = scroll.vertical_scroll_offset(top);
            } else if top + 34.0 > offset + visible {
                scroll = scroll.vertical_scroll_offset(top + 34.0 - visible);
            }
        }
        let mut clicked: Option<(usize, egui::Modifiers)> = None;
        let mut double: Option<usize> = None;
        let mut menu: Option<Act> = None;
        let total = self.filtered.len();
        let mut found = std::mem::take(&mut self.data.found);
        let output = scroll.show_rows(&mut area, 34.0, total, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for row in range {
                let (r, response) =
                    ui.allocate_exact_size(vec2(body.width(), 34.0), Sense::click());
                let Some(item) = self.item_at(row).cloned() else {
                    continue;
                };
                let selected = self.selected.contains(&item.id);
                if selected {
                    ui.painter()
                        .rect_filled(r, 0.0, colors.accent_start().gamma_multiply(0.22));
                } else if response.hovered() {
                    ui.painter()
                        .rect_filled(r, 0.0, colors.control_background_hover());
                }
                let c = columns(r);
                crate::widgets::paint_icon(
                    ui,
                    ui.painter(),
                    c[0].center(),
                    logic::icon(&item),
                    16.0,
                    colors.text_secondary(),
                );
                let cell = |ui: &Ui, rect: Rect, text: &str, color| {
                    let galley = crate::widgets::layout(
                        ui,
                        crate::widgets::trimmed(
                            text,
                            13.0,
                            Weight::Normal,
                            color,
                            rect.width().max(1.0),
                            1,
                        ),
                    );
                    ui.painter().galley(
                        pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
                        galley,
                        color,
                    );
                };
                cell(ui, c[1], &logic::date_text(&item), colors.text());
                cell(ui, c[2], &item.file_name, colors.text());
                if let Some(line) = found.line(&item, &state.tools.texts.known) {
                    // Not upstream: the text on the picture it was found by.
                    let icon = pos2(c[3].left() + 7.0, c[3].center().y);
                    let color = colors.accent_ink();
                    crate::widgets::paint_icon(
                        ui,
                        ui.painter(),
                        icon,
                        icons::SCAN_TEXT,
                        14.0,
                        color,
                    );
                    let rest = Rect::from_min_max(c[3].min + vec2(22.0, 0.0), c[3].max);
                    cell(ui, rest, &line, colors.text());
                } else {
                    cell(ui, c[3], &item.url, colors.text_secondary());
                }
                if response.clicked() {
                    clicked = Some((row, ui.input(|i| i.modifiers)));
                }
                if response.double_clicked() {
                    double = Some(row);
                }
                if response.secondary_clicked() && !selected {
                    clicked = Some((row, egui::Modifiers::NONE));
                }
                if let Some(act) = shared::context_menu(&colors, &response, || {
                    if selected {
                        shared::list_menu(&self.data.find_all(&self.selected), true)
                    } else {
                        shared::list_menu(&[&item], true)
                    }
                }) {
                    menu = Some(act);
                }
            }
        });
        self.data.found = found;
        ui.data_mut(|d| d.insert_temp(self.offset(), output.state.offset.y));
        if let Some((row, modifiers)) = clicked {
            self.click_row(state, row, modifiers);
        }
        if let Some(row) = double {
            self.select_only(state, row);
            if let Some(item) = self.item_at(row) {
                match logic::open_target(item) {
                    Some(logic::OpenTarget::Url(url)) => state.open_url(&url),
                    Some(logic::OpenTarget::File(path)) => state
                        .effects
                        .push(crate::state::Effect::OpenFile(path.into())),
                    None => {}
                }
            }
        }
        if let Some(act) = menu {
            shared::run(self, state, act);
        }
    }
}

impl AppState {
    /// `TaskHelpers.OpenHistory`.
    pub fn open_history(&mut self) {
        let mut settings: HistorySettings =
            modlight_tools::settings::read(self.config.get("HistorySettings"));
        shared::keep_on_screen(&mut settings.window_state, &self.display_rects());
        let store = self.history_store();
        self.tools
            .open_keyed(|key| Box::new(HistoryWindow::new(key, store, settings)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything selected in a long history: a frame, the menu, a click and a filter
    /// stay quick. Each selected row looked for all the selected ones from the start of
    /// the list, in every frame: the window stood still for seconds.
    #[test]
    fn a_long_selection_stays_quick() {
        const ROWS: usize = 20_000;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut window = HistoryWindow::new(1, None, HistorySettings::default());
        let item = |id| HistoryItem {
            id,
            file_name: format!("{id}.png"),
            ..HistoryItem::default()
        };
        window.qa_load(&mut state, (1..=ROWS as i64).map(item).collect());
        window.selected = window.listed_ids();
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(
                move |ui, (window, state): &mut (HistoryWindow, AppState)| {
                    // The app's fonts take effect from the next pass on.
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    window.ui(ui, state);
                },
                (window, state),
            );
        harness.run_steps(2);
        let began = std::time::Instant::now();
        harness.run_steps(1);
        let (window, state) = harness.state_mut();
        assert_eq!(window.selected.len(), ROWS);
        window.click_row(state, 1, egui::Modifiers::COMMAND);
        assert_eq!(window.selected.len(), ROWS - 1);
        assert!(!window.selected.contains(&(ROWS as i64 - 1)));
        assert!(window.selected.is_sorted_by(|a, b| a > b), "newest first");
        window.refilter(state);
        assert_eq!(window.selected.len(), ROWS - 1);
        shared::run(window, state, Act::Copy(logic::CopyFormat::FileName));
        // About 30 ms in a debug build; it took a good 20 s.
        assert!(began.elapsed() < std::time::Duration::from_secs(3));
    }

    #[test]
    fn short_dates() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 4).unwrap();
        assert_eq!(parse_date("3/4/2026"), Some(date));
        assert_eq!(parse_date("04.03.2026"), Some(date));
        assert_eq!(parse_date("2026-03-04"), Some(date));
        assert_eq!(parse_date("nope"), None);
        modlight_core::culture::set_thread_culture(Some(modlight_core::culture::Culture::polish()));
        assert_eq!(short_date(date), "04.03.2026");
        modlight_core::culture::set_thread_culture(
            Some(modlight_core::culture::Culture::english()),
        );
        assert_eq!(short_date(date), "3/4/2026");
        modlight_core::culture::set_thread_culture(None);
    }

    /// The window with `rows` entries, in a harness. The newest entry (the highest number) is
    /// at the top.
    fn shown(rows: i64) -> egui_kittest::Harness<'static, (HistoryWindow, AppState)> {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut window = HistoryWindow::new(1, None, HistorySettings::default());
        let item = |id| HistoryItem {
            id,
            file_name: format!("{id}.png"),
            ..HistoryItem::default()
        };
        window.qa_load(&mut state, (1..=rows).map(item).collect());
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(
                move |ui, (window, state): &mut (HistoryWindow, AppState)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    window.ui(ui, state);
                },
                (window, state),
            );
        harness.run_steps(2);
        harness
    }

    /// Only the plain up and down arrows did anything.
    #[test]
    fn the_keys_of_a_list_move_and_stretch_the_selection() {
        use egui::{Key, Modifiers};
        let mut harness = shown(100);
        let mut press = |modifiers, key| {
            harness.key_press_modifiers(modifiers, key);
            harness.run_steps(2);
            harness.state().0.selected.clone()
        };
        let (none, shift) = (Modifiers::NONE, Modifiers::SHIFT);
        assert_eq!(press(none, Key::ArrowDown), [99]);
        assert_eq!(press(shift, Key::ArrowDown), [99, 98]);
        assert_eq!(press(shift, Key::ArrowDown), [99, 98, 97]);
        assert_eq!(press(shift, Key::ArrowUp), [99, 98]);
        assert_eq!(press(shift, Key::ArrowUp), [99]);
        assert_eq!(press(shift, Key::ArrowUp), [100, 99]);
        // Without Shift: on from the row reached last.
        assert_eq!(press(none, Key::ArrowDown), [99]);
        assert_eq!(press(none, Key::End), [1]);
        assert_eq!(press(none, Key::ArrowDown), [1]);
        assert_eq!(press(none, Key::Home), [100]);
        let below = press(none, Key::PageDown)[0];
        assert!((80..90).contains(&below), "a page of rows: {below}");
        assert_eq!(press(none, Key::PageUp), [100]);
        assert_eq!(press(shift, Key::End).len(), 100);
        // The row reached is in view.
        let row = 34.0 * 99.0;
        let offset: f32 = harness
            .ctx
            .data(|d| d.get_temp(Id::new(("history-list-offset", 1u64))))
            .unwrap();
        assert!(offset < row && row + 34.0 <= offset + 700.0, "{offset}");
    }

    /// Deleting went back to the newest entry, and a second Delete took that one.
    #[test]
    fn a_deleted_entry_leaves_the_next_one_selected() {
        use egui::{Key, Modifiers};
        let mut harness = shown(100);
        let (window, state) = harness.state_mut();
        window.click_row(state, 50, Modifiers::NONE);
        assert_eq!(window.selected, [50]);
        window.click_row(state, 51, Modifiers::SHIFT);
        // Enter answers the question, as in every message of the system.
        let mut delete = || {
            for key in [Key::Delete, Key::Enter] {
                harness.key_press(key);
                harness.run_steps(3);
            }
            let (window, _) = harness.state();
            assert!(window.data.modal.is_none());
            (window.selected.clone(), window.data.items.len())
        };
        assert_eq!(delete(), (vec![48], 98));
        assert_eq!(delete(), (vec![47], 97));
        // At the end of the list the one above.
        let (window, state) = harness.state_mut();
        window.click_row(state, 96, Modifiers::NONE);
        assert_eq!(window.selected, [1]);
        for key in [Key::Delete, Key::Enter] {
            harness.key_press(key);
            harness.run_steps(3);
        }
        assert_eq!(harness.state().0.selected, [2]);
    }

    /// Shift+click goes on from the row clicked last, also when a search moved that row.
    #[test]
    fn shift_click_starts_from_the_clicked_entry_after_a_search() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut window = HistoryWindow::new(1, None, HistorySettings::default());
        // Entry 40 is the only invoice; the newest (100) is at the top.
        let item = |id: i64| HistoryItem {
            id,
            file_name: format!("{}{id}.png", if id == 40 { "invoice" } else { "shot" }),
            ..HistoryItem::default()
        };
        window.qa_load(&mut state, (1..=100).map(item).collect());
        window.search = "invoice".into();
        window.refilter(&mut state);
        window.click_row(&mut state, 0, egui::Modifiers::NONE);
        assert_eq!(window.selected, [40]);
        // The search is cleared: the entry stays selected, now in row 60.
        window.search.clear();
        window.refilter(&mut state);
        assert_eq!(
            (window.selected.clone(), window.row_of(40)),
            (vec![40], Some(60))
        );
        window.click_row(&mut state, 62, egui::Modifiers::SHIFT);
        assert_eq!(window.selected, [40, 39, 38]);
    }
}

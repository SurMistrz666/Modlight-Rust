//! Not upstream: looking for files by name, and the order they are listed in. The server
//! answers both on `GET /api/uploads` (its panel asks for them); the Windows client never
//! did, so the one way to a file from last spring was page after page.
//!
//! A search goes through the whole library, whatever folder is open, and through one kind
//! or the trash when that is open. Folders whose name matches stand above the files. The
//! open folder stays remembered: clearing the field leads back to it.

use egui::{Id, Key, Rect, Sense, Ui, pos2, vec2};
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, t};
use modlight_core::names::helpers::fold;

use crate::commands::Command;
use crate::finder_files::FoundFile;
use crate::menus::Entry;
use crate::state::AppState;
use crate::theme::Colors;
use crate::widgets::{Content, Field, Look, button_at, paint_icon};

/// How long after the last key the server is asked.
const PAUSE: f64 = 0.35;

/// The order of the files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Newest,
    Oldest,
    Largest,
    Smallest,
    Name,
    Views,
}

impl SortBy {
    pub const ALL: [SortBy; 6] = [
        SortBy::Newest,
        SortBy::Oldest,
        SortBy::Largest,
        SortBy::Smallest,
        SortBy::Name,
        SortBy::Views,
    ];

    /// `sort` of the listing; nothing for the server's own order.
    pub fn query(self) -> Option<&'static str> {
        match self {
            SortBy::Newest => None,
            SortBy::Oldest => Some("oldest"),
            SortBy::Largest => Some("largest"),
            SortBy::Smallest => Some("smallest"),
            SortBy::Name => Some("name"),
            SortBy::Views => Some("views"),
        }
    }

    pub fn label(self) -> &'static str {
        t(match self {
            SortBy::Newest => port::MySpaceSortNewest,
            SortBy::Oldest => port::MySpaceSortOldest,
            SortBy::Largest => port::MySpaceSortLargest,
            SortBy::Smallest => port::MySpaceSortSmallest,
            SortBy::Name => port::MySpaceSortName,
            SortBy::Views => port::MySpaceSortViews,
        })
    }

    fn icon(self) -> char {
        match self {
            SortBy::Newest => icons::CALENDAR_ARROW_DOWN,
            SortBy::Oldest => icons::CALENDAR_ARROW_UP,
            SortBy::Largest => icons::ARROW_DOWN_WIDE_NARROW,
            SortBy::Smallest => icons::ARROW_DOWN_NARROW_WIDE,
            SortBy::Name => icons::ARROW_DOWN_A_Z,
            SortBy::Views => icons::EYE,
        }
    }
}

/// The search of My space.
#[derive(Debug, Default)]
pub struct Search {
    /// What the field says.
    pub text: String,
    /// When what was typed is asked for.
    pub due: Option<f64>,
    /// What the listing on screen (or on its way) answers; empty for all files.
    pub needle: String,
    /// The field had the keyboard when it was drawn last. The Escape that takes it away
    /// is the field's, not the grid's too.
    pub typing: bool,
    /// One of the files that are looked for, whose details open once they are listed.
    pub shows: Option<FoundFile>,
}

impl Search {
    pub fn is_on(&self) -> bool {
        !self.needle.is_empty()
    }

    /// Forget it. True when a listing answered it.
    pub fn clear(&mut self) -> bool {
        let was = self.is_on();
        *self = Search::default();
        was
    }
}

/// Every word of `needle` stands somewhere in `name`, whatever the case and with the accents
/// or without. The server matches files the same way.
pub fn matches(name: &str, needle: &str) -> bool {
    let name = fold(name);
    fold(needle)
        .split_whitespace()
        .all(|word| name.contains(word))
}

/// The field's id, for the keyboard.
pub fn field_id() -> Id {
    Id::new("my-space-search")
}

/// The keys that lead to the field, as this system writes them.
fn shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘F"
    } else {
        "Ctrl+F"
    }
}

impl AppState {
    /// Ask for what the field says now.
    pub fn space_search(&mut self) {
        self.space.search.due = None;
        let needle = self.space.search.text.trim().to_string();
        if needle == self.space.search.needle {
            return;
        }
        self.space.search.needle = needle;
        self.space.select_folder_tile(None);
        self.space_list_again();
    }

    /// Back to the files that were there before the search.
    pub fn space_clear_search(&mut self) {
        if self.space.search.clear() {
            self.space.select_folder_tile(None);
            self.space_list_again();
        }
    }

    pub fn space_sort_by(&mut self, sort: SortBy) {
        if self.space.sort != sort {
            self.space.sort = sort;
            self.space_list_again();
        }
    }

    /// The pause after the last key is over: once a frame, while My space is drawn.
    fn space_search_tick(&mut self, ctx: &egui::Context) {
        if let Some(due) = self.space.search.due {
            if self.time >= due {
                self.space_search();
            } else {
                let left = std::time::Duration::from_secs_f64((due - self.time).max(0.01));
                ctx.request_repaint_after(left);
            }
        }
    }
}

/// The search field of the header.
pub fn field(ui: &mut Ui, state: &mut AppState, colors: &Colors, rect: Rect) {
    let id = field_id();
    let before = state.space.search.text.clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let response = Field {
        height: rect.height(),
        width: Some(rect.width()),
        hint: t(if state.space.trashed {
            port::MySpaceSearchTrash
        } else {
            port::MySpaceSearch
        }),
        padding_x: 28.0,
        id: Some(id),
        char_limit: 200,
        ..Field::new(&mut state.space.search.text)
    }
    .show(&mut child, colors);
    let response =
        response.on_hover_text(format(t(port::MySpaceSearchTip), &[Arg::from(shortcut())]));
    state.space.search.typing = response.has_focus();
    if state.space.search.text != before {
        state.space.search.due = Some(state.time + PAUSE);
    }
    // Down into what was found.
    if response.has_focus() && ui.input(|i| i.key_pressed(Key::ArrowDown)) {
        response.surrender_focus();
        state.space.search.typing = false;
        state.space_search();
        state.mark_first();
    }
    if response.lost_focus() {
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            state.push(Command::ClearSearch);
        } else if ui.input(|i| i.key_pressed(Key::Enter)) {
            state.space_search();
        }
    }
    let painter = ui.painter().clone();
    paint_icon(
        ui,
        &painter,
        pos2(rect.left() + 15.0, rect.center().y),
        icons::SEARCH,
        14.0,
        colors.text_secondary(),
    );
    if !state.space.search.text.is_empty() {
        let clear =
            Rect::from_center_size(pos2(rect.right() - 15.0, rect.center().y), vec2(22.0, 22.0));
        let response = ui.interact(clear, Id::new("my-space-search-clear"), Sense::click());
        if response.hovered() {
            painter.circle_filled(clear.center(), 11.0, colors.control_background_hover());
        }
        paint_icon(
            ui,
            &painter,
            clear.center(),
            icons::X,
            13.0,
            colors.text_secondary(),
        );
        if response
            .on_hover_text(t(port::MySpaceSearchClear))
            .clicked()
        {
            state.push(Command::ClearSearch);
        }
    }
    state.space_search_tick(ui.ctx());
}

/// The button with the order of the files.
pub fn sort_button(ui: &mut Ui, state: &mut AppState, colors: &Colors, rect: Rect) {
    let sort = state.space.sort;
    // Another order than the usual one is worth a look: a file just uploaded may be
    // anywhere.
    let color = (sort != SortBy::Newest).then(|| colors.accent_ink());
    let look = Look::strip(colors).width(rect.width()).icon(16.0, color);
    let glyph = if sort == SortBy::Newest {
        icons::ARROW_UP_DOWN
    } else {
        sort.icon()
    };
    let tip = format(t(port::MySpaceSort), &[Arg::from(sort.label())]);
    let response = button_at(ui, colors, &look, Content::icon(glyph), true, rect);
    let page = state.colors.clone();
    if let Some(command) = crate::menus::popup_below(&page, &response, || sort_entries(sort)) {
        state.push(command);
    }
    response.on_hover_text(tip);
}

/// The orders to choose from.
pub fn sort_entries(now: SortBy) -> Vec<Entry> {
    SortBy::ALL
        .into_iter()
        .map(|sort| {
            Entry::check(
                sort.label(),
                sort.icon(),
                sort == now,
                Command::SortBy(sort),
            )
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::myspace::actions::tests::{listing, offline_state};

    #[test]
    fn every_word_counts_in_any_order_case_or_spelling_of_accents() {
        assert!(matches("Faktura_maj_2026.pdf", "2026 faktura"));
        assert!(!matches("Faktura_maj_2026.pdf", "faktura czerwiec"));
        // The Finder writes "ż" as two characters into a name.
        assert!(matches("Z\u{307}o\u{301}\u{142}w.png", "ŻÓŁ"));
        assert!(matches("żółw.png", "z\u{307}o\u{301}ł"));
        // Nor whether they are there: on a phone, or in a hurry, they are the first to go.
        assert!(matches("Zażółć GĘŚLĄ jaźń.png", "gesla zazolc"));
        assert!(matches("wakacje.png", "wąkację"));
    }

    /// My space in a window, with the keyboard.
    pub(crate) fn window(state: AppState) -> egui_kittest::Harness<'static, AppState> {
        let fonts_in = std::rc::Rc::new(std::cell::Cell::new(false));
        let ready = fonts_in.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(900.0, 500.0))
            .build_ui_state(
                move |ui, state: &mut AppState| {
                    if ready.get() {
                        state.my_space_keys(ui.ctx());
                        state.details_tick(ui.ctx());
                        crate::myspace::view::ui(ui, state);
                    }
                },
                state,
            );
        harness.ctx.set_fonts(crate::theme::fonts());
        harness.step();
        fonts_in.set(true);
        harness.step();
        harness
    }

    /// Cmd+F, a word, a pause: the server is asked once, for the whole word. Escape leads
    /// back.
    #[test]
    fn the_field_is_a_shortcut_away_and_asks_after_a_pause() {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 2, &["a", "b"]);
        let mut harness = window(state);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, Key::F);
        harness.step();
        harness.step();
        assert_eq!(harness.ctx.memory(|m| m.focused()), Some(field_id()));
        for text in ["m", "a", "y"] {
            harness.event(egui::Event::Text(text.into()));
            harness.step();
        }
        let generation = harness.state().space.generation;
        assert_eq!(harness.state().space.search.text, "may");
        assert!(harness.state().space.search.due.is_some());
        assert!(
            !harness.state().space.search.is_on(),
            "asked before the pause"
        );
        harness.state_mut().time += PAUSE + 0.01;
        harness.step();
        harness.step();
        let space = &harness.state().space;
        assert_eq!(space.search.needle, "may");
        assert_eq!(space.generation, generation + 1, "asked once");

        harness.key_press(Key::Escape);
        harness.step();
        harness.step();
        assert_eq!(harness.state().pending, [Command::ClearSearch]);
        harness.state_mut().pending.clear();
        harness.state_mut().space_clear_search();
        assert!(!harness.state().space.search.is_on());
    }

    /// Letters go into the field, not to the grid's keys: Backspace in it is no step up.
    #[test]
    fn keys_typed_into_the_field_stay_there() {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 2, &["a", "b"]);
        state.space.select_all_files();
        let mut harness = window(state);
        harness.key_press_modifiers(egui::Modifiers::COMMAND, Key::F);
        harness.step();
        harness.step();
        harness.event(egui::Event::Text("x".into()));
        harness.key_press(Key::Backspace);
        harness.key_press(Key::Delete);
        harness.step();
        harness.step();
        assert_eq!(harness.state().space.search.text, "");
        assert!(
            harness.state().pending.is_empty(),
            "{:?}",
            harness.state().pending
        );
    }
}

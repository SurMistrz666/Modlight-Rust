//! The keys that go through the shelf and the cards. Not upstream, where the library is for
//! the mouse alone: the arrows move the selection as in the Finder and stretch it with
//! Shift, Enter opens, Space shows the details.

use egui::{Context, Key, Modifiers};

use crate::commands::Command;
use crate::state::AppState;

use super::view::{CARD_WIDTH, FOLDER_WIDTH, GAP};

/// A tile of the shelf or a card, by its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Folder(usize),
    File(usize),
}

/// The grid as it was last laid out. A section that is folded has nothing in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    pub folders: usize,
    pub files: usize,
    pub folder_columns: usize,
    pub card_columns: usize,
    /// How many whole rows of cards are on screen.
    pub rows: usize,
}

impl Default for Shape {
    fn default() -> Self {
        Shape {
            folders: 0,
            files: 0,
            folder_columns: 1,
            card_columns: 1,
            rows: 1,
        }
    }
}

impl Shape {
    fn first(&self) -> Option<Place> {
        match (self.folders, self.files) {
            (0, 0) => None,
            (0, _) => Some(Place::File(0)),
            _ => Some(Place::Folder(0)),
        }
    }

    fn last(&self) -> Option<Place> {
        match (self.folders, self.files) {
            (0, 0) => None,
            (folders, 0) => Some(Place::Folder(folders - 1)),
            (_, files) => Some(Place::File(files - 1)),
        }
    }

    fn has(&self, place: Place) -> bool {
        match place {
            Place::Folder(at) => at < self.folders,
            Place::File(at) => at < self.files,
        }
    }

    /// Where a key leads from `from`; the same place where there is nothing further.
    fn step(&self, from: Place, key: Key) -> Place {
        let to = match (key, from) {
            (Key::Home, _) => self.first(),
            (Key::End, _) => self.last(),
            (Key::ArrowLeft, Place::Folder(at)) => at.checked_sub(1).map(Place::Folder),
            (Key::ArrowLeft, Place::File(0)) => self.folders.checked_sub(1).map(Place::Folder),
            (Key::ArrowLeft, Place::File(at)) => Some(Place::File(at - 1)),
            (Key::ArrowRight, Place::Folder(at)) if at + 1 >= self.folders => Some(Place::File(0)),
            (Key::ArrowRight, Place::Folder(at)) => Some(Place::Folder(at + 1)),
            (Key::ArrowRight, Place::File(at)) => Some(Place::File(at + 1)),
            (Key::ArrowUp, _) => Some(self.up(from)),
            (Key::ArrowDown, _) => Some(self.down(from)),
            (Key::PageUp, _) => Some((0..self.rows).fold(from, |at, _| self.up(at))),
            (Key::PageDown, _) => Some((0..self.rows).fold(from, |at, _| self.down(at))),
            _ => None,
        };
        to.filter(|to| self.has(*to)).unwrap_or(from)
    }

    fn up(&self, from: Place) -> Place {
        match from {
            Place::Folder(at) => Place::Folder(at.checked_sub(self.folder_columns).unwrap_or(at)),
            Place::File(at) if at >= self.card_columns => Place::File(at - self.card_columns),
            Place::File(_) if self.folders == 0 => from,
            Place::File(at) => {
                let row = (self.folders - 1) / self.folder_columns * self.folder_columns;
                let column = beside(at, CARD_WIDTH, FOLDER_WIDTH).min(self.folder_columns - 1);
                Place::Folder((row + column).min(self.folders - 1))
            }
        }
    }

    fn down(&self, from: Place) -> Place {
        let (at, columns, count) = match from {
            Place::Folder(at) => (at, self.folder_columns, self.folders),
            Place::File(at) => (at, self.card_columns, self.files),
        };
        // The last row may be too short to have something right below.
        let below = (at + columns).min(count.saturating_sub(1));
        match from {
            _ if below / columns > at / columns => match from {
                Place::Folder(_) => Place::Folder(below),
                Place::File(_) => Place::File(below),
            },
            Place::Folder(_) if self.files > 0 => {
                let column = beside(at % columns, FOLDER_WIDTH, CARD_WIDTH);
                Place::File(column.min(self.card_columns - 1).min(self.files - 1))
            }
            _ => from,
        }
    }
}

/// The column of things `to` wide that the middle of the `column`th thing `from` wide is
/// over.
fn beside(column: usize, from: f32, to: f32) -> usize {
    let middle = column as f32 * (from + GAP) + from / 2.0;
    (middle / (to + GAP)) as usize
}

impl AppState {
    /// Whether the key was one of these.
    pub(super) fn grid_key(&mut self, ctx: &Context, key: Key, modifiers: Modifiers) -> bool {
        let command = modifiers.mac_cmd || modifiers.command;
        match key {
            _ if modifiers.alt => return false,
            Key::Enter if !command => self.open_marked(),
            Key::ArrowDown if command => self.open_marked(),
            _ if command => return false,
            Key::Space => self.look_at_marked(ctx),
            Key::F2 => self.rename_marked(),
            Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::PageUp
            | Key::PageDown
            | Key::Home
            | Key::End => self.move_mark(key, modifiers.shift),
            _ => return false,
        }
        true
    }

    /// The tile that is marked, or the card the selection was last moved to.
    fn marked(&self) -> Option<Place> {
        let space = &self.space;
        if let Some(id) = &space.selected_folder {
            let folders = space.visible_folders();
            return folders.iter().position(|f| f.id == *id).map(Place::Folder);
        }
        let moved = space.moved_to.as_deref().and_then(|id| space.index_of(id));
        moved
            .filter(|at| space.files[*at].selected)
            .or_else(|| space.files.iter().position(|f| f.selected))
            .map(Place::File)
    }

    fn move_mark(&mut self, key: Key, stretch: bool) {
        let marked = self.marked().filter(|place| self.grid_shape.has(*place));
        let to = match marked {
            Some(from @ Place::File(_)) if stretch => Shape {
                folders: 0,
                ..self.grid_shape
            }
            .step(from, key),
            Some(from) => self.grid_shape.step(from, key),
            None if key == Key::End => match self.grid_shape.last() {
                Some(last) => last,
                None => return,
            },
            // The first on screen: the grid may be scrolled far down.
            None => match (self.visible_range, self.grid_shape.first()) {
                (_, None) => return,
                (Some((first, _)), _) if first > 0 && key != Key::Home => Place::File(first),
                (_, Some(first)) => first,
            },
        };
        self.mark(to, stretch && marked.is_some());
    }

    /// Marks the first of what is listed (out of the search field).
    pub(super) fn mark_first(&mut self) {
        if let Some(first) = self.grid_shape.first() {
            self.mark(first, false);
        }
    }

    pub(super) fn mark_folder(&mut self, id: Option<&str>) {
        let folders = self.space.visible_folders();
        if let Some(at) = folders.iter().position(|f| Some(f.id.as_str()) == id) {
            self.mark(Place::Folder(at), false);
        }
    }

    fn mark(&mut self, place: Place, stretch: bool) {
        match place {
            Place::Folder(at) => {
                let id = self.space.visible_folders().get(at).map(|f| f.id.clone());
                self.space.select_folder_tile(id.as_deref());
            }
            Place::File(at) => {
                let Some(id) = self.space.files.get(at).map(|f| f.file.id.clone()) else {
                    return;
                };
                if stretch {
                    self.space.select_file_range(&id);
                } else {
                    self.space.select_file(&id);
                }
            }
        }
        self.bring_into_view = Some(place);
    }

    /// What a double click does.
    fn open_marked(&mut self) {
        if let Some(folder) = self.space.selected_folder.clone() {
            self.push(Command::NavigateTo(Some(folder)));
        } else if let [file] = &self.space.selected_files()[..]
            && file.can_open()
        {
            self.open_url(&file.open_link.clone());
        }
    }

    /// The one thing that is marked; in the trash nothing has another name.
    fn rename_marked(&mut self) {
        if self.space.trashed {
            return;
        }
        if let Some(folder) = self.space.selected_folder.clone() {
            if self.space.find(&folder).is_some_and(|f| f.is_real_folder()) {
                self.push(Command::RenameFolder(folder));
            }
        } else if let [file] = &self.space.selected_ids()[..] {
            self.push(Command::RenameFile(file.clone()));
        }
    }

    /// The details of the marked card, which then follow the arrows; or away with them.
    fn look_at_marked(&mut self, ctx: &Context) {
        if self.details.present && self.details.open {
            self.details.close(self.time);
        } else if let Some(Place::File(at)) = self.marked() {
            let id = self.space.files[at].file.id.clone();
            self.show_details(&id, ctx);
            self.drawer_has_keys = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::myspace::actions::tests::{listing, offline_state};

    const KEYS: [Key; 8] = [
        Key::ArrowLeft,
        Key::ArrowRight,
        Key::ArrowUp,
        Key::ArrowDown,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
    ];

    /// Five tiles in rows of three over eleven cards in rows of four.
    const SHELF: Shape = Shape {
        folders: 5,
        files: 11,
        folder_columns: 3,
        card_columns: 4,
        rows: 2,
    };

    #[test]
    fn the_arrows_go_from_the_shelf_to_the_cards_and_back() {
        use Place::{File, Folder};
        for (from, key, to) in [
            (Folder(0), Key::ArrowDown, Folder(3)),
            // The last row of the shelf is short.
            (Folder(2), Key::ArrowDown, Folder(4)),
            (Folder(4), Key::ArrowDown, File(1)),
            (Folder(4), Key::ArrowRight, File(0)),
            (File(0), Key::ArrowLeft, Folder(4)),
            (File(0), Key::ArrowUp, Folder(3)),
            (File(3), Key::ArrowUp, Folder(4)),
            (File(5), Key::ArrowUp, File(1)),
            // So is that of the cards.
            (File(7), Key::ArrowDown, File(10)),
            (File(10), Key::ArrowDown, File(10)),
            (File(10), Key::ArrowRight, File(10)),
            (File(1), Key::PageDown, File(9)),
            (File(9), Key::PageUp, File(1)),
            (File(5), Key::Home, Folder(0)),
            (Folder(1), Key::End, File(10)),
            (Folder(0), Key::ArrowLeft, Folder(0)),
            (Folder(1), Key::ArrowUp, Folder(1)),
        ] {
            assert_eq!(SHELF.step(from, key), to, "{from:?} {key:?}");
        }
    }

    /// A window with two folders and `files` cards, wide enough for four in a row.
    fn window(files: usize) -> egui_kittest::Harness<'static, AppState> {
        let mut state = offline_state();
        let ids: Vec<String> = (0..files).map(|at| format!("file-{at}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        listing(&mut state, 1, 100, files as i64, &ids);
        state.space.folders = ["one", "two"].map(folder).to_vec();
        let mut harness = crate::myspace::search::tests::window(state);
        harness.run_steps(3);
        harness
    }

    fn folder(name: &str) -> modlight_core::library::CloudFolder {
        modlight_core::library::CloudFolder::new(&modlight_api::Folder {
            id: Some(name.into()),
            name: Some(name.into()),
            ..Default::default()
        })
    }

    fn press(harness: &mut egui_kittest::Harness<'static, AppState>, key: Key) {
        press_with(harness, Modifiers::NONE, key);
    }

    fn press_with(
        harness: &mut egui_kittest::Harness<'static, AppState>,
        modifiers: Modifiers,
        key: Key,
    ) {
        harness.key_press_modifiers(modifiers, key);
        harness.run_steps(40);
    }

    /// The library could be gone through with the mouse alone.
    #[test]
    fn the_keys_go_through_the_library() {
        let mut harness = window(40);
        let selected = |harness: &egui_kittest::Harness<'static, AppState>| {
            harness.state().space.selected_ids()
        };
        press(&mut harness, Key::ArrowDown);
        assert_eq!(
            harness.state().space.selected_folder.as_deref(),
            Some("one")
        );
        press(&mut harness, Key::Enter);
        let open = Command::NavigateTo(Some("one".into()));
        assert_eq!(harness.state().pending, [open]);
        harness.state_mut().pending.clear();

        press(&mut harness, Key::ArrowDown);
        assert_eq!(selected(&harness), ["file-0"]);
        press(&mut harness, Key::ArrowRight);
        press_with(&mut harness, Modifiers::SHIFT, Key::ArrowRight);
        press_with(&mut harness, Modifiers::SHIFT, Key::ArrowRight);
        assert_eq!(selected(&harness), ["file-1", "file-2", "file-3"]);
        press_with(&mut harness, Modifiers::SHIFT, Key::ArrowLeft);
        assert_eq!(selected(&harness), ["file-1", "file-2"]);
        // Stretching stops at the cards: a folder cannot be selected with files.
        press_with(&mut harness, Modifiers::SHIFT, Key::ArrowUp);
        press_with(&mut harness, Modifiers::SHIFT, Key::Home);
        assert_eq!(selected(&harness), ["file-0", "file-1"]);
        harness.event(egui::Event::Copy);
        harness.run_steps(2);
        let links = Command::CopyLinks(vec!["file-0".into(), "file-1".into()]);
        assert_eq!(harness.state().pending, [links]);
        harness.state_mut().pending.clear();

        // What is marked is always on screen.
        let on_screen = |harness: &egui_kittest::Harness<'static, AppState>, at: usize| {
            let (first, last) = harness.state().visible_range.unwrap();
            (first..=last).contains(&at)
        };
        assert!(!on_screen(&harness, 39));
        press(&mut harness, Key::End);
        assert_eq!(selected(&harness), ["file-39"]);
        assert!(on_screen(&harness, 39));
        press(&mut harness, Key::Home);
        assert!(on_screen(&harness, 0));

        // A menu that is open has the keys.
        egui::Popup::open_id(&harness.ctx, egui::Id::new("some-menu"));
        harness.key_press(Key::ArrowDown);
        harness.step();
        assert_eq!(
            harness.state().space.selected_folder.as_deref(),
            Some("one")
        );
    }

    #[test]
    fn f2_renames_what_is_marked() {
        let mut harness = window(4);
        let mut asked = |mark: &dyn Fn(&mut AppState)| {
            mark(harness.state_mut());
            press(&mut harness, Key::F2);
            std::mem::take(&mut harness.state_mut().pending)
        };
        let folder = [Command::RenameFolder("two".into())];
        assert_eq!(asked(&|s| s.space.select_folder_tile(Some("two"))), folder);
        let file = [Command::RenameFile("file-1".into())];
        assert_eq!(asked(&|s| s.space.select_file("file-1")), file);
        assert_eq!(asked(&|s| s.space.select_file_range("file-2")), []);
        let in_trash = |s: &mut AppState| {
            s.space.select_file("file-1");
            s.space.trashed = true;
        };
        assert_eq!(asked(&in_trash), []);
    }

    /// The drawer had no keys at all: nothing ever said that it was the last thing clicked.
    #[test]
    fn space_shows_the_details_and_the_arrows_lead_on() {
        let mut harness = window(12);
        harness.state_mut().space.select_file("file-5");
        press(&mut harness, Key::Space);
        let shown = |harness: &egui_kittest::Harness<'static, AppState>| {
            harness.state().details.file.clone()
        };
        assert_eq!(shown(&harness).as_deref(), Some("file-5"));
        press(&mut harness, Key::ArrowRight);
        assert_eq!(shown(&harness).as_deref(), Some("file-6"));
        press(&mut harness, Key::ArrowUp);
        assert_eq!(shown(&harness).as_deref(), Some("file-2"));
        harness.key_press(Key::Escape);
        harness.step();
        assert!(!harness.state().details.open);
        assert_eq!(harness.state().space.selected_ids(), ["file-2"]);

        // Opened with a click on a card, the grid has the keys until the drawer is clicked.
        harness.state_mut().details.retire();
        let ctx = harness.ctx.clone();
        harness.state_mut().show_details("file-2", &ctx);
        harness.run_steps(2);
        let inside = egui::pos2(harness.ctx.content_rect().right() - 60.0, 300.0);
        assert!(!harness.state().drawer_has_keys);
        for (at, has) in [(inside, true), (egui::pos2(60.0, 300.0), false)] {
            harness.hover_at(at);
            harness.drag_at(at);
            harness.step();
            harness.drop_at(at);
            harness.step();
            assert_eq!(harness.state().drawer_has_keys, has, "{at:?}");
        }
    }

    /// Escape closes the menu that is open. What was selected for it went with it, or the
    /// details beside it.
    #[test]
    fn escape_closes_a_menu_and_nothing_else() {
        let mut harness = window(12);
        let menu = egui::Id::new("some-menu");
        for details in [false, true] {
            harness.state_mut().space.select_file("file-5");
            if details {
                press(&mut harness, Key::Space);
            }
            assert_eq!(harness.state().details.open, details);
            egui::Popup::open_id(&harness.ctx, menu);
            harness.key_press(Key::Escape);
            harness.step();
            assert_eq!(harness.state().space.selected_ids(), ["file-5"]);
            assert_eq!(harness.state().details.open, details);
            egui::Popup::close_id(&harness.ctx, menu);
        }
        harness.key_press(Key::Escape);
        harness.step();
        assert!(!harness.state().details.open);
    }

    /// Up from a folder marks it, and Enter goes back into it.
    #[test]
    fn the_folder_one_comes_from_is_marked() {
        let mut state = offline_state();
        state.space.loaded_once = true;
        state.space.folders = ["one", "two"].map(folder).to_vec();
        state.space_navigate_to(Some("two".into()));
        assert_eq!(state.space.selected_folder, None);
        state.space_go_up();
        assert_eq!(state.space.current_folder, None);
        assert_eq!(state.space.selected_folder.as_deref(), Some("two"));
    }

    /// Whatever the grid looks like, a key leads to something that is in it.
    #[test]
    fn no_key_leads_out_of_the_grid() {
        for folders in 0..6 {
            for files in 0..8 {
                for (folder_columns, card_columns) in [(1, 1), (1, 2), (2, 1), (3, 4), (9, 9)] {
                    let shape = Shape {
                        folders,
                        files,
                        folder_columns,
                        card_columns,
                        rows: 3,
                    };
                    let places = (0..folders).map(Place::Folder);
                    for from in places.chain((0..files).map(Place::File)) {
                        for key in KEYS {
                            let to = shape.step(from, key);
                            assert!(shape.has(to), "{shape:?} {from:?} {key:?} {to:?}");
                        }
                    }
                }
            }
        }
    }
}

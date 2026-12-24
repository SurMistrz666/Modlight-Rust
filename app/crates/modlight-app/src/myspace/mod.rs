//! My space: the account's files and folders (`Presentation/MySpace`).

pub mod actions;
pub mod details;
pub mod drag;
pub mod drawer;
pub mod fetches;
pub mod keys;
pub mod menus;
pub mod model;
pub mod pager;
pub mod search;
pub mod view;

use egui::{Key, Modifiers};

use crate::commands::Command;
use crate::state::AppState;

/// Files by the folder they are in; `None` is in no folder.
pub type Shelves = Vec<(Option<String>, Vec<String>)>;

impl AppState {
    /// The library's keys (`HandleMySpaceKey`, `HandleLibraryDeleteKey`), with the
    /// Finder's own spellings added where a Mac keyboard has no such key.
    ///
    /// * Backspace (no modifier), Alt+Left or Cmd+Up: up one level.
    /// * Cmd+B: the library panel. Cmd+A: every file on the page.
    /// * Delete (Fn+Backspace) or Cmd+Backspace: to the trash; with Shift, or in the
    ///   trash, for good (Cmd+Option+Backspace too).
    /// * Left, Right, Escape: the drawer, when it has the keyboard.
    /// * The arrows, Enter and Space: see [`keys`]. Cmd+C: the links of the selection.
    ///   Cmd+R or F5: Refresh.
    /// * Escape: call off a drag; else clear the selection, then the search.
    /// * Cmd+F: the search field. Cmd+Z: back from the trash or from another folder, while
    ///   the notice of that stands.
    pub fn my_space_keys(&mut self, ctx: &egui::Context) {
        if ctx.memory(|m| m.focused().is_some())
            || ctx.egui_wants_keyboard_input()
            || self.space.search.typing
        {
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            // Cmd+C comes as this alone.
            if matches!(event, egui::Event::Copy) {
                let files = self.space.selected_ids();
                if !files.is_empty() && !self.space.trashed {
                    self.push(Command::CopyLinks(files));
                }
            }
            let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            self.my_space_key(ctx, key, modifiers);
        }
    }

    pub(crate) fn my_space_key(&mut self, ctx: &egui::Context, key: Key, modifiers: Modifiers) {
        // Not upstream: a drag is called off, as everywhere. Its files went where they were
        // let go all the same.
        if key == Key::Escape && self.drag.is_active() {
            self.drag.clear();
            return;
        }
        // An open menu has the arrows and Escape, which closes it and nothing else: what it is
        // about stays selected.
        let menu = egui::Popup::is_any_open(ctx);
        let command = modifiers.mac_cmd || modifiers.command;
        let alt = modifiers.alt;
        if self.details.present && self.drawer_has_keys && !command && !alt && !menu {
            match key {
                Key::ArrowLeft => return self.details_step(-1, ctx),
                Key::ArrowRight => return self.details_step(1, ctx),
                Key::Escape => {
                    self.details.close(self.time);
                    return;
                }
                _ => {}
            }
        }
        let up = (key == Key::Backspace && !command && !alt)
            || (key == Key::ArrowLeft && alt)
            || (key == Key::ArrowUp && command);
        if up {
            if self.space.can_go_up() {
                self.push(Command::GoUp);
            }
            return;
        }
        if !menu && self.grid_key(ctx, key, modifiers) {
            return;
        }
        if (key == Key::R && command) || key == Key::F5 {
            self.push(Command::Reload);
            return;
        }
        if key == Key::B && command {
            self.push(Command::ToggleLibraryPanel);
            return;
        }
        if key == Key::F && command && self.space.has_account {
            ctx.memory_mut(|m| m.request_focus(search::field_id()));
            return;
        }
        if key == Key::Z && command && !modifiers.shift {
            if let Some(undo) = self.toasts.iter().find_map(|t| t.undo.clone()) {
                self.push(undo);
            }
            return;
        }
        if key == Key::A && command {
            if self.space.has_files() {
                self.push(Command::SelectAll);
            }
            return;
        }
        let delete = (key == Key::Delete && !command && !alt) || (key == Key::Backspace && command);
        if delete {
            let forever = self.space.trashed || modifiers.shift || (key == Key::Backspace && alt);
            let files = self.space.selected_ids();
            if !files.is_empty() {
                self.push(if forever {
                    Command::DeleteForever(files)
                } else {
                    Command::Trash(files)
                });
                return;
            }
            if let Some(folder) = self.space.selected_folder.clone()
                && !self.space.trashed
            {
                self.push(Command::DeleteFolder(folder));
            }
            return;
        }
        if key == Key::Escape && !menu && !self.space.clear_selection() {
            if self.details.present {
                self.details.close(self.time);
            } else if self.space.search.is_on() {
                self.push(Command::ClearSearch);
            }
        }
    }
}

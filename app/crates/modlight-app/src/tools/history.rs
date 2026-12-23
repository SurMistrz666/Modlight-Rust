//! What the two history windows (`HistoryWindow`, `ImageHistoryWindow`) share: History.db
//! read off the UI thread, the context menu's actions, the services the windows call
//! (upload, edit, pin, analyze, the image viewer), and the dialogs drawn over the window
//! (statistics, folder import, edit item, the prompts). The windows are in
//! `history_list.rs` and `image_history.rs`; the logic without drawing is
//! `modlight_tools::history`.
//!
//! Files deleted from here are deleted for good, as upstream does (the dialog says the
//! action cannot be undone). Dragging rows out to other apps is not available: egui has no
//! drag source for other apps.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Align2, Id, Rect, Sense, Ui, pos2, vec2};
use modlight_core::history::{HistoryItem, HistoryStore};
use modlight_core::icons;
use modlight_core::image_decode::is_picture_file;
use modlight_core::l10n::{Arg, format, helpers as hp, history as hl, port, t};
use modlight_core::messages;
use modlight_core::names::file_helpers;
use modlight_tools::history::{self as logic, CopyFormat, MenuState};

use super::history_list::HistoryWindow;
use super::image_history::ImageHistoryWindow;
use super::kit::{self, Track};
use crate::commands::Command;
use crate::menus::Entry;
use crate::state::{AppState, Effect};
use crate::theme::{Colors, Weight};

/// One action of the context menus and the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    OpenUrl,
    OpenShortUrl,
    OpenThumbnailUrl,
    OpenDeletionUrl,
    OpenFile,
    OpenFolder,
    Copy(CopyFormat),
    CopyFile,
    CopyImage,
    CopyText,
    Favorite,
    EditTag,
    EditItem,
    Rename,
    Delete,
    DeleteFile,
    ShowImage,
    /// The image history's Enter: the picture, else open the file (asking for others).
    OpenItem,
    Upload,
    EditImage,
    Pin,
    Analyze,
}

/// A menu being built: entries and the action of each `Command::Local` position.
#[derive(Default)]
pub struct MenuBuilder {
    pub acts: Vec<Act>,
}

impl MenuBuilder {
    pub fn item(&mut self, label: &str, icon: Option<char>, act: Act, enabled: bool) -> Entry {
        self.acts.push(act);
        Entry::Item {
            label: label.to_string(),
            icon,
            enabled,
            toggle: crate::menus::Toggle::None,
            command: Some(Command::Local(self.acts.len() - 1)),
        }
    }
}

/// The dialogs over a history window (`ModalOverlay`).
#[derive(Clone, Debug, PartialEq)]
pub enum Modal {
    Stats(String),
    Import(ImportForm),
    /// The window's own settings dialog.
    Settings,
    Edit(Box<EditForm>),
    Prompt(Prompt),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImportForm {
    pub folder: String,
    pub images_only: bool,
    pub skip_duplicates: bool,
    pub status: String,
    pub busy: bool,
}

/// `EditDialog`'s fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditForm {
    pub id: i64,
    pub file_name: String,
    pub file_path: String,
    pub date: String,
    pub kind: String,
    pub host: String,
    pub url: String,
    pub thumbnail_url: String,
    pub deletion_url: String,
    pub shortened_url: String,
    pub tags: String,
}

/// What a prompt's confirm button does.
#[derive(Clone, Debug, PartialEq)]
pub enum PromptAction {
    Tag(i64),
    Rename(i64),
    Delete { ids: Vec<i64>, files: bool },
    OpenFile(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub title: String,
    pub message: String,
    pub confirm: String,
    pub input: Option<String>,
    /// Whether the text was selected, once, for a new one to be typed over it.
    pub chosen: bool,
    pub action: PromptAction,
}

/// The rows and what both windows keep about them.
pub struct HistoryData {
    pub image_history: bool,
    pub store: Option<Arc<HistoryStore>>,
    /// Newest first (`items.Reverse()`).
    pub items: Vec<HistoryItem>,
    pub loaded: bool,
    pub load_error: Option<String>,
    pub modal: Option<Modal>,
    /// Whether to look which files are missing whenever the history is read.
    pub looks_for_files: bool,
    /// The items whose files were.
    pub missing: HashSet<i64>,
    /// Not upstream: the text on the pictures that were found by it.
    pub found: super::picture_texts::Found,
    load_version: u64,
    /// How often rows were changed or deleted, here or in another window.
    changes: u64,
    news: News,
}

/// Not upstream, where F5 shows them: entries that came into History.db since the window
/// read it.
#[derive(Default)]
struct News {
    /// There are some.
    told: bool,
    reading: bool,
    /// Read and not in the list yet, the oldest first.
    items: Vec<HistoryItem>,
}

impl HistoryData {
    pub fn new(store: Option<Arc<HistoryStore>>, image_history: bool) -> HistoryData {
        HistoryData {
            image_history,
            store,
            items: Vec::new(),
            loaded: false,
            load_error: None,
            modal: None,
            looks_for_files: false,
            missing: HashSet::new(),
            found: Default::default(),
            load_version: 0,
            changes: 0,
            news: News::default(),
        }
    }

    /// QA renders and tests: rows given instead of read.
    pub fn set_items(&mut self, mut items: Vec<HistoryItem>) {
        items.reverse();
        self.items = items;
        self.loaded = true;
    }

    pub fn find(&self, id: i64) -> Option<&HistoryItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// The rows with these ids, in the ids' order. The list is gone through once: looking
    /// for each of a few thousand selected rows from its start took seconds.
    pub fn find_all(&self, ids: &[i64]) -> Vec<&HistoryItem> {
        if let [id] = ids {
            return self.find(*id).into_iter().collect();
        }
        let mut places = HashMap::with_capacity(self.items.len());
        for item in &self.items {
            places.entry(item.id).or_insert(item);
        }
        ids.iter()
            .filter_map(|id| places.get(id).copied())
            .collect()
    }

    /// Rows as they are from now on.
    fn put(&mut self, items: &[HistoryItem]) {
        self.changes += 1;
        let new: HashMap<i64, &HistoryItem> = items.iter().map(|item| (item.id, item)).collect();
        for item in self.items.iter_mut().chain(&mut self.news.items) {
            if let Some(new) = new.get(&item.id) {
                item.clone_from(new);
            }
        }
    }

    fn remove(&mut self, gone: &HashSet<i64>) {
        self.changes += 1;
        self.items.retain(|item| !gone.contains(&item.id));
        self.news.items.retain(|item| !gone.contains(&item.id));
    }
}

/// What one history window did, for the others that are open. Each has rows of its own, and
/// an edit writes the whole row: a window that did not hear of a tag, a favourite or a new
/// file name wrote the old one back with its own next edit. Upstream's windows do.
enum Change<'a> {
    Edited {
        items: &'a [HistoryItem],
        favorite: bool,
    },
    Deleted(&'a HashSet<i64>),
}

/// The window that made the change is out of the list while it does ([`super::with_window`]).
fn tell_others(state: &mut AppState, change: &Change) {
    let keys: Vec<u64> = state.tools.windows.iter().map(|h| h.key).collect();
    for key in keys {
        super::with_window::<HistoryWindow, _>(state, key, |window, state| {
            take_over(window, state, change)
        });
        super::with_window::<ImageHistoryWindow, _>(state, key, |window, state| {
            take_over(window, state, change)
        });
    }
}

fn take_over<W: HistoryHost>(window: &mut W, state: &mut AppState, change: &Change) {
    match change {
        Change::Edited { items, favorite } => {
            window.data().put(items);
            window.edited(state, *favorite);
        }
        Change::Deleted(gone) => {
            let selected: HashSet<i64> = window.selected_ids().into_iter().collect();
            let next = neighbour(&window.listed_ids(), &selected, gone);
            window.data().remove(gone);
            if selected.is_empty() || !selected.is_subset(gone) {
                window.others_deleted(state);
            } else {
                window.deleted(state, next);
            }
        }
    }
}

/// `_historyManager.Edit(item)` for rows as they are to be from now on, in one go: in
/// History.db, in this window, in the others and in the Upload tab. What cannot be written
/// is said and stays as it was; false then.
fn save<W: HistoryHost>(
    window: &mut W,
    state: &mut AppState,
    items: &[HistoryItem],
    favorite: bool,
) -> bool {
    if let Some(store) = window.data().store.clone() {
        if let Err(error) = store.edit_all(items) {
            state.show_error(&error.to_string());
            return false;
        }
        state.refresh_upload_history();
    }
    window.data().put(items);
    window.edited(state, favorite);
    tell_others(state, &Change::Edited { items, favorite });
    true
}

/// A window with history rows.
pub trait HistoryHost: super::ToolWindow {
    fn data(&mut self) -> &mut HistoryData;
    /// The rows changed (loaded, imported, deleted): filter again.
    fn refilter(&mut self, state: &mut AppState);
    /// Rows were edited in place (favourite, tag, item, rename: `RefreshVisibleItem`);
    /// `favorite` when it was the favourite that changed.
    fn edited(&mut self, state: &mut AppState, favorite: bool) {
        let _ = favorite;
        self.refilter(state);
    }
    /// Entries went, and `next` is the one after them. Not upstream, which filters again
    /// and goes back to the top: a second Delete then hit the newest entry.
    fn deleted(&mut self, state: &mut AppState, next: Option<i64>);
    /// Another window deleted entries, but not all that are selected here: those left stay
    /// selected.
    fn others_deleted(&mut self, state: &mut AppState);
    /// New entries, the newest first, go in front of the others; what is selected stays so.
    fn add(&mut self, state: &mut AppState, items: Vec<HistoryItem>);
    /// The selected rows, in the window's order.
    fn selected_ids(&self) -> Vec<i64>;
    /// The rows as the window lists them now (for the viewer's neighbours).
    fn listed_ids(&self) -> Vec<i64>;
    fn key(&self) -> u64;
}

/// `RefreshHistoryAsync`: History.db read off the UI thread.
pub fn refresh<W: HistoryHost>(window: &mut W, state: &mut AppState) {
    let key = window.key();
    let data = window.data();
    data.load_version += 1;
    let version = data.load_version;
    let changes = data.changes;
    let looks_for_files = data.looks_for_files;
    let Some(store) = data.store.clone() else {
        if state.upload_tab.has_history_error() {
            // It could not be opened when the app started; perhaps it can be by now.
            state.refresh_upload_history();
            if let Some(store) = state.history_store() {
                window.data().store = Some(store);
                return refresh(window, state);
            }
        }
        let error = &state.upload_tab.history_error;
        let data = window.data();
        data.load_error = (!error.is_empty()).then(|| error.clone());
        data.loaded = true;
        window.refilter(state);
        return;
    };
    state.rt.spawn_blocking(move || {
        let path = store.path().to_path_buf();
        let result = store.load();
        let missing = match &result {
            Ok(items) if looks_for_files => logic::missing_files(items),
            _ => HashSet::new(),
        };
        move |state: &mut AppState, _ctx: &egui::Context| {
            super::with_window::<W, _>(state, key, |window, state| {
                let data = window.data();
                if data.load_version != version {
                    return;
                }
                if data.changes != changes {
                    // Read before a change that was made meanwhile: a deleted entry would be
                    // back, and the next edit of a row would write its old tag again.
                    refresh(window, state);
                    return;
                }
                match result {
                    Ok(mut items) => {
                        items.reverse();
                        data.items = items;
                        data.missing = missing;
                        data.load_error = None;
                        state.read_pictures_of(&data.items);
                    }
                    Err(error) => {
                        log::warn!("The history could not be read: {error}");
                        let text = format!(
                            "{} {}\n\n{}",
                            t(hl::HistoryManager_ErrorOccurredWhileReadingHistoryFile),
                            path.display(),
                            messages::plain(&error.to_string())
                        );
                        // Said, as upstream, and where "No history items" would stand.
                        state.show_error(&text);
                        data.load_error = Some(text);
                    }
                }
                data.loaded = true;
                window.refilter(state);
            });
        }
    });
}

/// Whether rows may take other places now: not under a finger, between the clicks of a
/// double click, nor below the menu of one of them.
pub fn rows_may_move(ui: &Ui) -> bool {
    let quiet =
        |pointer: &egui::PointerState| !pointer.any_down() && pointer.time_since_last_click() > 0.5;
    !egui::Popup::is_any_open(ui.ctx()) && ui.input(|i| quiet(&i.pointer))
}

/// What came into History.db since the window read it goes into its list. The new entries
/// are at the top: a window that is scrolled down (`offset`) shows them when it is back there.
pub fn take_in<W: HistoryHost>(window: &mut W, ui: &Ui, state: &mut AppState, offset: Id) {
    let key = window.key();
    let data = window.data();
    if data.news.told
        && data.loaded
        && !data.news.reading
        && let Some(store) = data.store.clone()
    {
        data.news.told = false;
        data.news.reading = true;
        let ids = data
            .items
            .iter()
            .chain(&data.news.items)
            .map(|item| item.id);
        let newest = ids.max().unwrap_or(0);
        let (changes, looks_for_files) = (data.changes, data.looks_for_files);
        state.rt.spawn_blocking(move || {
            let read = store.load_after(newest);
            let missing = match &read {
                Ok(items) if looks_for_files => logic::missing_files(items),
                _ => HashSet::new(),
            };
            move |state: &mut AppState, _ctx: &egui::Context| {
                super::with_window::<W, _>(state, key, |window, _| {
                    let data = window.data();
                    data.news.reading = false;
                    match read {
                        // It may have been about one of them.
                        Ok(_) if data.changes != changes => data.news.told = true,
                        Ok(items) => {
                            data.load_error = None;
                            data.missing.extend(missing);
                            data.news.items.extend(items);
                        }
                        Err(error) => log::warn!("The history could not be read: {error}"),
                    }
                });
            }
        });
    }
    let at_top = ui.data(|d| d.get_temp::<f32>(offset)).unwrap_or(0.0) < 1.0;
    if data.news.items.is_empty() || data.modal.is_some() || !at_top {
        return;
    }
    if !rows_may_move(ui) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(300));
        return;
    }
    let mut items = std::mem::take(&mut data.news.items);
    // Read once more meanwhile (F5).
    let known: HashSet<i64> = data.items.iter().map(|item| item.id).collect();
    items.retain(|item| !known.contains(&item.id));
    items.reverse();
    if !items.is_empty() {
        state.read_new_pictures(&items);
        window.add(state, items);
    }
}

fn exists(path: &str) -> bool {
    !path.trim().is_empty() && Path::new(path).is_file()
}

/// Run a menu entry or key on the window's selection.
pub fn run<W: HistoryHost>(window: &mut W, state: &mut AppState, act: Act) {
    let ids = window.selected_ids();
    let image_history = window.data().image_history;
    let items: Vec<HistoryItem> = window.data().find_all(&ids).into_iter().cloned().collect();
    let Some(primary) = items.first().cloned() else {
        return;
    };
    let path = primary.file_path.clone();
    let settings = state.default_task_settings();
    match act {
        Act::OpenUrl => state.open_url(primary.url.trim()),
        Act::OpenShortUrl => state.open_url(primary.shortened_url.trim()),
        Act::OpenThumbnailUrl => state.open_url(primary.thumbnail_url.trim()),
        Act::OpenDeletionUrl => state.open_url(primary.deletion_url.trim()),
        Act::OpenFile => {
            if exists(&path) {
                state.effects.push(Effect::OpenFile(PathBuf::from(&path)));
            }
        }
        Act::OpenFolder => {
            if exists(&path) {
                state.effects.push(Effect::Reveal(PathBuf::from(&path)));
            }
        }
        Act::Copy(format) => {
            let refs: Vec<&HistoryItem> = items.iter().collect();
            if let Some(text) = logic::copy_text(&refs, format, image_history) {
                state.effects.push(Effect::CopyText(text));
            }
        }
        Act::CopyFile => {
            let files: Vec<PathBuf> = items
                .iter()
                .filter(|i| exists(&i.file_path))
                .map(|i| PathBuf::from(&i.file_path))
                .collect();
            if !files.is_empty() {
                state.effects.push(Effect::CopyFiles(files));
            }
        }
        // Not upstream: a file that cannot be read is said to be.
        Act::CopyImage => {
            if is_picture_file(&path) {
                state.rt.spawn_blocking(move || {
                    let path = Path::new(&path);
                    let image = super::files::read_image(path);
                    let scale = modlight_core::density::of_file(path);
                    move |state: &mut AppState, _ctx: &egui::Context| match image {
                        Ok(image) => {
                            let copy = Effect::CopyImage(Arc::new(image), scale);
                            state.effects.push(copy);
                        }
                        Err(error) => state.show_error(&error),
                    }
                });
            }
        }
        Act::CopyText if exists(&path) => {
            if is_picture_file(&path) {
                // Not upstream, where the entry of a picture does nothing.
                state.copy_text_on(path);
            } else if file_helpers::is_text_file(&path) {
                // `ClipboardHelpers.CopyTextFromFile`, off the thread of the windows: a log
                // may be large.
                state.rt.spawn_blocking(move || {
                    let text = file_helpers::read_text(Path::new(&path));
                    move |state: &mut AppState, _ctx: &egui::Context| match text {
                        Ok(text) if text.is_empty() => {}
                        Ok(text) => state.effects.push(Effect::CopyText(text)),
                        Err(error) => {
                            state.show_error(&format!("{path}\n{}", messages::io(&error)))
                        }
                    }
                });
            }
        }
        Act::CopyText => {}
        Act::Favorite => {
            let mut items = items;
            for item in &mut items {
                let value = !item.favorite();
                item.set_favorite(value);
            }
            save(window, state, &items, true);
        }
        Act::EditTag => {
            let (title, message) = if image_history {
                (
                    hl::ImageHistoryWindow_EditTag,
                    hl::ImageHistoryWindow_EnterTagForHistoryItem,
                )
            } else {
                (
                    hl::HistoryWindow_EditTag,
                    hl::HistoryWindow_EnterTagForHistoryItem,
                )
            };
            window.data().modal = Some(Modal::Prompt(Prompt {
                title: t(title).into(),
                message: t(message).into(),
                confirm: t(hl::HistoryWindows_Save).into(),
                input: Some(primary.tag().unwrap_or("").to_string()),
                chosen: false,
                action: PromptAction::Tag(primary.id),
            }));
        }
        Act::EditItem => {
            window.data().modal = Some(Modal::Edit(Box::new(EditForm {
                id: primary.id,
                file_name: primary.file_name.clone(),
                file_path: primary.file_path.clone(),
                date: logic::date_long_text(&primary),
                kind: primary.kind.clone(),
                host: primary.host.clone(),
                url: primary.url.clone(),
                thumbnail_url: primary.thumbnail_url.clone(),
                deletion_url: primary.deletion_url.clone(),
                shortened_url: primary.shortened_url.clone(),
                tags: logic::tags_text(&primary),
            })));
        }
        Act::Rename => {
            if path.trim().is_empty() {
                return;
            }
            let (title, message, confirm) = if image_history {
                (
                    hl::ImageHistoryWindow_RenameFile,
                    hl::ImageHistoryWindow_EnterNewFileName,
                    hl::ImageHistoryWindow_Rename,
                )
            } else {
                (
                    hl::HistoryWindow_RenameFile,
                    hl::HistoryWindow_EnterNewFileName,
                    hl::HistoryWindow_Rename,
                )
            };
            let old = Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            window.data().modal = Some(Modal::Prompt(Prompt {
                title: t(title).into(),
                message: t(message).into(),
                confirm: t(confirm).into(),
                input: Some(old),
                chosen: false,
                action: PromptAction::Rename(primary.id),
            }));
        }
        Act::Delete | Act::DeleteFile => {
            let files = act == Act::DeleteFile;
            let (title, message) = logic::delete_question(ids.len(), files, image_history);
            window.data().modal = Some(Modal::Prompt(Prompt {
                title,
                message,
                confirm: t(if image_history {
                    hl::ImageHistoryWindow_Delete
                } else {
                    hl::HistoryWindow_Delete
                })
                .into(),
                input: None,
                chosen: false,
                action: PromptAction::Delete { ids, files },
            }));
        }
        Act::ShowImage => show_image(window, state, &primary),
        Act::OpenItem => {
            if !exists(&path) {
                return;
            }
            if is_picture_file(&path) {
                show_image(window, state, &primary);
            } else if file_helpers::is_text_file(&path) || file_helpers::is_video_file(&path) {
                state.effects.push(Effect::OpenFile(PathBuf::from(&path)));
            } else {
                window.data().modal = Some(Modal::Prompt(Prompt {
                    title: t(hl::ImageHistoryWindow_OpenFile).into(),
                    message: format(
                        t(hl::ImageHistoryWindow_ConfirmOpenFileFormat),
                        &[Arg::from(path.as_str())],
                    ),
                    confirm: t(hl::HistoryWindows_Open).into(),
                    input: None,
                    chosen: false,
                    action: PromptAction::OpenFile(path.clone()),
                }));
            }
        }
        Act::Upload => {
            if exists(&path) {
                state.upload_files_with(vec![PathBuf::from(&path)], settings);
            }
        }
        Act::EditImage | Act::Pin | Act::Analyze => {
            if !exists(&path) || !is_picture_file(&path) {
                return;
            }
            let file = PathBuf::from(&path);
            match act {
                Act::EditImage => state.annotate_file(&file),
                Act::Pin => state.pin_file(&file, None, &settings),
                _ => state.open_analyze_image(Some(file), settings),
            }
        }
    }
}

/// `ShowSelectedImage`: the picture and up to 100 neighbours each side in the viewer.
fn show_image<W: HistoryHost>(window: &mut W, state: &mut AppState, item: &HistoryItem) {
    if !exists(&item.file_path) || !is_picture_file(&item.file_path) {
        return;
    }
    let listed = window.listed_ids();
    let refs = window.data().find_all(&listed);
    let current = refs.iter().position(|i| i.id == item.id).unwrap_or(0);
    let (files, selected) = logic::viewer_files(&refs, current);
    let files: Vec<PathBuf> = files.into_iter().map(PathBuf::from).collect();
    if files.is_empty() {
        return;
    }
    state.open_image_viewer_files(&files, selected);
}

/// The entry that takes over from the `selected` ones when `gone` go: the one below the last
/// of them, or the nearest above.
fn neighbour(listed: &[i64], selected: &HashSet<i64>, gone: &HashSet<i64>) -> Option<i64> {
    let last = listed.iter().rposition(|id| selected.contains(id))?;
    let (above, below) = listed.split_at(last);
    let mut nearest = below.iter().chain(above.iter().rev());
    nearest.find(|id| !gone.contains(id)).copied()
}

/// Whether both names are one file's, on a disk that does not tell capitals from small
/// letters.
fn same_but_for_case(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
        && match (std::fs::canonicalize(one), std::fs::canonicalize(other)) {
            (Ok(one), Ok(other)) => one == other,
            _ => false,
        }
}

/// The prompt's confirm button.
pub(super) fn confirm<W: HistoryHost>(window: &mut W, state: &mut AppState, prompt: Prompt) {
    match prompt.action {
        PromptAction::Tag(id) => {
            let Some(mut item) = window.data().find(id).cloned() else {
                return;
            };
            item.set_tag(&prompt.input.unwrap_or_default());
            save(window, state, &[item], false);
        }
        PromptAction::Rename(id) => {
            let Some(item) = window.data().find(id).cloned() else {
                return;
            };
            let Some((name, new_path)) =
                logic::renamed(&item.file_path, &prompt.input.unwrap_or_default())
            else {
                return;
            };
            // `FileHelpers.RenameFile`: the path changes only when the file moved. Its
            // `File.Move` refuses a name another file has; `rename` would replace that
            // file, so a taken name is refused here first. A failure is said, as upstream.
            let moved = Path::new(&item.file_path).is_file() && {
                let taken = std::fs::symlink_metadata(&new_path).is_ok()
                    && !same_but_for_case(&item.file_path, &new_path);
                let result = if taken {
                    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
                } else {
                    std::fs::rename(&item.file_path, &new_path)
                };
                if let Err(error) = &result {
                    state.uploads.windows.messages.push_back(
                        crate::dialogs::message::MessageBox::new(
                            &format!("Modlight - {}", t(hp::Error)),
                            &format!(
                                "{}\n{}",
                                t(hp::FileHelpers_Rename_file_error),
                                messages::io(error)
                            ),
                            modlight_core::tasks::host::MessageIcon::Error,
                        ),
                    );
                }
                result.is_ok()
            };
            if !moved {
                return;
            }
            let renamed = HistoryItem {
                file_name: name,
                file_path: new_path,
                ..item.clone()
            };
            // Before the windows look again: what can be read on it is the same.
            state.picture_renamed(&item.file_path, &renamed.file_path);
            if !save(window, state, std::slice::from_ref(&renamed), false) {
                // The entry still has the old name, and so does the file then.
                let _ = std::fs::rename(&renamed.file_path, &item.file_path);
                state.picture_renamed(&renamed.file_path, &item.file_path);
            }
        }
        PromptAction::Delete { mut ids, files } => {
            let mut items: Vec<HistoryItem> =
                window.data().find_all(&ids).into_iter().cloned().collect();
            if files {
                // A file that stays keeps its entry, and it is said.
                let mut failed = Vec::new();
                items.retain(|item| {
                    let result = if exists(&item.file_path) {
                        std::fs::remove_file(&item.file_path)
                    } else {
                        Ok(())
                    };
                    if let Err(error) = &result {
                        failed.push(format!("{}\n{error}", item.file_path));
                    }
                    result.is_ok()
                });
                if !failed.is_empty() {
                    ids = items.iter().map(|i| i.id).collect();
                    failed.truncate(10);
                    state.show_error(&failed.join("\n\n"));
                }
            }
            if let Some(store) = window.data().store.clone()
                && let Err(error) = store.delete(&items)
            {
                // They are in the history still, and so they are here.
                state.show_error(&error.to_string());
                return;
            }
            let gone: HashSet<i64> = ids.into_iter().collect();
            let next = neighbour(&window.listed_ids(), &gone, &gone);
            window.data().remove(&gone);
            state.forget_pictures_of(&items, &window.data().items);
            state.refresh_upload_history();
            window.deleted(state, next);
            tell_others(state, &Change::Deleted(&gone));
        }
        PromptAction::OpenFile(path) => state.effects.push(Effect::OpenFile(PathBuf::from(path))),
    }
}

/// `OnSaveEditClick`; whether the dialog is done with.
fn save_edit<W: HistoryHost>(window: &mut W, state: &mut AppState, form: &EditForm) -> bool {
    let Some(item) = window.data().find(form.id).cloned() else {
        return true;
    };
    let item = HistoryItem {
        id: item.id,
        date_time: item.date_time,
        file_name: form.file_name.clone(),
        file_path: form.file_path.clone(),
        kind: form.kind.clone(),
        host: form.host.clone(),
        url: form.url.clone(),
        thumbnail_url: form.thumbnail_url.clone(),
        deletion_url: form.deletion_url.clone(),
        shortened_url: form.shortened_url.clone(),
        tags: Some(logic::parse_tags(&form.tags)),
    };
    save(window, state, &[item], false)
}

/// `OnImportConfirmClick`: the files read and appended off the UI thread.
fn import<W: HistoryHost>(window: &mut W, state: &mut AppState) {
    let image_history = window.data().image_history;
    let Some(Modal::Import(form)) = window.data().modal.as_mut() else {
        return;
    };
    let folder = PathBuf::from(form.folder.trim());
    if !folder.is_dir() {
        form.status = t(if image_history {
            hl::ImageHistoryWindow_SelectedFolderDoesNotExist
        } else {
            hl::HistoryWindow_SelectedFolderDoesNotExist
        })
        .into();
        return;
    }
    form.busy = true;
    form.status = t(if image_history {
        hl::ImageHistoryWindow_ImportingFiles
    } else {
        hl::HistoryWindow_ImportingFiles
    })
    .into();
    let images_only = form.images_only;
    let skip_duplicates = form.skip_duplicates;
    let store = window.data().store.clone();
    let key = window.key();
    state.rt.spawn_blocking(move || {
        // One import after another, each compared with what the history has by then: the
        // window's rows are as old as its last refresh, and Cancel only closes the dialog.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let import = || {
            let existing = match &store {
                Some(store) if skip_duplicates => logic::existing_paths(&store.load()?),
                _ => HashSet::new(),
            };
            let mut items = logic::import_folder(&folder, images_only, &existing);
            match &store {
                Some(store) if !items.is_empty() => store.append(&mut items),
                _ => Ok(items.len()),
            }
        };
        let result = import().map_err(|e| messages::plain(&e.to_string()));
        let count = result.clone().unwrap_or(0);
        move |state: &mut AppState, _ctx: &egui::Context| {
            super::with_window::<W, _>(state, key, |window, state| {
                if let Some(Modal::Import(form)) = window.data().modal.as_mut() {
                    form.busy = false;
                    form.status = match &result {
                        Ok(_) => format(
                            t(if image_history {
                                hl::ImageHistoryWindow_SuccessfullyImportedFilesFormat
                            } else {
                                hl::HistoryWindow_SuccessfullyImportedFilesFormat
                            }),
                            &[Arg::Int(count as i64)],
                        ),
                        Err(error) => error.clone(),
                    };
                }
                if result.is_ok() && count > 0 {
                    state.refresh_upload_history();
                    refresh(window, state);
                    // The others.
                    state.history_grew();
                }
            });
        }
    });
}

/// The context menu (`ListBox.ContextMenu` of the list window).
pub fn list_menu(selected: &[&HistoryItem], services: bool) -> (Vec<Entry>, Vec<Act>) {
    let mut b = MenuBuilder::default();
    let Some(m) = MenuState::of(selected) else {
        return (Vec::new(), Vec::new());
    };
    let single = m.single;
    let copy = |b: &mut MenuBuilder, label: &str, format: CopyFormat| {
        b.item(label, None, Act::Copy(format), m.copy_enabled(format))
    };
    let open = vec![
        b.item(
            t(hl::HistoryWindows_URL),
            None,
            Act::OpenUrl,
            single && m.url,
        ),
        b.item(
            t(hl::HistoryWindows_Shortened_URL),
            None,
            Act::OpenShortUrl,
            single && m.short_url,
        ),
        b.item(
            t(hl::HistoryWindows_Thumbnail_URL),
            None,
            Act::OpenThumbnailUrl,
            single && m.thumbnail_url,
        ),
        b.item(
            t(hl::HistoryWindows_Deletion_URL),
            None,
            Act::OpenDeletionUrl,
            single && m.deletion_url,
        ),
        Entry::Separator,
        b.item(
            t(hl::HistoryWindows_File),
            None,
            Act::OpenFile,
            single && m.file,
        ),
        b.item(
            t(hl::HistoryWindows_Folder),
            None,
            Act::OpenFolder,
            single && m.file,
        ),
    ];
    let copies = vec![
        copy(&mut b, t(hl::HistoryWindows_URL), CopyFormat::Url),
        copy(
            &mut b,
            t(hl::HistoryWindows_Shortened_URL),
            CopyFormat::ShortUrl,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Thumbnail_URL),
            CopyFormat::ThumbnailUrl,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Deletion_URL),
            CopyFormat::DeletionUrl,
        ),
        Entry::Separator,
        b.item(
            t(hl::HistoryWindows_File),
            None,
            Act::CopyFile,
            !single || m.file,
        ),
        b.item(
            t(hl::HistoryWindows_Image),
            None,
            Act::CopyImage,
            single && m.image_file,
        ),
        b.item(
            t(hl::HistoryWindows_Text),
            None,
            Act::CopyText,
            // Not upstream: also what can be read on a picture.
            single && (m.text_file || m.image_file),
        ),
        Entry::Separator,
        copy(
            &mut b,
            t(hl::HistoryWindows_HTML_link),
            CopyFormat::HtmlLink,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_HTML_image),
            CopyFormat::HtmlImage,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_HTML_linked_image),
            CopyFormat::HtmlLinkedImage,
        ),
        Entry::Separator,
        copy(
            &mut b,
            t(hl::HistoryWindows_Forum_BBCode_link),
            CopyFormat::ForumLink,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Forum_BBCode_image),
            CopyFormat::ForumImage,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Forum_BBCode_linked_image),
            CopyFormat::ForumLinkedImage,
        ),
        Entry::Separator,
        copy(
            &mut b,
            t(hl::HistoryWindows_Markdown_link),
            CopyFormat::MarkdownLink,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Markdown_image),
            CopyFormat::MarkdownImage,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_Markdown_linked_image),
            CopyFormat::MarkdownLinkedImage,
        ),
        Entry::Separator,
        copy(
            &mut b,
            t(hl::HistoryWindows_File_path),
            CopyFormat::FilePath,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_File_name),
            CopyFormat::FileName,
        ),
        copy(
            &mut b,
            t(hl::HistoryWindows_File_name_with_extension),
            CopyFormat::FileNameWithExtension,
        ),
        copy(&mut b, t(hl::HistoryWindows_Folder), CopyFormat::Folder),
    ];
    let mut entries = vec![
        Entry::submenu(
            t(hl::HistoryWindows_Open),
            icons::EXTERNAL_LINK,
            single,
            open,
        ),
        Entry::submenu(t(hl::HistoryWindows_Copy), icons::COPY, true, copies),
        Entry::Separator,
    ];
    let favorite = if m.favorite {
        t(hl::HistoryWindow_Unfavorite)
    } else {
        t(hl::HistoryWindows_Favorite)
    };
    entries.push(b.item(favorite, Some(icons::STAR), Act::Favorite, true));
    entries.push(b.item(
        t(hl::HistoryWindows_Edit_tag),
        Some(icons::TAG),
        Act::EditTag,
        single,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Edit_item),
        Some(icons::SQUARE_PEN),
        Act::EditItem,
        single,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Rename_file),
        Some(icons::FILE_PEN_LINE),
        Act::Rename,
        single && m.valid_path,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Delete_from_history),
        Some(icons::LIST_X),
        Act::Delete,
        true,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Delete_file_and_history_item),
        Some(icons::FILE_X),
        Act::DeleteFile,
        true,
    ));
    entries.push(Entry::Separator);
    entries.push(b.item(
        t(hl::HistoryWindows_Show_image_preview),
        Some(icons::EYE),
        Act::ShowImage,
        single && m.image_file,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Upload_file),
        Some(icons::UPLOAD),
        Act::Upload,
        single && m.file && services,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Edit_image),
        Some(icons::WAND_SPARKLES),
        Act::EditImage,
        single && m.image_file && services,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Pin_to_screen),
        Some(icons::PIN),
        Act::Pin,
        single && m.image_file && services,
    ));
    entries.push(b.item(
        t(hl::HistoryWindows_Analyze_image),
        Some(icons::SCAN_SEARCH),
        Act::Analyze,
        single && m.image_file && services,
    ));
    (entries, b.acts)
}

/// The image history's card menu (every entry always on, as upstream).
pub fn image_menu() -> (Vec<Entry>, Vec<Act>) {
    let mut b = MenuBuilder::default();
    let first = b.item(
        t(hl::HistoryWindows_Open_image),
        Some(icons::IMAGE),
        Act::ShowImage,
        true,
    );
    let open = vec![
        b.item(t(hl::HistoryWindows_URL), None, Act::OpenUrl, true),
        b.item(
            t(hl::HistoryWindows_Shortened_URL),
            None,
            Act::OpenShortUrl,
            true,
        ),
        b.item(
            t(hl::HistoryWindows_Thumbnail_URL),
            None,
            Act::OpenThumbnailUrl,
            true,
        ),
        b.item(
            t(hl::HistoryWindows_Deletion_URL),
            None,
            Act::OpenDeletionUrl,
            true,
        ),
        Entry::Separator,
        b.item(t(hl::HistoryWindows_File), None, Act::OpenFile, true),
        b.item(t(hl::HistoryWindows_Folder), None, Act::OpenFolder, true),
    ];
    let c =
        |b: &mut MenuBuilder, label: &str, f: CopyFormat| b.item(label, None, Act::Copy(f), true);
    let copies = vec![
        c(&mut b, t(hl::HistoryWindows_URL), CopyFormat::Url),
        c(
            &mut b,
            t(hl::HistoryWindows_Shortened_URL),
            CopyFormat::ShortUrl,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Thumbnail_URL),
            CopyFormat::ThumbnailUrl,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Deletion_URL),
            CopyFormat::DeletionUrl,
        ),
        Entry::Separator,
        b.item(t(hl::HistoryWindows_File), None, Act::CopyFile, true),
        b.item(t(hl::HistoryWindows_Image), None, Act::CopyImage, true),
        b.item(t(hl::HistoryWindows_Text), None, Act::CopyText, true),
        Entry::Separator,
        c(
            &mut b,
            t(hl::HistoryWindows_HTML_link),
            CopyFormat::HtmlLink,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_File_path),
            CopyFormat::FilePath,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_File_name),
            CopyFormat::FileName,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_File_name_with_extension),
            CopyFormat::FileNameWithExtension,
        ),
        c(&mut b, t(hl::HistoryWindows_Folder), CopyFormat::Folder),
        Entry::Separator,
        c(
            &mut b,
            t(hl::HistoryWindows_HTML_image),
            CopyFormat::HtmlImage,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_HTML_linked_image),
            CopyFormat::HtmlLinkedImage,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Forum_link),
            CopyFormat::ForumLink,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Forum_image),
            CopyFormat::ForumImage,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Forum_linked_image),
            CopyFormat::ForumLinkedImage,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Markdown_link),
            CopyFormat::MarkdownLink,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Markdown_image),
            CopyFormat::MarkdownImage,
        ),
        c(
            &mut b,
            t(hl::HistoryWindows_Markdown_linked_image),
            CopyFormat::MarkdownLinkedImage,
        ),
    ];
    let mut entries = vec![
        first,
        Entry::submenu(t(hl::HistoryWindows_Open), icons::EXTERNAL_LINK, true, open),
        Entry::Separator,
        Entry::submenu(t(hl::HistoryWindows_Copy), icons::COPY, true, copies),
        Entry::Separator,
    ];
    for (label, icon, act) in [
        (
            hl::HistoryWindows_Toggle_favorite,
            icons::STAR,
            Act::Favorite,
        ),
        (hl::HistoryWindows_Edit_tag, icons::TAG, Act::EditTag),
        (
            hl::HistoryWindows_Edit_item,
            icons::SQUARE_PEN,
            Act::EditItem,
        ),
        (
            hl::HistoryWindows_Rename_file,
            icons::FILE_PEN_LINE,
            Act::Rename,
        ),
        (
            hl::HistoryWindows_Delete_from_history,
            icons::LIST_X,
            Act::Delete,
        ),
        (
            hl::HistoryWindows_Delete_file_and_history_item,
            icons::FILE_X,
            Act::DeleteFile,
        ),
    ] {
        entries.push(b.item(t(label), Some(icon), act, true));
    }
    entries.push(Entry::Separator);
    for (label, icon, act) in [
        (hl::HistoryWindows_Upload_file, icons::UPLOAD, Act::Upload),
        (
            hl::HistoryWindows_Edit_image,
            icons::WAND_SPARKLES,
            Act::EditImage,
        ),
        (hl::HistoryWindows_Pin_to_screen, icons::PIN, Act::Pin),
        (
            hl::HistoryWindows_Analyze_image,
            icons::SCAN_SEARCH,
            Act::Analyze,
        ),
    ] {
        entries.push(b.item(t(label), Some(icon), act, true));
    }
    (entries, b.acts)
}

/// Show a context menu on `response`; the action picked.
pub fn context_menu(
    colors: &Colors,
    response: &egui::Response,
    build: impl FnOnce() -> (Vec<Entry>, Vec<Act>),
) -> Option<Act> {
    let mut acts = Vec::new();
    let picked = crate::menus::context(colors, response, || {
        let (entries, list) = build();
        acts = list;
        entries
    });
    match picked {
        Some(Command::Local(index)) => acts.get(index).copied(),
        _ => None,
    }
}

/// The keys both windows share (`OnHistoryListKeyDown`); Cmd stands for Ctrl.
pub fn key_act(ui: &Ui) -> Option<Act> {
    use egui::Key;
    ui.input(|i| {
        let m = i.modifiers;
        let pressed = |k: Key| i.key_pressed(k);
        // egui-winit hands Cmd+C (and Cmd+Shift+C) over as `Event::Copy`, without a key
        // press of C.
        let copy = pressed(Key::C) || i.events.iter().any(|e| matches!(e, egui::Event::Copy));
        if pressed(Key::Enter) && m.command {
            Some(Act::OpenFile)
        } else if pressed(Key::Enter) && m.shift {
            Some(Act::OpenFolder)
        } else if copy && m.command && m.shift {
            Some(Act::Copy(CopyFormat::FilePath))
        } else if copy && m.command && !m.shift && !m.alt {
            Some(Act::Copy(CopyFormat::Url))
        } else if pressed(Key::C) && m.shift && !m.command {
            Some(Act::CopyFile)
        } else if pressed(Key::C) && m.alt && !m.command {
            Some(Act::CopyImage)
        } else if (pressed(Key::Delete) || pressed(Key::Backspace)) && m.shift {
            Some(Act::DeleteFile)
        } else if pressed(Key::Delete) || (pressed(Key::Backspace) && m.command) {
            Some(Act::Delete)
        } else if pressed(Key::U) && m.command {
            Some(Act::Upload)
        } else if pressed(Key::E) && m.command {
            Some(Act::EditImage)
        } else if pressed(Key::P) && m.command {
            Some(Act::Pin)
        } else {
            None
        }
    })
}

/// A key that went down in this frame, not one held since.
pub fn pressed_once(ui: &Ui, wanted: egui::Key) -> bool {
    ui.input(|i| {
        i.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key, pressed: true, repeat: false, .. }
                if *key == wanted)
        })
    })
}

/// Whether a text field has the keyboard (the window's keys stay out of its way).
pub fn typing(ui: &Ui) -> bool {
    ui.ctx().memory(|m| m.focused().is_some())
}

/// Where the toolbar's search box and the buttons after it go. The box gives way when the
/// window is too narrow for both: upstream's stays, and "Settings" goes out of the window
/// in Polish.
pub fn toolbar(
    ui: &Ui,
    colors: &Colors,
    inner: Rect,
    search_width: f32,
    items: &[(Option<char>, Option<&str>)],
) -> (Rect, Vec<Rect>) {
    let buttons = |search_width: f32| {
        let left = inner.left() + search_width + 8.0;
        let row = Rect::from_min_max(pos2(left, inner.top()), inner.max);
        kit::left_aligned(ui, colors, row, items, 8.0)
    };
    let right = buttons(search_width).last().map_or(0.0, |r| r.right());
    let search_width = (search_width - (right - inner.right()).max(0.0)).max(120.0);
    let search = Rect::from_min_size(inner.min, vec2(search_width, 40.0));
    (search, buttons(search_width))
}

/// Not upstream, at the right end of the toolbar if there is room behind its buttons: how
/// many pictures are still to be read.
pub fn pictures_left(ui: &Ui, state: &AppState, bar: Rect, buttons: &[Rect]) {
    let left = state.tools.texts.left();
    if left == 0 {
        return;
    }
    let text = format(t(port::HistoryReadingLeft), &[Arg::Int(left as i64)]);
    let color = state.colors.text_secondary();
    let galley =
        crate::widgets::layout(ui, crate::widgets::job(&text, 12.0, Weight::Normal, color));
    let at = pos2(
        bar.right() - 12.0 - galley.size().x,
        bar.center().y - galley.size().y / 2.0,
    );
    if buttons.last().is_none_or(|b| b.right() + 24.0 <= at.x) {
        ui.painter().galley(at, galley, color);
    }
}

/// The toolbar's search box with its magnifier. `texts`: it finds pictures by the text on
/// them too.
pub fn search_box(
    ui: &mut Ui,
    colors: &Colors,
    rect: Rect,
    id: Id,
    text: &mut String,
    texts: bool,
) -> bool {
    let changed = kit::text_box_at(
        ui,
        colors,
        Rect::from_min_max(rect.min, pos2(rect.right() - 30.0, rect.bottom())),
        id,
        text,
        if texts {
            t(port::HistorySearchNamesTagsText)
        } else {
            t(hl::HistoryWindows_Search_file_names_and_tags)
        },
        true,
        false,
    )
    .changed();
    crate::widgets::paint_icon(
        ui,
        ui.painter(),
        pos2(rect.right() - 12.0 - 7.0, rect.center().y),
        icons::SEARCH,
        14.0,
        colors.text_secondary(),
    );
    changed
}

/// An "active" toolbar toggle (Favorites, Advanced): the accent while on.
pub fn toggle_button(
    ui: &mut Ui,
    colors: &Colors,
    rect: Rect,
    icon: char,
    label: &str,
    active: bool,
) -> bool {
    if active {
        kit::primary_at(ui, colors, rect, Some(icon), Some(label), true).clicked()
    } else {
        kit::button_at(ui, colors, rect, Some(icon), Some(label), true).clicked()
    }
}

/// The loading and empty states over the list.
pub fn state_message(ui: &Ui, colors: &Colors, rect: Rect, icon: char, text: &str, accent: bool) {
    let galley = crate::widgets::layout(
        ui,
        crate::widgets::wrapped(
            text,
            13.0,
            Weight::Normal,
            colors.text_secondary(),
            (rect.width() - 40.0).max(100.0),
        ),
    );
    let total = 44.0 + 8.0 + galley.size().y;
    let top = rect.center().y - total / 2.0;
    crate::widgets::paint_icon(
        ui,
        ui.painter(),
        pos2(rect.center().x, top + 22.0),
        icon,
        44.0,
        if accent {
            colors.accent_ink()
        } else {
            colors.text_secondary()
        },
    );
    ui.painter().galley(
        pos2(rect.center().x - galley.size().x / 2.0, top + 52.0),
        galley,
        colors.text_secondary(),
    );
}

/// The dialogs shared by both windows; the settings dialog is the window's own
/// (`draw_settings`). Returns true while a dialog is open.
pub fn modals<W: HistoryHost>(
    window: &mut W,
    ui: &mut Ui,
    state: &mut AppState,
    draw_settings: impl FnOnce(&mut W, &mut Ui, &mut AppState, Rect),
) -> bool {
    let Some(modal) = window.data().modal.clone() else {
        return false;
    };
    let colors = state.colors.clone();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, colors.overlay_modal());
    let _ = ui.interact(
        full,
        Id::new(("history-modal", window.key())),
        Sense::click(),
    );
    let key = window.key();
    let image_history = window.data().image_history;
    let mut close = ui.input(|i| i.key_pressed(egui::Key::Escape));
    match modal {
        Modal::Stats(text) => {
            let card = Rect::from_center_size(
                full.center(),
                vec2(
                    640.0_f32.min(full.width() - 32.0),
                    540.0_f32.min(full.height() - 32.0),
                ),
            );
            kit::panel(ui, &colors, card);
            let rows = kit::rows(
                card.shrink(18.0),
                &[
                    Track::Px(kit::HEADING_HEIGHT),
                    Track::Star(1.0),
                    Track::Px(40.0),
                ],
                12.0,
            );
            kit::heading(
                ui,
                &colors,
                rows[0],
                t(hl::HistoryWindows_History_statistics),
            );
            let mut shown = text.clone();
            kit::text_area_at(
                ui,
                &colors,
                rows[1],
                Id::new(("history-stats", key)),
                &mut shown,
                "",
                true,
                true,
                false,
            );
            let r = kit::right_aligned(
                ui,
                &colors,
                rows[2],
                &[(None, Some(t(hl::HistoryWindows_Close)))],
                8.0,
            )[0];
            if kit::button_at(
                ui,
                &colors,
                r,
                None,
                Some(t(hl::HistoryWindows_Close)),
                true,
            )
            .clicked()
            {
                close = true;
            }
        }
        Modal::Import(mut form) => {
            let card = Rect::from_center_size(
                full.center(),
                vec2(
                    540.0,
                    18.0 * 2.0 + 20.0 + 40.0 * 2.0 + 24.0 * 2.0 + 8.0 + 20.0 + 12.0 * 4.0,
                ),
            );
            kit::panel(ui, &colors, card);
            let inner = card.shrink(18.0);
            let mut y = inner.top();
            kit::heading(
                ui,
                &colors,
                Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 20.0)),
                t(hl::HistoryWindows_Import_folder),
            );
            y += 20.0 + 12.0;
            let browse = t(hl::HistoryWindows_Browse);
            let c = kit::columns(
                Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 40.0)),
                &[
                    Track::Star(1.0),
                    Track::Px(kit::button_width(ui, &colors, None, Some(browse))),
                ],
                8.0,
            );
            let mut changed = kit::text_box_at(
                ui,
                &colors,
                c[0],
                Id::new(("history-import-folder", key)),
                &mut form.folder,
                t(hl::HistoryWindows_Folder_path),
                true,
                false,
            )
            .changed();
            if kit::button_at(ui, &colors, c[1], None, Some(browse), true).clicked()
                && let Some(folder) = state.tool_pick_folder(
                    t(if image_history {
                        hl::ImageHistoryWindow_SelectFolderToImport
                    } else {
                        hl::HistoryWindow_SelectFolderToImport
                    }),
                    None,
                )
            {
                form.folder = folder.to_string_lossy().into_owned();
                changed = true;
            }
            y += 40.0 + 12.0;
            changed |= kit::check_normal_at(
                ui,
                &colors,
                Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 24.0)),
                &mut form.images_only,
                t(hl::HistoryWindows_Only_import_image_files),
                true,
            );
            y += 24.0 + 8.0;
            changed |= kit::check_normal_at(
                ui,
                &colors,
                Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 24.0)),
                &mut form.skip_duplicates,
                t(hl::HistoryWindows_Skip_duplicate_files),
                true,
            );
            y += 24.0 + 12.0;
            kit::text_at(
                ui,
                Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 20.0)),
                Align2::LEFT_CENTER,
                &form.status,
                13.0,
                Weight::Normal,
                colors.text_secondary(),
            );
            let items = [
                (None, Some(t(hl::HistoryWindows_Import))),
                (None, Some(t(hl::HistoryWindows_Cancel))),
            ];
            let rects = kit::right_aligned(
                ui,
                &colors,
                Rect::from_min_max(pos2(inner.left(), inner.bottom() - 40.0), inner.max),
                &items,
                8.0,
            );
            let can_import = !form.busy && !form.folder.trim().is_empty();
            let import_clicked =
                kit::button_at(ui, &colors, rects[0], None, items[0].1, can_import).clicked();
            if kit::button_at(ui, &colors, rects[1], None, items[1].1, true).clicked() {
                close = true;
            }
            if changed || import_clicked {
                window.data().modal = Some(Modal::Import(form));
            }
            if import_clicked {
                import(window, state);
            }
        }
        Modal::Settings => {
            let card = full;
            draw_settings(window, ui, state, card);
        }
        Modal::Edit(mut form) => {
            let height =
                (18.0_f32 * 2.0 + 20.0 + 12.0 * 2.0 + 40.0 + 9.0 * 40.0 + 110.0 + 9.0 * 8.0)
                    .min(650.0)
                    .min(full.height() - 32.0);
            let card = Rect::from_center_size(
                full.center(),
                vec2(700.0_f32.min(full.width() - 32.0), height),
            );
            kit::panel(ui, &colors, card);
            let rows = kit::rows(
                card.shrink(18.0),
                &[Track::Px(20.0), Track::Star(1.0), Track::Px(40.0)],
                12.0,
            );
            kit::heading(
                ui,
                &colors,
                rows[0],
                t(hl::HistoryWindows_Edit_history_item),
            );
            let mut changed = false;
            let mut area = kit::column(ui, rows[1]);
            area.set_clip_rect(rows[1].intersect(ui.clip_rect()));
            egui::ScrollArea::vertical()
                .id_salt(("history-edit", key))
                .auto_shrink([false, false])
                .show(&mut area, |ui| {
                    let width = rows[1].width() - 8.0;
                    let total = 9.0 * 40.0 + 110.0 + 9.0 * 8.0;
                    let (space, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
                    let fields: [(&str, &mut String, bool); 9] = [
                        (t(hl::HistoryWindows_File_name), &mut form.file_name, true),
                        (t(hl::HistoryWindows_File_path), &mut form.file_path, true),
                        (t(hl::HistoryWindows_Date), &mut form.date, false),
                        (t(hl::HistoryWindows_Type), &mut form.kind, true),
                        (t(hl::HistoryWindows_Host), &mut form.host, true),
                        (t(hl::HistoryWindows_URL), &mut form.url, true),
                        (
                            t(hl::HistoryWindows_Thumbnail_URL),
                            &mut form.thumbnail_url,
                            true,
                        ),
                        (
                            t(hl::HistoryWindows_Deletion_URL),
                            &mut form.deletion_url,
                            true,
                        ),
                        (
                            t(hl::HistoryWindows_Shortened_URL),
                            &mut form.shortened_url,
                            true,
                        ),
                    ];
                    let mut y = space.top();
                    for (index, (label, value, editable)) in fields.into_iter().enumerate() {
                        let c = kit::columns(
                            Rect::from_min_size(pos2(space.left(), y), vec2(width, 40.0)),
                            &[Track::Px(120.0), Track::Star(1.0)],
                            10.0,
                        );
                        kit::label(ui, &colors, c[0], label);
                        if editable {
                            changed |= kit::text_box_at(
                                ui,
                                &colors,
                                c[1],
                                Id::new(("history-edit-field", key, index)),
                                value,
                                "",
                                true,
                                false,
                            )
                            .changed();
                        } else {
                            kit::read_only_box_at(ui, &colors, c[1], value, false);
                        }
                        y += 48.0;
                    }
                    let c = kit::columns(
                        Rect::from_min_size(pos2(space.left(), y), vec2(width, 110.0)),
                        &[Track::Px(120.0), Track::Star(1.0)],
                        10.0,
                    );
                    kit::text_at(
                        ui,
                        Rect::from_min_size(c[0].min + vec2(0.0, 8.0), vec2(c[0].width(), 20.0)),
                        Align2::LEFT_CENTER,
                        t(hl::HistoryWindows_Tags),
                        13.0,
                        Weight::Normal,
                        colors.text_secondary(),
                    );
                    changed |= kit::text_area_at(
                        ui,
                        &colors,
                        c[1],
                        Id::new(("history-edit-tags", key)),
                        &mut form.tags,
                        t(hl::HistoryWindows_One_key_value_pair_per_line),
                        true,
                        false,
                        false,
                    )
                    .changed();
                });
            let items = [
                (None, Some(t(hl::HistoryWindows_Save))),
                (None, Some(t(hl::HistoryWindows_Cancel))),
            ];
            let rects = kit::right_aligned(ui, &colors, rows[2], &items, 8.0);
            if changed {
                window.data().modal = Some(Modal::Edit(form.clone()));
            }
            if kit::button_at(ui, &colors, rects[0], None, items[0].1, true).clicked() {
                close = save_edit(window, state, &form);
            }
            if kit::button_at(ui, &colors, rects[1], None, items[1].1, true).clicked() {
                close = true;
            }
        }
        Modal::Prompt(mut prompt) => {
            let message = crate::widgets::layout(
                ui,
                crate::widgets::wrapped(
                    &prompt.message,
                    13.0,
                    Weight::Normal,
                    colors.text(),
                    480.0 - 36.0,
                ),
            );
            let input_h = if prompt.input.is_some() {
                40.0 + 12.0
            } else {
                0.0
            };
            let height = 18.0 * 2.0 + 20.0 + 12.0 + message.size().y + 12.0 + input_h + 40.0;
            let card = Rect::from_center_size(full.center(), vec2(480.0, height));
            kit::panel(ui, &colors, card);
            let inner = card.shrink(18.0);
            kit::heading(
                ui,
                &colors,
                Rect::from_min_size(inner.min, vec2(inner.width(), 20.0)),
                &prompt.title,
            );
            let mut y = inner.top() + 20.0 + 12.0;
            ui.painter()
                .galley(pos2(inner.left(), y), message.clone(), colors.text());
            y += message.size().y + 12.0;
            let submit;
            if let Some(input) = prompt.input.as_mut() {
                let id = Id::new(("history-prompt", key));
                let response = kit::text_box_at(
                    ui,
                    &colors,
                    Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 40.0)),
                    id,
                    input,
                    "",
                    true,
                    false,
                );
                if !ui.memory(|m| m.has_focus(id)) && !response.lost_focus() {
                    response.request_focus();
                }
                submit = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !prompt.chosen {
                    crate::dialogs::url_upload::select_all(ui, id, input);
                }
                if response.changed() || !prompt.chosen {
                    prompt.chosen = true;
                    window.data().modal = Some(Modal::Prompt(prompt.clone()));
                }
            } else {
                // Not upstream, where these questions wait for the mouse.
                submit = !typing(ui) && pressed_once(ui, egui::Key::Enter);
            }
            let items = [
                (None, Some(prompt.confirm.as_str())),
                (None, Some(t(hl::HistoryWindows_Cancel))),
            ];
            let rects = kit::right_aligned(
                ui,
                &colors,
                Rect::from_min_max(pos2(inner.left(), inner.bottom() - 40.0), inner.max),
                &items,
                8.0,
            );
            if kit::button_at(ui, &colors, rects[0], None, items[0].1, true).clicked() || submit {
                window.data().modal = None;
                confirm(window, state, prompt.clone());
                return true;
            }
            if kit::button_at(ui, &colors, rects[1], None, items[1].1, true).clicked() {
                close = true;
            }
        }
    }
    if close {
        window.data().modal = None;
    }
    true
}

/// `OnStatsClick`: the statistics worked out off the UI thread.
pub fn open_stats<W: HistoryHost>(window: &mut W, state: &mut AppState) {
    let image_history = window.data().image_history;
    window.data().modal = Some(Modal::Stats(
        t(if image_history {
            hl::ImageHistoryWindow_CalculatingStatistics
        } else {
            hl::HistoryWindow_CalculatingStatistics
        })
        .into(),
    ));
    let items = window.data().items.clone();
    let key = window.key();
    state.rt.spawn_blocking(move || {
        let text = logic::stats(&items);
        move |state: &mut AppState, _ctx: &egui::Context| {
            super::with_window::<W, _>(state, key, |window, _| {
                if let Some(Modal::Stats(shown)) = window.data().modal.as_mut() {
                    *shown = text;
                }
            });
        }
    });
}

/// `OnImportClick`.
pub fn open_import<W: HistoryHost>(window: &mut W, images_only: bool) {
    window.data().modal = Some(Modal::Import(ImportForm {
        images_only,
        skip_duplicates: true,
        ..ImportForm::default()
    }));
}

/// The remembered window size and place ("W, H" and "X, Y" as Newtonsoft writes them).
pub fn parse_pair(text: Option<&str>) -> Option<(f32, f32)> {
    let text = text?;
    let mut parts = text.split(',').map(|p| p.trim().parse::<f32>());
    let a = parts.next()?.ok()?;
    let b = parts.next()?.ok()?;
    (a != 0.0 || b != 0.0).then_some((a, b))
}

/// The window's spec with the size, place and maximised state remembered when it opened
/// (`ApplySavedWindowState`; `None` when it does not remember). The spec stays as it opened:
/// one that followed the place and size tracked every frame would have the window moved
/// and sized again to where it was a frame ago while it is dragged.
pub fn remembered_spec(
    title: String,
    size: egui::Vec2,
    min: egui::Vec2,
    opened: Option<&modlight_tools::settings::WindowState>,
) -> super::WindowSpec {
    let mut spec = super::WindowSpec::resizable(&title, size, min);
    if let Some(state) = opened {
        if let Some((w, h)) = parse_pair(state.size.as_deref()) {
            spec.size = vec2(w.max(min.x), h.max(min.y));
        }
        if let Some((x, y)) = parse_pair(state.location.as_deref()) {
            spec.position = Some(pos2(x, y));
        }
        spec.maximized = state.is_maximized;
    }
    spec
}

/// `Screens.ScreenFromPoint(position) != null`: a remembered place no display shows any
/// more (one unplugged, or arranged otherwise) is forgotten, so the window opens centred
/// instead of out of reach.
pub fn keep_on_screen(state: &mut modlight_tools::settings::WindowState, screens: &[Rect]) {
    let Some((x, y)) = parse_pair(state.location.as_deref()) else {
        return;
    };
    let shown = screens
        .iter()
        .any(|s| x >= s.left() && x < s.right() && y >= s.top() && y < s.bottom());
    if !shown {
        state.location = None;
    }
}

/// Keep the window's current size and place for the next time.
pub fn track_window(ui: &Ui, state: &mut modlight_tools::settings::WindowState, remember: bool) {
    if !remember {
        return;
    }
    let (outer, inner, maximized) = ui.ctx().input(|i| {
        (
            i.viewport().outer_rect,
            i.viewport().inner_rect,
            i.viewport().maximized.unwrap_or(false),
        )
    });
    state.is_maximized = maximized;
    if maximized {
        return;
    }
    if let Some(inner) = inner {
        state.size = Some(format!(
            "{}, {}",
            inner.width().round(),
            inner.height().round()
        ));
    }
    if let Some(outer) = outer {
        state.location = Some(format!("{}, {}", outer.left().round(), outer.top().round()));
    }
}

impl AppState {
    /// Entries came into History.db: the windows that show it take them in.
    pub fn history_grew(&mut self) {
        for hosted in &mut self.tools.windows {
            let window = hosted.window.as_any_mut();
            if let Some(window) = window.downcast_mut::<HistoryWindow>() {
                window.data.news.told = true;
            } else if let Some(window) = window.downcast_mut::<ImageHistoryWindow>() {
                window.data.news.told = true;
            }
        }
    }

    /// History.db, when the app opened it.
    pub fn history_store(&self) -> Option<Arc<HistoryStore>> {
        self.uploads.tasks.history.clone()
    }

    /// The displays, in desktop points (`Screens.All`).
    pub fn display_rects(&self) -> Vec<Rect> {
        self.captures
            .source
            .screens()
            .iter()
            .map(|s| {
                Rect::from_min_size(
                    pos2(s.bounds.x as f32, s.bounds.y as f32),
                    vec2(s.bounds.width as f32, s.bounds.height as f32),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ApplySavedWindowState`: the remembered size, the place when a display still shows
    /// it, and the maximised state (which the port did not restore); the window does not
    /// follow the place tracked while it is open.
    #[test]
    fn a_remembered_window_opens_where_it_can_be_seen() {
        use modlight_tools::settings::{HistorySettings, WindowState};
        let screens = [
            Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0)),
            Rect::from_min_size(pos2(-1920.0, -200.0), vec2(1920.0, 1080.0)),
        ];
        let mut gone = WindowState {
            location: Some("3000, 120".into()),
            size: Some("1200, 700".into()),
            is_maximized: false,
        };
        keep_on_screen(&mut gone, &screens);
        assert_eq!(gone.location, None);
        assert_eq!(gone.size.as_deref(), Some("1200, 700"));
        let mut left = WindowState {
            location: Some("-1500, -100".into()),
            ..WindowState::default()
        };
        keep_on_screen(&mut left, &screens);
        assert_eq!(left.location.as_deref(), Some("-1500, -100"));

        let settings = HistorySettings {
            window_state: WindowState {
                location: Some("100, 60".into()),
                size: Some("1000, 640".into()),
                is_maximized: true,
            },
            ..HistorySettings::default()
        };
        let mut window = super::super::history_list::HistoryWindow::new(1, None, settings.clone());
        let spec = super::super::ToolWindow::spec(&window);
        assert!(spec.maximized);
        assert_eq!(spec.position, Some(pos2(100.0, 60.0)));
        assert_eq!(spec.size, vec2(1000.0, 640.0));
        // Moved and resized by the person: the spec stays as the window opened.
        window.settings.window_state.location = Some("400, 300".into());
        window.settings.window_state.size = Some("900, 600".into());
        window.settings.window_state.is_maximized = false;
        assert_eq!(super::super::ToolWindow::spec(&window), spec);

        let forgetful = HistorySettings {
            remember_window_state: false,
            ..settings
        };
        let window = super::super::history_list::HistoryWindow::new(2, None, forgetful);
        let spec = super::super::ToolWindow::spec(&window);
        assert!(!spec.maximized && spec.position.is_none());
    }

    #[test]
    fn pairs() {
        assert_eq!(parse_pair(Some("1200, 700")), Some((1200.0, 700.0)));
        assert_eq!(parse_pair(Some("0, 0")), None);
        assert_eq!(parse_pair(Some("x")), None);
        assert_eq!(parse_pair(None), None);
    }

    fn rename_prompt(id: i64, name: &str) -> Prompt {
        Prompt {
            title: String::new(),
            message: String::new(),
            confirm: String::new(),
            input: Some(name.into()),
            chosen: true,
            action: PromptAction::Rename(id),
        }
    }

    /// `FileHelpers.RenameFile` moves with `File.Move`, which refuses a name that is
    /// taken: the other file stays, the item keeps its path, and the error is said.
    #[test]
    fn renaming_never_replaces_another_file() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        std::fs::write(&a, "first").unwrap();
        std::fs::write(&b, "second").unwrap();
        let mut window = super::super::history_list::HistoryWindow::new(
            1,
            None,
            modlight_tools::settings::HistorySettings::default(),
        );
        window.qa_load(
            &mut state,
            vec![HistoryItem {
                id: 7,
                file_name: "a.png".into(),
                file_path: a.to_string_lossy().into_owned(),
                ..HistoryItem::default()
            }],
        );
        let messages = state.uploads.windows.messages.len();
        confirm(&mut window, &mut state, rename_prompt(7, "b"));
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "second");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "first");
        assert_eq!(
            window.data.find(7).unwrap().file_path,
            a.to_string_lossy().into_owned()
        );
        assert_eq!(state.uploads.windows.messages.len(), messages + 1);

        // A free name moves the file.
        confirm(&mut window, &mut state, rename_prompt(7, "c"));
        let c = dir.path().join("c.png");
        assert_eq!(std::fs::read_to_string(&c).unwrap(), "first");
        assert!(!a.exists());
        let item = window.data.find(7).unwrap();
        assert_eq!(item.file_path, c.to_string_lossy().into_owned());
        assert_eq!(item.file_name, "c.png");
    }

    /// "photo" to "Photo" was no change at all, and on a disk that does not tell the two
    /// apart it looked like a name that is taken.
    #[test]
    fn a_name_can_change_only_its_capitals() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (mut window, id) = one_entry(&mut state, folder.path(), "photo.png");
        let messages = state.uploads.windows.messages.len();
        confirm(&mut window, &mut state, rename_prompt(id, "Photo"));
        assert_eq!(state.uploads.windows.messages.len(), messages);
        assert_eq!(window.data.find(id).unwrap().file_name, "Photo.png");
        let names: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".png"))
            .collect();
        assert_eq!(names, ["Photo.png"]);
        // The very same name is still nothing to do.
        confirm(&mut window, &mut state, rename_prompt(id, "Photo"));
        assert_eq!(state.uploads.windows.messages.len(), messages);
    }

    /// The old name waits to be typed over: it had to be deleted letter by letter.
    #[test]
    fn typing_replaces_the_old_name() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (mut window, id) = one_entry(&mut state, folder.path(), "Screenshot 12.png");
        window.selected = vec![id];
        run(&mut window, &mut state, Act::Rename);
        let mut fonts_set = false;
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1000.0, 700.0))
            .build_ui_state(
                move |ui, (window, state): &mut (super::super::history_list::HistoryWindow, _)| {
                    if !std::mem::replace(&mut fonts_set, true) {
                        ui.ctx().set_fonts(crate::theme::fonts());
                        return;
                    }
                    super::super::ToolWindow::ui(window, ui, state);
                },
                (window, state),
            );
        harness.run_steps(4);
        for letter in ["c", "a", "t"] {
            harness.event(egui::Event::Text(letter.into()));
            harness.run_steps(1);
        }
        let Some(Modal::Prompt(prompt)) = harness.state().0.data.modal.clone() else {
            panic!("the prompt");
        };
        assert_eq!(prompt.input.as_deref(), Some("cat"));
        harness.key_press(egui::Key::Enter);
        harness.run_steps(2);
        assert!(folder.path().join("cat.png").is_file());
    }

    /// What `key_act` makes of one frame's events.
    fn act_for(modifiers: egui::Modifiers, event: egui::Event) -> Option<Act> {
        let ctx = egui::Context::default();
        let mut act = None;
        let input = egui::RawInput {
            events: vec![egui::Event::ModifiersChanged(modifiers), event],
            ..egui::RawInput::default()
        };
        ctx.run_ui(input, |ui| act = key_act(ui))
            .drop_without_applying_deltas();
        act
    }

    /// `OnHistoryListKeyDown`'s Ctrl+C and Ctrl+Shift+C (Cmd here). egui-winit hands
    /// both to the window as `Event::Copy`, never as a key press of C.
    #[test]
    fn the_copy_keys_arrive_as_copy_events() {
        use egui::Modifiers as M;
        assert_eq!(
            act_for(M::COMMAND, egui::Event::Copy),
            Some(Act::Copy(CopyFormat::Url))
        );
        assert_eq!(
            act_for(M::COMMAND | M::SHIFT, egui::Event::Copy),
            Some(Act::Copy(CopyFormat::FilePath))
        );
        let key = |modifiers| egui::Event::Key {
            key: egui::Key::C,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        assert_eq!(act_for(M::SHIFT, key(M::SHIFT)), Some(Act::CopyFile));
        assert_eq!(act_for(M::ALT, key(M::ALT)), Some(Act::CopyImage));
    }

    #[test]
    fn menus_map_positions_to_actions() {
        let (entries, acts) = image_menu();
        assert!(!entries.is_empty());
        assert_eq!(acts[0], Act::ShowImage);
        assert!(acts.contains(&Act::Copy(CopyFormat::MarkdownLinkedImage)));
        let item = HistoryItem {
            file_name: "a.png".into(),
            url: "https://x/a.png".into(),
            ..HistoryItem::default()
        };
        let (_, acts) = list_menu(&[&item], true);
        assert!(acts.contains(&Act::Analyze));
        assert!(list_menu(&[], true).0.is_empty());
    }

    /// A window with one entry, its file and History.db.
    fn one_entry(
        state: &mut AppState,
        folder: &Path,
        name: &str,
    ) -> (super::super::history_list::HistoryWindow, i64) {
        let file = folder.join(name);
        std::fs::write(&file, "first").unwrap();
        let store = Arc::new(HistoryStore::open(folder.join("History.db")).unwrap());
        store
            .append(&mut [HistoryItem {
                file_name: name.into(),
                file_path: file.to_string_lossy().into_owned(),
                date_time: Some(chrono::Utc::now()),
                ..HistoryItem::default()
            }])
            .unwrap();
        let items = store.load().unwrap();
        let id = items[0].id;
        let mut window = super::super::history_list::HistoryWindow::new(
            1,
            Some(store),
            modlight_tools::settings::HistorySettings::default(),
        );
        window.qa_load(state, items);
        (window, id)
    }

    /// A rename that is refused, or that finds no file, leaves the entry's name alone.
    #[test]
    fn a_refused_rename_keeps_the_name() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("b.png"), "second").unwrap();
        let (mut window, id) = one_entry(&mut state, folder.path(), "a.png");
        confirm(&mut window, &mut state, rename_prompt(id, "b"));
        assert_eq!(window.data.find(id).unwrap().file_name, "a.png", "taken");
        std::fs::remove_file(folder.path().join("a.png")).unwrap();
        confirm(&mut window, &mut state, rename_prompt(id, "c"));
        assert_eq!(window.data.find(id).unwrap().file_name, "a.png", "gone");
        let stored = window.data.store.as_ref().unwrap().load().unwrap();
        assert_eq!(stored[0].file_name, "a.png");
    }

    /// "Delete file": a file that cannot be deleted keeps its entry, and it is said.
    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_deleted_keeps_its_entry() {
        use std::os::unix::fs::PermissionsExt;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let locked = folder.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        let (mut window, id) = one_entry(&mut state, &locked, "a.png");
        let mode = |mode| std::fs::set_permissions(&locked, PermissionsExt::from_mode(mode));
        mode(0o555).unwrap();
        let messages = state.uploads.windows.messages.len();
        let delete = Prompt {
            title: String::new(),
            message: String::new(),
            confirm: String::new(),
            input: None,
            chosen: true,
            action: PromptAction::Delete {
                ids: vec![id],
                files: true,
            },
        };
        confirm(&mut window, &mut state, delete);
        mode(0o755).unwrap();
        assert!(locked.join("a.png").is_file());
        assert!(
            window.data.find(id).is_some(),
            "the entry of a file still there"
        );
        assert_eq!(state.uploads.windows.messages.len(), messages + 1);
    }

    /// Start the import dialog's import of `folder` ("Skip duplicate files" on).
    fn start_import(
        window: &mut super::super::history_list::HistoryWindow,
        state: &mut AppState,
        folder: &Path,
    ) {
        open_import(window, false);
        let Some(Modal::Import(form)) = window.data.modal.as_mut() else {
            panic!("the import dialog");
        };
        form.folder = folder.to_string_lossy().into_owned();
        import(window, state);
    }

    /// Run the background work to its end.
    fn settle(state: &mut AppState) {
        let ctx = egui::Context::default();
        for _ in 0..200 {
            for done in state.rt.drain() {
                done(state, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// "Skip duplicate files" knows the files that came into the history since the window
    /// read it, and the ones an import that was closed is still bringing in.
    #[test]
    fn an_import_skips_what_the_history_has_by_now() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let shots = folder.path().join("Screenshots");
        std::fs::create_dir(&shots).unwrap();
        let (mut window, _) = one_entry(&mut state, folder.path(), "old.png");
        let store = window.data.store.clone().unwrap();
        let count = |name: &str| {
            let items = store.load().unwrap();
            items.iter().filter(|i| i.file_name == name).count()
        };
        // A screenshot taken while the window is open.
        let shot = shots.join("new.png");
        std::fs::write(&shot, "x").unwrap();
        store
            .append_item(&mut HistoryItem {
                file_name: "new.png".into(),
                file_path: shot.to_string_lossy().into_owned(),
                date_time: Some(chrono::Utc::now()),
                ..HistoryItem::default()
            })
            .unwrap();
        start_import(&mut window, &mut state, &shots);
        settle(&mut state);
        assert_eq!(
            count("new.png"),
            1,
            "taken since the window read the history"
        );

        // Import, Cancel, and the same import once more.
        std::fs::write(shots.join("other.png"), "x").unwrap();
        start_import(&mut window, &mut state, &shots);
        window.data.modal = None;
        start_import(&mut window, &mut state, &shots);
        settle(&mut state);
        assert_eq!(
            count("other.png"),
            1,
            "imported by the import that was closed"
        );
    }

    /// The prompt of `action`, answered with `text`.
    fn answered(action: PromptAction, text: &str) -> Prompt {
        Prompt {
            input: Some(text.into()),
            action,
            ..rename_prompt(0, "")
        }
    }

    /// The list and the pictures open side by side, both with what History.db has.
    fn two_windows(state: &mut AppState, store: &Arc<HistoryStore>) -> (u64, u64) {
        let items = store.load().unwrap();
        let settings = modlight_tools::settings::HistorySettings::default();
        let list = state
            .tools
            .open_keyed(|key| Box::new(HistoryWindow::new(key, Some(store.clone()), settings)));
        super::super::with_window::<HistoryWindow, _>(state, list, |window, state| {
            window.qa_load(state, items.clone())
        });
        let settings = modlight_tools::settings::ImageHistorySettings::default();
        let pictures = state.tools.open_keyed(|key| {
            Box::new(ImageHistoryWindow::new(key, Some(store.clone()), settings))
        });
        super::super::with_window::<ImageHistoryWindow, _>(state, pictures, |window, state| {
            window.qa_load(state, items)
        });
        (list, pictures)
    }

    /// The window with this key, in an app whose work goes on behind it.
    fn at_work<W: HistoryHost + 'static>(
        state: AppState,
        key: u64,
    ) -> egui_kittest::Harness<'static, AppState> {
        let mut harness = crate::media::render(state, move |ui, state: &mut AppState| {
            state.time = ui.input(|i| i.time);
            state.pump_uploads(ui.ctx());
            for done in state.rt.drain() {
                done(state, ui.ctx());
            }
            super::super::with_window::<W, _>(state, key, |window, state| window.ui(ui, state));
        });
        harness.run_steps(4);
        harness
    }

    /// Draw it until it is so.
    fn until<W: HistoryHost + 'static>(
        harness: &mut egui_kittest::Harness<'static, AppState>,
        key: u64,
        what: &str,
        done: impl Fn(&mut W) -> bool,
    ) {
        let started = std::time::Instant::now();
        while !super::super::with_window::<W, _>(harness.state_mut(), key, |w, _| done(w)).unwrap()
        {
            assert!(started.elapsed().as_secs() < 60, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.step();
        }
    }

    /// An entry that came while a window was open was in it after F5 only (upstream too). It
    /// comes in at the top; what is selected stays selected, and no row moves away from under
    /// the menu that is open for it, nor in a list that is scrolled down.
    #[test]
    fn new_entries_come_into_the_open_windows() {
        fn follows<W: HistoryHost + 'static>(
            state: AppState,
            store: &HistoryStore,
            key: u64,
        ) -> AppState {
            use super::super::tests::{click_on, click_with};
            let [.., second, top] = &store.load().unwrap()[..] else {
                panic!("two entries");
            };
            let add = |harness: &mut egui_kittest::Harness<'static, AppState>| {
                let mut item = [numbered(store.load().unwrap().len() + 1)];
                store.append(&mut item).unwrap();
                harness.state_mut().history_grew();
                item[0].id
            };
            let scroll = |harness: &mut egui_kittest::Harness<'static, AppState>, by: f32| {
                harness.event(egui::Event::PointerMoved(pos2(300.0, 400.0)));
                harness.event(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, by),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                });
                harness.run_steps(8);
            };
            let first = |id: i64| move |window: &mut W| window.listed_ids()[0] == id;
            let waits = |window: &mut W| window.data().news.items.len() == 1;
            let selected = |window: &mut W| window.selected_ids() == [second.id];
            let mut harness = at_work::<W>(state, key);
            click_on(&mut harness, &second.file_name);
            until::<W>(&mut harness, key, "the click", selected);
            let new = add(&mut harness);
            until::<W>(&mut harness, key, "the new entry", first(new));
            until::<W>(&mut harness, key, "still selected", selected);

            let menu = egui::PointerButton::Secondary;
            click_with(&mut harness, menu, &top.file_name);
            assert!(egui::Popup::is_any_open(&harness.ctx));
            let newer = add(&mut harness);
            until::<W>(&mut harness, key, "read", waits);
            harness.run_steps(8);
            until::<W>(&mut harness, key, "below the menu", first(new));
            harness.key_press(egui::Key::Escape);
            until::<W>(&mut harness, key, "the menu is closed", first(newer));

            scroll(&mut harness, -500.0);
            let newest = add(&mut harness);
            until::<W>(&mut harness, key, "read", waits);
            harness.run_steps(8);
            until::<W>(&mut harness, key, "scrolled down", first(newer));
            scroll(&mut harness, 2000.0);
            until::<W>(&mut harness, key, "at the top again", first(newest));

            // Deleted before it was ever listed here.
            scroll(&mut harness, -500.0);
            let gone = add(&mut harness);
            until::<W>(&mut harness, key, "read", waits);
            let state = harness.state_mut();
            super::super::with_window::<W, _>(state, key, |window, _| {
                window.data().remove(&HashSet::from([gone]))
            });
            scroll(&mut harness, 2000.0);
            until::<W>(&mut harness, key, "deleted", first(newest));
            store.delete(&store.load_after(newest).unwrap()).unwrap();
            harness.into_state()
        }

        fn numbered(n: usize) -> HistoryItem {
            HistoryItem {
                file_name: format!("{n}.png"),
                file_path: format!("/nowhere/{n}.png"),
                kind: "Image".into(),
                date_time: Some(chrono::Utc::now()),
                ..HistoryItem::default()
            }
        }

        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(HistoryStore::open(folder.path().join("History.db")).unwrap());
        store
            .append(&mut (1..=60).map(numbered).collect::<Vec<_>>())
            .unwrap();
        let (list, pictures) = two_windows(&mut state, &store);
        let state = follows::<HistoryWindow>(state, &store, list);
        // The other one has not been drawn meanwhile, and takes them all in at once.
        let mut harness = at_work::<ImageHistoryWindow>(state, pictures);
        until::<ImageHistoryWindow>(&mut harness, pictures, "all of them", |window| {
            window.listed_ids()[..4] == [63, 62, 61, 60] && window.data.news.items.is_empty()
        });
        follows::<ImageHistoryWindow>(harness.into_state(), &store, pictures);
    }

    /// The whole way of an entry: from a capture that is saved to the window that is open.
    #[test]
    fn a_capture_is_listed_in_the_open_history() {
        use modlight_core::tasks::info::TaskMetadata;
        use modlight_core::tasks::settings::AfterCaptureTasks;
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        state.uploads.ctx.personal_folder = folder.path().to_path_buf();
        let (window, _) = one_entry(&mut state, folder.path(), "before.png");
        let store = window.data.store.clone().unwrap();
        state.uploads.tasks.history = Some(store.clone());
        let (list, _) = two_windows(&mut state, &store);
        let mut harness = at_work::<HistoryWindow>(state, list);
        let state = harness.state_mut();
        let mut settings = state.default_task_settings();
        settings.after_capture_job = AfterCaptureTasks::SaveImageToFile;
        state.run_image_task(crate::capture_flow::PendingImage {
            metadata: TaskMetadata {
                image: Some(Arc::new(image::RgbaImage::new(8, 8))),
                ..TaskMetadata::default()
            },
            settings,
            file: None,
            skip_quick_menu: true,
        });
        until::<HistoryWindow>(&mut harness, list, "the capture", |window| {
            window.listed_ids().len() == 2
        });
        let listed = store.load().unwrap().pop().unwrap();
        assert!(
            Path::new(&listed.file_path).starts_with(folder.path()),
            "{}",
            listed.file_path
        );
    }

    /// Each window has its rows from when it was opened, and an edit writes the whole row: a
    /// tag given in one window was gone after the entry was marked in the other, a renamed
    /// file had its old name again and could not be found, a deleted entry was still listed.
    #[test]
    fn what_one_window_changed_the_other_does_not_undo() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (window, _) = one_entry(&mut state, folder.path(), "a.png");
        let store = window.data.store.clone().unwrap();
        for name in ["b.png", "c.png"] {
            std::fs::write(folder.path().join(name), "x").unwrap();
            store
                .append_item(&mut HistoryItem {
                    file_name: name.into(),
                    file_path: folder.path().join(name).to_string_lossy().into_owned(),
                    date_time: Some(chrono::Utc::now()),
                    ..HistoryItem::default()
                })
                .unwrap();
        }
        let (list, pictures) = two_windows(&mut state, &store);
        let in_list = |state: &mut AppState, prompt: Prompt| {
            super::super::with_window::<HistoryWindow, _>(state, list, |window, state| {
                confirm(window, state, prompt)
            })
            .unwrap()
        };
        let mark = |state: &mut AppState| {
            super::super::with_window::<ImageHistoryWindow, _>(state, pictures, |window, state| {
                window.selected = vec![1, 2];
                run(window, state, Act::Favorite);
            })
            .unwrap()
        };
        in_list(&mut state, answered(PromptAction::Tag(1), "holiday"));
        in_list(&mut state, answered(PromptAction::Rename(1), "beach"));
        mark(&mut state);
        let first = &store.load().unwrap()[0];
        assert_eq!(first.tag(), Some("holiday"));
        assert_eq!(first.file_name, "beach.png");
        assert!(Path::new(&first.file_path).is_file(), "{}", first.file_path);
        assert!(first.favorite());
        let listed = state.tools.window_mut::<HistoryWindow>(list).unwrap();
        assert!(listed.data.find(1).unwrap().favorite(), "shown at once");

        // Entry 1 goes: the other window has it no more, and keeps what is left selected.
        let delete = |ids| PromptAction::Delete { ids, files: false };
        in_list(&mut state, answered(delete(vec![1]), ""));
        let shown = state.tools.window_mut::<ImageHistoryWindow>(pictures);
        let shown = shown.unwrap();
        assert!(shown.data.find(1).is_none());
        assert_eq!(
            (shown.listed_ids(), &shown.selected[..]),
            (vec![3, 2], &[2][..])
        );
        // All that was selected there goes: the entry beside it is.
        in_list(&mut state, answered(delete(vec![2]), ""));
        let shown = state.tools.window_mut::<ImageHistoryWindow>(pictures);
        assert_eq!(shown.unwrap().selected, [3]);
    }

    /// The history read (a long one, or "Hide missing files" on a slow drive) while an entry
    /// is deleted and another one gets a tag: the entry was back and the tag gone, and the
    /// next edit wrote the row without it.
    #[test]
    fn a_change_made_while_the_history_is_read_stays() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (window, _) = one_entry(&mut state, folder.path(), "a.png");
        let store = window.data.store.clone().unwrap();
        store
            .append_item(&mut HistoryItem {
                file_name: "b.png".into(),
                url: "https://x/b.png".into(),
                date_time: Some(chrono::Utc::now()),
                ..HistoryItem::default()
            })
            .unwrap();
        let (list, _) = two_windows(&mut state, &store);
        let within = |state: &mut AppState, what: &dyn Fn(&mut HistoryWindow, &mut AppState)| {
            super::super::with_window::<HistoryWindow, _>(state, list, |window, state| {
                what(window, state)
            })
            .unwrap()
        };
        within(&mut state, &|window, state| refresh(window, state));
        // Read, and not yet handed over.
        let ctx = egui::Context::default();
        let mut read = Vec::new();
        while read.is_empty() {
            read = state.rt.drain();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let delete = PromptAction::Delete {
            ids: vec![2],
            files: false,
        };
        within(&mut state, &|window, state| {
            confirm(window, state, answered(PromptAction::Tag(1), "holiday"));
            confirm(window, state, answered(delete.clone(), ""));
        });
        for done in read {
            done(&mut state, &ctx);
        }
        settle(&mut state);
        let window = state.tools.window_mut::<HistoryWindow>(list).unwrap();
        assert!(window.data.find(2).is_none(), "deleted, and back again");
        assert_eq!(window.data.find(1).unwrap().tag(), Some("holiday"));
    }

    /// What History.db refused was shown as done until the window was opened again: the tag was
    /// there, the deleted entry gone, and a renamed file could not be found from then on, as
    /// its entry had the old name.
    #[test]
    fn what_could_not_be_saved_is_not_shown_as_done() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (mut window, id) = one_entry(&mut state, folder.path(), "a.png");
        std::fs::write(folder.path().join("History.db"), vec![0x5a; 8192]).unwrap();
        let before = window.data.items.clone();
        let delete = PromptAction::Delete {
            ids: vec![id],
            files: false,
        };
        let messages = |state: &AppState| state.uploads.windows.messages.len();
        for (action, text) in [
            (PromptAction::Tag(id), "x"),
            (PromptAction::Rename(id), "b"),
            (delete, ""),
        ] {
            let said = messages(&state);
            confirm(&mut window, &mut state, answered(action.clone(), text));
            assert_eq!(window.data.items, before, "{action:?}");
            assert_eq!(messages(&state), said + 1, "{action:?}");
        }
        assert!(folder.path().join("a.png").is_file(), "the old name again");
        let form = EditForm {
            id,
            file_name: "c.png".into(),
            ..EditForm::default()
        };
        assert!(
            !save_edit(&mut window, &mut state, &form),
            "the dialog stays, with what was typed"
        );
        assert_eq!(window.data.items, before);
    }

    /// A History.db that cannot be read was "No history items".
    #[test]
    fn a_history_that_cannot_be_read_says_so() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (window, _) = one_entry(&mut state, folder.path(), "a.png");
        let file = folder.path().join("History.db");
        std::fs::write(&file, vec![0x5a; 8192]).unwrap();
        let messages = state.uploads.windows.messages.len();
        let store = window.data.store.clone();
        let settings = modlight_tools::settings::HistorySettings::default();
        let list = state
            .tools
            .open_keyed(|key| Box::new(HistoryWindow::new(key, store, settings)));
        super::super::with_window::<HistoryWindow, _>(&mut state, list, |window, state| {
            refresh(window, state)
        });
        settle(&mut state);
        assert_eq!(state.uploads.windows.messages.len(), messages + 1);
        let window = state.tools.window_mut::<HistoryWindow>(list).unwrap();
        let error = window.data.load_error.clone().unwrap();
        assert!(error.contains(&*file.to_string_lossy()), "{error}");
    }

    /// History.db could not even be opened: the window was empty without a word, whatever it
    /// was, until the app was started again.
    #[test]
    fn a_history_that_cannot_be_opened_says_so_and_is_tried_again() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        state.env.profile = folder.path().to_path_buf();
        let file = folder.path().join("History.db");
        std::fs::write(&file, vec![0x5a; 8192]).unwrap();
        state.open_history_file();
        assert!(
            state.upload_tab.has_history_error(),
            "said in the Upload tab"
        );
        state.open_history();
        let key = state.tools.windows.last().unwrap().key;
        let read = |state: &mut AppState| {
            super::super::with_window::<HistoryWindow, _>(state, key, |window, state| {
                refresh(window, state)
            });
            settle(state);
            let window = state.tools.window_mut::<HistoryWindow>(key).unwrap();
            (window.data.load_error.clone(), window.data.store.is_some())
        };
        let (error, open) = read(&mut state);
        assert!(error.is_some_and(|e| !e.is_empty()) && !open);
        // The other program is done with it.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(read(&mut state), (None, true));
        assert!(state.history_store().is_some(), "for the uploads too");
    }

    /// "Copy text" of a text from an older Windows copied nothing, "Copy image" of a damaged
    /// picture neither, and nothing was said.
    #[test]
    fn copying_from_a_file_copies_or_says_why_not() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (mut window, id) = one_entry(&mut state, folder.path(), "notes.txt");
        std::fs::write(folder.path().join("notes.txt"), b"caf\xE9").unwrap();
        window.selected = vec![id];
        run(&mut window, &mut state, Act::CopyText);
        settle(&mut state);
        let copied = |state: &AppState| {
            let texts = state.effects.iter().filter_map(|effect| match effect {
                Effect::CopyText(text) => Some(text.clone()),
                _ => None,
            });
            texts.collect::<Vec<_>>()
        };
        assert_eq!(copied(&state), ["café"]);

        let (mut window, id) = one_entry(&mut state, &folder.path().join("."), "broken.png");
        window.selected = window.listed_ids();
        assert!(window.selected.contains(&id));
        let messages = state.uploads.windows.messages.len();
        run(&mut window, &mut state, Act::CopyImage);
        settle(&mut state);
        assert_eq!(state.uploads.windows.messages.len(), messages + 1);
    }

    /// Escape with the menu of an entry open closed the whole window: the search and what
    /// was selected were gone.
    #[test]
    fn escape_closes_an_open_menu_and_not_the_window() {
        fn closes_the_menu_first<W: super::super::ToolWindow + 'static>(
            window: W,
            state: AppState,
            size: egui::Vec2,
        ) {
            let mut harness = super::super::tests::drawn(window, state, size);
            // A right click finds the entry somewhere in the window.
            let opened = (0..12)
                .flat_map(|y| (0..12).map(move |x| (x, y)))
                .any(|(x, y)| {
                    let at = pos2(30.0 + x as f32 * 60.0, 100.0 + y as f32 * 40.0);
                    harness.hover_at(at);
                    for pressed in [true, false] {
                        harness.event(egui::Event::PointerButton {
                            pos: at,
                            button: egui::PointerButton::Secondary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        });
                        harness.step();
                    }
                    harness.run_steps(2);
                    egui::Popup::is_any_open(&harness.ctx)
                });
            assert!(opened, "the entry's menu");
            harness.key_press(egui::Key::Escape);
            harness.run_steps(2);
            assert!(!egui::Popup::is_any_open(&harness.ctx));
            assert!(!harness.state().2, "the menu only");
            harness.key_press(egui::Key::Escape);
            harness.run_steps(2);
            assert!(harness.state().2);
        }
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let (window, _) = one_entry(&mut state, folder.path(), "Screenshot 12.png");
        let items = window.data.items.clone();
        closes_the_menu_first(window, state, vec2(1300.0, 700.0));

        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = modlight_tools::settings::ImageHistorySettings::default();
        let mut window = ImageHistoryWindow::new(2, None, settings);
        window.qa_load(&mut state, items);
        closes_the_menu_first(window, state, vec2(1100.0, 720.0));
    }

    /// "Favorites" on: a search in the list still found every favourite, and in "Advanced"
    /// the button was lit and did nothing.
    #[test]
    fn favourites_are_searched_like_everything_else() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let item = |id, name: &str, favorite| {
            let mut item = HistoryItem {
                id,
                file_name: name.into(),
                file_path: format!("/nowhere/{name}"),
                kind: "Image".into(),
                ..HistoryItem::default()
            };
            item.set_favorite(favorite);
            item
        };
        let items = vec![
            item(1, "cat.png", true),
            item(2, "dog.png", true),
            item(3, "cat 2.png", false),
        ];
        let settings = modlight_tools::settings::HistorySettings {
            favorites: true,
            ..Default::default()
        };
        let mut list = HistoryWindow::new(1, None, settings);
        list.search = "cat".into();
        list.qa_load(&mut state, items.clone());
        assert_eq!(list.listed_ids(), [1], "the search");
        list.advanced = true;
        list.adv.file_name = "dog".into();
        list.refilter(&mut state);
        assert_eq!(list.listed_ids(), [2], "Advanced");
        list.adv.file_name.clear();
        list.refilter(&mut state);
        assert_eq!(list.listed_ids().len(), 2, "Advanced, all favourites");

        let settings = modlight_tools::settings::ImageHistorySettings {
            favorites: true,
            ..Default::default()
        };
        let mut pictures = ImageHistoryWindow::new(2, None, settings);
        pictures.search = "cat".into();
        pictures.qa_load(&mut state, items);
        assert_eq!(pictures.listed_ids(), [1], "the pictures");
    }

    /// Everything selected in a long history and marked: each row was looked for from the
    /// start of the list. 50,000 took 10 s in a debug build, and 5 s in a release one.
    #[test]
    fn marking_the_whole_history_is_quick() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut window = HistoryWindow::new(
            1,
            None,
            modlight_tools::settings::HistorySettings::default(),
        );
        let items = (1..=50_000).map(|id| HistoryItem {
            id,
            file_name: format!("{id}.png"),
            ..HistoryItem::default()
        });
        window.qa_load(&mut state, items.collect());
        window.selected = window.listed_ids();
        let began = std::time::Instant::now();
        run(&mut window, &mut state, Act::Favorite);
        let took = began.elapsed();
        assert!(window.data.items.iter().all(|item| item.favorite()));
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    /// Marking many rows at once is one change of History.db, not one for each row on the
    /// UI thread.
    #[test]
    fn marking_many_entries_as_favourite_is_quick() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let store = Arc::new(HistoryStore::open(folder.path().join("History.db")).unwrap());
        state.uploads.tasks.history = Some(store.clone());
        let mut items: Vec<HistoryItem> = (0..5000)
            .map(|n| HistoryItem {
                file_name: format!("{n}.png"),
                file_path: format!("/Users/me/Pictures/Modlight/2026-12/{n}.png"),
                url: format!("https://img.example/{n}.png"),
                date_time: Some(chrono::Utc::now()),
                ..HistoryItem::default()
            })
            .collect();
        store.append(&mut items).unwrap();
        let mut window = super::super::history_list::HistoryWindow::new(
            1,
            Some(store.clone()),
            modlight_tools::settings::HistorySettings::default(),
        );
        window.qa_load(&mut state, store.load().unwrap());
        // The quickest of three: a computer busy with something else says nothing about this.
        let rows = window.listed_ids()[..1500].to_vec();
        let mut took = Vec::new();
        for some in rows.chunks(500) {
            window.selected = some.to_vec();
            let began = std::time::Instant::now();
            run(&mut window, &mut state, Act::Favorite);
            took.push(began.elapsed());
        }
        let stored = store.load().unwrap();
        assert_eq!(stored.iter().filter(|i| i.favorite()).count(), 1500);
        eprintln!("500 of 5000 marked in {took:?}");
        let quickest = took.iter().min().unwrap();
        assert!(
            *quickest < std::time::Duration::from_millis(250),
            "{took:?}"
        );
    }
}

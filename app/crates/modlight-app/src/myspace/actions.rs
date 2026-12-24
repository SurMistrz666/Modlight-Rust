//! What My space does: listing, navigating, and every action on files and folders
//! (`MySpaceViewModel` loading, `MainWindow.MySpace.Actions.cs`, `.Input.cs`,
//! `.Duplicates.cs`). Each network call runs on the runtime and finishes with a
//! completion that checks it still belongs to the listing on screen.

use std::path::PathBuf;

use modlight_api::{
    ApiError, Credential, MAX_DELETE_IDS, UploadEdit, UploadQuery, ZipOf, escape_data_string,
};
use modlight_core::format::cloud_size;
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, s, t};
use modlight_core::library::{
    CloudFile, LIBRARY_VIEWS, LinkFormat, MAX_FOLDER_DEPTH, convert, pager,
};
use modlight_core::messages;
use modlight_core::names::file_helpers::INVALID_FILE_NAME_CHARS;

use crate::commands::Command;
use crate::dialogs::confirm::{Confirm, ConfirmAction, ConfirmOutcome};
use crate::dialogs::duplicates::{Duplicates, DuplicatesAction};
use crate::dialogs::folder_delete::{FolderDelete, FolderDeleteChoice};
use crate::dialogs::link_settings::{LinkSettings, LinkSettingsOutcome};
use crate::dialogs::prompt::{Prompt, PromptOutcome, PromptPurpose};
use crate::myspace::Shelves;
use crate::myspace::search::SortBy;
use crate::state::{AppState, MAX_TOASTS, Toast, UNDO_TOAST_SECONDS};
use crate::vault::Waiting;

/// Emptying the trash reads it in pages of this size...
const TRASH_SCAN_PAGE: i64 = 120;
/// ...deletes in batches of this size...
const TRASH_DELETE_BATCH: usize = 500;
/// ...and never reads more than this many ids.
const TRASH_SCAN_LIMIT: usize = 50_000;

fn identity_of(credential: &Credential) -> String {
    format!("{}\n{}", credential.host, credential.token)
}

/// Coming back to the window lists the files again when they are older than this.
const LOOK_AGAIN_SECONDS: f64 = 30.0;

/// What to do with the rows a PATCH answered with.
enum EditDone {
    Moved {
        ids: Vec<String>,
        target: Option<String>,
        /// The name of the folder that was made for them just now.
        made: Option<String>,
        /// Where they were.
        from: Shelves,
    },
    Published {
        published: bool,
    },
    Renamed,
    CustomUrl {
        id: String,
        /// The address its links had until now.
        old: String,
    },
    LinkSettings,
}

/// The longest name the server keeps (`FILENAME_MAX`).
const LONGEST_NAME: usize = 512;

/// A name in two: what can be typed, and the extension with its dot, which is what the file
/// is and which the server keeps. `.env` has none. The panel's `splitName`.
fn split_name(name: &str) -> (&str, &str) {
    let extension = |name: &str| {
        let dot = name.rfind('.')?;
        let after = &name[dot + 1..];
        let is = !after.is_empty() && after.bytes().all(|b| b.is_ascii_alphanumeric());
        is.then_some(dot)
    };
    let Some(dot) = extension(name) else {
        return (name, "");
    };
    let stem = &name[..dot];
    // `.tar.gz` is one.
    let tar = stem.len().checked_sub(4).filter(|at| {
        let ends = stem.is_char_boundary(*at).then(|| &stem[*at..]);
        ends.is_some_and(|end| end.eq_ignore_ascii_case(".tar"))
    });
    match tar.unwrap_or(dot) {
        0 => (name, ""),
        at => name.split_at(at),
    }
}

impl AppState {
    // ------------------------------------------------------------------ listing

    /// The account may have changed (`RefreshAccount`).
    pub fn space_refresh_account(&mut self) {
        // Not upstream: the grant of an account whose files are encrypted follows the
        // account before any of its pictures is asked for.
        self.vault_follow_account();
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        self.space.has_account = true;
        if identity_of(&credential) != self.space.identity {
            self.forget_duplicates();
            // Not upstream, where the folders of the account before stay until the new ones
            // are there, and for good when they cannot be read.
            self.space.folders.clear();
            self.space.unfiled = None;
            self.space.selected_folder = None;
            self.space.current_folder = None;
            self.space.search.clear();
            self.space_reload();
            return;
        }
        if !self.space.loaded_once && !self.space.is_busy {
            self.space_reload();
        }
    }

    /// Start again from the folders down (`Reload`).
    pub fn space_reload(&mut self) {
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        if !self.space.restored_last_folder {
            self.space.restored_last_folder = true;
            let saved = self.config.last_folder_id();
            self.space.current_folder = (!saved.is_empty()).then_some(saved);
        }
        if !self.space.restored_page_size {
            self.space.restored_page_size = true;
            self.space.page_size = pager::clamp_page_size(self.config.page_size());
            let size = self.space.page_size;
            self.space.pager.update(1, size, 0);
        }
        // Not upstream: whether the account's files are encrypted, and open here.
        self.vault_check();
        self.start_listing(credential, true, 1);
    }

    fn space_signed_out(&mut self) {
        self.forget_duplicates();
        self.space.generation += 1;
        self.space.search.clear();
        self.clear_listing();
        self.space.folders.clear();
        self.space.unfiled = None;
        self.space.selected_folder = None;
        self.space.current_kind = None;
        self.space.trashed = false;
        self.space.current_folder = None;
        self.space.identity.clear();
        self.space.loaded_once = false;
        self.space.total = 0;
        self.space.page = 1;
        self.space.pager.reset();
        self.space.count_text.clear();
        self.space.set_error(false, "");
        self.space.is_busy = false;
        self.space.has_account = false;
        self.details.retire();
    }

    fn clear_listing(&mut self) {
        self.media.clear_grid();
        self.space.clear_files();
        self.visible_range = None;
        self.scroll_to_top = true;
    }

    fn start_listing(&mut self, credential: Credential, reload_folders: bool, target: i64) {
        self.clear_listing();
        self.space.total = 0;
        self.space.loaded_once = false;
        self.space.count_text.clear();
        self.begin_listing(credential, reload_folders, target, false);
    }

    /// Not upstream: the first page for another question (a search, an order). The answer
    /// to the last one stays on the grid until the new one is there, or every pause in the
    /// typing would empty it.
    pub(super) fn space_list_again(&mut self) {
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        self.space.clear_selection();
        self.begin_listing(credential, false, 1, true);
    }

    fn begin_listing(
        &mut self,
        credential: Credential,
        reload_folders: bool,
        target: i64,
        over: bool,
    ) {
        self.space.generation += 1;
        self.media.serve_host(&credential.host);
        self.space.identity = identity_of(&credential);
        self.space.page = target.max(1);
        self.space.set_error(false, "");
        self.space.merging = false;
        self.space.merge_queued = false;
        self.space.refreshing = None;
        self.space.held_up = false;
        let generation = self.space.generation;
        if reload_folders {
            self.load_folders(credential.clone());
        }
        let page = self.space.page;
        self.load_page(credential, page, generation, over);
    }

    /// Read the folders and their tallies. Not upstream: the answer is dropped for a later
    /// reading or another account, not because another folder or page was opened meanwhile
    /// (that listing does not read the folders, so a folder just made never showed).
    pub(crate) fn load_folders(&mut self, credential: Credential) {
        if self.credential().as_ref() != Some(&credential) {
            return;
        }
        self.space.folders_asked += 1;
        let (asked, changes) = (self.space.folders_asked, self.space.changes);
        let landed = self.space.landed;
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_folders(&credential).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if state.space.folders_asked != asked
                    || state.credential().as_ref() != Some(&credential)
                {
                    return;
                }
                state.space.folders_told = asked;
                // The tallies of before, over those that were corrected since.
                if state.space.changes != changes && answer.is_ok() {
                    state.load_folders(credential);
                    return;
                }
                match answer {
                    Ok(list) => {
                        if state.space.apply_folders(list) {
                            state.remember_folder();
                            if let Some(credential) = state.credential() {
                                state.start_listing(credential, false, 1);
                            }
                        }
                        // Shown all the same: files that are sent land one after another.
                        if state.space.landed != landed {
                            state.load_folders(credential);
                        }
                    }
                    Err(error) => log::debug!("Modlight: the folder list did not load: {error}"),
                }
            })
        });
    }

    /// `over`: the rows take the place of those that are still on the grid.
    fn load_page(&mut self, credential: Credential, target: i64, generation: u64, over: bool) {
        self.space.is_busy = true;
        let (changes, landed) = (self.space.changes, self.space.landed);
        let query = self.query(target);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_uploads(&credential, &query).await;
            Box::new(move |state: &mut AppState, ctx: &egui::Context| {
                if state.space.generation != generation {
                    return;
                }
                match answer {
                    Ok(page) => {
                        if over {
                            state.scroll_to_top = true;
                            state.rows_replaced(page);
                        } else {
                            let arrived = state.space.apply_page(page, target);
                            state.load_thumbnails(&arrived);
                        }
                        state.space.listed_at = state.time;
                        // Not upstream: files were deleted elsewhere and this page went with
                        // them (the server answers with no files): the last one there is.
                        let last = state.space.refill_page();
                        if let Some(last) = last.filter(|last| *last != state.space.page) {
                            state.start_listing(credential, false, last);
                            return;
                        }
                        // Files went or came while it was on its way.
                        if state.space.changes != changes {
                            state.list_same(credential, false);
                        }
                        state.newest_since(landed);
                    }
                    Err(ApiError::Unauthorized) => {
                        state.space.loaded_once = true;
                        state.space.set_error(true, t(s::MySpace_TokenRejected));
                    }
                    Err(error) => {
                        state.space.loaded_once = true;
                        let text = messages::unreachable(&credential.host, &error);
                        state.space.set_error(true, &text);
                        // Not upstream: the open folder was deleted elsewhere. Without it
                        // among the folders the listing starts again at the top.
                        if error.status() == Some(404) && state.space.current_folder.is_some() {
                            state.load_folders(credential);
                        }
                    }
                }
                state.space.is_busy = false;
                state.show_file_of_search(ctx);
            })
        });
    }

    fn query(&self, page: i64) -> UploadQuery {
        let search = &self.space.search;
        UploadQuery {
            page,
            per_page: self.space.page_size,
            folder_id: self
                .space
                .current_folder
                .clone()
                .filter(|_| !search.is_on()),
            search: search.is_on().then(|| search.needle.clone()),
            kind: self.space.current_kind.map(str::to_string),
            trashed: self.space.trashed,
            sort: self.space.sort.query(),
        }
    }

    /// Other rows for the page on the grid. Cards of files that are still among them keep
    /// their pictures.
    fn rows_replaced(&mut self, page: modlight_api::UploadPage) {
        let before: Vec<String> = self.space.files.iter().map(|f| f.file.id.clone()).collect();
        let arrived = self.space.replace_rows(page);
        self.forget_cards_gone(&before);
        self.visible_range = None;
        self.load_thumbnails(&arrived);
    }

    /// Refresh. Not upstream, which empties the grid and starts over at the first page:
    /// the page, the place on it and the selection stay. Without anything to keep it is
    /// upstream's.
    pub fn space_refresh(&mut self) {
        let stays = self.space.has_files() && !self.space.has_error && !self.space.is_busy;
        match self.credential() {
            Some(credential) if stays && identity_of(&credential) == self.space.identity => {
                self.vault_check();
                self.load_folders(credential.clone());
                self.list_same(credential, true);
            }
            _ => self.space_reload(),
        }
    }

    /// Somebody looks at the window again: the folders and the files as they are now. What
    /// was sent from another computer or deleted in the web panel meanwhile did not show
    /// until Refresh was pressed. `opened`: the window was brought up, not only switched to.
    pub fn space_look_again(&mut self, opened: bool) {
        let old = self.time - self.space.listed_at >= LOOK_AGAIN_SECONDS;
        if old || opened {
            self.refresh_folders();
        }
        if !old {
            return;
        }
        let quiet = self.space.has_error || self.space.is_busy || self.drag.is_active();
        if let Some(credential) = self.credential()
            && self.space.loaded_once
            && !quiet
            && identity_of(&credential) == self.space.identity
        {
            self.list_same(credential, false);
        }
    }

    /// The page on the grid asked for once more. `asked_for`: somebody pressed Refresh, so
    /// a line shows that it is under way and a failure is said.
    fn list_same(&mut self, credential: Credential, asked_for: bool) {
        // Somebody else is signed in since: these are not their files.
        if self.credential().as_ref() != Some(&credential) {
            return;
        }
        self.space.top_up += 1;
        let (generation, asked) = (self.space.generation, self.space.top_up);
        let (changes, landed) = (self.space.changes, self.space.landed);
        self.space.refreshing = asked_for.then_some(asked);
        self.space.listed_at = self.time;
        let query = self.query(self.space.page);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_uploads(&credential, &query).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if state.space.refreshing == Some(asked) {
                    state.space.refreshing = None;
                }
                // Asked before files were trashed or edited here: the ones that went would
                // be back on the grid.
                if state.space.generation == generation
                    && state.space.changes != changes
                    && answer.is_ok()
                {
                    state.list_same(credential, asked_for);
                    return;
                }
                if (state.space.generation, state.space.top_up) != (generation, asked) {
                    return;
                }
                if state.drag.is_active() {
                    state.space.held_up = true;
                    return;
                }
                match answer {
                    Ok(page) => {
                        state.rows_replaced(page);
                        state.newest_since(landed);
                        state.refill_emptied_page();
                    }
                    Err(error) if asked_for => state.report_failure(&error, &credential.host),
                    Err(error) => log::debug!("Modlight: My space was not refreshed: {error}"),
                }
            })
        });
    }

    /// Nothing is dragged any more: the rows that came meanwhile.
    pub(super) fn show_held_up(&mut self) {
        if std::mem::take(&mut self.space.held_up)
            && let Some(credential) = self.credential()
        {
            self.list_same(credential, false);
        }
    }

    /// The folder tallies and names changed on the server (`RefreshFolders`).
    pub fn refresh_folders(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        if !self.space.has_account || !self.space.loaded_once {
            return;
        }
        self.load_folders(credential);
    }

    /// `ids` were trashed, put back or moved, which no answer asked for before knows of
    /// ([`MySpace::changes`](crate::myspace::model::MySpace::changes)). When another page or
    /// folder was opened before this was done, that one is asked for again: files moved up into
    /// it since, or these belong in it. True when it was.
    fn files_changed(&mut self, ids: &[String]) -> bool {
        self.space.changes += 1;
        let elsewhere = ids.iter().any(|id| self.space.file(id).is_none());
        let stands = self.space.loaded_once && !self.space.is_busy && !self.space.has_error;
        let credential = self.credential().filter(|_| elsewhere && stands);
        let again = credential.is_some();
        if let Some(credential) = credential {
            self.list_same(credential, false);
        }
        again
    }

    /// The files and the folders here are not what the server has: some of them are gone.
    fn read_again(&mut self, credential: &Credential) {
        self.load_folders(credential.clone());
        if self.space.loaded_once && !self.space.is_busy && !self.space.has_error {
            self.list_same(credential.clone(), false);
        }
    }

    /// Something was not done, as far as the app knows. When the connection broke or the server
    /// failed, it may have done it, or some of it; and when it did not find what this was about,
    /// that is still shown here.
    fn perhaps_done(&mut self, error: &ApiError, credential: &Credential) {
        let status = error.status();
        if status.is_none_or(|status| status == 404 || status >= 500) {
            self.read_again(credential);
        }
    }

    /// The server has done what was sent when things stood at `stand`, and `done` corrects the
    /// tallies by it. When the folders were read meanwhile, they may have had it already; so
    /// may the cards, when something else was done to the same files. Then they are read again.
    fn tallied(
        &mut self,
        credential: Credential,
        stand: (u64, u64),
        done: impl FnOnce(&mut AppState),
    ) {
        let alone = self.space.stand() == stand;
        let asked = self.space.folders_asked;
        done(self);
        if !alone && self.space.folders_asked == asked {
            self.load_folders(credential);
        }
    }

    /// The tallies are corrected from the cards on the grid. What cannot be is asked of the
    /// server: when some of `ids` are not on the grid any more (another folder or page was
    /// opened before the answer came) or not `as_before` (that page has them as they are now),
    /// when files came loose and there was no shelf for loose ones yet, and for a folder just
    /// made.
    fn recount(
        &mut self,
        ids: &[String],
        as_before: impl Fn(&CloudFile) -> bool,
        loose: bool,
        made: bool,
    ) {
        let gone = |id: &String| !self.space.file(id).is_some_and(&as_before);
        let gone = ids.iter().any(gone);
        if (gone || made || loose && self.space.unfiled.is_none())
            && let Some(credential) = self.credential()
        {
            self.load_folders(credential);
        }
    }

    fn remember_folder(&mut self) {
        let current = self.space.current_folder.clone();
        self.config.set_last_folder_id(current.as_deref());
        self.save_config();
    }

    /// A file arrived in `folder_id` (`NoteUploadLanded`).
    pub fn note_upload_landed(&mut self, folder_id: Option<&str>, bytes: i64) {
        if !self.space.has_account {
            return;
        }
        self.strip.behind = true;
        self.space.landed += 1;
        self.space.adjust_folder_tally(folder_id, 1, bytes);
        // Not upstream, where no tile counted it: sent to no folder by name, it is in the
        // account's default one or in none, which the server knows. So it does of a folder that
        // is not here yet. While the folders are read, that is seen to at the end.
        let counted = folder_id.is_some_and(|id| self.space.find(id).is_some());
        if !counted
            && self.space.folders_told == self.space.folders_asked
            && let Some(credential) = self.credential()
        {
            self.load_folders(credential);
        }
        let now = self.time;
        self.space.flash(folder_id, now);
        self.merge_newest();
    }

    /// The rows on the grid were asked for when so many uploads had `landed`. A card that a
    /// later one has got since is not among them.
    fn newest_since(&mut self, landed: u64) {
        if self.space.landed != landed {
            self.merge_newest();
        }
    }

    fn merge_newest(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        // Not upstream: in another order the new row may be anywhere, so the page on the
        // grid is taken whole.
        let sorted = self.space.sort != SortBy::Newest;
        if !self.space.loaded_once || self.space.trashed || self.space.page != 1 && !sorted {
            return;
        }
        if self.space.merging {
            self.space.merge_queued = true;
            return;
        }
        self.space.merging = true;
        self.space.merge_queued = false;
        let (generation, changes) = (self.space.generation, self.space.changes);
        let query = self.query(self.space.page);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_uploads(&credential, &query).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if state.space.generation != generation {
                    return;
                }
                state.space.merging = false;
                match answer {
                    // As for the page on the grid: a file trashed since is no new one.
                    Ok(_) if state.space.changes != changes => state.space.merge_queued = true,
                    Ok(page) if sorted => state.rows_replaced(page),
                    Ok(page) => state.merged(page),
                    Err(_) => {}
                }
                if state.space.merge_queued {
                    state.merge_newest();
                }
            })
        });
    }

    /// The first page asked for again after an upload: new rows on top (`Merge`).
    pub(crate) fn merged(&mut self, page: modlight_api::UploadPage) {
        let before: Vec<String> = self.space.files.iter().map(|f| f.file.id.clone()).collect();
        let arrived = self.space.merge_newest(page);
        // What the new rows pushed off the bottom gives its picture back.
        self.forget_cards_gone(&before);
        if !arrived.is_empty() {
            self.load_thumbnails(&arrived);
        }
    }

    /// Cards of `ids` no longer on the grid let go of their pictures and their moving
    /// preview (`pictures.Forget`, `motion.Forget`).
    fn forget_cards_gone(&mut self, ids: &[String]) {
        for id in ids {
            if self.space.file(id).is_none() {
                self.media.forget(id);
            }
        }
    }

    // ------------------------------------------------------------------ getting about

    pub fn space_go_up(&mut self) {
        if self.space.current_folder.is_none() {
            return;
        }
        let parent = self
            .space
            .current_folder_view()
            .and_then(|f| f.parent_id.clone());
        let left = self.space.current_folder.clone();
        self.space_navigate_to(parent);
        // Not upstream: the folder one comes from is marked, as in the Finder.
        if self.space.current_folder != left {
            self.mark_folder(left.as_deref());
        }
    }

    pub fn space_navigate_to(&mut self, folder_id: Option<String>) {
        let folder_id = folder_id.filter(|id| self.space.find(id).is_some());
        // Not upstream: a folder is opened to see what is in it, so a search ends.
        let searched = self.space.search.clear();
        if !searched
            && self.space.current_folder == folder_id
            && self.space.loaded_once
            && !self.space.has_error
        {
            return;
        }
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        self.space.current_kind = None;
        self.space.trashed = false;
        self.space.current_folder = folder_id;
        self.remember_folder();
        self.space.select_folder_tile(None);
        self.start_listing(credential, false, 1);
    }

    pub fn space_select_view(&mut self, index: usize) {
        let Some(view) = LIBRARY_VIEWS.get(index) else {
            return;
        };
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        // Not upstream: a search goes on in another view, and ends with a click on the one
        // it is in.
        let current = self.space.is_view_current(view);
        let searched = current && self.space.search.clear();
        if current && !searched && self.space.loaded_once && !self.space.has_error {
            return;
        }
        self.space.current_kind = view.kind;
        self.space.trashed = view.is_trash;
        self.space.current_folder = None;
        self.remember_folder();
        self.space.select_folder_tile(None);
        self.start_listing(credential, false, 1);
    }

    pub fn space_go_to_page(&mut self, target: i64) {
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        self.start_listing(credential, false, target);
    }

    pub fn space_set_page_size(&mut self, size: i64) {
        let wanted = pager::clamp_page_size(size);
        if wanted == self.space.page_size {
            return;
        }
        let anchor = pager::anchor(pager::first(self.space.page, self.space.page_size), wanted);
        self.space.page_size = wanted;
        // `RememberPageSize`, before the request: a preference, not a result.
        self.config.set_page_size(wanted);
        self.save_config();
        let Some(credential) = self.credential() else {
            self.space_signed_out();
            return;
        };
        self.start_listing(credential, false, anchor);
    }

    /// Open or close the library panel; it slides (`StartSidebarSlide`).
    pub fn toggle_library_panel(&mut self) {
        self.library_panel = !self.library_panel;
        self.panel_moved_at = self.time;
        self.save_config();
    }

    // ------------------------------------------------------------------ helpers

    /// The signed-in credential, or the sign-in window when there is none.
    fn credential_or_sign_in(&mut self) -> Option<Credential> {
        let credential = self.credential();
        if credential.is_none() {
            self.show_sign_in();
        }
        credential
    }

    /// A failed action, said in the corner (`ReportFailure`).
    pub fn report_failure(&mut self, error: &ApiError, host: &str) {
        let icon = match error {
            ApiError::Unauthorized => icons::LOG_IN,
            ApiError::Refused { .. } => icons::TRIANGLE_ALERT,
            _ => icons::CLOUD_OFF,
        };
        let (title, detail, _) = messages::library_failure(error, host);
        self.notice(icon, &title, &detail, true);
    }

    fn account_tag(&self) -> String {
        self.account.account().tag.clone()
    }

    fn open_on_server(&mut self, path: &str) {
        let host = self.account.host().to_string();
        if self.credential().is_none() || host.is_empty() {
            self.show_sign_in();
            return;
        }
        let url = format!("{}{}", host.trim_end_matches('/'), path);
        self.open_url(&url);
    }

    fn gallery_path(&self, slug: &str) -> String {
        format!(
            "/a/{}/{}",
            escape_data_string(&self.account_tag()),
            escape_data_string(slug)
        )
    }

    pub fn open_gallery(&mut self, id: &str) {
        let Some(slug) = self.space.find(id).map(|f| f.slug.clone()) else {
            return;
        };
        let path = self.gallery_path(&slug);
        self.open_on_server(&path);
    }

    pub fn copy_gallery_link(&mut self, id: &str) {
        let Some(slug) = self.space.find(id).map(|f| f.slug.clone()) else {
            return;
        };
        let host = self.account.host().to_string();
        if self.credential().is_none() || host.is_empty() {
            self.show_sign_in();
            return;
        }
        let link = format!("{}{}", host.trim_end_matches('/'), self.gallery_path(&slug));
        self.copy_text(&link);
    }

    pub fn show_in_panel(&mut self, id: &str) {
        let path = format!("/dashboard?folder={}", escape_data_string(id));
        self.open_on_server(&path);
    }

    pub fn copy_links(&mut self, ids: &[String]) {
        let text: Vec<String> = ids
            .iter()
            .filter_map(|id| self.space.file(id))
            .filter(|f| f.has_link())
            .map(|f| f.copy_link.clone())
            .collect();
        if !text.is_empty() {
            self.copy_text(&text.join("\n"));
        }
    }

    pub fn copy_as(&mut self, ids: &[String], format: LinkFormat) {
        let text: Vec<String> = ids
            .iter()
            .filter_map(|id| self.space.file(id))
            .filter(|f| f.has_link())
            .map(|f| f.link_format(format))
            .filter(|l| !l.is_empty())
            .collect();
        if !text.is_empty() {
            self.copy_text(&text.join("\n"));
        }
    }

    // ------------------------------------------------------------------ edits

    fn edit_files(&mut self, ids: &[String], edit: UploadEdit, done: EditDone) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        // Not looked for on the grid, as deleting does not: a window or a new folder may have
        // taken its time, and the grid may show something else by now.
        let ids: Vec<String> = ids.iter().filter(|id| !id.is_empty()).cloned().collect();
        if ids.is_empty() || edit.is_empty() {
            return;
        }
        let stand = self.space.stand();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.edit_uploads(&credential, &ids, &edit).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    // Not upstream, which says "done": none of the files is there any more.
                    Ok(result) if result.affected == 0 => {
                        state.read_again(&credential);
                        state.notice(
                            icons::TRIANGLE_ALERT,
                            t(s::MySpace_DeleteNothingHappened),
                            "",
                            true,
                        );
                    }
                    Ok(result) => {
                        let rows = result.items.unwrap_or_default();
                        if matches!(done, EditDone::Moved { .. }) {
                            state.tallied(credential, stand, |state| state.edit_done(done, &rows));
                        } else {
                            state.edit_done(done, &rows);
                        }
                    }
                    Err(error) => {
                        state.perhaps_done(&error, &credential);
                        match done {
                            EditDone::Renamed => state.rename_refused(&error, &credential.host),
                            _ => state.report_failure(&error, &credential.host),
                        }
                    }
                },
            )
        });
    }

    fn edit_done(&mut self, done: EditDone, rows: &[modlight_api::Upload]) {
        // A row whose code changed (a custom URL) takes the previews cached under its
        // old code along, before anything else can be fetched under either code.
        for row in rows {
            let (Some(id), Some(new)) = (row.id.as_deref(), row.code.as_deref()) else {
                continue;
            };
            if let Some(old) = self.space.file(id).map(|f| f.code.clone())
                && old != new
            {
                self.media.bytes.rename(&old, new);
                self.media.motion_bytes.rename(&old, new);
            }
        }
        if !matches!(done, EditDone::Moved { .. }) {
            self.space.changes += 1;
        }
        match done {
            EditDone::Moved {
                ids,
                target,
                made,
                from,
            } => {
                let asked_again = self.files_changed(&ids);
                let as_before = |file: &CloudFile| file.folder_id != target;
                self.recount(&ids, as_before, target.is_none(), made.is_some());
                let now = self.time;
                self.space
                    .note_files_moved(&ids, target.as_deref(), rows, now);
                self.forget_cards_gone(&ids);
                let place = match (&target, made) {
                    (_, Some(name)) => name,
                    (None, None) => t(s::MySpace_Unfiled).to_string(),
                    (Some(id), None) => self.space.folder_name_for(Some(id)),
                };
                let text = format(
                    t(s::MySpace_MovedToast),
                    &[Arg::from(rows.len()), Arg::from(place)],
                );
                self.notice(icons::FOLDER_INPUT, &text, "", false);
                if !from.is_empty() {
                    self.offer_undo(Command::UndoMove(from));
                }
                if !asked_again {
                    self.refill_emptied_page();
                }
            }
            EditDone::Published { published } => {
                self.space.apply_rows(rows);
                let (icon, key) = if published {
                    (icons::GLOBE, s::MySpace_PublishedToast)
                } else {
                    (icons::GLOBE_LOCK, s::MySpace_HiddenToast)
                };
                let text = format(t(key), &[Arg::from(rows.len())]);
                self.notice(icon, &text, "", false);
            }
            EditDone::Renamed => {
                self.space.apply_rows(rows);
                if let Some(name) = rows.first().and_then(|row| row.filename.as_deref()) {
                    let text = format(t(port::RenameFileToast), &[Arg::from(name)]);
                    self.notice(icons::PENCIL, &text, "", false);
                }
                // Its place among them is another one now. Not from the first page on: the page,
                // the selection and the details stay.
                if self.space.sort == SortBy::Name
                    && self.space.loaded_once
                    && let Some(credential) = self.credential()
                {
                    self.list_same(credential, false);
                }
            }
            EditDone::CustomUrl { id, old } => {
                self.space.apply_rows(rows);
                // Not upstream, which names the new address as the one that stops working.
                // The server may also have made the old one of what was typed.
                let row = rows
                    .iter()
                    .find(|row| row.id.as_deref() == Some(id.as_str()));
                if row.is_some_and(|row| row.code.as_deref() != Some(old.as_str())) {
                    let text = format(t(s::MySpace_CustomUrlToast), &[Arg::from(old)]);
                    self.notice(icons::SQUARE_PEN, &text, "", false);
                }
            }
            EditDone::LinkSettings => {
                self.space.apply_rows(rows);
                self.notice(
                    icons::SETTINGS_2,
                    t(s::MySpace_LinkSettingsToast),
                    "",
                    false,
                );
            }
        }
    }

    pub fn move_files(&mut self, ids: &[String], folder: Option<String>) {
        let targets: Vec<String> = ids
            .iter()
            .filter(|id| self.space.file(id).is_some_and(|f| f.folder_id != folder))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        let edit = UploadEdit::new().move_to(folder.as_deref());
        self.edit_files(
            &targets.clone(),
            edit,
            EditDone::Moved {
                from: self.shelves_of(&targets),
                ids: targets,
                target: folder,
                made: None,
            },
        );
    }

    /// The folders these files are in. Nothing, when the grid no longer shows all of them:
    /// some would stay where they went.
    fn shelves_of(&self, ids: &[String]) -> Shelves {
        let mut shelves = Shelves::new();
        for id in ids {
            let Some(file) = self.space.file(id) else {
                return Shelves::new();
            };
            match shelves.iter_mut().find(|(at, _)| *at == file.folder_id) {
                Some((_, files)) => files.push(id.clone()),
                None => shelves.push((file.folder_id.clone(), vec![id.clone()])),
            }
        }
        shelves
    }

    /// Not upstream: the notice that was just made has a button that runs `undo`, and stays
    /// longer for it.
    fn offer_undo(&mut self, undo: Command) {
        let expires = self.time + UNDO_TOAST_SECONDS;
        if let Some(notice) = self.toasts.first_mut() {
            notice.undo = Some(undo);
            notice.expires = expires;
        }
    }

    /// It runs: its button is not there to be pressed twice.
    fn undone(&mut self, undo: &Command) -> Option<Toast> {
        let is = |toast: &Toast| toast.undo.as_ref() == Some(undo);
        let at = self.toasts.iter().position(is)?;
        Some(self.toasts.remove(at))
    }

    /// The server did not do it, or not all of it: the notice is there again with what is
    /// left, since nothing else knows the way back.
    fn not_undone(&mut self, notice: Option<Toast>, undo: Command) {
        if let Some(mut notice) = notice {
            notice.undo = Some(undo);
            notice.expires = self.time + UNDO_TOAST_SECONDS;
            self.toasts.insert(0, notice);
            self.toasts.truncate(MAX_TOASTS);
        }
    }

    /// Not upstream: files that were moved go back, each to the folder it was in. One let go
    /// over the wrong folder had to be looked for there and carried back.
    pub fn undo_move(&mut self, back: Shelves) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let notice = self.undone(&Command::UndoMove(back.clone()));
        let stand = self.space.stand();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let mut done = Vec::new();
            let mut left = Shelves::new();
            let mut failed = None;
            for (folder, ids) in back {
                // Nobody answers: the others would wait for that as well.
                if failed
                    .as_ref()
                    .is_some_and(|e: &ApiError| e.status().is_none())
                {
                    left.push((folder, ids));
                    continue;
                }
                let edit = UploadEdit::new().move_to(folder.as_deref());
                match api.edit_uploads(&credential, &ids, &edit).await {
                    Ok(result) => done.push((folder, ids, result)),
                    // This folder may be gone since; the files of the others go back.
                    Err(error) => {
                        failed = Some(error);
                        left.push((folder, ids));
                    }
                }
            }
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let files: i64 = done.iter().map(|(_, _, result)| result.affected).sum();
                state.tallied(credential.clone(), stand, |state| {
                    state.space.changes += 1;
                    for (folder, ids, result) in done {
                        let as_before = |file: &CloudFile| file.folder_id != folder;
                        state.recount(&ids, as_before, folder.is_none(), false);
                        let rows = result.items.unwrap_or_default();
                        let now = state.time;
                        let folder = folder.as_deref();
                        state.space.note_files_moved(&ids, folder, &rows, now);
                        state.forget_cards_gone(&ids);
                    }
                });
                if files > 0 {
                    let text = format(t(port::MySpaceMovedBack), &[Arg::from(files)]);
                    state.notice(icons::UNDO_2, &text, "", false);
                }
                if let Some(error) = &failed {
                    state.load_folders(credential.clone());
                    state.not_undone(notice, Command::UndoMove(left));
                    state.report_failure(error, &credential.host);
                } else if files == 0 {
                    let title = t(s::MySpace_DeleteNothingHappened);
                    state.notice(icons::TRIANGLE_ALERT, title, "", true);
                }
                // They belong to the files on the grid again.
                if !state.space.trashed && state.space.loaded_once {
                    state.list_same(credential, false);
                }
            })
        });
    }

    pub fn set_published(&mut self, ids: &[String], published: bool) {
        let edit = UploadEdit::new().set_published(published);
        self.edit_files(ids, edit, EditDone::Published { published });
    }

    /// Not upstream, where a file is called for good what it was called when it was sent.
    pub fn ask_rename_file(&mut self, id: &str) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let Some(name) = self.space.file(id).map(|f| f.name.clone()) else {
            return;
        };
        let (stem, extension) = split_name(&name);
        let mut prompt = Prompt::new(
            t(port::RenameFileTitle),
            t(port::RenameFileDescription),
            t(port::RenameFileLabel),
            t(s::MySpace_Save),
            stem,
            "",
            LONGEST_NAME.saturating_sub(extension.len()),
            PromptPurpose::RenameFile {
                file: id.to_string(),
                old: name.clone(),
            },
        );
        prompt.suffix = extension.to_string();
        self.windows.prompt = Some(prompt);
    }

    /// The server's words are English, and one that never heard of names speaks of what else
    /// it can change.
    fn rename_refused(&mut self, error: &ApiError, host: &str) {
        let ApiError::Refused {
            status: 400,
            reason,
            ..
        } = error
        else {
            return self.report_failure(error, host);
        };
        let why = match reason.as_deref() {
            Some("invalid-name") => port::RenameFileCharacters,
            Some("name-too-long") => port::RenameFileTooLong,
            None => port::RenameFileNotSupported,
            Some(_) => return self.report_failure(error, host),
        };
        let title = t(port::RenameFileFailed);
        self.notice(icons::TRIANGLE_ALERT, title, t(why), true);
    }

    pub fn ask_custom_url(&mut self, id: &str) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let Some(code) = self.space.file(id).map(|f| f.code.clone()) else {
            return;
        };
        let prefix = format!(
            "{}/{}/",
            self.account.host().trim_end_matches('/'),
            self.account_tag()
        );
        self.windows.prompt = Some(Prompt::new(
            t(s::MySpace_CustomUrlTitle),
            t(s::MySpace_CustomUrlDescription),
            t(s::MySpace_CustomUrlLabel),
            t(s::MySpace_Save),
            &code,
            &prefix,
            64,
            PromptPurpose::CustomUrl {
                file: id.to_string(),
                old: code.clone(),
            },
        ));
    }

    pub fn ask_link_settings(&mut self, id: &str) {
        if let Some(file) = self.space.file(id) {
            self.windows.link_settings = Some(LinkSettings::new(file));
        }
    }

    pub fn link_settings_finished(&mut self, outcome: LinkSettingsOutcome) {
        let Some(window) = self.windows.link_settings.take() else {
            return;
        };
        if let LinkSettingsOutcome::Save(edit) = outcome {
            self.edit_files(
                std::slice::from_ref(&window.file_id),
                edit,
                EditDone::LinkSettings,
            );
        }
    }

    // ------------------------------------------------------------------ trash

    /// Trash (or delete for good) after asking (`RemoveAsync`).
    pub fn ask_trash(&mut self, ids: &[String], forever: bool) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let targets: Vec<String> = ids
            .iter()
            .filter(|id| self.space.file(id).is_some_and(|f| f.can_trash()))
            .cloned()
            .collect();
        if targets.is_empty() {
            return;
        }
        let question = if ids.len() == 1 {
            let name = self
                .space
                .file(&ids[0])
                .map(|f| f.name.clone())
                .unwrap_or_default();
            let key = if forever {
                s::MySpace_DeleteForeverConfirm
            } else {
                s::MySpace_DeleteConfirm
            };
            format(t(key), &[Arg::from(name)])
        } else {
            let key = if forever {
                s::MySpace_DeleteForeverManyConfirm
            } else {
                s::MySpace_DeleteManyConfirm
            };
            format(t(key), &[Arg::from(ids.len())])
        };
        let (title, action) = if forever {
            (
                t(s::MySpace_DeleteForeverTitle),
                ConfirmAction::DeleteForever(targets),
            )
        } else {
            (t(s::MySpace_DeleteTitle), ConfirmAction::Trash(targets))
        };
        self.ask_confirm(Confirm::new(title, &question, action));
    }

    fn remove_files(&mut self, ids: Vec<String>, mode: &'static str) {
        self.remove_files_or(ids, mode, |_| {});
    }

    /// `failed`: what else is to be done when the server did not do it.
    fn remove_files_or(
        &mut self,
        ids: Vec<String>,
        mode: &'static str,
        failed: impl FnOnce(&mut AppState) + Send + 'static,
    ) {
        let Some(credential) = self.credential_or_sign_in() else {
            return failed(self);
        };
        let stand = self.space.stand();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.delete_uploads(&credential, &ids, mode).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(result) if result.affected == 0 => {
                        state.read_again(&credential);
                        state.notice(
                            icons::TRIANGLE_ALERT,
                            t(s::MySpace_DeleteNothingHappened),
                            "",
                            true,
                        );
                    }
                    Ok(result) => state.tallied(credential, stand, |state| {
                        state.files_removed(&ids, mode, result.affected)
                    }),
                    Err(error) => {
                        failed(state);
                        state.perhaps_done(&error, &credential);
                        state.report_failure(&error, &credential.host);
                    }
                },
            )
        });
    }

    /// The server trashed, restored or deleted `ids` for good: off the grid, the folder
    /// tallies corrected, said in the corner.
    pub(crate) fn files_removed(&mut self, ids: &[String], mode: &str, affected: i64) {
        let asked_again = self.files_changed(ids);
        let as_before = |file: &CloudFile| match mode {
            "trash" => !file.is_trashed,
            "restore" => file.is_trashed,
            _ => true,
        };
        self.recount(ids, as_before, mode == "restore", false);
        // The trash was opened, or this page read again, before the answer came: those cards
        // are where they belong.
        let trash = self.space.trashed;
        let belongs = |file: &CloudFile| match mode {
            "trash" => trash && file.is_trashed,
            "restore" => !trash && !file.is_trashed,
            _ => false,
        };
        for id in ids {
            if self.space.file(id).is_some_and(belongs) {
                continue;
            }
            if mode == "restore" {
                self.space.note_file_restored(id);
            } else {
                self.space.note_file_removed(id);
            }
        }
        self.forget_cards_gone(ids);
        if mode == "permanent" {
            self.storage_changed();
        } else {
            self.refresh_account_strip();
        }
        let (icon, key) = match mode {
            "restore" => (icons::UNDO_2, s::MySpace_RestoredToast),
            "permanent" => (icons::TRASH_2, s::MySpace_DeletedForeverToast),
            _ => (icons::TRASH_2, s::MySpace_TrashedToast),
        };
        let text = format(t(key), &[Arg::Int(affected)]);
        self.notice(icon, &text, "", false);
        if mode == "trash" {
            self.offer_undo(Command::UndoTrash(ids.to_vec()));
        }
        if !asked_again {
            self.refill_emptied_page();
        }
    }

    /// Not upstream: what a "Moved to the trash" notice tells of goes back where it was.
    pub fn undo_trash(&mut self, ids: Vec<String>) {
        let undo = Command::UndoTrash(ids.clone());
        let notice = self.undone(&undo);
        self.remove_files_or(ids, "restore", |state| state.not_undone(notice, undo));
    }

    /// Files left the page on screen and took all of it with them while the listing
    /// still has others: list the page that holds them now (`MySpace::refill_page`).
    fn refill_emptied_page(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        if let Some(page) = self.space.refill_page() {
            self.start_listing(credential, false, page);
        } else if self.space.is_short() {
            self.top_up_page(credential);
        }
    }

    /// Not upstream: files left the page on screen and others follow it. The server counts
    /// pages by position, so as many moved up into this page: they are fetched and put
    /// below, or nobody would see them (the next page begins behind them).
    fn top_up_page(&mut self, credential: Credential) {
        self.space.top_up += 1;
        let (generation, asked) = (self.space.generation, self.space.top_up);
        let query = self.query(self.space.page);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_uploads(&credential, &query).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                // More files left since: their own request brings what is right now.
                if (state.space.generation, state.space.top_up) != (generation, asked) {
                    return;
                }
                if let Ok(page) = answer {
                    let arrived = state.space.append_following(page);
                    state.load_thumbnails(&arrived);
                }
            })
        });
    }

    pub fn restore_files(&mut self, ids: &[String]) {
        let targets: Vec<String> = ids
            .iter()
            .filter(|id| self.space.file(id).is_some_and(|f| f.can_trash()))
            .cloned()
            .collect();
        if targets.is_empty() {
            if self.credential().is_none() {
                self.show_sign_in();
            }
            return;
        }
        self.remove_files(targets, "restore");
    }

    /// Put a question up, or line it up behind the one on screen.
    ///
    /// The app has one confirmation window. Upstream's questions are modal message boxes,
    /// answered one at a time; here a question asked while another was up (a notice's
    /// "Delete file" over a Trash question, an empty-trash count that finished, the
    /// components window) replaced it, and the first one was dropped without a word. Now
    /// it waits its turn; the same question twice is asked once.
    pub fn ask_confirm(&mut self, confirm: Confirm) {
        // The question, not the window's layout (`content_height`), says whether it is
        // the same one.
        let same = |other: &Confirm| {
            other.title == confirm.title
                && other.text == confirm.text
                && other.action == confirm.action
        };
        let windows = &mut self.windows;
        if windows.confirm.is_none() {
            windows.confirm = Some(confirm);
        } else if !windows.confirm.as_ref().is_some_and(same)
            && !windows.confirm_waiting.iter().any(same)
        {
            windows.confirm_waiting.push_back(confirm);
        }
    }

    pub fn confirm_finished(&mut self, outcome: ConfirmOutcome) {
        let Some(confirm) = self.windows.confirm.take() else {
            return;
        };
        // The next question waiting, if any, comes up in its place.
        self.windows.confirm = self.windows.confirm_waiting.pop_front();
        if outcome != ConfirmOutcome::Yes {
            if matches!(confirm.action, ConfirmAction::EmptyTrash { .. }) {
                self.emptying_trash = false;
            }
            return;
        }
        match confirm.action {
            ConfirmAction::Trash(ids) => self.remove_files(ids, "trash"),
            ConfirmAction::DeleteForever(ids) => self.remove_files(ids, "permanent"),
            ConfirmAction::EmptyTrash { ids, .. } => self.delete_trash(ids),
            ConfirmAction::DuplicatesTrash => self.trash_duplicates(),
            ConfirmAction::DeleteLocalFile(path) => {
                if let Err(error) = crate::platform::system::move_to_trash(&path) {
                    log::warn!("Modlight: {} could not be deleted: {error}", path.display());
                }
            }
            ConfirmAction::RemoveComponent(id) => {
                crate::components_window::remove_confirmed(self, &id)
            }
            ConfirmAction::CancelDownloads => self.downloads_cancel_all(),
            ConfirmAction::UploadSxcu(paths, on) => self.upload_dropped(paths, on),
            ConfirmAction::DeleteCustomUploader(index, name) => {
                self.remove_custom_uploader(index, &name)
            }
            ConfirmAction::ResetSettings => self.reset_settings_confirmed(),
            ConfirmAction::EnableImageEffects => self.enable_image_effects(),
            ConfirmAction::EditPictures(pictures) => {
                for picture in pictures {
                    self.annotate_file(&picture);
                }
            }
            ConfirmAction::OpenScreenRecordingSettings => {
                if !crate::platform::integration::open_screen_recording_settings() {
                    log::warn!("System Settings could not be opened");
                }
            }
        }
    }

    /// Count the trash, then ask (`EmptyTrashAsync`).
    pub fn empty_trash(&mut self) {
        if self.emptying_trash {
            return;
        }
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        self.emptying_trash = true;
        self.notice(icons::TRASH_2, t(s::MySpace_EmptyTrashCounting), "", false);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let (ids, bytes, failure) = match trash_contents(&api, &credential).await {
                Ok(files) => {
                    let bytes = files.iter().fold(0i64, |sum, f| sum.saturating_add(f.1));
                    let ids: Vec<String> = files.into_iter().map(|f| f.0).collect();
                    (ids, bytes, None)
                }
                Err(error) => (Vec::new(), 0, Some(error)),
            };
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if let Some(error) = failure {
                    state.emptying_trash = false;
                    state.report_failure(&error, &credential.host);
                    return;
                }
                if ids.is_empty() {
                    state.emptying_trash = false;
                    state.notice(icons::TRASH_2, t(s::MySpace_EmptyTrashEmpty), "", false);
                    return;
                }
                let question = format(
                    t(s::MySpace_EmptyTrashConfirm),
                    &[Arg::from(ids.len()), Arg::from(cloud_size(bytes))],
                );
                // Not "busy" while the question is up (or waits behind another one): it
                // is modal over the window, and busy is for counting and deleting.
                state.emptying_trash = false;
                state.ask_confirm(Confirm::new(
                    t(s::MySpace_EmptyTrashTitle),
                    &question,
                    ConfirmAction::EmptyTrash { ids, bytes },
                ));
            })
        });
    }

    fn delete_trash(&mut self, ids: Vec<String>) {
        let Some(credential) = self.credential() else {
            self.emptying_trash = false;
            return;
        };
        self.emptying_trash = true;
        let api = self.api.clone();
        self.rt.spawn(async move {
            let mut affected: i64 = 0;
            let mut failure = None;
            let mut bytes: i64 = 0;
            // Not upstream: deleting for good reaches files outside the trash too. What
            // was put back since the count, here, in the panel or on another computer,
            // stays.
            let mut ids = ids;
            match trash_contents(&api, &credential).await {
                Ok(files) => {
                    let still: std::collections::HashMap<String, i64> = files.into_iter().collect();
                    ids.retain(|id| still.contains_key(id));
                    bytes = ids.iter().fold(0, |sum, id| sum.saturating_add(still[id]));
                }
                Err(error) => {
                    ids.clear();
                    failure = Some(error);
                }
            }
            for batch in ids.chunks(TRASH_DELETE_BATCH) {
                match api.delete_uploads(&credential, batch, "permanent").await {
                    // The server's count: summed saturating, as the sizes are.
                    Ok(result) => affected = affected.saturating_add(result.affected),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                state.emptying_trash = false;
                // Also when a later batch was refused: those before it are gone for good. The
                // other views show nothing of the trash, and stay as somebody left them.
                if affected > 0 {
                    if state.space.trashed {
                        state.space_reload();
                    }
                    state.storage_changed();
                }
                if let Some(error) = failure {
                    if affected == 0 {
                        state.perhaps_done(&error, &credential);
                    }
                    state.report_failure(&error, &credential.host);
                    return;
                }
                if affected == 0 {
                    state.read_again(&credential);
                    state.notice(
                        icons::TRIANGLE_ALERT,
                        t(s::MySpace_DeleteNothingHappened),
                        "",
                        true,
                    );
                    return;
                }
                let text = format(
                    t(s::MySpace_EmptyTrashDone),
                    &[Arg::Int(affected), Arg::from(cloud_size(bytes))],
                );
                state.notice(icons::TRASH_2, &text, "", false);
            })
        });
    }

    // ------------------------------------------------------------------ folders

    pub fn ask_new_folder(&mut self, parent: Option<String>) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        self.windows.prompt =
            Some(self.new_folder_prompt(parent.clone(), PromptPurpose::NewFolder { parent }));
    }

    fn new_folder_prompt(&self, parent: Option<String>, purpose: PromptPurpose) -> Prompt {
        let parent_name = self.space.folder_name_for(parent.as_deref());
        let nested = !parent_name.is_empty();
        let heading = if nested {
            t(s::MySpace_NewSubfolder)
        } else {
            t(s::MySpace_NewFolder)
        };
        let description = if nested {
            format(t(s::MySpace_NewFolderInside), &[Arg::from(parent_name)])
        } else {
            t(s::MySpace_NewFolderAtRoot).to_string()
        };
        Prompt::new(
            heading,
            &description,
            t(s::MySpace_FolderNameLabel),
            t(s::MySpace_Create),
            "",
            "",
            120,
            purpose,
        )
    }

    pub fn ask_move_to_new_folder(&mut self, files: Vec<String>) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let parent = self.space.current_folder.clone();
        self.windows.prompt = Some(self.new_folder_prompt(
            parent.clone(),
            PromptPurpose::MoveToNewFolder { files, parent },
        ));
    }

    pub fn ask_rename_folder(&mut self, id: &str) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let Some(name) = self.space.find(id).map(|f| f.name.clone()) else {
            return;
        };
        self.windows.prompt = Some(Prompt::new(
            t(s::MySpace_RenameFolder),
            t(s::MySpace_RenameFolderDescription),
            t(s::MySpace_FolderNameLabel),
            t(s::MySpace_Save),
            &name,
            "",
            120,
            PromptPurpose::RenameFolder {
                id: id.to_string(),
                old: name.clone(),
            },
        ));
    }

    pub fn prompt_finished(&mut self, outcome: PromptOutcome) {
        let Some(prompt) = self.windows.prompt.take() else {
            return;
        };
        let PromptOutcome::Confirmed(value) = outcome else {
            return;
        };
        match prompt.purpose {
            PromptPurpose::NewFolder { parent } => self.create_folder(value, parent, None),
            PromptPurpose::MoveToNewFolder { files, parent } => {
                self.create_folder(value, parent, Some(files))
            }
            PromptPurpose::RenameFolder { id, old } => {
                if value != old {
                    self.rename_folder(id, value);
                }
            }
            PromptPurpose::RenameFile { file, old } => {
                let (_, extension) = split_name(&old);
                // Typed with its extension: once is enough.
                let typed = value.to_lowercase();
                let name = if typed.ends_with(&extension.to_lowercase()) {
                    value
                } else {
                    value + extension
                };
                if name != old {
                    let edit = UploadEdit::new().set_filename(&name);
                    self.edit_files(std::slice::from_ref(&file), edit, EditDone::Renamed);
                }
            }
            PromptPurpose::CustomUrl { file, old } => {
                if value != old {
                    let edit = UploadEdit::new().set_code(&value);
                    self.edit_files(
                        std::slice::from_ref(&file),
                        edit,
                        EditDone::CustomUrl {
                            id: file.clone(),
                            old,
                        },
                    );
                }
            }
        }
    }

    fn create_folder(
        &mut self,
        name: String,
        parent: Option<String>,
        then_move: Option<Vec<String>>,
    ) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api
                .create_folder(&credential, &name, parent.as_deref())
                .await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(folder) => {
                        state.load_folders(credential.clone());
                        let text = format(
                            t(s::MySpace_FolderCreatedToast),
                            &[Arg::from(name.as_str())],
                        );
                        state.notice(icons::FOLDER_PLUS, &text, "", false);
                        if let (Some(files), Some(id)) = (then_move, folder.and_then(|f| f.id)) {
                            // The files that were chosen, whatever the grid shows by now.
                            let edit = UploadEdit::new().move_to(Some(&id));
                            let done = EditDone::Moved {
                                from: state.shelves_of(&files),
                                ids: files.clone(),
                                target: Some(id),
                                made: Some(name),
                            };
                            state.edit_files(&files, edit, done);
                        }
                    }
                    Err(error) => {
                        state.perhaps_done(&error, &credential);
                        state.report_failure(&error, &credential.host);
                    }
                },
            )
        });
    }

    fn rename_folder(&mut self, id: String, name: String) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.rename_folder(&credential, &id, &name).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(_) => {
                        state.load_folders(credential);
                        let text = format(
                            t(s::MySpace_FolderRenamedToast),
                            &[Arg::from(name.as_str())],
                        );
                        state.notice(icons::FOLDER_PEN, &text, "", false);
                    }
                    Err(error) => {
                        state.perhaps_done(&error, &credential);
                        state.report_failure(&error, &credential.host);
                    }
                },
            )
        });
    }

    /// Not upstream: all that is in the folder goes along, and its links stay as they are.
    /// `back`: this undoes a move.
    pub fn move_folder(&mut self, id: &str, parent: Option<String>, back: bool) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let again = Command::UndoMoveFolder(id.to_string(), parent.clone());
        let notice = back.then(|| self.undone(&again)).flatten();
        let Some(folder) = self.space.find(id).filter(|f| f.parent_id != parent) else {
            return;
        };
        let name = folder.name.clone();
        let undo = Command::UndoMoveFolder(id.to_string(), folder.parent_id.clone());
        let place = match &parent {
            Some(parent) => self.space.folder_name_for(Some(parent)),
            None => t(port::MySpaceTopLevel).to_string(),
        };
        let api = self.api.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            let answer = api.move_folder(&credential, &id, parent.as_deref()).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                // Refused, too: then the folders are not what they are here.
                state.load_folders(credential.clone());
                match answer {
                    Ok(_) if back => {
                        let text = format(t(port::MySpaceFolderBack), &[Arg::from(name)]);
                        state.notice(icons::UNDO_2, &text, "", false);
                    }
                    Ok(_) => {
                        let what = [Arg::from(name), Arg::from(place)];
                        let text = format(t(port::MySpaceFolderMoved), &what);
                        state.notice(icons::FOLDER_INPUT, &text, "", false);
                        state.offer_undo(undo);
                    }
                    Err(error) => {
                        state.not_undone(notice, again);
                        state.move_refused(&error, &credential.host);
                    }
                }
            })
        });
    }

    /// Somebody changed the folders meanwhile. The server says so in English.
    fn move_refused(&mut self, error: &ApiError, host: &str) {
        let reason = match error {
            ApiError::Refused { reason, .. } => reason.as_deref(),
            _ => None,
        };
        let why = match reason {
            Some("too-deep") => format(
                t(port::MySpaceFolderTooDeep),
                &[Arg::from(MAX_FOLDER_DEPTH)],
            ),
            Some("cycle") => t(port::MySpaceFolderInside).to_string(),
            Some("not-found") => t(port::MySpaceFolderGone).to_string(),
            _ => return self.report_failure(error, host),
        };
        let title = t(port::MySpaceFolderNotMoved);
        self.notice(icons::TRIANGLE_ALERT, title, &why, true);
    }

    pub fn set_folder_public(&mut self, id: &str, public: bool) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let api = self.api.clone();
        let id = id.to_string();
        self.rt.spawn(async move {
            let answer = api.set_folder_visibility(&credential, &id, public).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(_) => {
                        state.load_folders(credential);
                        let (icon, key) = if public {
                            (icons::GLOBE, s::MySpace_FolderMadePublic)
                        } else {
                            (icons::GLOBE_LOCK, s::MySpace_FolderMadePrivate)
                        };
                        state.notice(icon, t(key), "", false);
                    }
                    Err(error) => {
                        state.perhaps_done(&error, &credential);
                        state.report_failure(&error, &credential.host);
                    }
                },
            )
        });
    }

    pub fn ask_delete_folder(&mut self, id: &str) {
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        let Some(folder) = self.space.find(id) else {
            return;
        };
        if !folder.is_real_folder() {
            return;
        }
        self.windows.folder_delete = Some(FolderDelete::new(
            &folder.id,
            &folder.name,
            folder.file_count,
            folder.descendant_count,
            self.time,
        ));
    }

    pub fn folder_delete_finished(&mut self, choice: FolderDeleteChoice) {
        let Some(window) = self.windows.folder_delete.take() else {
            return;
        };
        if choice == FolderDeleteChoice::Cancel {
            return;
        }
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let with_contents = choice == FolderDeleteChoice::WithContents;
        let api = self.api.clone();
        let id = window.folder_id.clone();
        let held_files = window.file_count > 0;
        self.rt.spawn(async move {
            let answer = api.delete_folder(&credential, &id, with_contents).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(result) => {
                        // Leave the folder first when it was the open one: a new listing
                        // drops the work of the old one, and the folder refresh must not be
                        // part of what is dropped (upstream refreshes first and loses it).
                        if state.space.current_folder.as_deref() == Some(id.as_str()) {
                            state.space_navigate_to(None);
                            state.space_reload();
                        } else if (held_files || result.trashed > 0)
                            && let Some(credential) = state.credential()
                        {
                            // Not upstream: what was in it is in the trash now, or in no
                            // folder, and the cards on the grid have to say so.
                            let page = state.space.page;
                            state.start_listing(credential, true, page);
                        } else {
                            state.load_folders(credential);
                        }
                        state.refresh_account_strip();
                        let text = if result.trashed > 0 {
                            format(
                                t(s::MySpace_FolderDeletedWithContents),
                                &[Arg::Int(result.trashed)],
                            )
                        } else {
                            t(s::MySpace_FolderDeleted).to_string()
                        };
                        state.notice(icons::TRASH_2, &text, "", false);
                    }
                    Err(error) => {
                        state.perhaps_done(&error, &credential);
                        state.report_failure(&error, &credential.host);
                    }
                },
            )
        });
    }

    // ------------------------------------------------------------------ downloads

    /// Save a file (or a conversion of it) where the person says (`SaveAsync`).
    pub fn download(&mut self, id: &str, convert_to: Option<String>) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let Some(file) = self.space.file(id).cloned() else {
            return;
        };
        self.download_file(credential, file, convert_to);
    }

    /// [`AppState::download`] of a file in hand: one of the listing, or one a lock kept
    /// waiting (which may have left the listing since).
    pub(crate) fn download_file(
        &mut self,
        credential: Credential,
        file: CloudFile,
        convert_to: Option<String>,
    ) {
        // Not upstream: the account's files are known to be encrypted and locked, so
        // nothing would come. The download waits for the file password, and asks where
        // to save once they open.
        if self.vault.is_locked() && self.vault.credential.as_ref() == Some(&credential) {
            self.vault_wait(
                &credential,
                Waiting::File {
                    file: Box::new(file),
                    convert_to,
                },
            );
            return;
        }
        let (link, suggested) = match &convert_to {
            None => (file.download_link(), file.name.clone()),
            Some(to) => {
                let stem = file.stem();
                let stem = if stem.is_empty() {
                    file.code.clone()
                } else {
                    stem
                };
                (file.convert_link(to), format!("{stem}.{to}"))
            }
        };
        if link.is_empty() {
            return;
        }
        let Some(to) = convert_to else {
            self.save_download(credential, file.name, link, suggested);
            return;
        };
        // The dry run first (`checkFirst`): a refusal arrives as a header on a response
        // already taken for a download, so it is asked for before anything else, and a
        // refused conversion never gets as far as the save panel.
        let api = self.api.clone();
        self.rt.spawn(async move {
            let verdict = api.check_conversion(&credential, &link).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if verdict.ok {
                    state.save_download(credential, file.name, link, suggested);
                    return;
                }
                // Not upstream: the files are encrypted and locked, which says nothing
                // about the conversion; it is asked about again once they open.
                if let Some(locked) = &verdict.locked {
                    state.vault_refused(&credential, locked);
                    state.vault_wait(
                        &credential,
                        Waiting::File {
                            file: Box::new(file),
                            convert_to: Some(to),
                        },
                    );
                    return;
                }
                let title = format(
                    t(s::MySpace_ConvertRefusedTitle),
                    &[Arg::from(to.to_uppercase())],
                );
                state.notice(
                    icons::TRIANGLE_ALERT,
                    &title,
                    convert::refusal_text(&verdict.reason),
                    true,
                );
            })
        });
    }

    /// Not upstream: several files, or a folder, as one ZIP. The server is asked first, so
    /// that nobody chooses a place for an archive that does not come.
    pub fn download_zip(&mut self, what: ZipOf) {
        let Some(credential) = self.credential_or_sign_in() else {
            return;
        };
        let name = match &what {
            ZipOf::Files(_) | ZipOf::Library => {
                format!("modlight-{}", chrono::Local::now().format("%Y-%m-%d"))
            }
            ZipOf::Folder(id) => match self.space.find(id) {
                Some(folder) => sanitize_file_name(&folder.name),
                None => return,
            },
        };
        // Encrypted and locked: as for one file, the password comes before the place.
        if self.vault.is_locked() && self.vault.credential.as_ref() == Some(&credential) {
            self.vault_wait(&credential, Waiting::Zip(what));
            return;
        }
        let name = format!("{name}.zip");
        let link = what.link(&credential);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.check_zip(&credential, &link).await;
            Box::new(
                move |state: &mut AppState, _ctx: &egui::Context| match answer {
                    Ok(()) => state.save_download(credential, name.clone(), link, name),
                    Err(ApiError::Locked(locked)) => {
                        state.vault_refused(&credential, &locked);
                        state.vault_wait(&credential, Waiting::Zip(what));
                    }
                    Err(ApiError::Refused {
                        status: 404 | 405, ..
                    }) => state.notice(
                        icons::TRIANGLE_ALERT,
                        t(port::MySpaceZipNone),
                        t(port::MySpaceZipNoneDetail),
                        true,
                    ),
                    Err(error) => state.report_failure(&error, &credential.host),
                },
            )
        });
    }

    /// Ask where, then pull `link` down there. The destination is replaced only by a
    /// whole download (`Api::download_to_file`): a failure leaves it as it was.
    fn save_download(
        &mut self,
        credential: Credential,
        name: String,
        link: String,
        suggested: String,
    ) {
        let Some(path) = self.choose_save_path(&suggested) else {
            return;
        };
        self.start_download(credential, name, link, path);
    }

    /// Pull `link` down to `path`, which the person chose. Not upstream: when the files
    /// are encrypted and locked, the download waits for the file password and starts
    /// again, to the same place, once they open.
    pub(crate) fn start_download(
        &mut self,
        credential: Credential,
        name: String,
        link: String,
        path: PathBuf,
    ) {
        if self.vault.is_locked() && self.vault.credential.as_ref() == Some(&credential) {
            self.vault_wait(&credential, Waiting::Save { name, link, path });
            return;
        }
        let ticket = self.fetches.begin(&name, self.time);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let result = tokio::select! {
                () = ticket.stop.cancelled() => None,
                result = api.download_watched(&credential, &link, &path, &ticket.progress) => {
                    Some(result)
                }
            };
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let took = state.fetches.end(ticket.id, state.time);
                match result {
                    Some(Ok(())) => state.file_saved(&path, took),
                    Some(Err(ApiError::Locked(locked))) => {
                        state.vault_refused(&credential, &locked);
                        state.vault_wait(&credential, Waiting::Save { name, link, path });
                    }
                    Some(Err(error)) => state.report_failure(&error, &credential.host),
                    // "Cancel".
                    None => {}
                }
            })
        });
    }

    /// Where a download goes: the save panel, or (QA) the profile's Downloads folder,
    /// so no automated run ever opens a panel on the screen.
    fn choose_save_path(&mut self, suggested: &str) -> Option<PathBuf> {
        if self.env.qa {
            let folder = self.env.profile.join("Downloads");
            std::fs::create_dir_all(&folder).ok()?;
            return Some(folder.join(sanitize_file_name(suggested)));
        }
        let extension = std::path::Path::new(suggested)
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default();
        // Not upstream: a file sent from a Mac or the website may be called what Windows calls
        // nothing ("Why?.png"), and the panel would refuse the name it came up with.
        let mut dialog = rfd::FileDialog::new()
            .set_title(t(s::MySpace_Download))
            .set_file_name(sanitize_file_name(suggested));
        if !extension.is_empty() {
            dialog = dialog.add_filter(extension.to_uppercase(), &[extension.as_str()]);
        }
        dialog.save_file()
    }

    // ------------------------------------------------------------------ duplicates

    /// Open the duplicates window and scan (`ScanDuplicatesAsync`).
    pub fn scan_duplicates(&mut self) {
        if self.scanning_duplicates {
            return;
        }
        let Some(_) = self.credential_or_sign_in() else {
            return;
        };
        self.scanning_duplicates = true;
        self.windows.duplicates = Some(Duplicates::default());
        self.duplicates_scan(false);
    }

    fn duplicates_scan(&mut self, keep_status: bool) {
        let Some(credential) = self.credential() else {
            return;
        };
        let Some(window) = self.windows.duplicates.as_mut() else {
            return;
        };
        if window.busy {
            return;
        }
        let carried = if keep_status {
            window.status.clone()
        } else {
            String::new()
        };
        window.busy = true;
        window.failed = false;
        window.status = t(s::MySpace_DuplicatesScanning).to_string();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = api.get_duplicates(&credential).await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let same_account = state.credential().as_ref() == Some(&credential);
                let window = state.windows.duplicates.as_mut();
                let Some(window) = window.filter(|_| same_account) else {
                    return;
                };
                window.busy = false;
                match answer {
                    Ok(scan) => {
                        window.apply_scan(scan, true);
                        window.status = carried;
                    }
                    Err(ApiError::Unauthorized) => window.fail(t(s::MySpace_TokenRejected)),
                    Err(error) => window.fail(&messages::reason(&error)),
                }
            })
        });
    }

    /// Somebody else is signed in, or nobody: the files in the window are of the account
    /// before.
    fn forget_duplicates(&mut self) {
        self.windows.duplicates = None;
        self.scanning_duplicates = false;
    }

    pub fn duplicates_action(&mut self, action: DuplicatesAction) {
        match action {
            DuplicatesAction::ToggleKeep(index) => self.toggle_keep(index),
            DuplicatesAction::Trash => {
                let Some(window) = self.windows.duplicates.as_ref() else {
                    return;
                };
                if !window.can_trash() {
                    return;
                }
                let question = format(
                    t(port::MySpaceDuplicatesConfirm),
                    &[
                        Arg::from(window.selected_count()),
                        Arg::from(cloud_size(window.selected_bytes())),
                    ],
                );
                self.ask_confirm(Confirm::new(
                    t(s::MySpace_DuplicatesTitle),
                    &question,
                    ConfirmAction::DuplicatesTrash,
                ));
            }
            DuplicatesAction::Close => {
                let trashed = self
                    .windows
                    .duplicates
                    .take()
                    .map(|w| w.trashed)
                    .unwrap_or(0);
                self.scanning_duplicates = false;
                self.duplicates_trashed(trashed);
            }
        }
    }

    /// The window is closed: the grid without the copies that went, and how many they were.
    fn duplicates_trashed(&mut self, trashed: i64) {
        if trashed > 0 {
            self.space_reload();
            self.refresh_account_strip();
            let text = format(t(s::MySpace_DuplicatesTrashed), &[Arg::Int(trashed)]);
            self.notice(icons::COPY, &text, "", false);
        }
    }

    fn toggle_keep(&mut self, index: usize) {
        let Some(credential) = self.credential() else {
            return;
        };
        let Some(window) = self.windows.duplicates.as_mut() else {
            return;
        };
        if window.busy {
            return;
        }
        let Some(set) = window.sets.get_mut(index) else {
            return;
        };
        if set.checksum().is_empty() || set.busy {
            return;
        }
        set.busy = true;
        let dismissed = set.dismissed;
        let checksum = set.checksum().to_string();
        let group = set.group.clone();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let answer = if dismissed {
                api.count_duplicate_sets_again(&credential, std::slice::from_ref(&checksum))
                    .await
                    .map(|_| ())
            } else {
                api.keep_duplicate_sets(&credential, std::slice::from_ref(&group))
                    .await
                    .map(|_| ())
            };
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                let Some(window) = state.windows.duplicates.as_mut() else {
                    return;
                };
                let Some(set) = window.sets.iter_mut().find(|s| s.checksum() == checksum) else {
                    return;
                };
                set.busy = false;
                match answer {
                    Ok(()) => {
                        if dismissed {
                            set.dismissed = false;
                            set.select_extras();
                            window.status = t(s::MySpace_DuplicatesCountingAgain).to_string();
                        } else {
                            set.dismissed = true;
                            set.clear_selection();
                            window.status = t(s::MySpace_DuplicatesKept).to_string();
                        }
                        window.failed = false;
                    }
                    Err(ApiError::Unauthorized) => window.fail(t(s::MySpace_TokenRejected)),
                    Err(error) => window.fail(&messages::reason(&error)),
                }
            })
        });
    }

    fn trash_duplicates(&mut self) {
        let Some(credential) = self.credential() else {
            return;
        };
        let Some(window) = self.windows.duplicates.as_mut() else {
            return;
        };
        if window.busy {
            return;
        }
        if window.selected_ids().is_empty() {
            return;
        }
        window.busy = true;
        window.failed = false;
        window.status = t(s::MySpace_DuplicatesTrashing).to_string();
        let ticked = window.clone();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let mut affected: i64 = 0;
            let mut failure = None;
            // Not upstream: the list may be hours old, so what of it leaves a copy behind is
            // asked anew (`Duplicates::spare_ids`).
            let mut scan = None;
            let ids = match api.get_duplicates(&credential).await {
                Ok(fresh) => {
                    let ids = ticked.spare_ids(&fresh);
                    scan = Some(fresh);
                    ids
                }
                Err(error) => {
                    failure = Some(error);
                    Vec::new()
                }
            };
            for batch in ids.chunks(MAX_DELETE_IDS) {
                match api.delete_uploads(&credential, batch, "trash").await {
                    Ok(result) => affected = affected.saturating_add(result.affected),
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if state.credential().as_ref() != Some(&credential) {
                    return;
                }
                let Some(window) = state.windows.duplicates.as_mut() else {
                    // Not upstream, where nothing was said of copies trashed after the window
                    // was closed, and the grid went on showing them.
                    state.duplicates_trashed(affected);
                    return;
                };
                window.busy = false;
                window.trashed = window.trashed.saturating_add(affected);
                match failure {
                    Some(ApiError::Unauthorized) => window.fail(t(s::MySpace_TokenRejected)),
                    Some(error) => window.fail(&messages::reason(&error)),
                    None if affected == 0 => {
                        if let Some(scan) = scan {
                            window.apply_scan(scan, true);
                        }
                        window.fail(t(s::MySpace_DeleteNothingHappened));
                    }
                    None => {
                        window.status =
                            format(t(s::MySpace_DuplicatesTrashed), &[Arg::Int(affected)]);
                        state.duplicates_scan(true);
                    }
                }
            })
        });
    }
}

/// What is in the trash: the ids and the sizes (`EmptyTrashAsync`'s count).
async fn trash_contents(
    api: &modlight_api::Api,
    credential: &Credential,
) -> modlight_api::ApiResult<Vec<(String, i64)>> {
    let mut files: Vec<(String, i64)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut page = 1;
    while files.len() < TRASH_SCAN_LIMIT {
        let query = UploadQuery {
            page,
            per_page: TRASH_SCAN_PAGE,
            folder_id: None,
            kind: None,
            trashed: true,
            ..UploadQuery::default()
        };
        let listing = api.get_uploads(credential, &query).await?;
        let items = listing.items.unwrap_or_default();
        let before = files.len();
        for row in &items {
            if let Some(id) = row.id.clone().filter(|id| !id.is_empty())
                && seen.insert(id.clone())
            {
                files.push((id, row.size.max(0)));
            }
        }
        let per_page = if listing.per_page > 0 {
            listing.per_page
        } else {
            TRASH_SCAN_PAGE
        };
        if files.len() == before || (items.len() as i64) < per_page {
            break;
        }
        page += 1;
    }
    Ok(files)
}

/// A file name the file system will take: path separators and colons replaced, and what no
/// name can hold on Windows.
fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':') || INVALID_FILE_NAME_CHARS.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if cleaned.trim().is_empty() {
        "download".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::commands::Command;
    use modlight_api::{Folder, FolderList, Upload, UploadPage};
    use modlight_core::account::{AccountStore, StoredAccount};
    use std::sync::{Arc, Mutex};

    #[test]
    fn saved_names_cannot_climb_out_of_the_folder() {
        assert_eq!(sanitize_file_name("../a/b:c.png"), ".._a_b_c.png");
        assert_eq!(sanitize_file_name("  "), "download");
        let asked = if cfg!(windows) {
            "Why_.png"
        } else {
            "Why?.png"
        };
        assert_eq!(sanitize_file_name("Why?.png"), asked);
    }

    /// A signed-in state whose server refuses connections at once (nothing listens on
    /// port 1), so a listing the test starts never reaches anything.
    pub(crate) fn offline_state() -> AppState {
        state_on("http://127.0.0.1:1")
    }

    /// A signed-in QA state whose account lives on `host`.
    pub(crate) fn state_on(host: &str) -> AppState {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.account = AccountStore::in_memory(
            StoredAccount {
                host: host.into(),
                tag: "alex".into(),
                ..StoredAccount::default()
            },
            "qa-token-not-a-secret",
        );
        state.space.has_account = true;
        state
    }

    /// A server on 127.0.0.1 answering every request with `reply` as is.
    fn server(reply: &'static [u8]) -> String {
        asked_server(reply).0
    }

    /// [`server`], and the first line of every request it got.
    fn asked_server(reply: &'static [u8]) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let lines = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut buffer = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buffer[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&head);
                let line = head.lines().next().unwrap_or_default().to_string();
                lines.lock().unwrap().push(line);
                let _ = stream.write_all(reply);
            }
        });
        (host, asked)
    }

    /// Run completions until `done` or ten seconds.
    pub(crate) fn settle(state: &mut AppState, done: impl Fn(&AppState) -> bool) {
        let ctx = egui::Context::default();
        let started = std::time::Instant::now();
        while !done(state) && started.elapsed().as_secs() < 10 {
            for completion in state.rt.drain() {
                completion(state, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub(crate) fn row(id: &str, folder: Option<&str>) -> Upload {
        Upload {
            id: Some(id.into()),
            code: Some(format!("c{id}")),
            filename: Some(format!("{id}.png")),
            ext: Some("png".into()),
            kind: Some("image".into()),
            size: 100,
            folder_id: folder.map(str::to_string),
            url: Some(format!("http://127.0.0.1:1/alex/c{id}.png")),
            raw_url: Some(format!("http://127.0.0.1:1/alex/c{id}/raw.png")),
            ..Upload::default()
        }
    }

    /// Page `page` of a listing of `total` files, `per_page` a page, holding `ids`.
    pub(crate) fn listing(
        state: &mut AppState,
        page: i64,
        per_page: i64,
        total: i64,
        ids: &[&str],
    ) {
        state.space.page_size = per_page;
        state.space.generation += 1;
        let items = ids.iter().map(|id| row(id, None)).collect();
        let page_rows = UploadPage {
            page,
            per_page,
            total,
            items: Some(items),
            ..UploadPage::default()
        };
        state.space.apply_page(page_rows, page);
    }

    /// A held arrow key goes through the library file by file, and the details follow: the
    /// server was asked for the picture of every one of them.
    #[test]
    fn files_passed_by_are_not_asked_for() {
        let (host, asked) = asked_server(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        let mut state = state_on(&host);
        let ids: Vec<String> = (0..30).map(|at| format!("f{at}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        listing(&mut state, 1, 30, 30, &ids);
        for entry in &mut state.space.files {
            entry.file.thumbnail_url = format!("{host}/t/{}", entry.file.id);
        }
        let ctx = egui::Context::default();
        state.time = 50.0;
        for id in &ids {
            state.time += 0.033;
            state.load_details_preview(&ctx, id);
        }
        settle(&mut state, |_| {
            asked
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.contains("/t/f29"))
        });
        let asked = asked.lock().unwrap().clone();
        assert!(asked.last().unwrap().contains("/t/f29"), "{asked:?}");
        assert!(asked.len() <= 2, "{asked:?}");
    }

    /// Trashing the last file of the last page used to leave an empty grid under a bar
    /// saying "31-60 of 60", whose page 2 button did nothing (the bar had clamped itself
    /// to page 2 already): the emptied page is listed again, at the page that now exists.
    #[test]
    fn emptying_a_page_lists_the_page_that_now_holds_the_files() {
        let mut state = offline_state();
        listing(&mut state, 3, 30, 61, &["last"]);
        state.files_removed(&["last".into()], "trash", 1);
        assert!(state.space.is_busy, "the page is asked for again");
        assert_eq!(state.space.page, 2);
        assert_eq!(state.space.total, 0, "the new listing starts from nothing");

        // Selecting every file on page 1 of 2 and trashing them: page 1 again, which now
        // holds what was page 2.
        let mut state = offline_state();
        let ids: Vec<String> = (0..30).map(|i| format!("f{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        listing(&mut state, 1, 30, 40, &refs);
        state.files_removed(&ids, "trash", 30);
        assert!(state.space.is_busy);
        assert_eq!(state.space.page, 1);

        // A page that still shows files is left as it is (upstream does not refill it).
        let mut state = offline_state();
        listing(&mut state, 1, 30, 40, &["a", "b"]);
        state.files_removed(&["a".into()], "trash", 1);
        assert!(!state.space.is_busy);
        assert_eq!(state.space.files.len(), 1);

        // The last file of the whole listing: nothing to list again.
        let mut state = offline_state();
        listing(&mut state, 1, 30, 1, &["only"]);
        state.files_removed(&["only".into()], "permanent", 1);
        assert!(!state.space.is_busy);
        assert!(state.space.show_empty_panel());

        // Moving every file of the open folder's last page elsewhere empties it too.
        let mut state = offline_state();
        listing(&mut state, 2, 30, 31, &["moved"]);
        state.space.current_folder = Some("f1".into());
        state.space.files[0].file.folder_id = Some("f1".into());
        state.edit_done(
            EditDone::Moved {
                ids: vec!["moved".into()],
                target: None,
                made: None,
                from: Vec::new(),
            },
            &[row("moved", None)],
        );
        assert!(state.space.is_busy, "the folder's page is asked for again");
        assert_eq!(state.space.page, 1);
    }

    /// A download the server refuses (404) never wrote a byte: the file the person
    /// agreed to replace is still theirs. It used to be deleted as a "part-written" file.
    #[test]
    fn a_refused_download_keeps_the_file_it_would_have_replaced() {
        let host =
            server(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let mut state = state_on(&host);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        listing(&mut state, 1, 30, 1, &["a"]);
        let downloads = profile.path().join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(downloads.join("a.png"), b"my older a.png").unwrap();

        state.download("a", None);
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        assert!(state.toasts.iter().any(|t| t.failed), "the refusal is said");
        assert_eq!(
            std::fs::read(downloads.join("a.png")).unwrap(),
            b"my older a.png"
        );
    }

    /// `SaveAsync(checkFirst: true)`: the conversion is asked about BEFORE the save
    /// panel, so a refusal never gets as far as asking where to put the file, and no
    /// "download started" is said for a download that does not start.
    #[test]
    fn a_refused_conversion_never_asks_where_to_save() {
        let host = server(
            b"HTTP/1.1 415 Unsupported Media Type\r\nX-Convert-Refused: no-audio\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let mut state = state_on(&host);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        listing(&mut state, 1, 30, 1, &["a"]);
        state.space.files[0].file.row.kind = Some("video".into());

        state.download("a", Some("mp3".into()));
        assert!(state.fetches.is_empty(), "nothing has started yet");
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        let refusal = state.toasts.iter().find(|t| t.failed).expect("the refusal");
        assert_eq!(
            refusal.title,
            format(t(s::MySpace_ConvertRefusedTitle), &[Arg::from("MP3")])
        );
        assert_eq!(refusal.detail, convert::refusal_text("no-audio"));
        assert!(state.fetches.is_empty());
        assert!(
            !profile.path().join("Downloads").exists(),
            "no destination was asked for"
        );
    }

    /// `RememberPageSize` and `RememberFolder` write the two settings when the person
    /// changes them; every other save leaves them alone. A session that starts signed
    /// out never takes up the remembered folder, and saving anything (a theme, the
    /// panel, quitting) wrote "no folder" over it.
    #[test]
    fn an_unrelated_save_keeps_the_remembered_page_size_and_folder() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.config.set_page_size(30);
        state.config.set_last_folder_id(Some("f-design"));
        // What `AppState::new` reads from the settings file.
        state.space.page_size = 30;
        state.space_refresh_account();
        state.toggle_library_panel();
        state.save_config();
        assert_eq!(state.config.page_size(), 30);
        assert_eq!(state.config.last_folder_id(), "f-design");

        // Signed in, the library writes them when they change.
        let mut state = offline_state();
        state.config.set_page_size(30);
        state.config.set_last_folder_id(Some("f-design"));
        state.space_refresh_account();
        assert_eq!(state.space.page_size, 30, "taken up at the first listing");
        assert_eq!(state.space.current_folder.as_deref(), Some("f-design"));
        state.space_set_page_size(60);
        assert_eq!(state.config.page_size(), 60);
        state.space.loaded_once = true;
        state.space_select_view(1);
        assert_eq!(state.config.last_folder_id(), "", "a kind is no folder");
    }

    /// Emptying the trash counts its bytes from the listing: sizes are the server's
    /// numbers, and a sum past `i64::MAX` panicked the counting task, so the question
    /// never came and the Empty trash button stayed disabled for the rest of the session.
    #[test]
    fn an_absurd_trash_still_asks_before_emptying() {
        let big = i64::MAX / 2 + 1;
        let body = format!(
            r#"{{"page":1,"perPage":120,"total":2,"items":[{{"id":"a","size":{big}}},{{"id":"b","size":{big}}}]}}"#
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
        let mut state = state_on(&host);
        state.empty_trash();
        settle(&mut state, |s| s.windows.confirm.is_some());
        let Some(confirm) = state.windows.confirm.as_ref() else {
            panic!("no question was asked");
        };
        assert!(matches!(
            &confirm.action,
            ConfirmAction::EmptyTrash { ids, bytes } if ids.len() == 2 && *bytes == i64::MAX
        ));
        state.confirm_finished(ConfirmOutcome::No);
        assert!(!state.emptying_trash);
    }

    /// Emptying a trash of more than one batch adds up the server's `affected` counts:
    /// absurd ones panicked the deleting task (debug build), so its completion never came
    /// and the Empty trash button stayed disabled; a release build reported a negative
    /// number of files.
    #[test]
    fn absurd_counts_do_not_stop_emptying_the_trash() {
        let ids: Vec<String> = (0..TRASH_DELETE_BATCH + 1).map(|i| i.to_string()).collect();
        // One answer for both requests: what is in the trash, and what was deleted.
        let items: Vec<String> = ids.iter().map(|id| format!(r#"{{"id":"{id}"}}"#)).collect();
        let body = format!(
            r#"{{"mode":"permanent","requested":500,"affected":{},"items":[{}]}}"#,
            i64::MAX,
            items.join(",")
        );
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
        let mut state = state_on(&host);
        state.delete_trash(ids);
        assert!(state.emptying_trash);
        settle(&mut state, |s| !s.emptying_trash);
        assert!(!state.emptying_trash, "the deletion finished");
    }

    /// The question about emptying the trash shares the one confirmation window with the
    /// rest of the app. Should anything put another question in its place (questions now
    /// wait their turn, `ask_confirm`), the trash must not stay "being emptied" for good:
    /// that left its button doing nothing until the app was restarted.
    #[test]
    fn a_replaced_empty_trash_question_does_not_disable_the_button() {
        let body = r#"{"page":1,"perPage":120,"total":1,"items":[{"id":"a","size":5}]}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
        let mut state = state_on(&host);
        state.empty_trash();
        settle(&mut state, |s| s.windows.confirm.is_some());
        assert!(matches!(
            state.windows.confirm.as_ref().map(|c| &c.action),
            Some(ConfirmAction::EmptyTrash { .. })
        ));

        // Another question takes the window, and is answered.
        state.windows.confirm = Some(Confirm::new(
            "Delete",
            "Delete this file?",
            ConfirmAction::DeleteLocalFile(std::path::PathBuf::from("/nonexistent/x.png")),
        ));
        state.confirm_finished(ConfirmOutcome::No);

        // The trash can be emptied again: it counts and asks again.
        state.empty_trash();
        settle(&mut state, |s| s.windows.confirm.is_some());
        assert!(matches!(
            state.windows.confirm.as_ref().map(|c| &c.action),
            Some(ConfirmAction::EmptyTrash { .. })
        ));
    }

    /// Codes are unique on one server only: another deployment can have a file called
    /// "logo" too. The session's preview caches do not carry one server's pictures over
    /// to another's files.
    #[test]
    fn another_server_does_not_see_this_ones_cached_previews() {
        let mut state = state_on("http://127.0.0.1:1");
        state.space_refresh_account();
        state
            .media
            .bytes
            .put("logo", std::sync::Arc::new(b"one".to_vec()));
        state
            .media
            .motion_bytes
            .put("logo", std::sync::Arc::new(b"one".to_vec()));
        state.media.motion_bytes.refuse("clip");

        // The same server again (signed out and back in): its pictures stay.
        state.space_signed_out();
        state.space_refresh_account();
        assert!(state.media.bytes.get("logo").is_some());

        state.account = AccountStore::in_memory(
            StoredAccount {
                host: "http://127.0.0.2:1".into(),
                tag: "sam".into(),
                ..StoredAccount::default()
            },
            "another-token",
        );
        state.space_refresh_account();
        assert!(state.media.bytes.get("logo").is_none());
        assert!(state.media.motion_bytes.get("logo").is_none());
        assert!(!state.media.motion_bytes.is_refused("clip"));
    }

    /// The preview caches are keyed by code, and a custom URL frees the old code for any
    /// other file to take. What was cached under it must follow the file it belongs to,
    /// or the next file given that code is drawn with this one's picture.
    #[test]
    fn a_new_custom_url_takes_the_cached_previews_with_it() {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 2, &["a", "b"]);
        let picture = std::sync::Arc::new(b"a's picture".to_vec());
        let reel = std::sync::Arc::new(b"a's reel".to_vec());
        state.media.bytes.put("ca", picture.clone());
        state.media.motion_bytes.put("ca", reel.clone());
        state.media.motion_bytes.refuse("cb");

        let mut renamed = row("a", None);
        renamed.code = Some("logo".into());
        let done = |id: &str, old: &str| EditDone::CustomUrl {
            id: id.into(),
            old: old.into(),
        };
        state.edit_done(done("a", "ca"), &[renamed]);
        assert_eq!(state.space.file("a").unwrap().code, "logo");
        assert!(
            state.media.bytes.get("ca").is_none(),
            "the old code is free"
        );
        assert!(state.media.motion_bytes.get("ca").is_none());
        assert_eq!(state.media.bytes.get("logo"), Some(picture));
        assert_eq!(state.media.motion_bytes.get("logo"), Some(reel));

        // b takes a's old code: nothing of a's is found under it, and b's own refusal
        // goes with b.
        let mut taken = row("b", None);
        taken.code = Some("ca".into());
        state.edit_done(done("b", "cb"), &[taken]);
        assert!(state.media.bytes.get("ca").is_none());
        assert!(!state.media.motion_bytes.is_refused("cb"));
        assert!(state.media.motion_bytes.is_refused("ca"));
    }

    /// `ShowAndActivate`: bringing the window back (the menu bar's "Show Modlight") asks
    /// for the folder list again, because folders are made and deleted in the web panel
    /// while the window sits hidden.
    #[test]
    fn showing_the_window_reads_the_folders_again() {
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut head = Vec::new();
                let mut buffer = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buffer[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&head)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                log.lock().unwrap().push(line);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
            }
        });
        let mut state = state_on(&host);
        listing(&mut state, 1, 30, 1, &["a"]);
        state.space.identity = format!("{host}\nqa-token-not-a-secret");
        let ctx = egui::Context::default();
        state.run(crate::commands::Command::ShowMainWindow, &ctx);
        let asked = || {
            seen.lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("GET /api/folders "))
        };
        let started = std::time::Instant::now();
        while !asked() && started.elapsed().as_secs() < 3 {
            for completion in state.rt.drain() {
                completion(&mut state, &ctx);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(asked(), "requests: {:?}", seen.lock().unwrap());
    }

    /// Cards that leave the grid without a new listing (pushed off the bottom of page 1
    /// by new uploads, moved out of the open folder) give their pictures back to the
    /// budget, as upstream's `Remove` and `Merge` do (`pictures.Forget`).
    #[test]
    fn cards_that_leave_the_grid_give_their_pictures_back() {
        let ctx = egui::Context::default();
        let picture = |state: &mut AppState, id: &str| {
            let image = egui::ColorImage::filled([4, 4], egui::Color32::RED);
            let texture = ctx.load_texture(id, image, egui::TextureOptions::LINEAR);
            state.media.thumbs.insert(id.to_string(), texture);
            state.media.budget.add(id.to_string(), 64);
        };

        // Page 1 of 30, full; one upload lands and pushes "f29" off the bottom.
        let mut state = offline_state();
        let ids: Vec<String> = (0..30).map(|i| format!("f{i}")).collect();
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        listing(&mut state, 1, 30, 30, &refs);
        for id in &ids {
            picture(&mut state, id);
        }
        let mut items = vec![row("new", None)];
        items.extend(ids.iter().map(|id| row(id, None)));
        state.merged(UploadPage {
            page: 1,
            per_page: 30,
            total: 31,
            items: Some(items),
            ..UploadPage::default()
        });
        assert!(state.space.file("f29").is_none(), "pushed off the page");
        assert!(!state.media.thumbs.contains_key("f29"));
        assert_eq!(state.media.budget.count(), 29);

        // A file moved out of the folder on screen.
        let mut state = offline_state();
        listing(&mut state, 1, 30, 2, &["stay", "go"]);
        state.space.current_folder = Some("f1".into());
        for entry in &mut state.space.files {
            entry.file.folder_id = Some("f1".into());
        }
        picture(&mut state, "stay");
        picture(&mut state, "go");
        state.edit_done(
            EditDone::Moved {
                ids: vec!["go".into()],
                target: None,
                made: None,
                from: Vec::new(),
            },
            &[row("go", None)],
        );
        assert!(state.space.file("go").is_none());
        assert!(!state.media.thumbs.contains_key("go"));
        assert!(state.media.thumbs.contains_key("stay"));
        assert_eq!(state.media.budget.count(), 1);
    }

    /// A selection, and a folder, come down as one ZIP each. The server is asked first.
    #[test]
    fn files_come_down_as_one_zip() {
        let (host, asked) =
            asked_server(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nzip");
        let mut state = state_on(&host);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        listing(&mut state, 1, 30, 3, &["a", "b", "c"]);

        // One file has its own download; two selected ones have the archive, a third one
        // outside the selection its own again.
        let zip_in = |state: &AppState, id: &str| {
            crate::myspace::menus::file(state, id)
                .into_iter()
                .find_map(|entry| match entry {
                    crate::menus::Entry::Item {
                        command: Some(Command::DownloadZip(what)),
                        ..
                    } => Some(what),
                    _ => None,
                })
        };
        assert_eq!(zip_in(&state, "a"), None);
        for entry in state.space.files.iter_mut().take(2) {
            entry.selected = true;
        }
        assert_eq!(zip_in(&state, "c"), None);
        let what = zip_in(&state, "a").expect("the archive of the selection");
        assert_eq!(what, ZipOf::Files(vec!["a".into(), "b".into()]));

        let ctx = egui::Context::default();
        state.run(Command::DownloadZip(what), &ctx);
        settle(&mut state, |s| {
            s.toasts.iter().any(|t| t.icon == icons::CIRCLE_CHECK)
        });
        assert!(state.toasts.iter().all(|t| !t.failed));
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "HEAD /api/uploads/zip?ids=a,b HTTP/1.1",
                "GET /api/uploads/zip?ids=a,b HTTP/1.1"
            ]
        );
        let saved: Vec<_> = std::fs::read_dir(profile.path().join("Downloads"))
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        assert_eq!(saved.len(), 1);
        assert_eq!(std::fs::read(&saved[0]).unwrap(), b"zip");
        let name = saved[0].file_name().unwrap().to_string_lossy().to_string();
        assert!(
            name.starts_with("modlight-20") && name.ends_with(".zip"),
            "{name}"
        );

        // A folder, under its name.
        state.space.apply_folders(FolderList {
            folders: Some(vec![Folder {
                id: Some("f1".into()),
                name: Some("Zrzuty / lato".into()),
                file_count: 2,
                ..Folder::default()
            }]),
            ..FolderList::default()
        });
        let folder = state.space.find("f1").unwrap().clone();
        let entries = crate::myspace::menus::folder(&state, &folder);
        let what = ZipOf::Folder(folder.id.clone());
        assert!(entries.iter().any(|entry| matches!(entry,
            crate::menus::Entry::Item { command: Some(Command::DownloadZip(zip)), .. } if *zip == what)));
        state.toasts.clear();
        state.run(Command::DownloadZip(what), &ctx);
        settle(&mut state, |s| {
            s.toasts.iter().any(|t| t.icon == icons::CIRCLE_CHECK)
        });
        let name = "Zrzuty _ lato.zip";
        assert!(profile.path().join("Downloads").join(name).exists());
        assert_eq!(
            asked.lock().unwrap().last().unwrap(),
            "GET /api/uploads/zip?folder=f1 HTTP/1.1"
        );
    }

    /// The menu of the empty part is about what is open: a folder, the files in none, and
    /// at the top the whole library. There was no way to these from the app.
    #[test]
    fn what_is_open_comes_down_as_one_zip() {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 1, &["a"]);
        state.space.unfiled = Some(modlight_core::library::CloudFolder::unfiled("root", 1, 100));
        let zip = |entries: Vec<crate::menus::Entry>| {
            entries.into_iter().find_map(|entry| match entry {
                crate::menus::Entry::Item {
                    command: Some(Command::DownloadZip(what)),
                    ..
                } => Some(what),
                _ => None,
            })
        };
        let open = |state: &AppState| zip(crate::myspace::menus::background(state));
        assert_eq!(open(&state), Some(ZipOf::Library));
        let shelf = state.space.unfiled.clone().unwrap();
        let loose = ZipOf::Folder("root".into());
        assert_eq!(
            zip(crate::myspace::menus::folder(&state, &shelf)),
            Some(loose.clone())
        );
        state.space.current_folder = Some("root".into());
        assert_eq!(open(&state), Some(loose));
        state.space.current_folder = None;
        // Of the pictures alone, or of the trash, there is none.
        state.space.current_kind = Some("image");
        assert_eq!(open(&state), None);
        state.space.current_kind = None;
        state.space.trashed = true;
        assert_eq!(open(&state), None);

        let credential = Credential::new("https://files.example.com", "none");
        assert_eq!(
            ZipOf::Library.link(&credential),
            "https://files.example.com/api/uploads/zip"
        );
    }

    /// A server from before the archives says 404: that is told before anybody is asked
    /// where to save.
    #[test]
    fn a_server_without_archives_never_asks_where_to_save() {
        let (host, asked) = asked_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        let mut state = state_on(&host);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        state.download_zip(ZipOf::Files(vec!["a".into(), "b".into()]));
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        let said = state.toasts.iter().find(|t| t.failed).expect("the refusal");
        assert_eq!(said.title, t(port::MySpaceZipNone));
        assert_eq!(said.detail, t(port::MySpaceZipNoneDetail));
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(!profile.path().join("Downloads").exists());
    }

    /// The conversion the server would make is then saved under the stem and the new
    /// extension, and said so.
    #[test]
    fn an_accepted_conversion_is_saved() {
        let host =
            server(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nconverted");
        let mut state = state_on(&host);
        let profile = tempfile::tempdir().unwrap();
        state.env.profile = profile.path().to_path_buf();
        listing(&mut state, 1, 30, 1, &["a"]);

        state.download("a", Some("jpg".into()));
        let saved = format(t(s::MySpace_DownloadSaved), &[Arg::from("a.jpg")]);
        settle(&mut state, |s| s.toasts.iter().any(|t| t.title == saved));
        assert!(state.toasts.iter().all(|t| !t.failed));
        assert_eq!(
            std::fs::read(profile.path().join("Downloads").join("a.jpg")).unwrap(),
            b"converted"
        );
    }

    // ------------------------------------------------------------------ hunt

    /// A small library on 127.0.0.1 that answers as the server does: offset paging, an
    /// empty page past the end, `permanent` for live files too.
    #[derive(Default)]
    pub(crate) struct Shelf {
        /// Newest first: the id, the folder, whether it is in the trash.
        files: Vec<(String, Option<String>, bool)>,
        folders: Vec<String>,
        /// What the folders that are not at the top lie in.
        parents: std::collections::HashMap<String, String>,
        /// Every request: method, path and body.
        pub(crate) asked: Vec<String>,
        /// Requests that start like this are answered a third of a second late.
        pub(crate) slow: Option<&'static str>,
        /// The files that are the same, by their checksum.
        same: Vec<(&'static str, Vec<&'static str>)>,
        /// Requests that start like this are refused, after so many that were not.
        down: Option<(&'static str, usize)>,
        /// Those are carried out, and the answer is an error all the same.
        lost: Option<&'static str>,
    }

    impl Shelf {
        pub(crate) fn new(files: &[(&str, Option<&str>, bool)], folders: &[&str]) -> Shelf {
            Shelf {
                files: files
                    .iter()
                    .map(|(id, folder, gone)| (id.to_string(), folder.map(str::to_string), *gone))
                    .collect(),
                folders: folders.iter().map(|f| f.to_string()).collect(),
                ..Shelf::default()
            }
        }

        fn row(&self, id: &str) -> serde_json::Value {
            let (id, folder, gone) = self.files.iter().find(|f| f.0 == id).unwrap();
            let url = (!gone).then(|| format!("http://127.0.0.1:1/alex/c{id}.png"));
            serde_json::json!({
                "id": id, "code": format!("c{id}"), "filename": format!("{id}.png"),
                "ext": "png", "kind": "image", "size": 100, "folderId": folder, "url": url,
            })
        }

        fn answer(&mut self, method: &str, path: &str, body: &str) -> serde_json::Value {
            use serde_json::{Value, json};
            self.asked.push(format!("{method} {path} {body}"));
            let url = url::Url::parse(&format!("http://h{path}")).unwrap();
            let get = |name: &str| {
                let mut pairs = url.query_pairs();
                pairs.find(|(n, _)| n == name).map(|(_, v)| v.into_owned())
            };
            let body: Value = serde_json::from_str(body).unwrap_or_default();
            let ids: Vec<String> = serde_json::from_value(body["ids"].clone()).unwrap_or_default();
            if let Some((what, left)) = &mut self.down
                && format!("{method} {path}").starts_with(*what)
            {
                if *left == 0 {
                    return json!({"down": true});
                }
                *left -= 1;
            }
            match (method, url.path()) {
                ("GET", "/api/uploads") => {
                    let number = |name| get(name).unwrap().parse::<usize>().unwrap();
                    let (page, per_page) = (number("page"), number("perPage"));
                    let folder = get("folderId");
                    let known = |f: &String| f == "root" || self.folders.contains(f);
                    if !folder.as_ref().is_none_or(known) {
                        return json!({"error": "Folder not found."});
                    }
                    let all: Vec<String> = self
                        .files
                        .iter()
                        .filter(|f| f.2 == get("trashed").is_some())
                        .filter(|f| match folder.as_deref() {
                            None => true,
                            Some("root") => f.1.is_none(),
                            some => f.1.as_deref() == some,
                        })
                        .filter(|f| {
                            let name = format!("{}.png", f.0);
                            get("search").is_none_or(|s| crate::myspace::search::matches(&name, &s))
                        })
                        .map(|f| f.0.clone())
                        .collect();
                    let mut all = all;
                    if get("sort").as_deref() == Some("name") {
                        all.sort();
                    }
                    let items = all.iter().skip((page - 1) * per_page).take(per_page);
                    let items: Vec<Value> = items.map(|id| self.row(id)).collect();
                    json!({"page": page, "perPage": per_page, "total": all.len(), "items": items})
                }
                ("PATCH", "/api/uploads") => {
                    let folder = body["folderId"].as_str().map(str::to_string);
                    if folder.is_some_and(|folder| !self.folders.contains(&folder)) {
                        return json!({"error": "Folder not found."});
                    }
                    for file in self.files.iter_mut().filter(|f| ids.contains(&f.0)) {
                        if let Some(folder) = body.get("folderId") {
                            file.1 = folder.as_str().map(str::to_string);
                        }
                    }
                    let there = self.files.iter().filter(|f| ids.contains(&f.0));
                    let items: Vec<Value> = there.map(|f| self.row(&f.0)).collect();
                    json!({"requested": ids.len(), "affected": items.len(), "items": items})
                }
                ("DELETE", "/api/uploads") => {
                    let mode = body["mode"].as_str().unwrap().to_string();
                    let hit = |f: &(String, Option<String>, bool)| {
                        ids.contains(&f.0)
                            && match mode.as_str() {
                                "trash" => !f.2,
                                "restore" => f.2,
                                _ => true,
                            }
                    };
                    let affected = self.files.iter().filter(|f| hit(f)).count();
                    if mode == "permanent" {
                        self.files.retain(|f| !hit(f));
                    } else {
                        for file in &mut self.files {
                            if hit(file) {
                                file.2 = mode == "trash";
                            }
                        }
                    }
                    json!({"mode": mode, "requested": ids.len(), "affected": affected})
                }
                ("GET", "/api/duplicates") => {
                    let live = |id: &&&str| self.files.iter().any(|f| f.0 == **id && !f.2);
                    let mut groups = Vec::new();
                    for (checksum, ids) in &self.same {
                        let files = ids.iter().filter(live).map(
                            |id| json!({"id": id, "filename": format!("{id}.png"), "size": 100}),
                        );
                        let files: Vec<Value> = files.collect();
                        if files.len() > 1 {
                            groups.push(json!({"checksum": checksum, "copies": files.len(),
                                "size": 100, "files": files}));
                        }
                    }
                    json!({"totalGroups": groups.len(), "groups": groups})
                }
                ("POST", "/api/folders") => {
                    let name = body["name"].as_str().unwrap().to_string();
                    self.folders.push(name.clone());
                    json!({"folder": {"id": name, "name": name, "slug": name}})
                }
                ("PATCH", "/api/folders") => {
                    let id = body["id"].as_str().unwrap().to_string();
                    if body.get("parentId").is_some() {
                        self.parents.remove(&id);
                        if let Some(parent) = body["parentId"].as_str() {
                            self.parents.insert(id.clone(), parent.to_string());
                        }
                    }
                    json!({"folder": {"id": id, "name": id, "slug": id}})
                }
                ("DELETE", "/api/folders") => {
                    let id = body["id"].as_str().unwrap().to_string();
                    let trash = body["withContents"] == Value::Bool(true);
                    let mut trashed = 0;
                    for file in self.files.iter_mut().filter(|f| f.1.as_ref() == Some(&id)) {
                        file.1 = None;
                        file.2 |= trash;
                        trashed += i64::from(trash);
                    }
                    self.folders.retain(|f| *f != id);
                    json!({"folders": 1, "trashed": trashed})
                }
                ("GET", "/api/folders") => {
                    let count = |folder: Option<&str>| {
                        let live = self.files.iter().filter(|f| !f.2);
                        live.filter(|f| f.1.as_deref() == folder).count()
                    };
                    let loose = count(None);
                    let folders: Vec<Value> = self
                        .folders
                        .iter()
                        .map(|f| {
                            let files = count(Some(f.as_str()));
                            json!({"id": f, "name": f, "slug": f, "fileCount": files,
                                   "size": files * 100, "parentId": self.parents.get(f)})
                        })
                        .collect();
                    json!({"rootValue": "root", "folders": folders,
                           "unfiled": {"fileCount": loose, "size": loose * 100}})
                }
                // Files in the trash count until they are deleted for good.
                ("GET", "/api/me") => json!({"tag": "alex", "name": "Alex",
                    "quota": {"used": self.files.len() * 100, "max": 1000, "unlimited": false}}),
                _ => Value::Null,
            }
        }

        /// Serve it; the state is signed in to it.
        pub(crate) fn serve(self) -> (AppState, Arc<Mutex<Shelf>>) {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let host = format!("http://{}", listener.local_addr().unwrap());
            let shelf = Arc::new(Mutex::new(self));
            let served = shelf.clone();
            let one = move |mut stream: std::net::TcpStream, served: &Mutex<Shelf>| {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                let (head, body) = loop {
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head.lines().find_map(|l| {
                            let (name, value) = l.split_once(':')?;
                            let is = name.eq_ignore_ascii_case("content-length");
                            is.then(|| value.trim().parse::<usize>().unwrap())
                        });
                        if body.len() >= length.unwrap_or(0) {
                            break (head.to_string(), body.to_string());
                        }
                    }
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break (text, String::new()),
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                };
                let mut words = head.split_whitespace();
                let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
                let answer = served.lock().unwrap().answer(method, path, &body);
                let slow = served.lock().unwrap().slow;
                let lost = served.lock().unwrap().lost;
                if slow.is_some_and(|slow| format!("{method} {path}").starts_with(slow)) {
                    std::thread::sleep(std::time::Duration::from_millis(333));
                }
                let lost = lost.is_some_and(|lost| format!("{method} {path}").starts_with(lost));
                let status = match (answer.get("error"), answer.get("down")) {
                    (Some(_), _) => "404 Not Found",
                    (_, Some(_)) => "503 Service Unavailable",
                    _ if lost => "502 Bad Gateway",
                    _ => "200 OK",
                };
                let answer = answer.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            };
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let served = served.clone();
                    std::thread::spawn(move || one(stream, &served));
                }
            });
            (state_on(&host), shelf)
        }
    }

    /// A folder stayed where it was made: the server could move one, and nothing asked it to.
    #[test]
    fn a_folder_moves_into_another_one_and_up_again() {
        let files = [("a", Some("Logos"), false)];
        let (mut state, shelf) = Shelf::new(&files, &["Design", "Logos"]).serve();
        open_library(&mut state, 30);
        settle(&mut state, |s| s.space.folders.len() == 2);
        let parent = |state: &AppState| state.space.find("Logos").unwrap().parent_id.clone();
        let said = |state: &AppState| state.toasts.first().map(|t| t.title.clone());
        for (to, place) in [(Some("Design"), "Design"), (None, t(port::MySpaceTopLevel))] {
            let to = to.map(str::to_string);
            state.move_folder("Logos", to.clone(), false);
            settle(&mut state, |s| parent(s) == to);
            assert_eq!(parent(&state), to);
            let what = [Arg::from("Logos"), Arg::from(place)];
            assert_eq!(
                said(&state),
                Some(format(t(port::MySpaceFolderMoved), &what))
            );
        }

        // Let go over the wrong one: the notice has a way back, once.
        let undo = state.toasts[0].undo.clone();
        let back = Command::UndoMoveFolder("Logos".into(), Some("Design".into()));
        assert_eq!(undo, Some(back.clone()));
        state.run(back.clone(), &egui::Context::default());
        settle(&mut state, |s| parent(s).is_some());
        assert_eq!(parent(&state).as_deref(), Some("Design"));
        let what = [Arg::from("Logos")];
        assert_eq!(
            said(&state),
            Some(format(t(port::MySpaceFolderBack), &what))
        );
        assert!(state.toasts.iter().all(|t| t.undo.as_ref() != Some(&back)));

        // Where it is already there is nothing to ask for.
        shelf.lock().unwrap().asked.clear();
        state.move_folder("Logos", Some("Design".into()), false);
        assert!(shelf.lock().unwrap().asked.is_empty());
    }

    /// Files let go over the wrong folder had to be looked for there and carried back, each
    /// to where it was.
    #[test]
    fn moved_files_go_back_each_to_its_folder() {
        let files = [
            ("a", Some("one"), false),
            ("b", None, false),
            ("c", Some("one"), false),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one", "two"]).serve();
        open_library(&mut state, 30);
        settle(&mut state, |s| s.space.folders.len() == 2);
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| shown(s) == ["a", "c"]);
        state.move_files(&["a".into()], Some("two".into()));
        settle(&mut state, |s| shown(s) == ["c"]);
        let ctx = egui::Context::default();
        state.my_space_key(&ctx, egui::Key::Z, egui::Modifiers::COMMAND);
        let back = vec![(Some("one".to_string()), vec!["a".to_string()])];
        assert_eq!(state.pending, [Command::UndoMove(back)]);
        for command in std::mem::take(&mut state.pending) {
            state.run(command, &ctx);
        }
        settle(&mut state, |s| shown(s).len() == 2);
        assert_eq!(shown(&state), ["a", "c"]);
        let count = |state: &AppState, id: &str| state.space.find(id).unwrap().file_count;
        settle(&mut state, |s| count(s, "one") == 2);
        assert_eq!((count(&state, "one"), count(&state, "two")), (2, 0));

        // Out of several folders at once.
        state.space_navigate_to(None);
        settle(&mut state, |s| shown(s).len() == 3);
        let all = ["a", "b", "c"].map(String::from);
        state.move_files(&all, Some("two".into()));
        let places = |shelf: &Mutex<Shelf>| -> Vec<Option<String>> {
            let shelf = shelf.lock().unwrap();
            shelf.files.iter().map(|f| f.1.clone()).collect()
        };
        settle(&mut state, |s| s.toasts[0].undo.is_some());
        assert_eq!(places(&shelf), vec![Some("two".to_string()); 3]);
        let undo = state.toasts[0].undo.clone().unwrap();
        state.run(undo, &ctx);
        let said = format(t(port::MySpaceMovedBack), &[Arg::from(3usize)]);
        settle(&mut state, |s| s.toasts[0].title == said);
        assert_eq!(state.toasts[0].title, said);
        assert!(state.toasts.iter().all(|t| t.undo.is_none()));
        let one = Some("one".to_string());
        assert_eq!(places(&shelf), [one.clone(), None, one]);
    }

    /// The server did not answer for a moment, and the notice with the way back was gone. Where
    /// the files had been was known nowhere else.
    #[test]
    fn an_undo_that_failed_can_be_tried_again() {
        let files = [
            ("a", Some("one"), false),
            ("b", Some("two"), false),
            ("c", None, false),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one", "two", "three"]).serve();
        open_library(&mut state, 30);
        let undo = |state: &mut AppState| {
            state.toasts.retain(|t| !t.failed);
            let ctx = egui::Context::default();
            state.my_space_key(&ctx, egui::Key::Z, egui::Modifiers::COMMAND);
            for command in std::mem::take(&mut state.pending) {
                state.run(command, &ctx);
            }
        };
        let offered = |s: &AppState| s.toasts.iter().any(|t| t.undo.is_some());
        let failed = |s: &AppState| s.toasts.iter().any(|t| t.failed);
        let places = || -> Vec<Option<String>> {
            let shelf = shelf.lock().unwrap();
            shelf.files.iter().map(|f| f.1.clone()).collect()
        };
        let all = |a: Option<&str>, b: Option<&str>, c: Option<&str>| {
            [a, b, c].map(|place| place.map(str::to_string)).to_vec()
        };

        let three = Some("three");
        state.move_files(&["a", "b", "c"].map(String::from), three.map(String::from));
        settle(&mut state, offered);
        assert_eq!(places(), all(three, three, three));
        shelf.lock().unwrap().down = Some(("PATCH", 1));
        undo(&mut state);
        settle(&mut state, failed);
        assert_eq!(places(), all(Some("one"), three, three));
        shelf.lock().unwrap().down = None;
        undo(&mut state);
        settle(&mut state, |s| {
            places()[2].is_none() && !s.toasts.is_empty()
        });
        assert_eq!(places(), all(Some("one"), Some("two"), None));
        assert!(!offered(&state));

        state.remove_files(vec!["a".into()], "trash");
        settle(&mut state, offered);
        shelf.lock().unwrap().down = Some(("DELETE", 0));
        undo(&mut state);
        settle(&mut state, failed);
        assert!(shelf.lock().unwrap().files[0].2);
        shelf.lock().unwrap().down = None;
        undo(&mut state);
        settle(&mut state, |_| !shelf.lock().unwrap().files[0].2);
        assert!(!shelf.lock().unwrap().files[0].2);

        settle(&mut state, |s| s.space.find("one").is_some());
        state.move_folder("one", Some("two".into()), false);
        settle(&mut state, offered);
        let parent = |s: &AppState| s.space.find("one").unwrap().parent_id.clone();
        settle(&mut state, |s| parent(s).is_some());
        shelf.lock().unwrap().down = Some(("PATCH", 0));
        undo(&mut state);
        settle(&mut state, failed);
        shelf.lock().unwrap().down = None;
        undo(&mut state);
        settle(&mut state, |s| parent(s).is_none());
        assert_eq!(parent(&state), None);
    }

    /// A folder deleted since: the files of the others stayed where they were let go, too.
    #[test]
    fn files_go_back_though_the_folder_of_one_is_gone() {
        let files = [("a", Some("one"), false), ("b", Some("two"), false)];
        let (mut state, shelf) = Shelf::new(&files, &["one", "two", "three"]).serve();
        open_library(&mut state, 30);
        state.move_files(&["a", "b"].map(String::from), Some("three".into()));
        settle(&mut state, |s| s.toasts.iter().any(|t| t.undo.is_some()));
        shelf.lock().unwrap().folders.remove(0);
        let back = state.toasts[0].undo.clone().unwrap();
        state.run(back, &egui::Context::default());
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        let places = shelf.lock().unwrap().files.clone();
        let places: Vec<_> = places.iter().map(|f| f.1.as_deref()).collect();
        assert_eq!(places, [Some("three"), Some("two")]);
        let said = format(t(port::MySpaceMovedBack), &[Arg::from(1usize)]);
        assert!(state.toasts.iter().any(|t| t.title == said));
    }

    /// The server's words are English.
    #[test]
    fn a_folder_that_cannot_move_says_why() {
        let answer =
            br#"{"message":"Folders can be nested at most 8 levels deep","reason":"too-deep"}"#;
        let head = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            answer.len()
        );
        let mut state = state_on(&server([head.as_bytes(), answer].concat().leak()));
        let folder = |id: &str| {
            modlight_core::library::CloudFolder::new(&modlight_api::Folder {
                id: Some(id.into()),
                ..Default::default()
            })
        };
        state.space.folders = vec![folder("one"), folder("two")];
        state.move_folder("one", Some("two".into()), false);
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        let toast = state.toasts.iter().find(|t| t.failed).unwrap();
        assert_eq!(toast.title, t(port::MySpaceFolderNotMoved));
        let limit = format(t(port::MySpaceFolderTooDeep), &[Arg::from(8usize)]);
        assert_eq!(toast.detail, limit);
    }

    fn shown(state: &AppState) -> Vec<&str> {
        let files = state.space.files.iter();
        files.map(|f| f.file.id.as_str()).collect()
    }

    /// Open the library as the app does, at `per_page` files a page.
    fn open_library(state: &mut AppState, per_page: i64) {
        state.space.restored_page_size = true;
        state.space.restored_last_folder = true;
        state.space.page_size = per_page;
        state.space_reload();
        settle(state, |s| {
            s.space.loaded_once && !s.space.folders.is_empty()
        });
        assert!(state.space.loaded_once && !state.space.has_error);
    }

    /// A file was called for good what it was called when it was sent.
    #[test]
    fn a_file_gets_another_name() {
        let body = r#"{"requested":1,"affected":1,"items":[{"id":"a","code":"ca","filename":"Żaglówka.png","ext":"png","kind":"image","size":100}]}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
        let mut state = state_on(&host);
        listing(&mut state, 1, 30, 1, &["a"]);
        state.ask_rename_file("a");
        let prompt = state.windows.prompt.as_ref().unwrap();
        assert_eq!(
            (prompt.value.as_str(), prompt.suffix.as_str()),
            ("a", ".png")
        );
        state.prompt_finished(PromptOutcome::Confirmed("Żaglówka".into()));
        settle(&mut state, |s| !s.toasts.is_empty());
        assert_eq!(state.space.file("a").unwrap().name, "Żaglówka.png");
        assert_eq!(
            state.toasts[0].title,
            format(t(port::RenameFileToast), &[Arg::from("Żaglówka.png")])
        );
    }

    /// The server's own words are English, and one older than the app answers with a list of
    /// what else it can change.
    #[test]
    fn a_name_that_is_refused_says_why() {
        for (reason, why) in [
            (r#","reason":"invalid-name""#, port::RenameFileCharacters),
            (r#","reason":"name-too-long""#, port::RenameFileTooLong),
            ("", port::RenameFileNotSupported),
        ] {
            let body = format!(r#"{{"message":"Nothing to change: send `folderId`."{reason}}}"#);
            let reply = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
            let mut state = state_on(&host);
            listing(&mut state, 1, 30, 1, &["a"]);
            state.ask_rename_file("a");
            state.prompt_finished(PromptOutcome::Confirmed("b".into()));
            settle(&mut state, |s| !s.toasts.is_empty());
            assert_eq!(state.toasts[0].title, t(port::RenameFileFailed));
            assert_eq!(state.toasts[0].detail, t(why));
            assert_eq!(state.space.file("a").unwrap().name, "a.png");
        }
    }

    #[test]
    fn a_name_ends_where_the_extension_begins() {
        for (name, stem, extension) in [
            ("a.b.png", "a.b", ".png"),
            ("IMG_1.JPG", "IMG_1", ".JPG"),
            ("backup.tar.gz", "backup", ".tar.gz"),
            ("żółty.tar.gz", "żółty", ".tar.gz"),
            ("ół.gz", "ół", ".gz"),
            ("Makefile", "Makefile", ""),
            (".env", ".env", ""),
            (".tar.gz", ".tar.gz", ""),
            ("raport v1. wersja", "raport v1. wersja", ""),
            ("koniec.", "koniec.", ""),
            ("", "", ""),
        ] {
            assert_eq!(split_name(name), (stem, extension), "{name}");
        }
    }

    /// Links to the OLD address stop working; the notice named the new one, the only one
    /// that works from now on.
    #[test]
    fn a_new_address_names_the_one_that_stops_working() {
        let body = r#"{"requested":1,"affected":1,"items":[{"id":"a","code":"wakacje","filename":"a.png","ext":"png","kind":"image","size":100}]}"#;
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let host = server(Box::leak(reply.into_bytes().into_boxed_slice()));
        let mut state = state_on(&host);
        listing(&mut state, 1, 30, 1, &["a"]);
        state.ask_custom_url("a");
        state.prompt_finished(PromptOutcome::Confirmed("wakacje".into()));
        settle(&mut state, |s| !s.toasts.is_empty());
        assert_eq!(state.space.file("a").unwrap().code, "wakacje");
        assert_eq!(
            state.toasts[0].title,
            format(t(s::MySpace_CustomUrlToast), &[Arg::from("ca")])
        );
    }

    /// Cleaning up page by page: what moved up from the next page when files of this one
    /// were trashed has to be seen on one of the two pages.
    #[test]
    fn no_file_is_skipped_on_the_way_to_the_next_page() {
        let ids: Vec<String> = (0..70).map(|i| format!("f{i:02}")).collect();
        let files: Vec<(&str, Option<&str>, bool)> =
            ids.iter().map(|id| (id.as_str(), None, false)).collect();
        let (mut state, _) = Shelf::new(&files, &["folder"]).serve();
        open_library(&mut state, 30);
        assert_eq!(shown(&state).len(), 30);

        // Ten files of page 1 go to the trash...
        state.remove_files(ids[..10].to_vec(), "trash");
        settle(&mut state, |s| s.space.total == 60);
        settle(&mut state, |s| s.space.files.len() == 30);
        let mut seen: Vec<String> = shown(&state).iter().map(|id| id.to_string()).collect();
        // ...and the person goes on to page 2.
        state.space_go_to_page(2);
        settle(&mut state, |s| s.space.loaded_once);
        seen.extend(shown(&state).iter().map(|id| id.to_string()));
        let missed: Vec<&String> = ids[10..60].iter().filter(|id| !seen.contains(id)).collect();
        assert!(missed.is_empty(), "never shown: {missed:?}");
    }

    /// "Empty trash" deletes what it counted, and deleting for good reaches files outside
    /// the trash too: one put back since (here while it was counting, or in the panel while
    /// the question was up) must stay.
    #[test]
    fn a_file_put_back_before_the_answer_is_not_deleted_for_good() {
        let (mut state, shelf) =
            Shelf::new(&[("keep", None, true), ("gone", None, true)], &["folder"]).serve();
        open_library(&mut state, 30);
        state.empty_trash();
        settle(&mut state, |s| s.windows.confirm.is_some());
        shelf.lock().unwrap().files[0].2 = false;
        state.confirm_finished(ConfirmOutcome::Yes);
        settle(&mut state, |s| !s.emptying_trash);
        let left = shelf.lock().unwrap().files.clone();
        assert_eq!(left, [("keep".to_string(), None, false)]);
    }

    /// Trashing files and going on to another page before the server has answered: the
    /// folder's count has to follow all the same.
    #[test]
    fn folder_counts_follow_files_that_left_the_grid_meanwhile() {
        let (mut state, _) = Shelf::new(
            &[
                ("a", Some("one"), false),
                ("b", Some("one"), false),
                ("c", None, false),
            ],
            &["one", "two"],
        )
        .serve();
        open_library(&mut state, 30);
        assert_eq!(state.space.find("one").unwrap().file_count, 2);

        state.remove_files(vec!["a".into()], "trash");
        state.space_navigate_to(Some("two".into()));
        settle(&mut state, |s| s.space.loaded_once && !s.toasts.is_empty());
        settle(&mut state, |s| s.space.find("one").unwrap().file_count == 1);
        assert_eq!(state.space.find("one").unwrap().file_count, 1);
    }

    /// What is deleted for good gives its room back, and the account strip says so, also
    /// when it was read a moment ago (the file went to the trash first).
    #[test]
    fn the_storage_figure_follows_a_deletion_for_good() {
        let (mut state, _) =
            Shelf::new(&[("a", None, false), ("b", None, false)], &["one"]).serve();
        open_library(&mut state, 30);
        state.remove_files(vec!["a".into()], "trash");
        settle(&mut state, |s| {
            s.strip.has_storage && s.strip.in_flight.is_none()
        });
        assert_eq!(
            state.strip.storage_percent, 20.0,
            "the trash still takes its room"
        );

        state.empty_trash();
        settle(&mut state, |s| s.windows.confirm.is_some());
        state.confirm_finished(ConfirmOutcome::Yes);
        settle(&mut state, |s| !s.emptying_trash);
        settle(&mut state, |s| s.strip.storage_percent == 10.0);
        assert_eq!(state.strip.storage_percent, 10.0, "half of it is gone");
    }

    /// A folder deleted with what is in it, while "All files" is shown: its files are in
    /// the trash and leave the grid.
    #[test]
    fn files_of_a_folder_deleted_with_its_contents_leave_the_grid() {
        let (mut state, _) = Shelf::new(
            &[("a", Some("one"), false), ("b", None, false)],
            &["one", "two"],
        )
        .serve();
        open_library(&mut state, 30);
        assert_eq!(shown(&state), ["a", "b"]);
        state.ask_delete_folder("one");
        state.folder_delete_finished(FolderDeleteChoice::WithContents);
        settle(&mut state, |s| s.space.find("one").is_none());
        settle(&mut state, |s| shown(s) == ["b"]);
        assert_eq!(shown(&state), ["b"]);
    }

    /// Files were deleted elsewhere and the page asked for does not exist any more: the
    /// last one that does is shown, not "Nothing here yet" over a library with files.
    #[test]
    fn a_page_past_the_end_shows_the_last_one_there_is() {
        let ids: Vec<String> = (0..70).map(|i| format!("f{i:02}")).collect();
        let files: Vec<(&str, Option<&str>, bool)> =
            ids.iter().map(|id| (id.as_str(), None, false)).collect();
        let (mut state, shelf) = Shelf::new(&files, &["folder"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().files.truncate(40);
        state.space_go_to_page(3);
        settle(&mut state, |s| s.space.loaded_once);
        settle(&mut state, |s| !s.space.files.is_empty());
        assert_eq!((state.space.page, state.space.files.len()), (2, 10));
    }

    /// A folder made, and another one opened before the server has answered: the new one
    /// is on the shelf all the same.
    #[test]
    fn a_new_folder_shows_when_another_was_opened_meanwhile() {
        let (mut state, shelf) = Shelf::new(&[("a", None, false)], &["one", "two"]).serve();
        open_library(&mut state, 30);
        state.create_folder("new".into(), None, None);
        let made = |shelf: &Shelf| shelf.folders.iter().any(|f| f == "new");
        while !made(&shelf.lock().unwrap()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        state.space_navigate_to(Some("two".into()));
        settle(&mut state, |s| s.space.loaded_once && !s.toasts.is_empty());
        settle(&mut state, |s| s.space.find("new").is_some());
        assert!(
            state.space.find("new").is_some(),
            "{:?}",
            state.toasts[0].title
        );
    }

    /// A folder deleted on another computer, opened here: its tile goes and all files are
    /// shown, instead of "Could not reach" the server that just answered.
    #[test]
    fn opening_a_folder_deleted_elsewhere_leads_back_to_all_files() {
        let (mut state, shelf) = Shelf::new(&[("a", None, false)], &["one", "two"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().folders.retain(|f| f != "one");
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| s.space.loaded_once);
        settle(&mut state, |s| !s.space.has_error && s.space.loaded_once);
        assert_eq!(state.space.error_text, "");
        assert_eq!(state.space.current_folder, None);
        assert_eq!(shown(&state), ["a"]);
        assert!(state.space.find("one").is_none());
    }

    /// A file deleted for good elsewhere, still on the grid here: the server changes
    /// nothing, and the app does not say that it did.
    #[test]
    fn an_edit_that_reached_no_file_is_not_called_done() {
        let (mut state, shelf) =
            Shelf::new(&[("a", None, false), ("b", None, false)], &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().files.retain(|f| f.0 != "a");
        state.move_files(&["a".into()], Some("one".into()));
        settle(&mut state, |s| !s.toasts.is_empty());
        assert_eq!(state.toasts[0].title, t(s::MySpace_DeleteNothingHappened));
        assert_eq!(state.space.find("one").unwrap().file_count, 0);

        // One of two: the count is of what was changed.
        state.toasts.clear();
        state.set_published(&["a".into(), "b".into()], true);
        settle(&mut state, |s| !s.toasts.is_empty());
        let one = format(t(s::MySpace_PublishedToast), &[Arg::Int(1)]);
        assert_eq!(state.toasts[0].title, one);
    }

    /// "Move to new folder" with another folder opened before the server had made it: the
    /// files go there all the same.
    #[test]
    fn files_reach_the_new_folder_when_another_was_opened_meanwhile() {
        let (mut state, shelf) = Shelf::new(&[("a", None, false)], &["one", "two"]).serve();
        open_library(&mut state, 30);
        state.ask_move_to_new_folder(vec!["a".into()]);
        state.prompt_finished(PromptOutcome::Confirmed("new".into()));
        while !shelf.lock().unwrap().folders.contains(&"new".to_string()) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        state.space_navigate_to(Some("two".into()));
        let moved = |shelf: &Mutex<Shelf>| shelf.lock().unwrap().files[0].1.clone();
        settle(&mut state, |_| moved(&shelf).is_some());
        assert_eq!(moved(&shelf).as_deref(), Some("new"));
    }

    /// The notice names the folder that was just made, also when the folder list takes
    /// longer to come than the files take to move; its tile counts them once.
    #[test]
    fn moving_to_a_new_folder_names_it() {
        let (mut state, shelf) = Shelf::new(&[("a", None, false)], &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().slow = Some("GET /api/folders");
        state.ask_move_to_new_folder(vec!["a".into()]);
        state.prompt_finished(PromptOutcome::Confirmed("new".into()));
        settle(&mut state, |s| {
            s.toasts.len() == 2 && s.space.find("new").is_some()
        });
        let titles: Vec<&str> = state.toasts.iter().map(|t| t.title.as_str()).collect();
        assert!(titles.contains(&"Files moved: 1 - new"), "{titles:?}");
        assert_eq!(state.space.find("new").unwrap().file_count, 1);
    }

    /// The last file taken out of the folders: there was no "Outside any folder" shelf
    /// for it to be counted on, so now there is one.
    #[test]
    fn a_first_loose_file_brings_its_shelf() {
        let (mut state, _) = Shelf::new(&[("a", Some("one"), false)], &["one"]).serve();
        open_library(&mut state, 30);
        assert!(state.space.unfiled.is_none());
        state.move_files(&["a".into()], None);
        settle(&mut state, |s| s.space.unfiled.is_some());
        assert_eq!(state.space.unfiled.as_ref().map(|u| u.file_count), Some(1));
    }

    // ------------------------------------------------------------------ searching

    /// Type into the field and let the pause pass.
    fn search_for(state: &mut AppState, text: &str) {
        state.space.search.text = text.into();
        state.space_search();
        let ctx = egui::Context::default();
        settle(state, |s| !s.space.is_busy);
        for completion in state.rt.drain() {
            completion(state, &ctx);
        }
    }

    fn listings(shelf: &Mutex<Shelf>) -> Vec<String> {
        let shelf = shelf.lock().unwrap();
        let files = shelf.asked.iter().filter(|r| r.contains("/api/uploads?"));
        files.cloned().collect()
    }

    /// The one way to a file from last spring was page after page. A search goes through
    /// every folder, whichever is open, and leads back to that one.
    #[test]
    fn a_search_goes_through_every_folder_and_leads_back() {
        let files = [
            ("may-2", Some("one"), false),
            ("june", Some("one"), false),
            ("may-1", None, false),
            ("may-old", None, true),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one", "mayor", "two"]).serve();
        open_library(&mut state, 30);
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| shown(s) == ["may-2", "june"]);

        search_for(&mut state, "  MAY ");
        assert_eq!(shown(&state), ["may-2", "may-1"]);
        let last = listings(&shelf).pop().unwrap();
        assert!(
            last.contains("search=MAY") && !last.contains("folderId"),
            "{last}"
        );
        let folders: Vec<_> = state.space.visible_folders();
        assert_eq!(
            folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["mayor"]
        );
        assert!(!state.space.can_go_up() && !state.space.can_upload());
        assert!(state.space.crumbs().is_empty());

        // The same words again ask for nothing.
        let asked = listings(&shelf).len();
        state.space_search();
        assert!(!state.space.is_busy);
        assert_eq!(listings(&shelf).len(), asked);

        state.space_clear_search();
        settle(&mut state, |s| shown(s) == ["may-2", "june"]);
        assert_eq!(shown(&state), ["may-2", "june"]);
        assert_eq!(state.space.search.text, "");
        assert_eq!(state.space.current_folder.as_deref(), Some("one"));
    }

    /// The grid is not emptied at every pause in the typing: the last answer stands until
    /// the next one is there, and an answer that was overtaken is dropped.
    #[test]
    fn the_last_answer_stands_until_the_next_one_is_there() {
        let files = [
            ("may", None, false),
            ("june", None, false),
            ("july", None, false),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().slow = Some("GET /api/uploads?page=1&perPage=30&search=j&");
        state.space.search.text = "j".into();
        state.space_search();
        assert_eq!(shown(&state), ["may", "june", "july"]);
        assert!(state.space.is_busy);
        search_for(&mut state, "ju");
        assert_eq!(shown(&state), ["june", "july"]);
        search_for(&mut state, "jul");
        assert_eq!(shown(&state), ["july"]);
        std::thread::sleep(std::time::Duration::from_millis(400));
        settle(&mut state, |s| shown(s).len() > 1 || s.space.is_busy);
        assert_eq!(shown(&state), ["july"], "the answer to \"j\" came last");
    }

    /// A folder is opened to see what is in it: the search ends. It goes on in another
    /// view, and a click on the view it is in ends it too.
    #[test]
    fn a_folder_ends_the_search_and_a_view_keeps_it() {
        let files = [("may", Some("one"), false), ("june", Some("one"), false)];
        let (mut state, _shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        search_for(&mut state, "may");
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| shown(s).len() == 2);
        assert!(!state.space.search.is_on() && state.space.search.text.is_empty());

        search_for(&mut state, "may");
        assert!(state.space.is_view_current(&LIBRARY_VIEWS[0]));
        assert!(!state.space.is_folder_current("one"));
        state.space_select_view(1);
        settle(&mut state, |s| !s.space.is_busy);
        assert!(state.space.search.is_on());
        assert_eq!(state.space.current_kind, LIBRARY_VIEWS[1].kind);
        state.space_select_view(1);
        settle(&mut state, |s| !s.space.is_busy);
        assert!(!state.space.search.is_on());
        assert_eq!(shown(&state).len(), 2);
    }

    /// A file moved while it is among the results is still one of them.
    #[test]
    fn a_moved_file_stays_among_the_results() {
        let files = [("may-1", Some("one"), false), ("may-2", Some("one"), false)];
        let (mut state, _shelf) = Shelf::new(&files, &["one", "two"]).serve();
        open_library(&mut state, 30);
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| s.space.loaded_once);
        search_for(&mut state, "may");
        state.move_files(&["may-1".into()], Some("two".into()));
        settle(&mut state, |s| {
            s.space
                .file("may-1")
                .is_none_or(|f| f.folder_id.as_deref() == Some("two"))
        });
        assert_eq!(shown(&state), ["may-1", "may-2"]);
    }

    /// In another order a new file may land anywhere on the page, not on top of it.
    #[test]
    fn an_upload_lands_where_the_order_puts_it() {
        let files = [("c", None, false), ("a", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.space_sort_by(SortBy::Name);
        settle(&mut state, |s| shown(s) == ["a", "c"]);
        assert_eq!(shown(&state), ["a", "c"]);
        assert!(listings(&shelf).pop().unwrap().contains("&sort=name"));
        state.space.select_file("c");
        let new = ("b".to_string(), None, false);
        shelf.lock().unwrap().files.insert(0, new);
        state.note_upload_landed(None, 100);
        settle(&mut state, |s| shown(s).len() == 3);
        assert_eq!(shown(&state), ["a", "b", "c"]);
        assert_eq!(state.space.selected_ids(), ["c"]);
        assert_eq!(state.space.total, 3);
    }

    /// "Moved to the trash" comes with a way back; the files are where they were, on the
    /// grid too.
    #[test]
    fn what_went_to_the_trash_comes_back_from_its_notice() {
        let files = [
            ("a", None, false),
            ("b", Some("one"), false),
            ("c", None, false),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.remove_files(vec!["a".into(), "b".into()], "trash");
        settle(&mut state, |s| shown(s) == ["c"]);
        let notice = state.toasts[0].clone();
        let undo = Command::UndoTrash(vec!["a".into(), "b".into()]);
        assert_eq!(notice.undo.as_ref(), Some(&undo));
        assert!(notice.expires >= state.time + UNDO_TOAST_SECONDS);
        // Cmd+Z, as the button does.
        let ctx = egui::Context::default();
        state.my_space_key(&ctx, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(state.pending, [undo]);
        for command in std::mem::take(&mut state.pending) {
            state.run(command, &ctx);
        }
        settle(&mut state, |s| shown(s).len() == 3);
        assert_eq!(shown(&state), ["a", "b", "c"]);
        assert!(state.toasts.iter().all(|t| t.undo.is_none()));
        assert!(shelf.lock().unwrap().files.iter().all(|f| !f.2));
        let one = state.space.folders.iter().find(|f| f.id == "one");
        assert_eq!(one.map(|f| f.file_count), Some(1));
    }

    /// Refresh used to empty the grid and lead back to the first page.
    #[test]
    fn refresh_keeps_the_page_and_the_selection() {
        let files = [
            ("a", None, false),
            ("b", None, false),
            ("c", None, false),
            ("d", None, false),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 2);
        state.space.page_size = 2;
        state.space_go_to_page(2);
        settle(&mut state, |s| shown(s) == ["c", "d"]);
        state.space.select_file("d");
        state.space.page_size = 2;
        shelf.lock().unwrap().files.remove(0);
        let ctx = egui::Context::default();
        state.run(Command::Reload, &ctx);
        assert_eq!(shown(&state), ["c", "d"], "nothing is emptied meanwhile");
        assert!(state.space.refreshing.is_some());
        settle(&mut state, |s| shown(s) == ["d"]);
        assert_eq!(shown(&state), ["d"]);
        assert_eq!((state.space.page, state.space.total), (2, 3));
        assert_eq!(state.space.selected_ids(), ["d"]);
        assert!(state.space.refreshing.is_none());
    }

    /// Coming back to the window brings what another computer sent and what the web panel
    /// deleted meanwhile, but does not ask at every switch between two windows.
    #[test]
    fn looking_at_the_window_again_brings_the_files_up_to_date() {
        let files = [("a", None, false), ("b", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        let new = ("new".to_string(), None, false);
        shelf.lock().unwrap().files = vec![new, ("b".to_string(), None, false)];
        let asked = listings(&shelf).len();
        state.time = LOOK_AGAIN_SECONDS - 1.0;
        state.space_look_again(true);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(listings(&shelf).len(), asked);
        state.time = LOOK_AGAIN_SECONDS + 1.0;
        state.space_look_again(false);
        settle(&mut state, |s| shown(s) == ["new", "b"]);
        assert_eq!(shown(&state), ["new", "b"]);
    }

    /// An upload lands while the window with a file's address is open and pushes that file
    /// off the page: what was typed is saved all the same.
    #[test]
    fn a_window_saves_for_a_file_that_left_the_page_meanwhile() {
        let (mut state, shelf) =
            Shelf::new(&[("a", None, false), ("b", None, false)], &["one"]).serve();
        open_library(&mut state, 30);
        state.space.page_size = 2;
        state.ask_custom_url("b");
        shelf
            .lock()
            .unwrap()
            .files
            .insert(0, ("new".into(), None, false));
        state.note_upload_landed(None, 100);
        settle(&mut state, |s| shown(s) == ["new", "a"]);
        assert_eq!(shown(&state), ["new", "a"]);
        state.prompt_finished(PromptOutcome::Confirmed("holidays".into()));
        let asked = |shelf: &Mutex<Shelf>| {
            let shelf = shelf.lock().unwrap();
            shelf
                .asked
                .iter()
                .any(|r| r.starts_with("PATCH") && r.contains("holidays"))
        };
        settle(&mut state, |_| asked(&shelf));
        assert!(
            asked(&shelf),
            "nothing was sent: {:?}",
            shelf.lock().unwrap().asked
        );
    }

    // ------------------------------------------------------------------ answers that cross

    /// Run completions for so many milliseconds.
    fn wait(state: &mut AppState, ms: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        settle(state, |_| std::time::Instant::now() > until);
    }

    /// Let the server have a listing that was just asked for; its answer takes its time.
    fn let_it_be_asked(shelf: &Mutex<Shelf>, before: usize) {
        let started = std::time::Instant::now();
        while listings(shelf).len() == before && started.elapsed().as_secs() < 10 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(listings(shelf).len() > before);
    }

    /// The question before the trash is a window of its own. Answered, it leads back to this
    /// one, which asks for its files again at the very moment they are deleted: the answer
    /// that still had them came last and put them back on the grid. So did an upload that
    /// landed at that moment, and a search.
    #[test]
    fn an_answer_from_before_does_not_bring_files_back() {
        type Ask = fn(&mut AppState);
        let asks: [(&str, Ask); 4] = [
            ("another look", |state| {
                state.time += LOOK_AGAIN_SECONDS + 1.0;
                state.space_look_again(false);
            }),
            ("Refresh", |state| state.space_refresh()),
            ("an upload", |state| state.note_upload_landed(None, 100)),
            ("a search", |state| {
                state.space.search.text = "may".into();
                state.space_search();
            }),
        ];
        for (what, ask) in asks {
            let files = [
                ("may-1", None, false),
                ("may-2", None, false),
                ("may-3", Some("one"), false),
            ];
            let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
            open_library(&mut state, 30);
            shelf.lock().unwrap().slow = Some("GET /api/uploads");
            let before = listings(&shelf).len();
            ask(&mut state);
            let_it_be_asked(&shelf, before);
            state.remove_files(vec!["may-1".into()], "trash");
            settle(&mut state, |s| shown(s) == ["may-2", "may-3"]);
            wait(&mut state, 900);
            settle(&mut state, |s| shown(s) == ["may-2", "may-3"]);
            assert_eq!(shown(&state), ["may-2", "may-3"], "{what}");
            assert!(!state.space.is_busy && state.space.refreshing.is_none());
        }
    }

    /// The tallies too: a folder kept counting a file that had just left it.
    #[test]
    fn an_older_count_of_a_folder_does_not_stay() {
        let files = [("a", Some("one"), false), ("b", Some("one"), false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        let asked = |shelf: &Mutex<Shelf>| {
            let asked = &shelf.lock().unwrap().asked;
            asked.iter().filter(|r| r.contains("/api/folders")).count()
        };
        shelf.lock().unwrap().slow = Some("GET /api/folders");
        let before = asked(&shelf);
        state.refresh_folders();
        settle(&mut state, |_| asked(&shelf) > before);
        state.remove_files(vec!["a".into()], "trash");
        settle(&mut state, |s| shown(s) == ["b"]);
        wait(&mut state, 900);
        assert_eq!(state.space.find("one").unwrap().file_count, 1);
    }

    /// The folders are read while files are on their way to the trash or to another folder, as
    /// they are when the question before that has led back to this window. That answer knew of
    /// it already, and the files were counted twice: "one" said 0 with a file in it.
    #[test]
    fn a_folder_is_not_corrected_twice() {
        type Do = fn(&mut AppState);
        let dos: [(&str, Do); 2] = [
            ("DELETE", |state| {
                state.remove_files(vec!["a".into()], "trash")
            }),
            ("PATCH", |state| {
                state.move_files(&["a".into()], Some("two".into()))
            }),
        ];
        for (request, run) in dos {
            let files = [("a", Some("one"), false), ("b", Some("one"), false)];
            let (mut state, shelf) = Shelf::new(&files, &["one", "two"]).serve();
            open_library(&mut state, 30);
            let asked = |what: &str| {
                let asked = &shelf.lock().unwrap().asked;
                asked.iter().filter(|r| r.starts_with(what)).count()
            };
            shelf.lock().unwrap().slow = Some(request);
            run(&mut state);
            settle(&mut state, |_| asked(request) > 0);
            state.refresh_folders();
            let count = |s: &AppState| s.space.find("one").unwrap().file_count;
            settle(&mut state, |s| count(s) == 1);
            assert_eq!(count(&state), 1);
            wait(&mut state, 900);
            assert_eq!(count(&state), 1, "{request}");
        }
    }

    /// A file deleted, and the trash opened to look at it there before the server had answered:
    /// the answer took it off that grid as well.
    #[test]
    fn a_file_is_in_the_trash_that_was_opened_at_once() {
        let files = [("a", None, false), ("b", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        let asked = || {
            let asked = &shelf.lock().unwrap().asked;
            asked.iter().any(|r| r.starts_with("DELETE"))
        };
        shelf.lock().unwrap().slow = Some("DELETE");
        state.remove_files(vec!["a".into()], "trash");
        settle(&mut state, |_| asked());
        let trash = LIBRARY_VIEWS.iter().position(|v| v.is_trash).unwrap();
        state.space_select_view(trash);
        settle(&mut state, |s| shown(s) == ["a"]);
        wait(&mut state, 900);
        assert_eq!((shown(&state), state.space.total), (vec!["a"], 1));

        // And one put back, on the page that was read again meanwhile.
        state.space_select_view(0);
        settle(&mut state, |s| shown(s) == ["b"]);
        shelf.lock().unwrap().asked.clear();
        state.remove_files(vec!["a".into()], "restore");
        settle(&mut state, |_| asked());
        state.space_refresh();
        settle(&mut state, |s| shown(s).len() == 2);
        wait(&mut state, 900);
        assert_eq!((shown(&state), state.space.total), (vec!["a", "b"], 2));
        assert_eq!(state.space.unfiled.as_ref().unwrap().file_count, 2);
    }

    /// The server names a file in the trash as well when it is moved, and may say so before it
    /// has told that the file went there. The card goes all the same.
    #[test]
    fn a_file_moved_while_it_is_trashed_leaves_the_grid() {
        let files = [("a", None, false), ("b", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().slow = Some("DELETE");
        state.remove_files(vec!["a".into()], "trash");
        settle(&mut state, |_| shelf.lock().unwrap().files[0].2);
        state.move_files(&["a".into()], Some("one".into()));
        settle(&mut state, |s| shown(s) == ["b"]);
        wait(&mut state, 500);
        assert_eq!((shown(&state), state.space.total), (vec!["b"], 1));
        assert_eq!(state.space.find("one").unwrap().file_count, 0);
    }

    /// The server had done it, or some of it, when the connection broke or it failed half way:
    /// the files stayed on the grid, and a second try said that nothing had happened.
    #[test]
    fn what_was_done_shows_though_the_answer_is_lost() {
        type Do = fn(&mut AppState);
        let dos: [(&str, Do); 3] = [
            ("DELETE", |state| {
                state.remove_files(vec!["a".into()], "trash")
            }),
            ("PATCH", |state| {
                state.move_files(&["a".into()], Some("two".into()))
            }),
            ("PATCH", |state| {
                let shelves = vec![(Some("two".to_string()), vec!["a".to_string()])];
                state.undo_move(shelves);
            }),
        ];
        for (request, run) in dos {
            let files = [("a", Some("one"), false), ("b", Some("one"), false)];
            let (mut state, shelf) = Shelf::new(&files, &["one", "two"]).serve();
            open_library(&mut state, 30);
            state.space_navigate_to(Some("one".into()));
            settle(&mut state, |s| shown(s).len() == 2);
            shelf.lock().unwrap().lost = Some(request);
            run(&mut state);
            settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
            settle(&mut state, |s| shown(s) == ["b"]);
            assert_eq!(shown(&state), ["b"], "{request}");
            let count = |s: &AppState| s.space.find("one").unwrap().file_count;
            settle(&mut state, |s| count(s) == 1);
            assert_eq!(count(&state), 1, "{request}");
        }
    }

    /// Files deleted in the web panel meanwhile: "The server changed nothing. Those files may
    /// already be gone", and there they still were, with their folder counting them.
    #[test]
    fn files_that_are_gone_do_not_stay() {
        type Do = fn(&mut AppState);
        let dos: [Do; 2] = [
            |state| state.remove_files(vec!["a".into()], "trash"),
            |state| state.move_files(&["a".into()], Some("two".into())),
        ];
        for run in dos {
            let files = [("a", Some("one"), false), ("b", Some("one"), false)];
            let (mut state, shelf) = Shelf::new(&files, &["one", "two"]).serve();
            open_library(&mut state, 30);
            shelf.lock().unwrap().files.remove(0);
            run(&mut state);
            settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
            settle(&mut state, |s| shown(s) == ["b"]);
            assert_eq!(shown(&state), ["b"]);
            let count = |s: &AppState| s.space.find("one").unwrap().file_count;
            settle(&mut state, |s| count(s) == 1);
            assert_eq!(count(&state), 1);
        }
    }

    /// Nor does it forget a file that landed while the folders were read.
    #[test]
    fn an_upload_that_lands_while_the_folders_are_read_is_counted() {
        let (mut state, shelf) = Shelf::new(&[("a", Some("one"), false)], &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().slow = Some("GET /api/folders");
        let asked = || {
            let asked = &shelf.lock().unwrap().asked;
            asked.iter().filter(|r| r.contains("/api/folders")).count()
        };
        let before = asked();
        state.refresh_folders();
        settle(&mut state, |_| asked() > before);
        let new = ("new".to_string(), Some("one".to_string()), false);
        shelf.lock().unwrap().files.insert(0, new);
        state.note_upload_landed(Some("one"), 100);
        wait(&mut state, 1100);
        assert_eq!(state.space.find("one").unwrap().file_count, 2);
    }

    /// A file landed while the page was being read, and that answer, without it, came last:
    /// the new card was gone again.
    #[test]
    fn a_new_file_stays_when_an_older_answer_comes_last() {
        type Do = fn(&mut AppState);
        for read in [AppState::space_refresh as Do, AppState::space_reload as Do] {
            let (mut state, shelf) = Shelf::new(&[("a", None, false)], &["one"]).serve();
            open_library(&mut state, 30);
            let before = listings(&shelf).len();
            shelf.lock().unwrap().slow = Some("GET /api/uploads");
            read(&mut state);
            let_it_be_asked(&shelf, before);
            let mut now = shelf.lock().unwrap();
            now.slow = None;
            now.files.insert(0, ("new".to_string(), None, false));
            drop(now);
            state.note_upload_landed(Some("root"), 100);
            settle(&mut state, |s| shown(s).contains(&"new"));
            wait(&mut state, 900);
            assert_eq!(shown(&state), ["new", "a"]);
            assert_eq!(state.space.total, 2);
        }
    }

    /// An answer that came while a card was dragged was not put under the pointer, nor shown
    /// when that was over: a file that was gone stayed.
    #[test]
    fn what_came_during_a_drag_shows_after_it() {
        let files = [("a", None, false), ("b", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().files.remove(0);
        let asked = listings(&shelf).len();
        state.space_refresh();
        state.drag.moving = vec!["b".into()];
        settle(&mut state, |s| {
            listings(&shelf).len() > asked && s.space.refreshing.is_none()
        });
        assert_eq!(shown(&state), ["a", "b"]);
        state.drag.clear();
        state.update_drag(&egui::Context::default());
        settle(&mut state, |s| shown(s) == ["b"]);
        assert_eq!(shown(&state), ["b"]);
    }

    /// Sent with no folder open, files go to the account's default folder, or to none, and
    /// which it was the answer does not say for a large one. No tile counted them.
    #[test]
    fn uploads_count_wherever_the_account_puts_them() {
        let (mut state, shelf) = Shelf::new(&[("a", Some("one"), false)], &["one"]).serve();
        open_library(&mut state, 30);
        shelf.lock().unwrap().asked.clear();
        for name in ["b", "c", "d", "e", "f"] {
            let new = (name.to_string(), Some("one".to_string()), false);
            shelf.lock().unwrap().files.insert(0, new);
            state.note_upload_landed(None, 100);
        }
        // The first one in no folder: there was no tile for it.
        assert!(state.space.unfiled.is_none());
        let loose = ("g".to_string(), None, false);
        shelf.lock().unwrap().files.insert(0, loose);
        state.note_upload_landed(Some("root"), 100);
        let count = |s: &AppState| s.space.find("one").unwrap().file_count;
        settle(&mut state, |s| count(s) == 6 && s.space.unfiled.is_some());
        assert_eq!(count(&state), 6);
        assert_eq!(state.space.unfiled.as_ref().unwrap().file_count, 1);
        wait(&mut state, 200);
        let asked = shelf.lock().unwrap().asked.clone();
        let asked = asked.iter().filter(|r| r.contains("/api/folders")).count();
        assert!(asked <= 2, "not once for each file: {asked}");
        // Also while another page is on its way.
        let last = ("h".to_string(), Some("one".to_string()), false);
        shelf.lock().unwrap().files.insert(0, last);
        state.space_navigate_to(Some("one".into()));
        state.note_upload_landed(None, 100);
        settle(&mut state, |s| count(s) == 7);
        assert_eq!(count(&state), 7);
    }

    /// Files of the first page go to the trash, and the second one is opened before the server
    /// has answered: it stayed as it was before they went, and the ten files that moved up into
    /// it were on neither that page nor the next.
    #[test]
    fn a_page_opened_before_the_trash_was_done_follows() {
        let ids: Vec<String> = (0..100).map(|i| format!("f{i:02}")).collect();
        let files: Vec<(&str, Option<&str>, bool)> =
            ids.iter().map(|id| (id.as_str(), None, false)).collect();
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.space_go_to_page(2);
        settle(&mut state, |s| s.space.loaded_once);
        assert_eq!(shown(&state)[0], "f30");
        for file in &mut shelf.lock().unwrap().files[..10] {
            file.2 = true;
        }
        state.files_removed(&ids[..10], "trash", 10);
        settle(&mut state, |s| s.space.total == 90);
        assert_eq!((shown(&state)[0], shown(&state)[29]), ("f40", "f69"));
        assert_eq!((state.space.page, state.space.total), (2, 90));
    }

    /// Let go over a folder that is opened at once, before the server has moved them: it said
    /// that it was empty.
    #[test]
    fn files_moved_into_the_open_folder_show_in_it() {
        let files = [("a", None, false), ("b", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.space_navigate_to(Some("one".into()));
        settle(&mut state, |s| s.space.loaded_once);
        assert!(shown(&state).is_empty());
        shelf.lock().unwrap().files[0].1 = Some("one".into());
        let done = EditDone::Moved {
            ids: vec!["a".into()],
            target: Some("one".into()),
            made: None,
            from: Vec::new(),
        };
        state.edit_done(done, &[row("a", Some("one"))]);
        settle(&mut state, |s| shown(s) == ["a"]);
        assert_eq!(shown(&state), ["a"]);
    }

    /// In the order of names a new name led back to the first page, with nothing selected and
    /// the details closed.
    #[test]
    fn a_new_name_keeps_the_page_and_the_selection() {
        let files = [("a", None, false), ("b", None, false), ("c", None, false)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.space_sort_by(SortBy::Name);
        settle(&mut state, |s| !s.space.is_busy);
        state.space.select_file("b");
        let before = listings(&shelf).len();
        state.edit_done(EditDone::Renamed, &[row("b", None)]);
        assert_eq!(state.space.selected_ids(), ["b"]);
        let_it_be_asked(&shelf, before);
        wait(&mut state, 100);
        assert_eq!(shown(&state), ["a", "b", "c"]);
        assert_eq!(state.space.selected_ids(), ["b"]);
    }

    // ------------------------------------------------------------------ the trash, emptied

    /// It goes in batches. When a later one was refused, the files of the first stayed on the
    /// grid and in the storage figure, though they were gone for good.
    #[test]
    fn a_trash_emptied_in_part_shows_what_is_left() {
        let ids: Vec<String> = (0..510).map(|i| format!("f{i:03}")).collect();
        let files: Vec<(&str, Option<&str>, bool)> =
            ids.iter().map(|id| (id.as_str(), None, true)).collect();
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        let trash = LIBRARY_VIEWS.iter().position(|v| v.is_trash).unwrap();
        state.space_select_view(trash);
        settle(&mut state, |s| shown(s).len() == 30);
        shelf.lock().unwrap().down = Some(("DELETE", 1));
        state.delete_trash(ids);
        settle(&mut state, |s| s.toasts.iter().any(|t| t.failed));
        assert_eq!(shelf.lock().unwrap().files.len(), 10);
        settle(&mut state, |s| s.space.total == 10 && !s.space.is_busy);
        assert_eq!((shown(&state).len(), state.space.total), (10, 10));
    }

    /// That takes a while, and the person goes on to other files. When it was done they were
    /// back on the first page, and what they had selected was not.
    #[test]
    fn a_trash_emptied_meanwhile_leaves_the_other_files_alone() {
        let files = [("a", None, false), ("b", None, false), ("old", None, true)];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        open_library(&mut state, 30);
        state.space.select_file("b");
        state.delete_trash(vec!["old".into()]);
        settle(&mut state, |s| !s.emptying_trash);
        assert_eq!(shelf.lock().unwrap().files.len(), 2);
        assert_eq!(state.space.selected_ids(), ["b"]);
        assert_eq!(state.toasts.iter().filter(|t| t.failed).count(), 0);
    }

    // ------------------------------------------------------------------ duplicates

    /// The window with two pairs, "a1" and "a2", "b1" and "b2", the second of each ticked.
    fn two_pairs() -> (AppState, Arc<Mutex<Shelf>>) {
        let files = ["a1", "a2", "b1", "b2"].map(|id| (id, None, false));
        let mut shelf = Shelf::new(&files, &["one"]);
        shelf.same = vec![("aa", vec!["a1", "a2"]), ("bb", vec!["b1", "b2"])];
        let (mut state, shelf) = shelf.serve();
        open_library(&mut state, 30);
        state.scan_duplicates();
        settle(&mut state, |s| ticked(s).len() == 2);
        assert_eq!(ticked(&state), ["a2", "b2"]);
        (state, shelf)
    }

    fn ticked(state: &AppState) -> Vec<String> {
        let window = state.windows.duplicates.as_ref();
        window.map(|w| w.selected_ids()).unwrap_or_default()
    }

    fn live(shelf: &Mutex<Shelf>) -> Vec<String> {
        let shelf = shelf.lock().unwrap();
        let live = shelf.files.iter().filter(|f| !f.2);
        live.map(|f| f.0.clone()).collect()
    }

    /// One pair cleaned up, and the other, of which both were to stay, was ticked again: the
    /// next press of the button took its copy too.
    #[test]
    fn a_cleanup_leaves_the_other_ticks_as_they_were() {
        let (mut state, shelf) = two_pairs();
        state.windows.duplicates.as_mut().unwrap().sets[1].clear_selection();
        state.trash_duplicates();
        let sets = |s: &AppState| {
            let window = s.windows.duplicates.as_ref().unwrap();
            (window.busy, window.sets.len())
        };
        settle(&mut state, |s| sets(s) == (false, 1));
        assert_eq!(live(&shelf), ["a1", "b1", "b2"]);
        assert_eq!(ticked(&state), Vec::<String>::new());
    }

    /// The copy that was to stay was deleted on a phone while the window was open: the button
    /// that keeps a copy of everything took the last one. The other pair is cleaned up.
    #[test]
    fn a_cleanup_does_not_take_the_last_copy() {
        let (mut state, shelf) = two_pairs();
        shelf.lock().unwrap().files[0].2 = true;
        state.trash_duplicates();
        settle(&mut state, |s| ticked(s).is_empty());
        assert_eq!(live(&shelf), ["a2", "b1"]);

        // Only such a set is left: nothing goes, and the list is the new one.
        let (mut state, shelf) = two_pairs();
        shelf.lock().unwrap().files[0].2 = true;
        shelf.lock().unwrap().files[2].2 = true;
        state.trash_duplicates();
        settle(&mut state, |s| ticked(s).is_empty());
        assert_eq!(live(&shelf), ["a2", "b2"]);
        let window = state.windows.duplicates.as_ref().unwrap();
        assert!(window.sets.is_empty() && !window.busy && window.trashed == 0);

        // Both copies ticked by hand are both meant.
        let (mut state, shelf) = two_pairs();
        state.windows.duplicates.as_mut().unwrap().sets[0].files[0].selected = true;
        state.trash_duplicates();
        settle(&mut state, |s| ticked(s).is_empty());
        assert_eq!(live(&shelf), ["b1"]);
    }

    /// The window closed while the copies were on their way to the trash: the grid went on
    /// showing them, and nothing was said.
    #[test]
    fn a_cleanup_whose_window_was_closed_is_told() {
        let (mut state, shelf) = two_pairs();
        shelf.lock().unwrap().slow = Some("DELETE");
        state.trash_duplicates();
        state.duplicates_action(DuplicatesAction::Close);
        settle(&mut state, |s| shown(s) == ["a1", "b1"]);
        assert_eq!(live(&shelf), ["a1", "b1"]);
        assert_eq!(shown(&state), ["a1", "b1"]);
        let said = format(t(s::MySpace_DuplicatesTrashed), &[Arg::Int(2)]);
        assert!(state.toasts.iter().any(|t| t.title == said));
    }
}

//! Everything a menu, a button or a key can ask the app to do, as data. Drawing code
//! returns a [`Command`]; [`AppState::run`] carries it out after the frame, where the
//! whole state is free to change.

use std::path::PathBuf;

use modlight_api::ZipOf;
use modlight_core::library::LinkFormat;

use crate::finder_files::FoundFile;
use crate::myspace::search::SortBy;
use crate::state::{AppState, Tab};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    // The window.
    SelectTab(Tab),
    ShowSignIn,
    ShowSettings(Option<&'static str>),
    /// Not upstream: a single setting, on its page.
    ShowSetting(&'static str, modlight_core::l10n::Key),
    /// Not upstream: the search through the app, opened or put away.
    Find,
    /// Not upstream: the files with these words in their names, in My space.
    FindFiles(String),
    /// Not upstream: the pictures of the history with these words in their names or on them.
    FindPictures(String),
    /// Not upstream: a file the search through the app found, in My space.
    ShowFoundFile(FoundFile),
    /// … and one of the history, with the pictures that were found.
    OpenFoundCapture(PathBuf, Vec<PathBuf>),
    CopyFoundLink(String),
    CopyFoundPicture(PathBuf),
    SignOut,
    ShowMainWindow,
    Quit,
    /// An entry whose own window carries it out.
    Nothing,

    // My space: where you are.
    Reload,
    GoUp,
    NavigateTo(Option<String>),
    SelectView(usize),
    ToggleLibraryPanel,
    ToggleFoldersSection,
    ToggleFilesSection,
    GoToPage(i64),
    SetPageSize(i64),
    SelectAll,
    /// Not upstream: back from the search to the files that were there.
    ClearSearch,
    /// Not upstream: another order of the files.
    SortBy(SortBy),

    // Folders.
    NewFolder(Option<String>),
    RenameFolder(String),
    /// Not upstream: a folder goes into another one, or to the top level.
    MoveFolder(String, Option<String>),
    /// … and back to where it was.
    UndoMoveFolder(String, Option<String>),
    SetFolderPublic(String, bool),
    OpenGallery(String),
    CopyGalleryLink(String),
    ShowInPanel(String),
    DeleteFolder(String),
    UploadTo(Option<String>),
    /// Upload from My space, into the folder it shows or none: to Modlight always.
    UploadToMySpace(Option<String>),

    // Files.
    ShowDetails(String),
    CopyLinks(Vec<String>),
    CopyAs(Vec<String>, LinkFormat),
    OpenInBrowser(String),
    Download(String),
    DownloadAs(String, String),
    /// Not upstream: several files, or a folder, as one ZIP.
    DownloadZip(ZipOf),
    MoveTo(Vec<String>, Option<String>),
    MoveToNewFolder(Vec<String>),
    SetPublished(Vec<String>, bool),
    /// Not upstream: another name for a file.
    RenameFile(String),
    CustomUrl(String),
    LinkSettings(String),
    Trash(Vec<String>),
    /// Not upstream: the files of a "Moved to the trash" notice back where they were.
    UndoTrash(Vec<String>),
    /// Not upstream: moved files go back, each to the folder it was in.
    UndoMove(crate::myspace::Shelves),
    Restore(Vec<String>),
    DeleteForever(Vec<String>),
    EmptyTrash,
    ScanDuplicates,

    // Uploading (`MainMenuBuilder.BuildUploadMenu` and the Upload tab).
    UploadFolder,
    ClipboardUpload,
    /// Cmd+V on My space: the clipboard, to Modlight always.
    PasteToMySpace,
    UploadText,
    PasteText,
    UploadUrl,
    DragDropUpload,
    ShortenUrl,
    CancelTask(u64),
    QueueSendNow(String),
    QueueCancel(String),
    RefreshUploadHistory,
    CopyHistoryLink(u64),
    OpenUrl(String),
    /// The file, and whether it went to Modlight.
    /// The row of the upload history.
    RetryUpload(u64),
    ToggleAfterUploadTask(u32),
    ToggleAfterCaptureTask(u32),
    /// The tray's image effect preset (`SelectedImageEffectPreset` of the defaults).
    SelectImageEffectPreset(usize),
    OpenScreenshotsFolder,
    CopyText(String),
    /// Open a file with its app (`FileHelpers.OpenFile`).
    OpenFile(PathBuf),
    /// Not upstream: a file that was saved, in Finder.
    ShowInFolder(PathBuf),

    // Capturing (`MainMenuBuilder.BuildCaptureMenu`, the Capture tab, the hotkeys).
    /// A capture with the default task settings; `true` hides the main window first.
    Capture(modlight_core::capture::CaptureKind, bool),
    StartRecording(
        modlight_core::recording::ScreenRecordOutput,
        crate::capture_flow::RecordStartMethod,
    ),
    RunJob(modlight_core::hotkeys::HotkeyType),
    ToggleHotkeys,
    ToggleShowCursor,
    SetScreenshotDelay(i64),
    OpenAutoCapture,
    OpenScrollingCapture,
    /// An entry of the quick task menu, by position.
    QuickTask(usize),
    /// An entry of a menu whose owner reads the position itself; never run.
    Local(usize),
    /// `MainFormCommand.About`.
    ShowAbout,

    // Not upstream: an account whose files are encrypted on the server.
    /// The banner's Unlock: the file password for a grant.
    UnlockFiles,
    /// "Lock files": forget the grant here and revoke it.
    LockFiles,
    /// "Unlock files...": My space, with the password field ready.
    ShowUnlockFiles,
}

impl AppState {
    /// Carry out one command.
    pub fn run(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::SelectTab(tab) => self.select_tab(tab),
            Command::ShowSignIn => self.show_sign_in(),
            Command::ShowSettings(section) => self.show_settings(section),
            Command::ShowSetting(section, key) => {
                self.show_settings(Some(section));
                crate::landmarks::look_for(ctx, modlight_core::l10n::t(key));
            }
            Command::Find => self.toggle_finder(ctx),
            Command::FindFiles(words) => self.find_files(words),
            Command::FindPictures(words) => self.find_pictures(words),
            Command::ShowFoundFile(file) => self.show_found_file(file),
            Command::OpenFoundCapture(path, pictures) => self.open_found_capture(path, pictures),
            Command::CopyFoundLink(link) => self.copy_found_link(&link),
            Command::CopyFoundPicture(path) => self.copy_found_picture(path),
            Command::SignOut => {
                self.sign_out();
                self.refresh_account_strip();
            }
            Command::ShowMainWindow => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                // `ShowAndActivate`: the moment somebody looks again is when the storage
                // figure, the account and the folders (made and deleted in the web panel
                // meanwhile) have to be true.
                self.refresh_account_strip();
                self.space_refresh_account();
                self.space_look_again(true);
            }
            Command::Quit => self.quit_requested = true,
            Command::Nothing => {}
            Command::Reload => self.space_refresh(),
            Command::ClearSearch => self.space_clear_search(),
            Command::SortBy(sort) => self.space_sort_by(sort),
            Command::GoUp => self.space_go_up(),
            Command::NavigateTo(id) => self.space_navigate_to(id),
            Command::SelectView(index) => self.space_select_view(index),
            Command::ToggleLibraryPanel => self.toggle_library_panel(),
            Command::ToggleFoldersSection => {
                self.folders_section = !self.folders_section;
                self.save_config();
            }
            Command::ToggleFilesSection => {
                self.files_section = !self.files_section;
                self.save_config();
            }
            Command::GoToPage(page) => self.space_go_to_page(page),
            Command::SetPageSize(size) => self.space_set_page_size(size),
            Command::SelectAll => self.space.select_all_files(),
            Command::NewFolder(parent) => self.ask_new_folder(parent),
            Command::RenameFolder(id) => self.ask_rename_folder(&id),
            Command::MoveFolder(id, parent) => self.move_folder(&id, parent, false),
            Command::UndoMoveFolder(id, parent) => self.move_folder(&id, parent, true),
            Command::SetFolderPublic(id, public) => self.set_folder_public(&id, public),
            Command::OpenGallery(id) => self.open_gallery(&id),
            Command::CopyGalleryLink(id) => self.copy_gallery_link(&id),
            Command::ShowInPanel(id) => self.show_in_panel(&id),
            Command::DeleteFolder(id) => self.ask_delete_folder(&id),
            Command::UploadTo(folder) => self.pick_and_upload(folder),
            Command::UploadToMySpace(folder) => self.pick_and_upload_to_my_space(folder),
            Command::ShowDetails(id) => self.show_details(&id, ctx),
            Command::CopyLinks(ids) => self.copy_links(&ids),
            Command::CopyAs(ids, format) => self.copy_as(&ids, format),
            Command::OpenInBrowser(id) => {
                if let Some(file) = self.space.file(&id).filter(|f| f.can_open()) {
                    let link = file.open_link.clone();
                    self.open_url(&link);
                }
            }
            Command::Download(id) => self.download(&id, None),
            Command::DownloadAs(id, to) => self.download(&id, Some(to)),
            Command::DownloadZip(what) => self.download_zip(what),
            Command::MoveTo(ids, folder) => self.move_files(&ids, folder),
            Command::MoveToNewFolder(ids) => self.ask_move_to_new_folder(ids),
            Command::SetPublished(ids, published) => self.set_published(&ids, published),
            Command::RenameFile(id) => self.ask_rename_file(&id),
            Command::CustomUrl(id) => self.ask_custom_url(&id),
            Command::LinkSettings(id) => self.ask_link_settings(&id),
            Command::Trash(ids) => self.ask_trash(&ids, false),
            Command::UndoTrash(ids) => self.undo_trash(ids),
            Command::UndoMove(back) => self.undo_move(back),
            Command::Restore(ids) => self.restore_files(&ids),
            Command::DeleteForever(ids) => self.ask_trash(&ids, true),
            Command::EmptyTrash => self.empty_trash(),
            Command::ScanDuplicates => self.scan_duplicates(),
            Command::UploadFolder => self.pick_folder_and_upload(),
            Command::ClipboardUpload => self.clipboard_upload_main_window(),
            Command::PasteToMySpace => self.paste_to_my_space(),
            Command::UploadText => self.open_text_upload(),
            Command::PasteText => self.open_paste_window(),
            Command::UploadUrl => self.open_url_upload(),
            Command::DragDropUpload => {
                // A new drop window, with the defaults (a hotkey's took its own).
                self.open_drop_window();
                self.captures.upload_jobs.drop = None;
            }
            Command::ShortenUrl => self.open_shorten_url(),
            Command::CancelTask(id) => self.cancel_task(id),
            Command::QueueSendNow(id) => self.uploads.queue.send_now(&id),
            Command::QueueCancel(id) => self.uploads.queue.cancel(&id),
            Command::RefreshUploadHistory => self.refresh_upload_history(),
            Command::CopyHistoryLink(key) => self.copy_history_link(key),
            Command::OpenUrl(url) => self.open_url(&url),
            Command::RetryUpload(row) => self.retry_upload(row),
            Command::ToggleAfterUploadTask(bit) => self.toggle_after_upload_task(bit),
            Command::ToggleAfterCaptureTask(bit) => self.toggle_after_capture_task(bit),
            Command::SelectImageEffectPreset(index) => self.select_image_effect_preset(index),
            Command::OpenScreenshotsFolder => self.open_screenshots_folder(),
            Command::CopyText(text) => self.copy_text(&text),
            Command::OpenFile(path) => self.effects.push(crate::state::Effect::OpenFile(path)),
            Command::ShowInFolder(path) => self.effects.push(crate::state::Effect::Reveal(path)),
            Command::Capture(kind, auto_hide) => self.capture(kind, auto_hide),
            Command::StartRecording(output, method) => {
                let settings = self.default_task_settings();
                self.start_screen_recording(output, method, settings);
            }
            Command::RunJob(job) => {
                let settings = self.default_task_settings();
                self.execute_job(job, settings);
            }
            Command::ToggleHotkeys => self.toggle_hotkeys(),
            Command::ToggleShowCursor => self.toggle_show_cursor(),
            Command::SetScreenshotDelay(seconds) => self.set_screenshot_delay(seconds as f64),
            Command::OpenAutoCapture => {
                let settings = self.default_task_settings();
                self.open_auto_capture(settings);
            }
            Command::OpenScrollingCapture => {
                let settings = self.default_task_settings();
                self.open_scrolling_capture(settings);
            }
            Command::Local(_) => {}
            // Graphite: About is the side panel's Information page, in the main window.
            Command::ShowAbout if crate::shell::uses_side_panel(self) => self.show_information(),
            Command::ShowAbout => self.show_about(),
            Command::UnlockFiles => self.vault_unlock(),
            Command::LockFiles => self.vault_lock(),
            Command::ShowUnlockFiles => self.show_unlock_files(),
            Command::QuickTask(index) => {
                let choice = self
                    .captures
                    .quick_menu
                    .as_ref()
                    .map(|(menu, _)| menu.choice(index));
                match choice {
                    Some(Some(choice)) => self.quick_menu_finished(choice),
                    // "Edit this menu...": the menu closes as after any item (its picture
                    // goes with it, as upstream's), then the editor opens
                    // (`QuickTaskMenuEditor`).
                    Some(None) => {
                        self.quick_menu_finished(None);
                        self.open_quick_task_menu_editor();
                    }
                    None => {}
                }
            }
        }
    }

    pub fn select_tab(&mut self, tab: Tab) {
        if tab == Tab::Admin && !self.is_admin() {
            return;
        }
        // A settings or Information page of the side panel gives way to the tab, the
        // one it covered too.
        self.leave_side_pages();
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        // `AdminView` reads the server only when its tab is opened.
        if tab == Tab::Admin {
            self.server_tab_show();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked for again, a window that is open comes forward, where upstream activates it:
    /// "Settings" chosen while the window stood behind another one did nothing that could be
    /// seen. Under Graphite the settings are a page of the main window.
    #[test]
    fn an_open_window_asked_for_again_comes_forward() {
        let look = |skin: &str| crate::qa::Look {
            skin: skin.into(),
            ..Default::default()
        };
        let mut state = crate::qa::state(&look("default"), false);
        let open = |state: &mut AppState| {
            state.show_settings(None);
            state.show_about();
            state.show_debug_log();
            state.show_sign_in();
            state.open_paste_window();
            std::mem::take(&mut state.forward)
        };
        assert!(open(&mut state).is_empty());
        let again = open(&mut state);
        assert_eq!(
            again,
            ["settings", "about", "debug-log", "sign-in", "paste"]
        );

        let mut state = crate::qa::state(&look("graphite"), false);
        state.show_settings(None);
        state.show_settings(None);
        assert!(state.forward.is_empty());
    }

    /// "Edit this menu..." closes the quick task menu before the editor opens (every
    /// item's `menu.Close()`): the picture it held goes, as upstream's does, instead of
    /// the menu waiting for a focus change to close it.
    #[test]
    fn editing_the_quick_task_menu_closes_it() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let menu = crate::dialogs::quick_task_menu::QuickTaskMenu::new(&state.config);
        let pending = crate::capture_flow::PendingImage {
            metadata: Default::default(),
            settings: state.default_task_settings(),
            file: None,
            skip_quick_menu: false,
        };
        state.captures.quick_menu = Some((menu, pending));
        state.run(
            Command::QuickTask(usize::MAX - 1),
            &egui::Context::default(),
        );
        assert!(state.captures.quick_menu.is_none());
        assert!(state.captures.quick_task_editor.is_some());
    }
}

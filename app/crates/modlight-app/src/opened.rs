//! Files opened with the app from Finder: "Open With" and "Edit with Modlight", a double
//! click on a `.sxie` or `.sxcu`, a file dropped on the Dock icon. Upstream's counterparts are
//! the Explorer menu (`-ImageEditor "%1"`), the file associations (`-ImageEffect`,
//! `-CustomUploader`) and files on the command line, which are uploaded.

use std::path::{Path, PathBuf};

use modlight_core::image_decode::is_picture_file;
use modlight_core::l10n::{Arg, format, port, t};

use crate::commands::Command;
use crate::custom_uploaders_page::is_sxcu;
use crate::dialogs::confirm::{Confirm, ConfirmAction};
use crate::state::AppState;

/// More pictures than this are asked about: each opens in a window of its own.
const PICTURES_AT_ONCE: usize = 5;

fn is_sxie(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("sxie"))
}

impl AppState {
    /// A picture is edited, the app's own kinds of files are imported, the rest is uploaded.
    pub fn open_files(&mut self, files: Vec<PathBuf>) {
        let mut pictures = Vec::new();
        let mut uploaders = Vec::new();
        let mut others = Vec::new();
        for file in files {
            if is_sxie(&file) {
                self.import_image_effect(&file);
            } else if is_sxcu(&file) {
                uploaders.push(file);
            } else if is_picture_file(&file.to_string_lossy()) && !file.is_dir() {
                pictures.push(file);
            } else {
                others.push(file);
            }
        }
        if !uploaders.is_empty() {
            self.push(Command::ShowMainWindow);
            self.show_settings(Some(crate::custom_uploaders_page::SECTION));
            self.import_custom_uploader_files(&uploaders);
        }
        self.edit_pictures(pictures);
        if !others.is_empty() {
            let settings = self.default_task_settings();
            self.upload_files_with(others, settings);
        }
    }

    /// Each in an editor of its own.
    pub fn edit_pictures(&mut self, pictures: Vec<PathBuf>) {
        if pictures.len() > PICTURES_AT_ONCE {
            let text = format(t(port::EditPicturesQuestion), &[Arg::from(pictures.len())]);
            self.ask_confirm(Confirm::new(
                t(modlight_core::l10n::s::IntegrationHelpers_EditWithShareX),
                &text,
                ConfirmAction::EditPictures(pictures),
            ));
            return;
        }
        for picture in pictures {
            self.annotate_file(&picture);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::myspace::actions::tests::{offline_state, settle};

    fn picture(folder: &Path, name: &str) -> PathBuf {
        let path = folder.join(name);
        image::RgbImage::new(8, 6).save(&path).unwrap();
        path
    }

    /// A file dropped on the Dock icon, or opened with the app, came to nothing: the system
    /// said that the app cannot open it.
    #[test]
    fn a_file_opened_with_the_app_goes_where_its_kind_belongs() {
        let folder = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = folder.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let uploader = r#"{"Name":"Host","DestinationType":"ImageUploader",
            "RequestURL":"https://host.example/up","Body":"Binary","URL":"{response}"}"#;
        let mut state = offline_state();
        state.open_files(vec![
            picture(folder.path(), "photo.PNG"),
            file("host.sxcu", uploader),
            file("report.pdf", "%PDF"),
            file("notes.txt", "a"),
        ]);
        settle(&mut state, |s| !s.windows.editors.sessions.is_empty());
        let editors = &state.windows.editors.sessions;
        assert_eq!(editors.len(), 1);
        assert!(editors[0].editor.has_image());
        assert_eq!(
            state.uploads.tasks.tasks.len(),
            2,
            "the report and the notes"
        );
        assert!(state.previews_an_import());
        assert!(state.pending.contains(&Command::ShowMainWindow));
    }

    #[test]
    fn many_pictures_are_asked_about() {
        let folder = tempfile::tempdir().unwrap();
        let mut pictures: Vec<PathBuf> = (0..6)
            .map(|at| picture(folder.path(), &format!("{at}.png")))
            .collect();
        let mut state = offline_state();
        state.open_files(pictures.clone());
        let question = state.windows.confirm.take().unwrap();
        assert_eq!(
            question.action,
            ConfirmAction::EditPictures(pictures.clone())
        );
        assert!(question.text.contains('6'), "{}", question.text);
        pictures.pop();
        state.open_files(pictures);
        assert!(state.windows.confirm.is_none());
        settle(&mut state, |s| s.windows.editors.sessions.len() == 5);
        assert_eq!(state.windows.editors.sessions.len(), 5);
    }
}

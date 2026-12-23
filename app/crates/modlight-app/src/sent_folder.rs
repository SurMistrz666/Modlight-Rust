//! Uploading a folder. Not upstream, whose `UploadFile(folder)` sends every file in it to one
//! place, side by side: the folders in it can be kept, made in Modlight for their files
//! ([`modlight_core::upload::folders`]). And it is read in the background: the windows stood
//! still for as long as a slow disk took to list it.

use std::path::PathBuf;

use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, t};
use modlight_core::messages;
use modlight_core::names::helpers::composed;
use modlight_core::tasks::host::MessageIcon;
use modlight_core::tasks::settings::{KeepFolders, TaskSettings};
use modlight_core::tasks::upload_manager;
use modlight_core::upload::folders::{self, Place};
use modlight_core::upload::target;

use crate::dialogs::message::MessageBox;
use crate::dialogs::upload_confirm::UploadQuestion;
use crate::state::AppState;
use crate::uploads::PendingFiles;

/// More folders than this take a moment to make, and it is said that they are being made.
const QUICKLY_MADE: usize = 20;

/// A folder that is sent.
pub struct SentFolder {
    pub name: String,
    /// Where each of its files lies, in their order.
    pub places: Vec<Place>,
    /// How many folders that is, itself counted.
    pub count: usize,
    /// Whether the person is asked what becomes of them.
    pub ask: bool,
}

/// What is asked about `pending` before it goes.
pub fn question_about(pending: &PendingFiles) -> UploadQuestion {
    let files = pending.files.len();
    match &pending.folder {
        Some(folder) if folder.count > folders::MOST => UploadQuestion::TooManyFolders {
            name: folder.name.clone(),
            files,
            folders: folder.count,
        },
        Some(folder) if folder.ask => UploadQuestion::KeepFolders {
            name: folder.name.clone(),
            files,
            folders: folder.count,
        },
        _ => UploadQuestion::ManyFiles(files),
    }
}

impl AppState {
    /// Read `path`, then go on with its files, and after them with `rest`: what came after
    /// it in the same request.
    pub(crate) fn upload_folder(
        &mut self,
        path: PathBuf,
        rest: Vec<PathBuf>,
        settings: TaskSettings,
    ) {
        self.rt.spawn_blocking(move || {
            let files = upload_manager::expand_paths(std::slice::from_ref(&path));
            let places: Vec<Place> = files.iter().map(|f| folders::place_of(&path, f)).collect();
            let name = path.file_name().unwrap_or(path.as_os_str());
            let folder = SentFolder {
                name: composed(&name.to_string_lossy()).into_owned(),
                count: folders::count(&places),
                places,
                ask: false,
            };
            let pending = PendingFiles {
                files,
                rest,
                settings,
                folder: Some(folder),
            };
            move |state: &mut AppState, _: &egui::Context| state.folder_was_read(pending)
        });
    }

    fn folder_was_read(&mut self, mut pending: PendingFiles) {
        let keep = self.folders_kept_with(&pending.settings);
        match &mut pending.folder {
            Some(folder) if keep != KeepFolders::Never => folder.ask = keep == KeepFolders::Ask,
            folder => *folder = None,
        }
        let many = self.needs_multi_upload_question(pending.files.len());
        let asks =
            many || question_about(&pending) != UploadQuestion::ManyFiles(pending.files.len());
        if asks && !pending.files.is_empty() {
            self.ask_multi_upload(pending, true);
        } else {
            self.send_pending(pending);
        }
    }

    /// What becomes of the folders in one that is sent with `settings`. A custom uploader has
    /// none, and nobody can make any who is not signed in.
    fn folders_kept_with(&self, settings: &TaskSettings) -> KeepFolders {
        let app = self.app_upload_settings();
        let elsewhere =
            !settings.targets_modlight_only() && self.uploads.ctx.custom_uploaders().is_some();
        if elsewhere || app.disable_upload || self.credential().is_none() {
            return KeepFolders::Never;
        }
        app.keep_folders
    }

    /// Nothing is left to ask about `pending`: its files go, and then what came after them.
    pub(crate) fn send_pending(&mut self, pending: PendingFiles) {
        let PendingFiles {
            mut files,
            rest,
            settings,
            folder,
        } = pending;
        let (Some(folder), Some(credential)) = (folder, self.credential()) else {
            files.extend(rest);
            self.upload_each(files, settings);
            return;
        };
        if folder.count > QUICKLY_MADE {
            let text = format(t(port::KeepFoldersMaking), &[Arg::from(folder.count)]);
            self.notice(icons::FOLDER_PLUS, &text, "", false);
        }
        // Where they go is where they went when it was asked, whatever My space shows since.
        let into = settings.names_folder().or_else(target::current);
        let api = self.api.clone();
        self.rt.spawn(async move {
            let made = folders::make(&api, &credential, into.clone(), &folder.places).await;
            move |state: &mut AppState, _: &egui::Context| {
                let same_account = state.credential().as_ref() == Some(&credential);
                match made {
                    Ok(made) if same_account => {
                        let ctx = state.uploads.ctx.clone();
                        for (file, place) in files.iter().zip(&folder.places) {
                            let mut settings = settings.clone();
                            settings.modlight_folder_id =
                                made.get(place).or(into.as_ref()).cloned();
                            let tasks = &mut state.uploads.tasks;
                            upload_manager::upload_file(tasks, file, &settings, &ctx);
                        }
                        state.load_folders(credential);
                    }
                    failed => {
                        let mut text = t(port::KeepFoldersFailed).to_string();
                        if let Err(error) = failed {
                            let (what, detail, _) =
                                messages::library_failure(&error, &credential.host);
                            text = [text, what, detail].join("\n\n").trim_end().to_string();
                        }
                        let message = MessageBox::new("Modlight", &text, MessageIcon::Warning);
                        state.uploads.windows.messages.push_back(message);
                    }
                }
                state.upload_each(rest, settings);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::upload_confirm::UploadConfirmOutcome;
    use crate::myspace::actions::tests::{Shelf, settle};
    use crate::uploads::DroppedOn;
    use std::path::Path;

    const KEEP: UploadConfirmOutcome = UploadConfirmOutcome {
        go_on: true,
        together: false,
        dont_show_again: false,
    };

    /// `Holidays` with these files, in a folder of its own, and a file beside it.
    fn holidays(files: &[&str]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let (folder, beside) = (dir.path().join("Holidays"), dir.path().join("beside.txt"));
        for file in files.iter().map(|f| folder.join(f)).chain([beside.clone()]) {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "text").unwrap();
        }
        (dir, vec![folder, beside])
    }

    const FILES: [&str; 4] = ["a.txt", "Rome/b.txt", "Rome/Night/c.txt", "Paris/d.txt"];

    fn asked(state: &mut AppState) -> UploadQuestion {
        settle(state, |s| s.uploads.windows.multi_upload.is_some());
        let window = state.uploads.windows.multi_upload.as_ref();
        window.expect("a question").0.question.clone()
    }

    /// The tasks, once there are `count`: each file and the folder it is aimed at.
    fn sent(state: &mut AppState, count: usize) -> Vec<(String, String)> {
        settle(state, |s| s.uploads.tasks.tasks.len() >= count);
        let tasks = state.uploads.tasks.tasks.iter();
        let sent = tasks.map(|task| {
            let info = task.info();
            let name = Path::new(info.file_path()).file_name().unwrap();
            let folder = info.settings.modlight_folder_id.clone().unwrap_or_default();
            (name.to_string_lossy().into_owned(), folder)
        });
        let sent: Vec<_> = sent.collect();
        assert_eq!(sent.len(), count, "{sent:?}");
        sent
    }

    fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
        of.iter().map(own).collect()
    }

    /// The files of a folder went all into the one My space was showing. (Of the stand-in
    /// server, a folder's id is its name.)
    #[test]
    fn a_folder_keeps_its_folders() {
        let (_dir, paths) = holidays(&FILES);
        let (mut state, shelf) = Shelf::new(&[], &["cv"]).serve();
        state.upload_dropped(paths.clone(), DroppedOn::Folder("cv".into()));
        assert!(
            state.uploads.tasks.tasks.is_empty(),
            "the windows do not wait"
        );
        let question = UploadQuestion::KeepFolders {
            name: "Holidays".into(),
            files: 4,
            folders: 4,
        };
        assert_eq!(asked(&mut state), question);
        state.multi_upload_finished(KEEP);
        // In their order, and what came after the folder last, where it was dropped.
        let kept = pairs(&[
            ("d.txt", "Paris"),
            ("c.txt", "Night"),
            ("b.txt", "Rome"),
            ("a.txt", "Holidays"),
            ("beside.txt", "cv"),
        ]);
        assert_eq!(sent(&mut state, 5), kept);
        let made = |shelf: &Shelf| {
            let all = shelf.asked.iter();
            let made = all.filter(|a| a.starts_with("POST /api/folders"));
            made.cloned().collect::<Vec<_>>()
        };
        let first = &made(&shelf.lock().unwrap())[0];
        assert!(first.contains(r#""name":"Holidays""#) && first.contains(r#""parentId":"cv""#));

        // "Do the same every time": not asked again, unless there are many files.
        state.uploads.tasks.tasks.clear();
        state.upload_dropped(paths, DroppedOn::Folder("cv".into()));
        asked(&mut state);
        state.multi_upload_finished(UploadConfirmOutcome {
            dont_show_again: true,
            ..KEEP
        });
        sent(&mut state, 5);
        assert_eq!(
            state.app_upload_settings().keep_folders,
            KeepFolders::Always
        );
        state.uploads.tasks.tasks.clear();
        let many: Vec<String> = (0..11).map(|n| format!("Rome/{n}.txt")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let (_dir, paths) = holidays(&many);
        state.upload_dropped(paths, DroppedOn::Folder("cv".into()));
        assert_eq!(asked(&mut state), UploadQuestion::ManyFiles(11));
        state.multi_upload_finished(KEEP);
        let to_rome = sent(&mut state, 12)
            .iter()
            .filter(|s| s.1 == "Rome")
            .count();
        assert_eq!(to_rome, 11);
    }

    #[test]
    fn the_files_can_go_together_or_not_at_all() {
        let (_dir, paths) = holidays(&FILES);
        let (mut state, shelf) = Shelf::new(&[], &["cv"]).serve();
        let drop = |state: &mut AppState| {
            state.uploads.tasks.tasks.clear();
            state.upload_dropped(paths.clone(), DroppedOn::Folder("cv".into()));
        };
        // "Cancel" is about the folder. It is no answer for every time.
        drop(&mut state);
        asked(&mut state);
        state.multi_upload_finished(UploadConfirmOutcome {
            dont_show_again: true,
            ..UploadConfirmOutcome::CLOSED
        });
        assert_eq!(sent(&mut state, 1), pairs(&[("beside.txt", "cv")]));
        assert_eq!(state.app_upload_settings().keep_folders, KeepFolders::Ask);

        drop(&mut state);
        asked(&mut state);
        state.multi_upload_finished(UploadConfirmOutcome {
            together: true,
            dont_show_again: true,
            ..KEEP
        });
        assert!(sent(&mut state, 5).iter().all(|(_, folder)| folder == "cv"));
        // And from now on without a question.
        drop(&mut state);
        assert!(sent(&mut state, 5).iter().all(|(_, folder)| folder == "cv"));
        assert!(state.uploads.windows.multi_upload.is_none());
        let asked = shelf.lock().unwrap().asked.join("\n");
        assert!(!asked.contains("POST /api/folders"), "{asked}");
    }

    /// Nothing is made for more folders than the server's own panel would make.
    #[test]
    fn too_many_folders_can_only_go_together() {
        let files: Vec<String> = (0..=folders::MOST).map(|n| format!("{n}/a.txt")).collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let (_dir, paths) = holidays(&files);
        let (mut state, _shelf) = Shelf::new(&[], &["cv"]).serve();
        state.config.set("KeepFolders", serde_json::json!("Always"));
        state.sync_upload_settings();
        state.upload_dropped(paths, DroppedOn::MySpace);
        let question = UploadQuestion::TooManyFolders {
            name: "Holidays".into(),
            files: 501,
            folders: 502,
        };
        assert_eq!(asked(&mut state), question);
        state.multi_upload_finished(UploadConfirmOutcome::CLOSED);
        assert_eq!(sent(&mut state, 1)[0].0, "beside.txt");
    }

    /// Without its folders nothing goes: half of a tree in one heap is nobody's wish.
    #[test]
    fn folders_that_cannot_be_made_are_said() {
        let (_dir, paths) = holidays(&FILES);
        let mut state = crate::myspace::actions::tests::offline_state();
        state.upload_dropped(paths.clone(), DroppedOn::MySpace);
        asked(&mut state);
        state.multi_upload_finished(KEEP);
        assert_eq!(sent(&mut state, 1)[0].0, "beside.txt");
        let said = &state.uploads.windows.messages[0].text;
        assert!(said.starts_with(t(port::KeepFoldersFailed)), "{said}");
        assert!(said.contains("127.0.0.1:1"), "and why: {said}");

        // Signed out there are no folders, and the task says what is wrong.
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.upload_dropped(paths, DroppedOn::Window);
        sent(&mut state, 5);
        assert!(state.uploads.windows.multi_upload.is_none());
    }

    /// A custom uploader takes files, not folders.
    #[test]
    fn a_custom_uploader_is_not_asked_about() {
        let (_dir, paths) = holidays(&FILES);
        let (mut state, _shelf) = Shelf::new(&[], &["cv"]).serve();
        state.change_custom_uploaders(|c| {
            c.enabled = true;
            c.file.used = true;
        });
        state.upload_dropped(paths.clone(), DroppedOn::Window);
        sent(&mut state, 5);
        assert!(state.uploads.windows.multi_upload.is_none());
        // Dropped on My space they are for Modlight all the same.
        state.uploads.tasks.tasks.clear();
        state.upload_dropped(paths, DroppedOn::MySpace);
        assert!(matches!(
            asked(&mut state),
            UploadQuestion::KeepFolders { .. }
        ));
    }
}

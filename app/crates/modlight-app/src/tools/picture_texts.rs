//! Not upstream: the text on the pictures of the history, for its windows to find a
//! picture by it (`modlight_tools::history_search`). It is read by the engine of "Text
//! recognition (OCR)" while one of the windows is open, a picture at a time, the newest
//! first, and kept (`modlight_core::picture_texts`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use modlight_core::history::HistoryItem;
use modlight_core::image_decode::{self, is_picture_file};
use modlight_core::l10n::{port, t};
use modlight_core::picture_texts::{self as kept, PictureTexts, Stamp};
use modlight_core::tasks::host::MessageIcon;
use modlight_tools::history_search::{PictureText, Search, Texts};
use serde_json::Value;

use super::boxes::caught;
use super::history_list::HistoryWindow;
use super::image_history::ImageHistoryWindow;
use super::private_data::PrivateDataReader;
use crate::dialogs::message::MessageBox;
use crate::state::{AppState, Effect};

/// The app's setting, on unless it was switched off.
pub const SETTING: &str = "HistoryReadPictures";

/// What the history windows share.
#[derive(Default)]
pub struct Reading {
    store: Option<Arc<PictureTexts>>,
    pub known: Texts,
    /// Still to be read, the next one last.
    waiting: Vec<String>,
    busy: bool,
    /// One more whenever the history was read: an answer from before that is late.
    round: u64,
    /// The round whose pictures were looked up.
    looked_up: u64,
    /// One more with every text that came: a window with a search looks again.
    pub news: u64,
}

impl Reading {
    /// How many pictures are still to be read.
    pub fn left(&self) -> usize {
        self.waiting.len() + usize::from(self.busy)
    }

    /// QA renders: these are known, and `left` others are not.
    pub fn qa(known: Texts, left: usize) -> Reading {
        Reading {
            known,
            waiting: vec![String::new(); left],
            ..Reading::default()
        }
    }
}

/// What the entries a window shows were found by.
#[derive(Default)]
pub struct Found {
    search: Option<Search>,
    /// The lines on the pictures, by the entry; None for one found by its name.
    lines: HashMap<i64, Option<String>>,
    /// [`Reading::news`] when the window looked last, and the time.
    seen: u64,
    at: f64,
}

impl Found {
    /// The window looked for `typed`.
    pub fn look(&mut self, typed: &str, state: &AppState) {
        self.search = Search::new(typed.trim());
        self.lines.clear();
        self.seen = state.tools.texts.news;
        self.at = state.time;
    }

    /// The line on the picture an entry was found by.
    pub fn line(&mut self, item: &HistoryItem, texts: &Texts) -> Option<String> {
        let search = self.search.as_ref()?;
        let line = || search.line(item, texts);
        self.lines.entry(item.id).or_insert_with(line).clone()
    }
}

impl AppState {
    /// For a history window that is drawn: the reading goes on. True when the window is to
    /// look again for what it was asked, because pictures were read since.
    pub(super) fn pictures_read_since(&mut self, found: &Found, ui: &egui::Ui) -> bool {
        self.read_next_picture();
        if found.search.is_none() || found.seen == self.tools.texts.news {
            return false;
        }
        // Not with every single one: they come several in a second.
        let wait = found.at + 0.5 - self.time;
        if wait <= 0.0 && super::history::rows_may_move(ui) {
            return true;
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(wait.max(0.2)));
        false
    }

    fn picture_texts_file(&self) -> PathBuf {
        self.env.profile.join(kept::FILE_NAME)
    }

    /// Whether a picture is found by what can be read on it.
    pub fn reads_pictures(&self) -> bool {
        let setting = self.config.get(SETTING).and_then(Value::as_bool);
        setting.unwrap_or(true)
    }

    /// The setting was switched off: nothing of what was read stays.
    pub fn forget_picture_texts(&mut self) {
        let reading = &mut self.tools.texts;
        if let Some(store) = reading.store.take() {
            store.close();
        }
        reading.known.clear();
        reading.waiting.clear();
        reading.round += 1;
        reading.news += 1;
        kept::remove(&self.picture_texts_file());
    }

    /// A history window was closed. With the last one goes what is kept of the texts
    /// outside their file.
    pub(super) fn history_window_closed(&mut self) {
        let windows = &mut self.tools;
        if windows.has::<HistoryWindow>() || windows.has::<ImageHistoryWindow>() {
            return;
        }
        let reading = &mut self.tools.texts;
        reading.known = Texts::new();
        reading.waiting = Vec::new();
        reading.round += 1;
    }

    /// The picture of an entry was given another name.
    pub(super) fn picture_renamed(&mut self, from: &str, to: &str) {
        let reading = &mut self.tools.texts;
        if let Some(text) = reading.known.remove(from) {
            reading.known.insert(to.to_string(), text);
        }
        for path in reading.waiting.iter_mut().filter(|path| *path == from) {
            *path = to.to_string();
        }
        if let Some(Err(error)) = reading.store.as_ref().map(|store| store.rename(from, to)) {
            log::warn!("The text of a picture could not be kept: {error}");
        }
    }

    /// Entries were deleted from the history, and `left` are all there are now.
    pub(super) fn forget_pictures_of(&mut self, gone: &[HistoryItem], left: &[HistoryItem]) {
        let path = |item: &HistoryItem| item.file_path.clone();
        let left: HashSet<String> = left.iter().map(path).collect();
        let gone = gone.iter().map(path);
        let gone: HashSet<String> = gone.filter(|path| !left.contains(path)).collect();
        let reading = &mut self.tools.texts;
        reading.known.retain(|path, _| !gone.contains(path));
        reading.waiting.retain(|path| !gone.contains(path));
        if let Some(Err(error)) = reading.store.as_ref().map(|store| store.forget(&gone)) {
            log::warn!("The texts of pictures could not be deleted: {error}");
        }
    }

    /// "Copy > Text" of a picture: what can be read on it.
    pub(super) fn copy_text_on(&mut self, path: String) {
        if let Some(known) = self.tools.texts.known.get(&path) {
            let text = known.text().to_string();
            self.effects.push(Effect::CopyText(text));
            return;
        }
        let reader = self.private_data_reader();
        self.rt.spawn_blocking(move || {
            let read = caught(|| {
                let image = image_decode::open(Path::new(&path)).map_err(|e| e.to_string())?;
                reader.text(&image.into_rgba8())
            });
            let text = read.unwrap_or_else(|_| Ok(String::new()));
            move |state: &mut AppState, _ctx: &egui::Context| {
                let text = match text {
                    Ok(text) if text.is_empty() => t(port::HistoryNoTextOnPicture).to_string(),
                    Ok(text) => return state.effects.push(Effect::CopyText(text)),
                    Err(error) => return state.show_error(&error),
                };
                let message = MessageBox::new("Modlight", &text, MessageIcon::Information);
                state.uploads.windows.messages.push_back(message);
            }
        });
    }

    /// A window has read the history, `items` being all of it.
    pub(super) fn read_pictures_of(&mut self, items: &[HistoryItem]) {
        let reads = self.reads_pictures() && !self.env.qa;
        let reading = &mut self.tools.texts;
        reading.round += 1;
        reading.waiting.clear();
        if !reads {
            return;
        }
        let paths = items.iter().map(|item| &item.file_path);
        let paths: Vec<String> = paths.filter(|p| is_picture_file(p)).cloned().collect();
        let (round, store) = (reading.round, reading.store.clone());
        let file = self.picture_texts_file();
        let system = self.mode == crate::app::Mode::Normal;
        self.rt.spawn_blocking(move || {
            if system {
                // Asked for the first time it takes a moment.
                super::ocr::use_vision_languages();
            }
            let store = store.map_or_else(|| PictureTexts::open(&file).map(Arc::new), Ok);
            let found = store.and_then(|store| {
                let known = store.look_up(paths)?;
                let texts = known.texts.into_iter();
                let texts: Texts = texts.map(|(p, t)| (p, PictureText::new(t))).collect();
                Ok((store, texts, known.unread))
            });
            move |state: &mut AppState, _ctx: &egui::Context| {
                let reading = &mut state.tools.texts;
                if reading.round != round {
                    return;
                }
                reading.looked_up = round;
                let new = std::mem::take(&mut reading.waiting);
                match found {
                    Ok((store, known, mut waiting)) => {
                        waiting.reverse();
                        waiting.extend(new);
                        reading.store = Some(store);
                        reading.known = known;
                        reading.waiting = waiting;
                        reading.news += 1;
                    }
                    Err(error) => log::warn!("The texts of pictures could not be read: {error}"),
                }
            }
        });
    }

    /// These came into the list of a window since, the newest first.
    pub(super) fn read_new_pictures(&mut self, items: &[HistoryItem]) {
        let reads = self.reads_pictures() && !self.env.qa;
        let reading = &mut self.tools.texts;
        if !reads || (reading.store.is_none() && reading.looked_up == reading.round) {
            return;
        }
        for path in items.iter().rev().map(|item| &item.file_path) {
            let had = reading.known.contains_key(path) || reading.waiting.contains(path);
            if is_picture_file(path) && !had {
                reading.waiting.push(path.clone());
            }
        }
    }

    /// Reads the next picture. A window asks for it whenever it is drawn, so that nothing
    /// is read while none is open.
    fn read_next_picture(&mut self) {
        let reading = &mut self.tools.texts;
        let ready = !reading.busy && reading.looked_up == reading.round;
        let Some(store) = reading.store.clone().filter(|_| ready) else {
            return;
        };
        let Some(path) = reading.waiting.pop() else {
            return;
        };
        reading.busy = true;
        let round = reading.round;
        let reader = self.private_data_reader();
        self.rt.spawn_blocking(move || {
            let read = read(&reader, &store, &path);
            move |state: &mut AppState, _ctx: &egui::Context| {
                let reading = &mut state.tools.texts;
                reading.busy = false;
                if reading.round != round {
                    return;
                }
                match read {
                    Ok(text) if text.is_empty() => {}
                    Ok(text) => {
                        reading.known.insert(path, PictureText::new(text));
                        reading.news += 1;
                    }
                    // The next one would fail like it.
                    Err(error) => {
                        log::warn!("The text of a picture could not be read: {error}");
                        reading.waiting.clear();
                    }
                }
            }
        });
    }
}

fn read(reader: &PrivateDataReader, store: &PictureTexts, path: &str) -> Result<String, String> {
    let Some(stamp) = Stamp::of(Path::new(path)) else {
        return Ok(String::new());
    };
    let read = caught(|| match image_decode::open(Path::new(path)) {
        Ok(image) => reader.text(&image.into_rgba8()),
        Err(error) => {
            log::info!("{path}: {error}");
            Ok(String::new())
        }
    });
    // No picture after all: it is not tried again.
    let text = read.unwrap_or_else(|_| Ok(String::new()))?;
    if let Err(error) = store.put(path, stamp, &text) {
        log::warn!("The text of a picture could not be kept: {error}");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use modlight_core::history::HistoryStore;

    use super::super::{ToolWindow, with_window};
    use super::*;

    /// The app with a history of two pictures and a text, one of the pictures being
    /// `known` already.
    fn state(folder: &Path, known: &str) -> AppState {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        state.env.qa = false;
        state.mode = crate::app::Mode::Headless;
        state.env.profile = folder.to_path_buf();
        let path = |name: &str| folder.join(name).to_string_lossy().into_owned();
        let picture = image::RgbaImage::from_pixel(60, 40, image::Rgba([250, 250, 250, 255]));
        picture.save(path("Screenshot 1.png")).unwrap();
        picture.save(path("Screenshot 2.png")).unwrap();
        std::fs::write(path("faktura.txt"), "not a picture").unwrap();
        let store = HistoryStore::open(folder.join("History.db")).unwrap();
        let names = ["Screenshot 1.png", "Screenshot 2.png", "faktura.txt"];
        let mut items = names.map(|name| HistoryItem {
            file_name: name.into(),
            file_path: path(name),
            date_time: Some(chrono::Utc::now()),
            url: "https://files.example.com/a".into(),
            ..HistoryItem::default()
        });
        assert_eq!(store.append(&mut items).unwrap(), 3);
        state.uploads.tasks.history = Some(Arc::new(store));
        let texts = PictureTexts::open(&folder.join(kept::FILE_NAME)).unwrap();
        let stamp = Stamp::of(Path::new(&path(names[0]))).unwrap();
        texts.put(&path(names[0]), stamp, known).unwrap();
        state
    }

    fn window(state: &mut AppState) -> &mut ImageHistoryWindow {
        state.tools.first_mut().expect("the window")
    }

    /// Frames of the window, until `done`.
    fn draw(state: AppState, done: impl Fn(&mut AppState) -> bool) -> AppState {
        let mut harness = crate::media::render(state, |ui, state: &mut AppState| {
            state.time = ui.input(|i| i.time);
            for completion in state.rt.drain() {
                completion(state, ui.ctx());
            }
            if let Some(key) = state.tools.windows.last().map(|hosted| hosted.key) {
                with_window(state, key, |window: &mut ImageHistoryWindow, state| {
                    window.ui(ui, state)
                });
            }
        });
        let started = std::time::Instant::now();
        while !done(harness.state_mut()) {
            assert!(started.elapsed().as_secs() < 20, "nothing came of it");
            std::thread::sleep(std::time::Duration::from_millis(5));
            harness.step();
        }
        harness.into_state()
    }

    fn names(state: &mut AppState) -> Vec<String> {
        let window = window(state);
        let listed = window.filtered.iter();
        listed
            .map(|i| window.data.items[*i].file_name.clone())
            .collect()
    }

    /// A picture was found by its name and its tags alone. The one read before is found at
    /// once, the other as soon as it was read, and what was chosen stays chosen.
    #[test]
    fn a_picture_is_found_by_the_text_on_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = state(folder.path(), "Sklep Żółw\nFaktura 12");
        state.tools.qa_ocr_text = Some("Kwota: 100 zł\nFaktura 13/2026".into());
        state.find_pictures("faktura".into());
        let mut state = draw(state, |state| {
            // The one read before is the older one, so the last. On a busy computer the other
            // may be read before the first frame.
            let window = window(state);
            if window.selected.is_empty()
                && let Some(known) = window.filtered.last()
            {
                window.selected = vec![window.data.items[*known].id];
            }
            window.filtered.len() == 2
        });
        assert_eq!(names(&mut state), ["Screenshot 2.png", "Screenshot 1.png"]);
        assert_eq!(state.tools.texts.left(), 0);
        let texts = std::mem::take(&mut state.tools.texts.known);
        let window = window(&mut state);
        assert_eq!(
            window.selected.len(),
            1,
            "the first one found is chosen still"
        );
        let items = window.data.items.clone();
        let mut line = |at: usize| window.data.found.line(&items[at], &texts);
        assert_eq!(line(1).as_deref(), Some("Faktura 13/2026"));
        assert_eq!(line(2).as_deref(), Some("Faktura 12"));

        // It is known the next time.
        let store = state.tools.texts.store.clone().unwrap();
        let known = store.look_up(items.iter().map(|i| i.file_path.clone()).collect());
        let known = known.unwrap();
        assert_eq!(
            (known.texts.len(), known.unread.len()),
            (2, 1),
            "the .txt is no picture"
        );

        // One that is captured while the window is open is read as well.
        state.tools.texts.known = texts;
        let path = folder.path().join("Screenshot 3.png");
        std::fs::copy(folder.path().join("Screenshot 2.png"), &path).unwrap();
        let history = state.uploads.tasks.history.clone().unwrap();
        let mut item = HistoryItem {
            file_name: "Screenshot 3.png".into(),
            file_path: path.to_string_lossy().into_owned(),
            ..items[1].clone()
        };
        history.append_item(&mut item).unwrap();
        state.history_grew();
        let mut state = draw(state, |state| names(state).len() == 3);
        assert_eq!(names(&mut state)[0], "Screenshot 3.png");
        assert_eq!(state.tools.texts.left(), 0);
    }

    /// Switched off, the texts are gone from the disk and no picture is read.
    #[test]
    fn what_was_read_goes_with_the_setting() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = state(folder.path(), "Faktura 12");
        state.tools.qa_ocr_text = Some("Faktura 13".into());
        state.find_pictures("faktura".into());
        let mut state = draw(state, |state| names(state).len() == 2);
        let late = state.tools.texts.store.clone().unwrap();
        state.config.set(SETTING, Value::Bool(false));
        state.forget_picture_texts();
        assert!(!folder.path().join(kept::FILE_NAME).exists());
        let path = folder.path().join("Screenshot 1.png");
        let stamp = Stamp::of(&path).unwrap();
        late.put(&path.to_string_lossy(), stamp, "late").unwrap();

        let state = draw(state, |state| names(state).is_empty());
        let mut state = draw(state, |state| {
            shared_refresh(state);
            window(state).data.loaded
        });
        assert_eq!(state.tools.texts.left(), 0);
        assert!(names(&mut state).is_empty());
        assert!(!folder.path().join(kept::FILE_NAME).exists());
    }

    /// A picture that was given another name while it was looked for left the list, and
    /// a deleted entry left its text on the disk.
    #[test]
    fn the_text_goes_with_its_picture() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = state(folder.path(), "Faktura 12");
        state.tools.qa_ocr_text = Some("Faktura 13".into());
        state.config.set(
            "ImageHistorySettings",
            serde_json::json!({ "Favorites": true }),
        );
        state.find_pictures("faktura".into());
        let mut state = draw(state, |state| names(state).len() == 2);
        let file = folder.path().join("HistoryTexts.db");
        let kept = || {
            let texts = PictureTexts::open(&file).unwrap();
            let paths = ["Screenshot 1.png", "Screenshot 2.png", "zrzut.png"];
            let paths = paths.map(|name| folder.path().join(name).to_string_lossy().into_owned());
            let known = texts.look_up(paths.to_vec()).unwrap().texts;
            paths.map(|path| known.get(&path).cloned().unwrap_or_default())
        };
        let key = state.tools.windows.last().unwrap().key;
        with_window(&mut state, key, |window: &mut ImageHistoryWindow, state| {
            use super::super::history::{Act, Modal, Prompt, PromptAction, confirm, run};
            let id = window.data.items[window.filtered[0]].id;
            window.selected = vec![id];
            run(window, state, Act::Rename);
            let Some(Modal::Prompt(mut prompt)) = window.data.modal.take() else {
                panic!("the name is asked for");
            };
            prompt.input = Some("zrzut".into());
            confirm(window, state, prompt);
            assert_eq!(window.filtered.len(), 2, "found by its text still");
            run(window, state, Act::CopyText);
            assert!(
                matches!(state.effects.last(), Some(Effect::CopyText(text)) if text == "Faktura 13")
            );
            assert_eq!(kept(), ["Faktura 12", "", "Faktura 13"]);
            let prompt = Prompt {
                title: String::new(),
                message: String::new(),
                confirm: String::new(),
                input: None,
                chosen: false,
                action: PromptAction::Delete {
                    ids: vec![id],
                    files: false,
                },
            };
            confirm(window, state, prompt);
            assert_eq!(kept(), ["Faktura 12", "", ""]);
        });

        // The search from outside was among all pictures; the switch is as it was. What was
        // read is not held in memory once the window is closed.
        let mut hosted = state.tools.windows.pop().unwrap();
        hosted.window.closed(&mut state);
        let settings = state.config.get("ImageHistorySettings").unwrap();
        assert_eq!(settings["Favorites"], true);
        assert!(state.tools.texts.known.is_empty());
    }

    /// "Copy > Text" did nothing for a picture. It is read when it was not yet, also with
    /// the setting off, and nothing of that is kept.
    #[test]
    fn the_text_on_a_picture_is_copied() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = state(folder.path(), "Faktura 12");
        state.config.set(SETTING, Value::Bool(false));
        let copy = |state: &mut AppState, name: &str| {
            let path = folder.path().join(name).to_string_lossy().into_owned();
            state.copy_text_on(path);
            crate::myspace::actions::tests::settle(state, |state| {
                !state.effects.is_empty() || !state.uploads.windows.messages.is_empty()
            });
        };
        state.tools.qa_ocr_text = Some("Kwota: 100 zł".into());
        copy(&mut state, "Screenshot 2.png");
        let copied = state.effects.pop();
        assert!(matches!(copied, Some(Effect::CopyText(text)) if text == "Kwota: 100 zł"));
        state.tools.qa_ocr_text = None;
        copy(&mut state, "Screenshot 2.png");
        assert!(state.effects.is_empty());
        let said = state.uploads.windows.messages.pop_back().unwrap();
        assert_eq!(said.text, t(port::HistoryNoTextOnPicture));
    }

    fn shared_refresh(state: &mut AppState) {
        let key = state.tools.windows.last().unwrap().key;
        with_window(state, key, |window: &mut ImageHistoryWindow, state| {
            super::super::history::refresh(window, state);
        });
    }
}

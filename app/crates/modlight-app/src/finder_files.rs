//! Not upstream: what the search through the app (`finder`) finds that is not the app's own: the
//! files of My space, which the server looks through, and the files of the history, by their
//! names and by what can be read on the pictures (`picture_texts`). Both are looked through a
//! moment after the last letter and away from the window's thread, and what comes for other
//! words than those in the field by then is dropped.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use modlight_api::{UploadPage, UploadQuery};
use modlight_core::history::{HistoryItem, HistoryStore};
use modlight_core::icons;
use modlight_core::image_decode::is_picture_file;
use modlight_core::l10n::{capture, port, s, t};
use modlight_core::library::CloudFile;
use modlight_core::names::file_helpers;
use modlight_core::picture_texts::{self as kept, PictureTexts};
use modlight_tools::history_search::{PictureText, Search, Texts};
use tokio_util::sync::CancellationToken;

use crate::commands::Command;
use crate::finder::{Found, Kind};
use crate::media::decode_still;
use crate::myspace::search::matches;
use crate::state::{AppState, Effect};
use crate::tools::boxes::caught;
use crate::tools::image_history::thumbnail;

/// The most rows of either.
const MOST: usize = 5;
/// How long after the last key they are looked for.
const PAUSE: f64 = 0.2;
/// Fewer letters are in nearly every name.
const SHORTEST: usize = 2;
/// The picture of a row has this many pixels a side at most.
const PICTURE: u32 = 96;

/// A file among the rows.
#[derive(Clone, Debug)]
struct Thing {
    row: Found,
    /// Its address, and the code in it of a file of My space.
    link: String,
    code: String,
    picture: Option<Picture>,
    /// Among the files of My space already.
    twice: bool,
}

#[derive(Clone, Debug)]
enum Picture {
    /// The preview the server makes.
    Server {
        code: String,
        url: String,
    },
    Disk(String),
}

/// The files that were found, while the search is open.
#[derive(Default)]
pub struct Things {
    /// The words they are looked for by, and when that begins.
    words: String,
    due: Option<f64>,
    asked: Question,
    files: Vec<Thing>,
    captures: Vec<Thing>,
    /// Read once, with the first words.
    history: Option<Arc<History>>,
    reading: bool,
    /// By the rows' ids; None while it is on its way, and for one that has none.
    pictures: HashMap<String, Option<TextureHandle>>,
}

/// What is on its way for the words. It ends when other ones are asked for, or nobody does.
#[derive(Default)]
struct Question(CancellationToken);

impl Drop for Question {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl Things {
    /// The rows: the files of My space, then the captures that are not among them.
    pub(crate) fn rows(&self) -> impl Iterator<Item = &Found> {
        self.shown().map(|thing| &thing.row)
    }

    fn shown(&self) -> impl Iterator<Item = &Thing> {
        let captures = self.captures.iter().filter(|capture| !capture.twice);
        self.files.iter().chain(captures.take(MOST))
    }

    /// What was captured and sent is in both: one row for it, that of My space.
    pub fn settle(&mut self) {
        for capture in &mut self.captures {
            capture.twice = self.files.iter().any(|file| file.is_at(&capture.link));
        }
    }

    pub fn picture(&self, id: &str) -> Option<&TextureHandle> {
        self.pictures.get(id)?.as_ref()
    }

    /// The field says something else now.
    pub fn changed(&mut self, typed: &str, now: f64) {
        if typed == self.words {
            return;
        }
        self.words = typed.to_string();
        self.asked = Question::default();
        let enough = self.are_enough();
        self.due = enough.then_some(now + PAUSE);
        // Those that have the new words too stay until the answer is there.
        let fits = |thing: &Thing| {
            let row = &thing.row;
            enough && matches(&format!("{} {}", row.label, row.place), typed)
        };
        self.files.retain(fits);
        self.captures.retain(fits);
        self.settle();
    }

    /// Whether the words are to be looked for by now: the pause after the last key is over.
    fn waits(&self) -> bool {
        self.due.is_none() && self.are_enough()
    }

    fn are_enough(&self) -> bool {
        self.words.chars().filter(|c| !c.is_whitespace()).count() >= SHORTEST
    }

    /// QA renders: these were found, the files with the pictures of the grid.
    pub fn qa(words: &str, state: &AppState, items: Vec<(HistoryItem, Option<String>)>) -> Things {
        let files = state.space.files.iter().map(|entry| &entry.file);
        let files = files.filter(|file| matches(&file.name, words)).take(MOST);
        let pictures = files.clone().map(|file| {
            let picture = state.media.thumbs.get(&file.id).cloned();
            (format!("file-{}", file.id), picture)
        });
        Things {
            words: words.to_string(),
            files: files
                .clone()
                .map(|file| state.found_file(file, words))
                .collect(),
            captures: state.found_captures(items),
            pictures: pictures.collect(),
            ..Things::default()
        }
    }

    /// Tests: one of them is not there.
    #[cfg(test)]
    pub fn qa_without(&mut self, id: &str) {
        self.files.retain(|thing| thing.row.id != id);
        self.captures.retain(|thing| thing.row.id != id);
    }

    /// QA renders: the picture of one of the history.
    pub fn qa_picture(&mut self, item: i64, picture: &TextureHandle) {
        let id = format!("capture-{item}");
        self.pictures.insert(id, Some(picture.clone()));
    }
}

impl Thing {
    /// Whether this file of My space is what `link` leads to.
    fn is_at(&self, link: &str) -> bool {
        let parsed = |link: &str| url::Url::parse(link).ok();
        let (Some(own), Some(other)) = (parsed(&self.link), parsed(link)) else {
            return false;
        };
        // The page, the file itself or a short form: the code is a part of all of them.
        let is_code = |part: &str| {
            part == self.code
                || part
                    .split_once('.')
                    .is_some_and(|(name, _)| name == self.code)
        };
        !self.code.is_empty()
            && own.host_str() == other.host_str()
            && other
                .path_segments()
                .is_some_and(|mut parts| parts.any(is_code))
    }
}

/// The files of the history, the newest first, and what can be read on the pictures.
struct History {
    items: Vec<HistoryItem>,
    texts: Texts,
}

impl History {
    fn read(store: &HistoryStore, texts: Option<PathBuf>) -> Option<History> {
        let load = store.load();
        let mut items = load
            .inspect_err(|error| log::warn!("The history could not be searched: {error}"))
            .ok()?;
        items.retain(|item| !item.file_path.trim().is_empty());
        items.reverse();
        // Read by the history's windows. Without one there is no file yet.
        let texts = texts.filter(|file| file.is_file()).and_then(|file| {
            let texts = PictureTexts::open(&file).and_then(|kept| kept.texts());
            texts
                .inspect_err(|error| log::warn!("The texts of pictures were not read: {error}"))
                .ok()
        });
        let texts = texts.unwrap_or_default().into_iter();
        Some(History {
            items,
            texts: texts.map(|(p, text)| (p, PictureText::new(text))).collect(),
        })
    }

    /// The newest files with these words, each with the line on it that has them.
    fn find(&self, words: &str) -> Vec<(HistoryItem, Option<String>)> {
        let Some(search) = Search::new(words) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        self.items
            .iter()
            .filter(|item| search.finds(item, &self.texts))
            // One that was sent again has several entries.
            .filter(|item| seen.insert(item.file_path.as_str()))
            .filter(|item| Path::new(&item.file_path).is_file())
            // Some of them may be among the files of My space.
            .take(2 * MOST)
            .map(|item| (item.clone(), search.line(item, &self.texts)))
            .collect()
    }
}

/// A file of My space to be shown there, with the words it was found by.
#[derive(Clone, Debug, PartialEq)]
pub struct FoundFile {
    pub id: String,
    pub name: String,
    pub words: String,
}

impl AppState {
    /// Once a frame while the search is open: the pause after the last key may be over.
    pub(crate) fn look_for_things(&mut self, things: &mut Things, ctx: &Context) {
        let Some(due) = things.due else {
            return;
        };
        if self.time < due {
            let left = std::time::Duration::from_secs_f64((due - self.time).max(0.01));
            ctx.request_repaint_after(left);
            return;
        }
        things.due = None;
        if self.env.qa {
            return;
        }
        self.ask_for_files(things);
        self.look_through_history(things);
    }

    fn ask_for_files(&mut self, things: &Things) {
        let Some(credential) = self.credential() else {
            return;
        };
        let (api, stop) = (self.api.clone(), things.asked.0.clone());
        let words = things.words.clone();
        let query = UploadQuery {
            page: 1,
            per_page: MOST as i64,
            search: Some(words.clone()),
            ..UploadQuery::default()
        };
        self.rt.spawn(async move {
            let answer = tokio::select! {
                () = stop.cancelled() => None,
                answer = api.get_uploads(&credential, &query) => Some(answer),
            };
            move |state: &mut AppState, _ctx: &Context| match answer {
                Some(Ok(page)) if !stop.is_cancelled() => state.files_found(page, &words),
                // The row that looks for them in My space says there what is wrong.
                Some(Err(error)) => log::info!("The files could not be searched: {error}"),
                _ => {}
            }
        });
    }

    fn files_found(&mut self, page: UploadPage, words: &str) {
        let files = page.items.unwrap_or_default().into_iter();
        let files = files.map(CloudFile::new);
        let files: Vec<Thing> = files
            .filter(|file| !file.id.is_empty())
            .map(|file| self.found_file(&file, words))
            .collect();
        if let Some(finder) = self.finder.as_mut() {
            finder.things_change(|things| things.files = files);
            self.load_row_pictures();
        }
    }

    fn found_file(&self, file: &CloudFile, words: &str) -> Thing {
        let folder = self.space.folder_name_for(file.folder_id.as_deref());
        let folder = if folder.is_empty() {
            t(s::MainWindow_TabMySpace).to_string()
        } else {
            folder
        };
        let shows = Command::ShowFoundFile(FoundFile {
            id: file.id.clone(),
            name: file.name.clone(),
            words: words.to_string(),
        });
        let place = with_age(&folder, &file.age_text(self.env.now()));
        let mut row = Found::new(Kind::File, file.icon, &file.name, &place, "").doing([shows]);
        row.id = format!("file-{}", file.id);
        // As it is written, with dots at its end too.
        row.label.clone_from(&file.name);
        if file.has_link() {
            let copy = Command::CopyFoundLink(file.copy_link.clone());
            row.copies = Some((port::FinderKeysCopyLink, copy));
        }
        Thing {
            row,
            link: file.open_link.clone(),
            code: file.code.clone(),
            picture: (!file.thumbnail_url.is_empty()).then(|| Picture::Server {
                code: file.code.clone(),
                url: file.thumbnail_url.clone(),
            }),
            twice: false,
        }
    }

    fn look_through_history(&mut self, things: &mut Things) {
        // The read that goes on looks for these words afterwards.
        if things.reading {
            return;
        }
        let (known, store) = (things.history.clone(), self.history_store());
        if known.is_none() && store.is_none() {
            return;
        }
        things.reading = known.is_none();
        let texts = self.reads_pictures();
        let texts = texts.then(|| self.env.profile.join(kept::FILE_NAME));
        let (stop, words) = (things.asked.0.clone(), things.words.clone());
        self.rt.spawn_blocking(move || {
            let read = || History::read(store.as_deref()?, texts).map(Arc::new);
            let (history, found) = caught(|| {
                let history = known.or_else(read);
                let here = history.as_ref().filter(|_| !stop.is_cancelled());
                let found = here.map(|history| history.find(&words));
                (history, found.unwrap_or_default())
            })
            .unwrap_or_default();
            move |state: &mut AppState, _ctx: &Context| {
                let Some(mut finder) = state.finder.take() else {
                    return;
                };
                let things = &mut finder.things;
                let was_read = std::mem::take(&mut things.reading) && history.is_some();
                things.history = things.history.take().or(history);
                if !stop.is_cancelled() {
                    let captures = state.found_captures(found);
                    finder.things_change(|things| things.captures = captures);
                } else if was_read && things.waits() {
                    // Other words were typed while it was read.
                    state.look_through_history(things);
                }
                state.finder = Some(finder);
                state.load_row_pictures();
            }
        });
    }

    fn found_captures(&self, found: Vec<(HistoryItem, Option<String>)>) -> Vec<Thing> {
        let now = self.env.now();
        let pictures = found.iter().map(|(item, _)| &item.file_path);
        let pictures: Vec<PathBuf> = pictures
            .filter(|path| is_picture_file(path))
            .map(PathBuf::from)
            .collect();
        let thing = |(item, line): (HistoryItem, Option<String>)| {
            let path = PathBuf::from(&item.file_path);
            let is_picture = is_picture_file(&item.file_path);
            let link = item.url.trim().to_string();
            let copies = if !link.is_empty() {
                let copy = Command::CopyFoundLink(link.clone());
                Some((port::FinderKeysCopyLink, copy))
            } else if is_picture {
                let copy = Command::CopyFoundPicture(path.clone());
                Some((port::FinderKeysCopyPicture, copy))
            } else {
                None
            };
            // The menu's name for it, which has dots in English.
            let history = || {
                t(s::MainMenuBuilder_History)
                    .trim_end_matches('.')
                    .to_string()
            };
            let of = line.unwrap_or_else(history);
            let place = with_age(&of, &modlight_core::format::age_of(item.date_time, now));
            let icon = if is_picture {
                icons::IMAGE
            } else {
                modlight_tools::history::icon(&item)
            };
            let opens = Command::OpenFoundCapture(path, pictures.clone());
            let mut row = Found::new(Kind::File, icon, &item.file_name, &place, "").doing([opens]);
            row.id = format!("capture-{}", item.id);
            row.label.clone_from(&item.file_name);
            row.copies = copies;
            Thing {
                row,
                link,
                code: String::new(),
                picture: is_picture.then_some(Picture::Disk(item.file_path)),
                twice: false,
            }
        };
        found.into_iter().map(thing).collect()
    }

    /// The pictures of the rows that have none yet.
    fn load_row_pictures(&mut self) {
        let credential = self.credential();
        // What an account has encrypted and locked has no pictures to show.
        let credential = credential.filter(|_| !self.vault.is_locked());
        if let Some(credential) = &credential {
            self.media.serve_host(&credential.host);
        }
        let Some(finder) = self.finder.as_mut() else {
            return;
        };
        let things = &mut finder.things;
        let new = things.shown().filter_map(|thing| {
            let id = &thing.row.id;
            let new = !things.pictures.contains_key(id);
            Some((id.clone(), thing.picture.clone().filter(|_| new)?))
        });
        let new: Vec<(String, Picture)> = new.collect();
        for (id, picture) in new {
            things.pictures.insert(id.clone(), None);
            match (picture, credential.clone()) {
                (Picture::Disk(path), _) => self.rt.spawn_blocking(move || {
                    let picture = caught(|| thumbnail(&path, PICTURE, PICTURE));
                    let picture = picture.ok().flatten().map(|picture| {
                        let size = [picture.width() as usize, picture.height() as usize];
                        ColorImage::from_rgba_unmultiplied(size, picture.as_raw())
                    });
                    move |state: &mut AppState, ctx: &Context| state.row_picture(ctx, id, picture)
                }),
                (Picture::Server { code, url }, Some(credential)) => {
                    let (api, cache) = (self.api.clone(), self.media.bytes.clone());
                    self.rt.spawn(async move {
                        let mut bytes = cache.get(&code);
                        if bytes.is_none() {
                            let answer = api.get_thumbnail(&credential, &url).await;
                            bytes = answer.ok().flatten().map(Arc::new);
                            if let Some(bytes) = &bytes {
                                cache.put(&code, bytes.clone());
                            }
                        }
                        let picture = bytes.and_then(|bytes| decode_still(&bytes, PICTURE));
                        move |state: &mut AppState, ctx: &Context| {
                            state.row_picture(ctx, id, picture)
                        }
                    });
                }
                (Picture::Server { .. }, None) => {}
            }
        }
    }

    fn row_picture(&mut self, ctx: &Context, id: String, picture: Option<ColorImage>) {
        if let (Some(finder), Some(picture)) = (self.finder.as_mut(), picture) {
            let name = format!("finder-{id}");
            let texture = ctx.load_texture(name, picture, TextureOptions::LINEAR);
            finder.things.pictures.insert(id, Some(texture));
        }
    }

    /// My space with the words the file was found by, and its details as soon as it is listed.
    pub fn show_found_file(&mut self, file: FoundFile) {
        self.find_files(file.words.clone());
        self.space.search.shows = Some(file);
    }

    /// The first page for the words in the field is there.
    pub(crate) fn show_file_of_search(&mut self, ctx: &Context) {
        let file = self.space.search.shows.take();
        // Not when something else was typed there meanwhile.
        let needle = &self.space.search.needle;
        let Some(file) = file.filter(|file| file.words.trim() == needle) else {
            return;
        };
        if self.space.file(&file.id).is_some() {
            self.space.select_file(&file.id);
            self.show_details(&file.id, ctx);
        } else if file.words != file.name {
            // My space lists in another order, and it is on a later page: by its whole name.
            self.show_found_file(FoundFile {
                words: file.name.clone(),
                ..file
            });
        }
    }

    /// A file of the history: a picture in the viewer, among the others that were found, and
    /// anything else as the image history opens it, but that a program is not started.
    pub fn open_found_capture(&mut self, path: PathBuf, pictures: Vec<PathBuf>) {
        let name = path.to_string_lossy().into_owned();
        if let Some(at) = pictures.iter().position(|picture| *picture == path) {
            self.open_image_viewer_files(&pictures, at);
        } else if file_helpers::is_text_file(&name) || file_helpers::is_video_file(&name) {
            self.effects.push(Effect::OpenFile(path));
        } else {
            self.effects.push(Effect::Reveal(path));
        }
    }

    pub fn copy_found_link(&mut self, link: &str) {
        self.copy_text(link);
        self.notice(icons::COPY, t(port::FinderLinkCopied), link, false);
    }

    pub fn copy_found_picture(&mut self, path: PathBuf) {
        self.rt.spawn_blocking(move || {
            let picture = crate::tools::files::read_image(&path);
            let scale = modlight_core::density::of_file(&path);
            move |state: &mut AppState, _ctx: &Context| match picture {
                Ok(picture) => {
                    let copy = Effect::CopyImage(Arc::new(picture), scale);
                    state.effects.push(copy);
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    state.notice(icons::COPY, t(capture::ImageCopied), &name, false);
                }
                Err(error) => state.show_error(&error),
            }
        });
    }
}

/// "Invoices  ·  2 days ago".
fn with_age(place: &str, age: &str) -> String {
    if age.is_empty() {
        place.to_string()
    } else {
        format!("{place}  ·  {age}")
    }
}

#[cfg(test)]
mod tests {
    use modlight_core::picture_texts::Stamp;

    use super::*;
    use crate::finder::Finder;
    use crate::myspace::actions::tests::{Shelf, settle};
    use crate::myspace::search::SortBy;

    /// The search says `words`, a second after it said something else.
    fn say(state: &mut AppState, words: &str) {
        // Nobody is asked in QA.
        state.env.qa = false;
        let mut finder = state.finder.take().unwrap_or_else(|| Finder::new(state));
        finder.text = words.into();
        let ctx = Context::default();
        finder.follow(state, &ctx);
        state.time += 1.0;
        finder.follow(state, &ctx);
        state.finder = Some(finder);
    }

    fn names(state: &AppState) -> Vec<&str> {
        let things = &state.finder.as_ref().expect("the search is open").things;
        things.rows().map(|row| row.label.as_str()).collect()
    }

    fn searches(shelf: &std::sync::Mutex<Shelf>) -> usize {
        let asked = &shelf.lock().unwrap().asked;
        asked.iter().filter(|r| r.contains("search=")).count()
    }

    /// The app with a history in `folder`: the files that are there, and one that is not.
    fn history(state: &mut AppState, folder: &Path, rows: &[(&str, &str)]) {
        state.env.qa = false;
        state.mode = crate::app::Mode::Headless;
        state.env.profile = folder.to_path_buf();
        let store = HistoryStore::open(folder.join("History.db")).unwrap();
        let path = |name: &str| folder.join(name).to_string_lossy().into_owned();
        let item = |(name, url): &(&str, &str)| HistoryItem {
            file_name: name.to_string(),
            file_path: path(name),
            date_time: Some(chrono::Utc::now()),
            url: url.to_string(),
            ..HistoryItem::default()
        };
        let mut items: Vec<HistoryItem> = rows.iter().map(item).collect();
        for (name, _) in rows.iter().filter(|(name, _)| !name.starts_with("gone")) {
            let picture = image::RgbaImage::from_pixel(60, 40, image::Rgba([250, 9, 9, 255]));
            picture.save(path(name)).unwrap();
        }
        store.append(&mut items).unwrap();
        state.uploads.tasks.history = Some(Arc::new(store));
    }

    /// The server is asked once somebody stops typing, not for a single letter, and what it
    /// found stays while more letters of the same name are typed.
    #[test]
    fn the_files_come_after_the_last_letter() {
        let files = [
            ("faktura-maj", None, false),
            ("faktura-lipiec", Some("one"), false),
            ("tatry", None, false),
            ("faktura-stara", None, true),
        ];
        let (mut state, shelf) = Shelf::new(&files, &["one"]).serve();
        say(&mut state, "f");
        assert_eq!(searches(&shelf), 0);
        let mut finder = state.finder.take().unwrap();
        finder.text = "fakt".into();
        finder.follow(&mut state, &Context::default());
        state.finder = Some(finder);
        assert!(names(&state).is_empty());
        say(&mut state, "faktura");
        settle(&mut state, |s| names(s).len() == 2);
        assert_eq!(names(&state), ["faktura-maj.png", "faktura-lipiec.png"]);
        assert_eq!(searches(&shelf), 1, "{:?}", shelf.lock().unwrap().asked);

        let mut finder = state.finder.take().unwrap();
        finder.text = "faktura l".into();
        finder.follow(&mut state, &Context::default());
        state.finder = Some(finder);
        assert_eq!(names(&state), ["faktura-lipiec.png"]);
        assert_eq!(searches(&shelf), 1);
    }

    /// A slow answer to the words before is not what is looked for any more.
    #[test]
    fn an_answer_to_other_words_is_dropped() {
        let files = [("faktura", None, false), ("tatry", None, false)];
        let mut shelf = Shelf::new(&files, &[]);
        shelf.slow = Some("GET /api/uploads");
        let (mut state, shelf) = shelf.serve();
        say(&mut state, "faktura");
        settle(&mut state, |_| searches(&shelf) == 1);
        say(&mut state, "tatry");
        settle(&mut state, |s| !names(s).is_empty());
        assert_eq!(names(&state), ["tatry.png"]);
        let until = std::time::Instant::now() + std::time::Duration::from_millis(700);
        settle(&mut state, |_| std::time::Instant::now() > until);
        assert_eq!(names(&state), ["tatry.png"]);
    }

    /// The history is looked through for names and for what the pictures say; a file that is
    /// not there any more is not offered.
    #[test]
    fn a_capture_is_found_by_its_name_and_by_its_text() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = crate::myspace::actions::tests::offline_state();
        let rows = [
            ("Zrzut A.png", ""),
            ("Zrzut B.png", ""),
            ("faktura.png", ""),
            ("gone faktura.png", ""),
        ];
        history(&mut state, folder.path(), &rows);
        let texts = PictureTexts::open(&folder.path().join(kept::FILE_NAME)).unwrap();
        let path = folder.path().join("Zrzut A.png");
        let stamp = Stamp::of(&path).unwrap();
        texts
            .put(&path.to_string_lossy(), stamp, "Sklep\nFaktura nr 12/2026")
            .unwrap();

        say(&mut state, "faktura");
        settle(&mut state, |s| names(s).len() == 2);
        assert_eq!(names(&state), ["faktura.png", "Zrzut A.png"]);
        let things = &state.finder.as_ref().unwrap().things;
        let place = &things.rows().nth(1).unwrap().place;
        assert!(place.starts_with("Faktura nr 12/2026  ·  "), "{place}");
        // Its picture comes too.
        let both = |s: &AppState| {
            let things = &s.finder.as_ref().unwrap().things;
            things.rows().all(|row| things.picture(&row.id).is_some())
        };
        settle(&mut state, both);
        assert!(both(&state));

        // Other words while the history was read for the first ones.
        state.finder = None;
        say(&mut state, "faktura");
        say(&mut state, "zrzut b");
        settle(&mut state, |s| !names(s).is_empty());
        assert_eq!(names(&state), ["Zrzut B.png"]);

        let pictures = vec![folder.path().join("Zrzut B.png")];
        state.open_found_capture(pictures[0].clone(), pictures.clone());
        assert!(
            state
                .tools
                .has::<crate::tools::image_viewer::ImageViewerWindow>()
        );
    }

    /// Captured and sent: it is in the history and in My space, and one row stands for it.
    #[test]
    fn what_was_sent_is_there_once() {
        let folder = tempfile::tempdir().unwrap();
        let files = [("faktura", None, false)];
        let (mut state, _shelf) = Shelf::new(&files, &[]).serve();
        let rows = [
            ("faktura.png", "http://127.0.0.1:1/alex/cfaktura.png"),
            ("faktura 2.png", "http://127.0.0.1:1/alex/cother.png"),
        ];
        history(&mut state, folder.path(), &rows);
        say(&mut state, "faktura");
        settle(&mut state, |s| {
            names(s).len() == 2 && names(s)[0] == "faktura.png"
        });
        assert_eq!(names(&state), ["faktura.png", "faktura 2.png"]);
        let things = &state.finder.as_ref().unwrap().things;
        assert!(things.rows().next().unwrap().id.starts_with("file-"));
    }

    /// A file opens in My space with its details, on whatever page of the order there it is.
    #[test]
    fn a_file_opens_with_its_details() {
        let ids: Vec<String> = (0..40).rev().map(|i| format!("raport-{i:02}")).collect();
        let files: Vec<(&str, Option<&str>, bool)> =
            ids.iter().map(|id| (id.as_str(), None, false)).collect();
        for sort in [SortBy::Newest, SortBy::Name] {
            let (mut state, _shelf) = Shelf::new(&files, &["one"]).serve();
            state.space.page_size = 30;
            state.space.sort = sort;
            state.space.current_folder = Some("one".into());
            state.show_found_file(FoundFile {
                id: "raport-39".into(),
                name: "raport-39.png".into(),
                words: "raport".into(),
            });
            settle(&mut state, |s| s.details.open);
            assert_eq!(state.details.file.as_deref(), Some("raport-39"), "{sort:?}");
            assert_eq!(state.space.selected_ids(), ["raport-39"]);
            assert_eq!(state.tab, crate::state::Tab::MySpace);
            assert!(state.space.search.is_on());
        }
    }
}

//! `CustomUploaders.json`: the uploaders of this installation and what they are used for.
//!
//! The file holds secrets. It is written in one go and readable by this user only (mode
//! 0600; on Windows an access list of its own), it is no part of the synced settings, of
//! a backup or of the task settings, and nothing of it goes into the debug log.
//!
//! A file that cannot be read never turns into an empty list: one that is damaged is kept
//! aside under another name and reported ([`LoadProblem`]), and as long as that did not
//! work, or the file could not be opened at all, nothing is saved over it.
//!
//! Members this version does not know are written back as they were.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value};

use super::item::{CustomUploaderItem, UploaderKind, clean_name};
use super::json::{self, Json};
use super::limits::{MAX_STORE_BYTES, MAX_UPLOADERS};
use crate::l10n::{Arg, format, port, t};

pub const CUSTOM_UPLOADERS_FILE: &str = "CustomUploaders.json";

/// One kind's choice: whether it goes to a custom uploader, and to which.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub used: bool,
    /// `None`: none is chosen (the chosen one was removed).
    pub selected: Option<usize>,
}

/// The whole configuration.
#[derive(Clone, PartialEq)]
pub struct CustomUploaders {
    /// The master switch.
    pub enabled: bool,
    pub list: Vec<Arc<CustomUploaderItem>>,
    pub image: Choice,
    pub text: Choice,
    pub file: Choice,
    pub url_shortener: Choice,
    /// Pictures are sent without their metadata ([`crate::strip`]).
    pub strip_metadata: bool,
    /// Members this version does not know, written back as they were.
    pub extra: Map<String, Value>,
}

impl Default for CustomUploaders {
    fn default() -> Self {
        let choice = Choice {
            used: false,
            selected: Some(0),
        };
        CustomUploaders {
            enabled: false,
            list: Vec::new(),
            image: choice,
            text: choice,
            file: choice,
            url_shortener: choice,
            strip_metadata: false,
            extra: Map::new(),
        }
    }
}

impl std::fmt::Debug for CustomUploaders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomUploaders")
            .field("enabled", &self.enabled)
            .field("uploaders", &self.list.len())
            .finish_non_exhaustive()
    }
}

/// Where something of one kind goes.
#[derive(Clone, Debug, PartialEq)]
pub enum CustomTarget {
    Uploader(Arc<CustomUploaderItem>),
    /// A custom uploader is wanted and none is chosen: an error, never Modlight instead.
    NotSet(UploaderKind),
}

impl CustomTarget {
    /// What it is called in the history and the notices.
    pub fn name(&self) -> String {
        match self {
            CustomTarget::Uploader(item) => item.display_name(),
            CustomTarget::NotSet(_) => t(port::CustomUploaders).to_string(),
        }
    }
}

impl UploaderKind {
    fn selected_member(self) -> &'static str {
        match self {
            UploaderKind::Image => "CustomImageUploaderSelected",
            UploaderKind::Text => "CustomTextUploaderSelected",
            UploaderKind::File => "CustomFileUploaderSelected",
            UploaderKind::UrlShortener => "CustomURLShortenerSelected",
        }
    }

    fn used_member(self) -> &'static str {
        match self {
            UploaderKind::Image => "UseForImages",
            UploaderKind::Text => "UseForText",
            UploaderKind::File => "UseForFiles",
            UploaderKind::UrlShortener => "UseForURLShortener",
        }
    }

    /// The sentence for a kind nobody chose an uploader for.
    pub fn not_set_text(self) -> &'static str {
        t(match self {
            UploaderKind::Image => port::CustomUploaderNotSetImages,
            UploaderKind::Text => port::CustomUploaderNotSetText,
            UploaderKind::File => port::CustomUploaderNotSetFiles,
            UploaderKind::UrlShortener => port::CustomUploaderNotSetLinks,
        })
    }
}

const ENABLED: &str = "Enabled";
const STRIP_METADATA: &str = "StripMetadata";
const LIST: &str = "CustomUploadersList";

impl CustomUploaders {
    pub fn choice(&self, kind: UploaderKind) -> Choice {
        match kind {
            UploaderKind::Image => self.image,
            UploaderKind::Text => self.text,
            UploaderKind::File => self.file,
            UploaderKind::UrlShortener => self.url_shortener,
        }
    }

    fn choice_mut(&mut self, kind: UploaderKind) -> &mut Choice {
        match kind {
            UploaderKind::Image => &mut self.image,
            UploaderKind::Text => &mut self.text,
            UploaderKind::File => &mut self.file,
            UploaderKind::UrlShortener => &mut self.url_shortener,
        }
    }

    /// The uploader chosen for `kind`, whether it is used or not.
    pub fn selected(&self, kind: UploaderKind) -> Option<&Arc<CustomUploaderItem>> {
        self.list.get(self.choice(kind).selected?)
    }

    /// Where something of `kind` goes: `None` is Modlight.
    pub fn target(&self, kind: UploaderKind) -> Option<CustomTarget> {
        if !self.enabled || !self.choice(kind).used {
            return None;
        }
        Some(match self.selected(kind) {
            Some(item) => CustomTarget::Uploader(Arc::clone(item)),
            None => CustomTarget::NotSet(kind),
        })
    }

    /// Whether anything at all goes to a custom uploader.
    pub fn in_use(&self) -> bool {
        self.enabled && UploaderKind::ALL.iter().any(|k| self.choice(*k).used)
    }

    // ------------------------------------------------------------------ the list

    /// Add one at the end; its place, or `None` when the list is full.
    pub fn add(&mut self, item: CustomUploaderItem) -> Option<usize> {
        self.insert(self.list.len(), item)
    }

    fn insert(&mut self, at: usize, item: CustomUploaderItem) -> Option<usize> {
        if self.list.len() >= MAX_UPLOADERS {
            return None;
        }
        let at = at.min(self.list.len());
        // The first one is nobody's choice yet: whatever pointed at the missing first
        // place does not begin to point at it.
        self.list.insert(at, Arc::new(item));
        self.follow(
            |index| Some(if index >= at { index + 1 } else { index }),
            at,
        );
        Some(at)
    }

    /// Let every choice follow its uploader. `appended` is the place of a new one: a choice
    /// beyond the list keeps its place only when there was none at all (the default 0).
    fn follow(&mut self, moved: impl Fn(usize) -> Option<usize>, appended: usize) {
        let before = self.list.len() - 1;
        for kind in UploaderKind::ALL {
            let choice = self.choice_mut(kind);
            choice.selected = match choice.selected {
                Some(index) if index < before => moved(index),
                // An empty list with the default choice: the first uploader is it, unless
                // the kind already went to a custom uploader that is not there.
                Some(0) if before == 0 && appended == 0 && !choice.used => Some(0),
                _ => None,
            };
        }
    }

    /// A copy of one right behind it, with a name of its own.
    pub fn duplicate(&mut self, index: usize) -> Option<usize> {
        let mut copy = (**self.list.get(index)?).clone();
        let base = copy.display_name();
        let mut number = 2;
        copy.name = loop {
            let name = format!("{base} ({number})");
            if !self.list.iter().any(|item| item.display_name() == name) {
                break name;
            }
            number += 1;
        };
        self.insert(index + 1, copy)
    }

    pub fn rename(&mut self, index: usize, name: &str) -> bool {
        match self.list.get_mut(index) {
            Some(item) => {
                Arc::make_mut(item).name = clean_name(name);
                true
            }
            None => false,
        }
    }

    /// Put `item` in the place of another (the editor's save).
    pub fn replace(&mut self, index: usize, mut item: CustomUploaderItem) -> bool {
        item.name = clean_name(&item.name);
        match self.list.get_mut(index) {
            Some(slot) => {
                *slot = Arc::new(item);
                true
            }
            None => false,
        }
    }

    /// Remove one. A kind it was chosen for has none afterwards (its uploads are an error
    /// until another is chosen: never a host nobody chose).
    pub fn remove(&mut self, index: usize) -> Option<Arc<CustomUploaderItem>> {
        if index >= self.list.len() {
            return None;
        }
        let removed = self.list.remove(index);
        for kind in UploaderKind::ALL {
            let choice = self.choice_mut(kind);
            choice.selected = match choice.selected {
                Some(i) if i == index => None,
                Some(i) if i > index => Some(i - 1),
                other => other,
            };
        }
        Some(removed)
    }

    /// Move one to another place.
    pub fn move_to(&mut self, from: usize, to: usize) -> bool {
        if from >= self.list.len() || to >= self.list.len() {
            return false;
        }
        let item = self.list.remove(from);
        self.list.insert(to, item);
        for kind in UploaderKind::ALL {
            let choice = self.choice_mut(kind);
            choice.selected = choice.selected.map(|index| {
                if index == from {
                    to
                } else if from < index && index <= to {
                    index - 1
                } else if to <= index && index < from {
                    index + 1
                } else {
                    index
                }
            });
        }
        true
    }

    /// Choose an uploader for a kind (`None`: none).
    pub fn select(&mut self, kind: UploaderKind, index: Option<usize>) {
        let valid = index.filter(|i| *i < self.list.len());
        self.choice_mut(kind).selected = valid;
    }

    /// Use a custom uploader for a kind, or Modlight again.
    pub fn set_used(&mut self, kind: UploaderKind, used: bool) {
        self.choice_mut(kind).used = used;
    }

    // ------------------------------------------------------------------ the document

    fn from_json(value: &Json) -> Option<CustomUploaders> {
        let Json::Object(members) = value else {
            return None;
        };
        let mut config = CustomUploaders::default();
        for (name, value) in members {
            let is = |known: &str| name.eq_ignore_ascii_case(known);
            if is(ENABLED) {
                config.enabled = value == &Json::Bool(true);
            } else if is(STRIP_METADATA) {
                config.strip_metadata = value == &Json::Bool(true);
            } else if is(LIST) {
                match value {
                    Json::Array(items) => {
                        // A choice is a place in this list, so nothing may be left out of
                        // it: what is no uploader spoils the file.
                        for item in items {
                            config
                                .list
                                .push(Arc::new(CustomUploaderItem::from_json(item, true)?));
                        }
                    }
                    Json::Null => {}
                    _ => return None,
                }
            } else if let Some(kind) = UploaderKind::ALL.iter().find(|k| is(k.selected_member())) {
                config.choice_mut(*kind).selected = match value {
                    Json::Integer(number) => number.parse().ok(),
                    _ => None,
                };
            } else if let Some(kind) = UploaderKind::ALL.iter().find(|k| is(k.used_member())) {
                config.choice_mut(*kind).used = value == &Json::Bool(true);
            } else {
                config.extra.insert(name.clone(), value.to_value());
            }
        }
        Some(config)
    }

    fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert(ENABLED.into(), Value::Bool(self.enabled));
        out.insert(
            LIST.into(),
            Value::Array(self.list.iter().map(|item| item.to_value(true)).collect()),
        );
        for kind in UploaderKind::ALL {
            let selected = self
                .choice(kind)
                .selected
                .and_then(|index| i64::try_from(index).ok())
                .unwrap_or(-1);
            out.insert(kind.selected_member().into(), Value::from(selected));
        }
        for kind in UploaderKind::ALL {
            out.insert(
                kind.used_member().into(),
                Value::Bool(self.choice(kind).used),
            );
        }
        out.insert(STRIP_METADATA.into(), Value::Bool(self.strip_metadata));
        for (name, value) in &self.extra {
            out.entry(name.clone()).or_insert_with(|| value.clone());
        }
        Value::Object(out)
    }
}

/// Why the file could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadProblem {
    /// The file is damaged; it was kept under this name.
    KeptAside(PathBuf),
    /// The file could not be read, or not be kept aside: it is left alone and nothing is
    /// saved until the app has started again.
    Locked(String),
}

impl LoadProblem {
    /// The sentence to show.
    pub fn text(&self) -> String {
        match self {
            LoadProblem::KeptAside(path) => format(
                t(port::CustomUploaderFileKeptAside),
                &[
                    Arg::from(CUSTOM_UPLOADERS_FILE),
                    Arg::from(
                        path.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ],
            ),
            LoadProblem::Locked(error) => format(
                t(port::CustomUploaderFileLocked),
                &[Arg::from(CUSTOM_UPLOADERS_FILE), Arg::from(error.as_str())],
            ),
        }
    }
}

/// The configuration and its file.
#[derive(Debug, Default)]
pub struct CustomUploaderStore {
    path: Option<PathBuf>,
    config: CustomUploaders,
    problem: Option<LoadProblem>,
}

impl CustomUploaderStore {
    /// One without a file (previews and tests).
    pub fn in_memory(config: CustomUploaders) -> CustomUploaderStore {
        CustomUploaderStore {
            path: None,
            config,
            problem: None,
        }
    }

    /// Read `profile`'s file; a missing one is the defaults.
    pub fn load(profile: &Path) -> CustomUploaderStore {
        let path = profile.join(CUSTOM_UPLOADERS_FILE);
        let mut store = CustomUploaderStore {
            path: Some(path.clone()),
            ..CustomUploaderStore::default()
        };
        match read_file(&path) {
            Ok(None) => {}
            Ok(Some(bytes)) => match parse(&bytes) {
                Some(config) => {
                    store.config = config;
                    tighten(&path);
                }
                None => store.problem = Some(keep_aside(&path)),
            },
            Err(error) => store.problem = Some(LoadProblem::Locked(error.to_string())),
        }
        if let Some(problem) = &store.problem {
            log::warn!("Modlight: {}", problem.text());
        }
        store
    }

    pub fn config(&self) -> &CustomUploaders {
        &self.config
    }

    /// A copy for the tasks to carry.
    pub fn snapshot(&self) -> Arc<CustomUploaders> {
        Arc::new(self.config.clone())
    }

    /// What went wrong reading the file, once.
    pub fn take_problem(&mut self) -> Option<LoadProblem> {
        match &self.problem {
            // Kept: saving stays refused.
            Some(LoadProblem::Locked(_)) => self.problem.clone(),
            _ => self.problem.take(),
        }
    }

    /// Change the configuration and save it: what the change answers, and whether the save
    /// worked. The change stays when it did not; a file that could not be read is never
    /// written over.
    pub fn change<R>(
        &mut self,
        change: impl FnOnce(&mut CustomUploaders) -> R,
    ) -> (R, Result<(), String>) {
        let result = change(&mut self.config);
        (result, self.save())
    }

    pub fn save(&self) -> Result<(), String> {
        if let Some(problem @ LoadProblem::Locked(_)) = &self.problem {
            return Err(problem.text());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let failed = |error: String| {
            format(
                t(port::CustomUploaderSaveFailed),
                &[Arg::from(CUSTOM_UPLOADERS_FILE), Arg::from(error)],
            )
        };
        let mut bytes = serde_json::to_vec_pretty(&self.config.to_value())
            .map_err(|e| failed(e.to_string()))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(failed(t(port::CustomUploaderImportTooLarge).to_string()));
        }
        crate::config::write_private_atomically(path, &bytes).map_err(|e| failed(e.to_string()))
    }
}

/// Open a file to read it, and nothing else: a pipe would wait for a writer, a device might
/// never end.
pub fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "it is not a file",
        ));
    }
    std::fs::File::open(path)
}

fn read_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let file = match open_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The configuration in `bytes`; `None` when they hold none.
fn parse(bytes: &[u8]) -> Option<CustomUploaders> {
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return None;
    }
    let text = crate::names::helpers::decode_text(bytes);
    CustomUploaders::from_json(&json::parse(&text).ok()?)
}

/// Move a damaged file out of the way, under a name that is free.
fn keep_aside(path: &Path) -> LoadProblem {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    for number in 0..100 {
        let suffix = if number == 0 {
            String::new()
        } else {
            format!("-{number}")
        };
        let aside = path.with_file_name(format!("CustomUploaders.damaged-{stamp}{suffix}.json"));
        if aside.exists() {
            continue;
        }
        return match std::fs::rename(path, &aside) {
            Ok(()) => {
                tighten(&aside);
                LoadProblem::KeptAside(aside)
            }
            Err(error) => LoadProblem::Locked(error.to_string()),
        };
    }
    LoadProblem::Locked("no free name to keep the file under".into())
}

/// A file somebody copied here keeps its own permissions: narrow them.
fn tighten(path: &Path) {
    // A link's target is not this app's file.
    if !std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return;
    }
    if let Err(error) = crate::config::make_private(path) {
        log::warn!("Modlight: {CUSTOM_UPLOADERS_FILE} could not be made private: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> CustomUploaderItem {
        CustomUploaderItem {
            name: name.into(),
            request_url: format!("https://{name}.example/up"),
            ..CustomUploaderItem::new()
        }
    }

    fn filled() -> CustomUploaders {
        let mut config = CustomUploaders::default();
        for name in ["a", "b", "c", "d"] {
            config.add(item(name));
        }
        config.select(UploaderKind::Image, Some(0));
        config.select(UploaderKind::Text, Some(1));
        config.select(UploaderKind::File, Some(2));
        config.select(UploaderKind::UrlShortener, Some(3));
        config
    }

    /// The names the kinds are set to, in order.
    fn chosen(config: &CustomUploaders) -> Vec<String> {
        UploaderKind::ALL
            .iter()
            .map(|kind| {
                config
                    .selected(*kind)
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| "-".into())
            })
            .collect()
    }

    #[test]
    fn off_by_default_and_then_nothing_is_custom() {
        let mut config = CustomUploaders::default();
        assert!(!config.enabled && !config.in_use());
        config.add(item("a"));
        config.set_used(UploaderKind::Image, true);
        assert_eq!(
            config.target(UploaderKind::Image),
            None,
            "the master switch"
        );
        config.enabled = true;
        assert!(config.in_use());
        assert!(matches!(
            config.target(UploaderKind::Image),
            Some(CustomTarget::Uploader(i)) if i.name == "a"
        ));
        assert_eq!(config.target(UploaderKind::Text), None);
        assert_eq!(config.target(UploaderKind::UrlShortener), None);
    }

    #[test]
    fn a_missing_choice_is_an_error_not_modlight() {
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.set_used(UploaderKind::Image, true);
        assert_eq!(
            config.target(UploaderKind::Image),
            Some(CustomTarget::NotSet(UploaderKind::Image))
        );
        // Adding one does not make it the choice of a kind that had none.
        config.add(item("a"));
        assert_eq!(
            config.target(UploaderKind::Image),
            Some(CustomTarget::NotSet(UploaderKind::Image))
        );
        config.select(UploaderKind::Image, Some(7));
        assert_eq!(config.selected(UploaderKind::Image), None);
        for kind in UploaderKind::ALL {
            assert!(!kind.not_set_text().is_empty());
        }
    }

    #[test]
    fn choices_follow_their_uploaders() {
        let mut config = filled();
        assert_eq!(chosen(&config), ["a", "b", "c", "d"]);
        config.move_to(0, 3);
        assert_eq!(chosen(&config), ["a", "b", "c", "d"]);
        assert_eq!(config.list[3].name, "a");
        config.move_to(3, 1);
        assert_eq!(chosen(&config), ["a", "b", "c", "d"]);
        config.move_to(2, 0);
        assert_eq!(chosen(&config), ["a", "b", "c", "d"]);
        assert!(!config.move_to(0, 9) && !config.move_to(9, 0));
        let at = config.list.iter().position(|i| i.name == "b").unwrap();
        assert_eq!(config.duplicate(at), Some(at + 1));
        assert_eq!(config.list[at + 1].name, "b (2)");
        assert_eq!(chosen(&config), ["a", "b", "c", "d"]);
        config.duplicate(at);
        assert_eq!(config.list[at + 1].name, "b (3)");
        assert!(config.rename(at, " new "));
        assert_eq!(chosen(&config), ["a", "new", "c", "d"]);
        let at = config.list.iter().position(|i| i.name == "c").unwrap();
        assert_eq!(config.remove(at).unwrap().name, "c");
        assert_eq!(
            chosen(&config),
            ["a", "new", "-", "d"],
            "nobody's choice becomes another's"
        );
        assert!(config.remove(99).is_none());
        assert!(config.replace(0, item("z")));
        assert!(!config.replace(99, item("z")));
        assert!(!config.rename(99, "x"));
        assert_eq!(config.duplicate(99), None);
    }

    #[test]
    fn the_list_has_an_end() {
        let mut config = CustomUploaders::default();
        for _ in 0..MAX_UPLOADERS {
            assert!(config.add(item("x")).is_some());
        }
        assert_eq!(config.add(item("x")), None);
        assert_eq!(config.duplicate(0), None);
    }

    #[test]
    fn the_first_one_is_the_default_choice() {
        let mut config = CustomUploaders::default();
        config.add(item("a"));
        config.add(item("b"));
        assert_eq!(chosen(&config), ["a", "a", "a", "a"]);
    }

    #[test]
    fn saved_and_read_back_private_and_whole() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = CustomUploaderStore::load(dir.path());
        assert!(store.take_problem().is_none());
        assert!(
            !dir.path().join(CUSTOM_UPLOADERS_FILE).exists(),
            "nothing to write yet"
        );
        store
            .change(|config| {
                *config = filled();
                config.enabled = true;
                config.set_used(UploaderKind::Text, true);
                config.remove(2);
            })
            .1
            .unwrap();
        let path = dir.path().join(CUSTOM_UPLOADERS_FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["Enabled"], true);
        assert_eq!(value["CustomUploadersList"].as_array().unwrap().len(), 3);
        assert_eq!(value["CustomTextUploaderSelected"], 1);
        assert_eq!(value["CustomFileUploaderSelected"], -1);
        assert_eq!(value["CustomURLShortenerSelected"], 2);
        assert_eq!(value["UseForText"], true);
        assert_eq!(value["UseForURLShortener"], false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            // A copy with wider permissions is narrowed when it is read.
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let again = CustomUploaderStore::load(dir.path());
        assert_eq!(again.config(), store.config());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Nothing is left beside it.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn unknown_members_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_UPLOADERS_FILE);
        std::fs::write(
            &path,
            r#"// a newer app
            {"enabled":true,"Future":{"a":[1,2]},"CustomUploadersList":[
                {"Version":"30.0.0","Name":"x","RequestURL":"https://h/","NewField":"kept"}],
             "CustomImageUploaderSelected":"odd","UseForImages":true,}"#,
        )
        .unwrap();
        let mut store = CustomUploaderStore::load(dir.path());
        assert!(store.take_problem().is_none());
        assert!(store.config().enabled);
        assert_eq!(store.config().image.selected, None);
        store.change(|c| c.rename(0, "y")).1.unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["Future"], serde_json::json!({"a":[1,2]}));
        assert_eq!(value["CustomUploadersList"][0]["NewField"], "kept");
        assert_eq!(value["CustomUploadersList"][0]["Name"], "y");
    }

    #[test]
    fn a_damaged_file_is_kept_aside_and_reported() {
        for damaged in [
            "{\"Enabled\":true,\"CustomUploadersList\":[",
            "",
            "[]",
            "{\"CustomUploadersList\":[5]}",
            "{\"CustomUploadersList\":{}}",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(CUSTOM_UPLOADERS_FILE);
            std::fs::write(&path, damaged).unwrap();
            let mut store = CustomUploaderStore::load(dir.path());
            let Some(LoadProblem::KeptAside(aside)) = store.take_problem() else {
                panic!("{damaged}");
            };
            assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged);
            assert!(!path.exists());
            assert!(store.take_problem().is_none(), "said once");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&aside).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
            // Working on is possible, and does not touch what was kept.
            store.change(|c| c.add(item("new"))).1.unwrap();
            assert_eq!(std::fs::read_to_string(&aside).unwrap(), damaged);
            // A second damaged file gets a name of its own.
            std::fs::write(&path, "second").unwrap();
            let Some(LoadProblem::KeptAside(second)) =
                CustomUploaderStore::load(dir.path()).take_problem()
            else {
                panic!();
            };
            assert_ne!(second, aside);
        }
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_never_written_over() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should be: it opens on some systems and reads on none.
        std::fs::create_dir(dir.path().join(CUSTOM_UPLOADERS_FILE)).unwrap();
        let mut store = CustomUploaderStore::load(dir.path());
        assert!(matches!(store.take_problem(), Some(LoadProblem::Locked(_))));
        assert!(store.change(|c| c.add(item("a"))).1.is_err());
        assert!(store.take_problem().is_some(), "still locked");
        assert!(dir.path().join(CUSTOM_UPLOADERS_FILE).is_dir());
    }

    /// A pipe in the file's place does not hold the app up, and neither is it written over.
    #[cfg(unix)]
    #[test]
    fn what_is_no_file_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_UPLOADERS_FILE);
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: the name is a valid C string.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (send, receive) = std::sync::mpsc::channel();
        let profile = dir.path().to_path_buf();
        std::thread::spawn(move || {
            let mut store = CustomUploaderStore::load(&profile);
            let _ = send.send((store.take_problem(), open_file(&profile).is_err()));
        });
        let (problem, folder) = receive
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("it comes back");
        assert!(matches!(problem, Some(LoadProblem::Locked(_))) && folder);
        assert!(crate::custom_uploader::import::read_file(&path).is_err());
    }

    /// The permissions of a link's target are not touched, and it is never written.
    #[cfg(unix)]
    #[test]
    fn the_target_of_a_link_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        for content in ["{}", "{ damaged"] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("somebody-elses");
            std::fs::write(&target, content).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
            let profile = dir.path().join("profile");
            std::fs::create_dir(&profile).unwrap();
            std::os::unix::fs::symlink(&target, profile.join(CUSTOM_UPLOADERS_FILE)).unwrap();
            let mut store = CustomUploaderStore::load(&profile);
            let _ = store.take_problem();
            store.change(|c| c.add(item("a"))).1.unwrap();
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644, "{content}");
            assert_eq!(std::fs::read_to_string(&target).unwrap(), content);
            let own = profile.join(CUSTOM_UPLOADERS_FILE);
            assert!(std::fs::symlink_metadata(&own).unwrap().is_file());
        }
    }

    #[test]
    fn names_are_cleaned_when_they_change() {
        let mut config = filled();
        config.rename(0, " a\n\u{202e}b\0 ");
        assert_eq!(config.list[0].name, "a b");
        config.replace(0, item("x\u{7}y"));
        assert_eq!(config.list[0].name, "xy");
    }

    #[test]
    fn a_failed_save_leaves_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = CustomUploaderStore::load(dir.path());
        store.change(|c| c.add(item("a"))).1.unwrap();
        let path = dir.path().join(CUSTOM_UPLOADERS_FILE);
        let before = std::fs::read(&path).unwrap();
        let mut huge = item("b");
        huge.error_message = "x".repeat(MAX_STORE_BYTES as usize);
        assert!(store.change(|c| c.add(huge)).1.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn debug_hides_the_uploaders() {
        let mut config = filled();
        let mut secret = item("a");
        secret.headers = vec![("a".into(), "secret".into())];
        config.add(secret);
        assert!(!format!("{config:?}").contains("secret"));
        let store = CustomUploaderStore::in_memory(config);
        assert!(!format!("{store:?}").contains("secret"));
    }
}

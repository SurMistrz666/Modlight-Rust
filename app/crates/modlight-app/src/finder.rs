//! Not upstream: "Search the app" (Cmd+K, Ctrl+K on Windows). One field finds every tab, every
//! command of the menus, the kinds and folders of My space, every page of the settings and every
//! single setting on them, and opens what was chosen. Upstream's settings window has a search,
//! which knows the pages alone; the Graphite skin, which draws the settings in the main window,
//! has none. The files of My space and of the history follow a moment later (`finder_files`).
//!
//! What was typed is compared as the other searches compare it (`fold`: no accents, no capital
//! letters). A setting opens its page and is framed there for a moment (`landmarks`); a command
//! that turns something on or off shows which it is and leaves the list open.

use egui::{
    Align, Context, Id, Key, Modifiers, Order, Rect, Sense, Stroke, StrokeKind, TextureHandle, Ui,
    pos2, vec2,
};
use modlight_core::capture::CaptureKind;
use modlight_core::capture::region::RegionKind;
use modlight_core::hotkeys::HotkeyType;
use modlight_core::icons;
use modlight_core::l10n::{Arg, Key as Text, format, port, s, t};
use modlight_core::library::{LIBRARY_VIEWS, crumbs};
use modlight_core::names::helpers::fold;
use modlight_core::recording::ScreenRecordOutput;

use crate::commands::Command;
use crate::finder_files::Things;
use crate::menus::{Entry, Toggle};
use crate::myspace::drag::paint_cover;
use crate::settings::GROUPS;
use crate::settings_index;
use crate::state::{AppState, Tab};
use crate::theme::{Colors, Weight};
use crate::widgets::{Field, job, layout, paint_icon, trimmed};

/// The most rows it shows.
const MOST: usize = 50;
const ROW: f32 = 36.0;
const FIELD: f32 = 40.0;
const FOOTER: f32 = 30.0;
const WIDTH: f32 = 620.0;
/// The picture of a file, in place of the icon.
const PICTURE: f32 = 26.0;

/// What a row is: of rows that fit as well, the earlier kind stands first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Place,
    Command,
    Page,
    Folder,
    Setting,
    File,
}

/// Something that can be found.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub kind: Kind,
    pub icon: char,
    pub label: String,
    /// The menu or the page it is in, as somebody would get there by hand.
    pub place: String,
    pub toggle: Toggle,
    /// The keys that do the same.
    pub keys: String,
    pub commands: Vec<Command>,
    /// What the command key with Enter does with it instead, and what that is called.
    pub copies: Option<(Text, Command)>,
    /// Tells it from the others, where rows come and go while the search is open.
    pub id: String,
    /// `label`, and everything else it answers to, as `fold` leaves them.
    name: String,
    more: String,
}

impl Found {
    pub fn new(kind: Kind, icon: char, label: &str, place: &str, words: &str) -> Found {
        // A row names a thing, not a menu command: no "...".
        let label = label.trim_end_matches("...").trim_end_matches('…').trim();
        Found {
            kind,
            icon,
            label: label.to_string(),
            place: place.to_string(),
            toggle: Toggle::None,
            keys: String::new(),
            commands: Vec::new(),
            copies: None,
            id: String::new(),
            name: fold(label),
            more: fold(&format!("{place} {words}")),
        }
    }

    pub fn doing(mut self, commands: impl Into<Vec<Command>>) -> Found {
        self.commands = commands.into();
        self
    }
}

/// [`fit`] of something that is not called so itself.
pub const AROUND: u8 = 5;

/// How well something called `name`, with `more` around it, fits the words that were typed
/// (`fold`ed, at least one): the smaller the better, nothing when a word is not there at all.
pub fn fit(name: &str, more: &str, words: &[&str]) -> Option<u8> {
    let mut named = 0;
    for word in words {
        if name.contains(word) {
            named += 1;
        } else if !more.contains(word) {
            return None;
        }
    }
    let begins = |word: &&str| {
        name.split(|c: char| !c.is_alphanumeric())
            .any(|part| part.starts_with(*word))
    };
    Some(if named == 0 {
        AROUND
    } else if named < words.len() {
        4
    } else if name
        .trim_end_matches(':')
        .split_whitespace()
        .eq(words.iter().copied())
    {
        0
    } else if name.starts_with(words[0]) {
        1
    } else if words.iter().all(begins) {
        2
    } else {
        3
    })
}

/// The search while it is open.
pub struct Finder {
    pub text: String,
    all: Vec<Found>,
    /// The first rows on screen, by their place in `all`, and what they answer.
    shown: Vec<usize>,
    answers: Option<String>,
    /// The rows below them.
    pub things: Things,
    /// My space can be searched.
    signed_in: bool,
    marked: usize,
    /// Somebody put the mark where it is.
    moved: bool,
    /// The marked row is to be scrolled into view.
    reveal: bool,
    /// A switch was turned: its mark is read again once that was done.
    stale: bool,
    /// The field has yet to take the keyboard.
    opening: bool,
}

impl Finder {
    pub fn new(state: &AppState) -> Finder {
        Finder {
            text: String::new(),
            all: everything(state),
            shown: Vec::new(),
            answers: None,
            things: Things::default(),
            signed_in: state.space.has_account,
            marked: 0,
            moved: false,
            reveal: false,
            stale: false,
            opening: true,
        }
    }

    /// Bring `shown` up to what the field says.
    fn look(&mut self) {
        let asked = fold(self.text.trim());
        if self.answers.as_ref() == Some(&asked) {
            return;
        }
        self.shown = find(&self.all, &asked);
        if self.answers.is_some() {
            self.marked = 0;
            self.moved = false;
            self.reveal = true;
        }
        self.answers = Some(asked);
    }

    /// The last rows: the searches of My space and of the image history for what was typed.
    fn beyond(&self) -> Vec<Found> {
        let typed = self.text.trim();
        if typed.is_empty() {
            return Vec::new();
        }
        let look_for = |icon, label: Text, place, command: fn(String) -> Command| {
            let name = format(t(label), &[Arg::from(typed)]);
            Found {
                id: t(label).to_string(),
                ..Found::new(Kind::Place, icon, &name, t(place), "")
                    .doing([command(typed.to_string())])
            }
        };
        let files = look_for(
            icons::FILE_SEARCH,
            port::FinderFiles,
            s::MainWindow_TabMySpace,
            Command::FindFiles,
        );
        let pictures = look_for(
            icons::SCAN_TEXT,
            port::FinderPictures,
            s::MainWindow_TabTools,
            Command::FindPictures,
        );
        let files = self.signed_in.then_some(files);
        files.into_iter().chain([pictures]).collect()
    }

    /// The rows below those of the app itself, by their ids.
    fn below(&self) -> Vec<String> {
        let beyond = self.beyond();
        let all = self.things.rows().chain(&beyond);
        all.map(|found| found.id.clone()).collect()
    }

    /// Once a frame: the files are looked for that have the words in the field.
    pub(crate) fn follow(&mut self, state: &mut AppState, ctx: &Context) {
        let typed = self.text.trim().to_string();
        let now = state.time;
        self.things_change(|things| things.changed(&typed, now));
        state.look_for_things(&mut self.things, ctx);
    }

    /// Files come or go. The mark stays on its row, where somebody put it on one, and at the
    /// top otherwise.
    pub fn things_change(&mut self, change: impl FnOnce(&mut Things)) {
        let own = self.shown.len();
        let at = self.marked.checked_sub(own).filter(|_| self.moved);
        let on = at.and_then(|at| self.below().into_iter().nth(at));
        change(&mut self.things);
        self.things.settle();
        if let Some(on) = on {
            let at = self.below().iter().position(|id| *id == on);
            self.marked = own + at.unwrap_or(0);
        }
    }
}

/// The rows for what was typed (`fold`ed), the best first.
fn find(all: &[Found], asked: &str) -> Vec<usize> {
    let words: Vec<&str> = asked.split_whitespace().collect();
    if words.is_empty() {
        // What there is, for somebody who only wants to look: the tabs and the commands,
        // without the windows, the delays and the like that a submenu lists.
        return (0..all.len())
            .filter(|i| matches!(all[*i].kind, Kind::Place | Kind::Command))
            .filter(|i| !all[*i].place.contains('›'))
            .take(MOST)
            .collect();
    }
    let mut hits: Vec<(u8, Kind, usize)> = all
        .iter()
        .enumerate()
        .filter_map(|(index, found)| {
            let rank = fit(&found.name, &found.more, &words)?;
            // A setting has to be named: its page's name would bring all of the page. And one
            // letter is in nearly all of them.
            let named = found.kind != Kind::Setting || (rank < AROUND && asked.chars().count() > 1);
            named.then_some((rank, found.kind, index))
        })
        .collect();
    hits.sort();
    hits.truncate(MOST);
    hits.into_iter().map(|(_, _, index)| index).collect()
}

/// A command key of the window, as this system writes it.
pub fn command_key(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("⌘{key}")
    } else {
        format!("Ctrl+{key}")
    }
}

/// The tabs' keys: Cmd+1 and so on, in their order.
const TAB_KEYS: [Key; 6] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
];

/// The hotkey that does what a command does.
fn hotkey_of(command: &Command) -> Option<HotkeyType> {
    Some(match command {
        Command::RunJob(job) => *job,
        Command::Capture(CaptureKind::Fullscreen, _) => HotkeyType::PrintScreen,
        Command::Capture(CaptureKind::Region(RegionKind::Default), _) => {
            HotkeyType::RectangleRegion
        }
        Command::Capture(CaptureKind::Region(RegionKind::Light), _) => HotkeyType::RectangleLight,
        Command::Capture(CaptureKind::Region(RegionKind::Transparent), _) => {
            HotkeyType::RectangleTransparent
        }
        Command::Capture(CaptureKind::LastRegion, _) => HotkeyType::LastRegion,
        Command::StartRecording(ScreenRecordOutput::FFmpeg, _) => HotkeyType::ScreenRecorder,
        Command::StartRecording(ScreenRecordOutput::Gif, _) => HotkeyType::ScreenRecorderGIF,
        Command::OpenScrollingCapture => HotkeyType::ScrollingCapture,
        Command::OpenAutoCapture => HotkeyType::AutoCapture,
        Command::UploadTo(None) => HotkeyType::FileUpload,
        Command::UploadFolder => HotkeyType::FolderUpload,
        Command::ClipboardUpload => HotkeyType::ClipboardUpload,
        Command::UploadText => HotkeyType::UploadText,
        Command::UploadUrl => HotkeyType::UploadURL,
        Command::DragDropUpload => HotkeyType::DragDropUpload,
        Command::ShortenUrl => HotkeyType::ShortenURL,
        Command::OpenScreenshotsFolder => HotkeyType::OpenScreenshotsFolder,
        Command::ToggleHotkeys => HotkeyType::DisableHotkeys,
        _ => return None,
    })
}

/// Other words, in both languages, that somebody may look for a command by.
fn words_of(command: &Command) -> &'static str {
    match hotkey_of(command) {
        Some(HotkeyType::PrintScreen) => "screenshot print screen zrzut cały ekran",
        Some(HotkeyType::RectangleRegion) => "screenshot area crop snip zrzut wycinek obszar",
        Some(HotkeyType::ScreenRecorder) => "record video mp4 film nagraj nagrywanie wideo",
        Some(HotkeyType::ScreenRecorderGIF) => "record animation nagraj nagrywanie animacja",
        Some(HotkeyType::ScrollingCapture) => "long page whole długa cała strona przewijany zrzut",
        Some(HotkeyType::AutoCapture) => "timer interval every co chwilę automatycznie",
        Some(HotkeyType::ColorPicker) => "colour hex rgb kolor barwa próbnik",
        Some(HotkeyType::ScreenColorPicker) => "colour pipette hex rgb kolor pipeta",
        Some(HotkeyType::PinToScreen) => "sticker on top przypnij na wierzchu",
        Some(HotkeyType::ImageEditor) => "annotate draw arrow blur rysuj strzałka rozmyj adnotacje",
        Some(HotkeyType::BackgroundRemover) => "transparent cut out tło przezroczyste wytnij",
        Some(HotkeyType::ImageCombiner) => "join merge collage połącz sklej kolaż",
        Some(HotkeyType::VideoConverter) => "convert compress mp4 gif zmień format zmniejsz film",
        Some(HotkeyType::OCR) => "text from picture read tekst ze zdjęcia odczytaj przepisz",
        Some(HotkeyType::QRCode) => "scan zeskanuj",
        Some(HotkeyType::Metadata) => "exif gps location lokalizacja dane zdjęcia",
        Some(HotkeyType::FileUpload) => "send file wgraj wyślij",
        Some(HotkeyType::FolderUpload) => "send directory wgraj wyślij katalog",
        Some(HotkeyType::ClipboardUpload) => "paste send wklej wgraj wyślij",
        Some(HotkeyType::UploadText) => "paste note wklejka notatka wyślij",
        Some(HotkeyType::ShortenURL) => "short link krótki link skróć",
        Some(HotkeyType::DisableHotkeys) => "shortcuts skróty klawiszowe włącz wyłącz",
        _ => match command {
            Command::SignOut => "log out wyloguj",
            Command::ShowSignIn => "log in token zaloguj",
            Command::ShowAbout => "version update licence wersja aktualizacja licencja",
            Command::Reload => "refresh reload wczytaj ponownie",
            Command::NewFolder(_) => "create add utwórz dodaj katalog",
            _ => "",
        },
    }
}

/// The keys that do what `command` does: one of this window's, or the hotkey.
fn keys_of(state: &AppState, command: &Command) -> String {
    match command {
        Command::Reload => command_key("R"),
        Command::ShowSettings(None) => command_key(","),
        Command::SelectTab(tab) => crate::shell::TABS
            .iter()
            .position(|spec| spec.tab == *tab)
            .map(|index| command_key(&(index + 1).to_string()))
            .unwrap_or_default(),
        other => hotkey_of(other)
            .and_then(|job| state.captures.hotkeys.shortcut_for(job))
            .unwrap_or_default(),
    }
}

/// The commands of a menu, those of its submenus too.
fn add_menu(
    all: &mut Vec<Found>,
    state: &AppState,
    entries: Vec<Entry>,
    place: &str,
    around: char,
) {
    for entry in entries {
        match entry {
            Entry::Item {
                label,
                icon,
                enabled: true,
                toggle,
                command: Some(command),
            } => all.push(Found {
                toggle,
                keys: keys_of(state, &command),
                ..Found::new(
                    Kind::Command,
                    icon.unwrap_or(around),
                    &label,
                    place,
                    words_of(&command),
                )
                .doing([command])
            }),
            Entry::Submenu {
                label,
                icon,
                enabled: true,
                children,
            } => {
                let place = format!("{place} › {label}");
                add_menu(all, state, children, &place, icon.unwrap_or(around));
            }
            _ => {}
        }
    }
}

/// Everything there is to find, each kind in the order of the app's own menus.
fn everything(state: &AppState) -> Vec<Found> {
    let mut all = Vec::new();
    for spec in &crate::shell::TABS {
        if spec.tab == Tab::Admin && !state.is_admin() {
            continue;
        }
        let command = Command::SelectTab(spec.tab);
        all.push(Found {
            keys: keys_of(state, &command),
            ..Found::new(Kind::Place, spec.icon, t(spec.label), "", "").doing([command])
        });
    }

    // The menus of the tabs.
    add_menu(
        &mut all,
        state,
        crate::capture_flow::capture_menu(state, false),
        t(s::MainMenuBuilder_Capture),
        icons::CAMERA,
    );
    if !state.app_upload_settings().disable_upload {
        add_menu(
            &mut all,
            state,
            crate::uploads::upload_menu(),
            t(s::MainMenuBuilder_Upload),
            icons::UPLOAD,
        );
    }
    add_menu(
        &mut all,
        state,
        crate::capture_flow::tools_menu(),
        t(s::MainMenuBuilder_Tools),
        icons::WRENCH,
    );

    // My space: its kinds, the commands that go for all of it, its folders.
    let here = t(s::MainWindow_TabMySpace);
    if state.space.has_account {
        let mut there = |found: Found, command: Command| {
            all.push(Found {
                keys: keys_of(state, &command),
                ..found.doing([Command::SelectTab(Tab::MySpace), command])
            });
        };
        let new = Command::NewFolder(state.space.current_folder.clone());
        for (icon, label, command) in [
            (icons::FOLDER_PLUS, s::MySpace_NewFolder, new),
            (icons::REFRESH_CW, s::MySpace_Refresh, Command::Reload),
        ] {
            let found = Found::new(Kind::Command, icon, t(label), here, words_of(&command));
            there(found, command);
        }
        for (index, view) in LIBRARY_VIEWS.iter().enumerate() {
            let found = Found::new(Kind::Place, view.icon, t(view.name), here, "");
            there(found, Command::SelectView(index));
        }
        let (folders, unfiled) = (&state.space.folders, state.space.unfiled.as_ref());
        for folder in state.space.panel_folders() {
            // Where it lies, without itself.
            let path = crumbs(folders, unfiled, Some(&folder.id));
            let above = path.iter().skip(1).filter(|crumb| !crumb.is_current);
            let place = above.fold(here.to_string(), |place, crumb| {
                format!("{place} › {}", crumb.name)
            });
            let found = Found::new(Kind::Folder, folder.icon(), &folder.name, &place, "");
            there(found, Command::NavigateTo(Some(folder.id.clone())));
        }
    }

    // The account's menu and the gear's.
    if state.account.is_signed_in() {
        add_menu(
            &mut all,
            state,
            crate::shell::account_menu(state),
            t(s::SettingsWindow_GroupAccount),
            icons::CIRCLE_USER,
        );
    } else {
        let sign_in = Entry::item(
            t(s::MainMenuBuilder_SignIn),
            icons::LOG_IN,
            Command::ShowSignIn,
        );
        let place = t(s::SettingsWindow_GroupAccount);
        add_menu(&mut all, state, vec![sign_in], place, icons::LOG_IN);
    }
    let settings = t(s::MainWindow_Settings);
    let mut menu = crate::shell::settings_menu(state);
    menu.push(crate::tray::hotkeys_entry(state));
    for (label, icon, job) in [
        (
            s::MainMenuBuilder_History,
            icons::HISTORY,
            HotkeyType::OpenHistory,
        ),
        (
            s::MainMenuBuilder_ImageHistory,
            icons::IMAGES,
            HotkeyType::OpenImageHistory,
        ),
    ] {
        menu.push(Entry::item(t(label), icon, Command::RunJob(job)));
    }
    // The account's page is in its own menu already, and this search is open.
    let account = Command::ShowSettings(Some(crate::settings::ACCOUNT_SECTION));
    menu.retain(|entry| {
        !matches!(entry, Entry::Item { command: Some(c), .. } if *c == account || *c == Command::Find)
    });
    add_menu(&mut all, state, menu, settings, icons::SETTINGS);

    // The settings: every page, then every single one.
    for group in &GROUPS {
        for section in group.sections {
            let place = if group.sections.len() > 1 {
                format!("{settings} › {}", t(group.title))
            } else {
                settings.to_string()
            };
            let words = format!(
                "{} {} {}",
                section.aliases,
                settings_index::polish_words(section.id),
                t(section.hint)
            );
            all.push(
                Found::new(Kind::Page, section.icon, t(section.title), &place, &words)
                    .doing([Command::ShowSettings(Some(section.id))]),
            );
            for setting in settings_index::of(section.id) {
                let page = t(section.title);
                let place = match setting.part.map(settings_index::name) {
                    Some(part) if part != page => format!("{page} › {part}"),
                    _ => page.to_string(),
                };
                let name = settings_index::name(setting.key);
                all.push(
                    Found::new(Kind::Setting, section.icon, name, &place, "")
                        .doing([Command::ShowSetting(section.id, setting.key)]),
                );
            }
        }
    }
    all
}

impl AppState {
    /// Open the search, or put it away.
    pub fn toggle_finder(&mut self, ctx: &Context) {
        if self.finder.take().is_none() {
            egui::Popup::close_all(ctx);
            self.finder = Some(Finder::new(self));
        }
    }

    /// The keys of the main window on every tab, while no dialog is open. `searches`: the page
    /// has a search of its own, and Cmd+F is its.
    pub fn window_keys(&mut self, ctx: &Context, searches: bool) {
        // Every key belongs to the shortcut that is being typed on the Hotkeys page, also
        // Cmd+Shift+2, which would open a tab here.
        if self.captures.hotkeys.ignore {
            return;
        }
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if pressed(Key::K) || (!searches && pressed(Key::F)) {
            self.toggle_finder(ctx);
        }
        // Where every app of a Mac has its settings.
        if pressed(Key::Comma) {
            self.finder = None;
            self.push(Command::ShowSettings(None));
        }
        for (spec, key) in crate::shell::TABS.iter().zip(TAB_KEYS) {
            if pressed(key) {
                self.finder = None;
                self.push(Command::SelectTab(spec.tab));
            }
        }
    }

    /// Look for files with these words, in all of My space.
    pub fn find_files(&mut self, words: String) {
        self.select_tab(Tab::MySpace);
        // Not only among the pictures, or in the trash, whatever is open.
        self.space.current_kind = None;
        self.space.trashed = false;
        self.space.search.text = words;
        self.space.search.needle.clear();
        self.space_search();
    }
}

/// The search over the window, while it is open.
pub fn ui(ctx: &Context, state: &mut AppState, full: Rect) {
    let Some(mut finder) = state.finder.take() else {
        return;
    };
    if std::mem::take(&mut finder.stale) {
        finder.all = everything(state);
    }
    finder.follow(state, ctx);
    let colors = state.colors.clone();
    let mut chosen = None;
    let mut open = true;
    egui::Area::new(Id::new("finder"))
        .order(Order::Foreground)
        .fixed_pos(full.min)
        .constrain(false)
        .show(ctx, |ui| {
            // The window behind it waits; a click there puts the search away.
            let behind = ui.interact(full, Id::new("finder-behind"), Sense::click_and_drag());
            ui.painter().rect_filled(full, 0.0, colors.overlay_modal());
            let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            open = !behind.clicked() && !pressed(Key::Escape);
            chosen = card(ui, &colors, &mut finder, full);
        });
    if let Some(found) = chosen {
        let stays = found.toggle != Toggle::None;
        for command in found.commands {
            state.push(command);
        }
        finder.stale = stays;
        open &= stays;
    }
    // Something the search opened may have opened it again, or a dialog over it.
    if open && state.finder.is_none() {
        state.finder = Some(finder);
    }
}

/// The card: the field, what was found, the keys. Returns the row that was chosen.
fn card(ui: &mut Ui, colors: &Colors, finder: &mut Finder, full: Rect) -> Option<Found> {
    let pressed = |ui: &Ui, key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
    // Before the field gets them: Up and Down would move its cursor, Enter leave it.
    let steps = [
        (Key::ArrowDown, 1),
        (Key::ArrowUp, -1),
        (Key::PageDown, 8),
        (Key::PageUp, -8),
    ]
    .map(|(key, by)| if pressed(ui, key) { by } else { 0 })
    .iter()
    .sum::<i64>();
    let copy = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
    let enter = pressed(ui, Key::Enter);

    let width = WIDTH.min(full.width() - 48.0);
    let top = full.top() + (full.height() * 0.12).clamp(40.0, 110.0);
    let left = full.center().x - width / 2.0;
    let inner = width - 20.0;
    finder.look();

    // The files and the pictures with these words are searches of their own, one row away.
    let typed = finder.text.trim().to_string();
    let beyond = finder.beyond();
    let count = finder.shown.len() + finder.things.rows().count() + beyond.len();
    if steps != 0 && count > 0 {
        finder.moved = true;
        let to = finder.marked as i64 + steps;
        finder.marked = match steps {
            // One step goes round, a page stops at the end.
            1 | -1 => to.rem_euclid(count as i64) as usize,
            _ => to.clamp(0, count as i64 - 1) as usize,
        };
        finder.reveal = true;
    }

    let room = full.bottom() - 24.0 - top - 10.0 - FIELD - 8.0 - FOOTER;
    let rows = (count.max(1) as f32 * ROW).min(ROW * 10.5).min(room);
    let card = Rect::from_min_size(
        pos2(left, top),
        vec2(width, 10.0 + FIELD + 8.0 + rows + FOOTER),
    );
    // A click on the card is not one behind it.
    ui.interact(card, Id::new("finder-card"), Sense::click_and_drag());
    let painter = ui.painter().clone();
    painter.add(
        egui::Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: egui::Color32::from_black_alpha(0x60),
        }
        .as_shape(card, 12.0),
    );
    painter.rect_filled(card, 12.0, colors.background_menu());
    painter.rect_stroke(
        card,
        12.0,
        Stroke::new(1.0, colors.border()),
        StrokeKind::Inside,
    );

    // The field.
    let field = Rect::from_min_size(card.min + vec2(10.0, 10.0), vec2(inner, FIELD));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field));
    let id = Id::new("finder-field");
    let response = Field {
        height: FIELD,
        width: Some(inner),
        hint: t(port::FinderHint),
        font_size: 14.0,
        padding_x: 38.0,
        id: Some(id),
        char_limit: 200,
        ..Field::new(&mut finder.text)
    }
    .show(&mut child, colors);
    // It has the keyboard as long as it is open, whatever is clicked.
    if finder.opening || !response.has_focus() {
        finder.opening = false;
        response.request_focus();
    }
    paint_icon(
        ui,
        &painter,
        pos2(field.left() + 20.0, field.center().y),
        icons::SEARCH,
        16.0,
        colors.text_secondary(),
    );
    if response.changed() {
        finder.look();
        ui.ctx().request_repaint();
    }

    // What was found.
    let list = Rect::from_min_size(
        pos2(field.left(), field.bottom() + 8.0),
        vec2(inner + 6.0, rows),
    );
    let mut chosen = None;
    let mut copies = None;
    let marked = finder.marked;
    let reveal = std::mem::take(&mut finder.reveal);
    let mut mark = None;
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(list)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(list);
    child.spacing_mut().item_spacing.y = 0.0;
    child.spacing_mut().scroll.dormant_background_opacity = 0.0;
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("finder-rows")
        .auto_shrink([false, false]);
    if reveal && marked == 0 {
        scroll = scroll.vertical_scroll_offset(0.0);
    }
    scroll.show(&mut child, |ui| {
        if count == 0 {
            nothing(ui, colors, inner, &typed);
        }
        let shown = finder.shown.iter().map(|index| &finder.all[*index]);
        let rows = shown.chain(finder.things.rows()).chain(&beyond);
        for (index, found) in rows.enumerate() {
            let picture = finder.things.picture(&found.id);
            let response = row(ui, colors, inner, found, picture, index, index == marked);
            if index == marked && reveal && !ui.clip_rect().contains_rect(response.rect) {
                let still = egui::style::ScrollAnimation::none();
                response.scroll_to_me_animation(None, still);
            }
            // The pointer marks a row when it moves there, not when the list moves under it.
            if response.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                mark = Some(index);
            }
            if response.clicked() || (enter && index == marked) {
                chosen = Some(found.clone());
                mark = Some(index);
            }
            if index == marked
                && let Some((name, command)) = &found.copies
            {
                copies = Some(*name);
                if copy {
                    chosen = Some(found.clone().doing([command.clone()]));
                }
            }
        }
    });
    if let Some(index) = mark {
        finder.marked = index;
        finder.moved = true;
    }

    footer(ui, colors, card, copies);
    chosen
}

/// The line for a search that found nothing.
fn nothing(ui: &mut Ui, colors: &Colors, width: f32, typed: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
    let text = format(t(port::FinderNothing), &[Arg::from(typed)]);
    let color = colors.text_secondary();
    let galley = layout(
        ui,
        trimmed(&text, 13.0, Weight::Normal, color, width - 24.0, 1),
    );
    let at = pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
}

/// One row: the icon or the picture and the name, at the right end where it is, its keys, its
/// state.
fn row(
    ui: &mut Ui,
    colors: &Colors,
    width: f32,
    found: &Found,
    picture: Option<&TextureHandle>,
    index: usize,
    marked: bool,
) -> egui::Response {
    let (outer, _) = ui.allocate_exact_size(vec2(width, ROW), Sense::hover());
    let rect = outer.shrink2(vec2(0.0, 1.0));
    let response = ui.interact(rect, Id::new(("finder-row", index)), Sense::click());
    let state = match found.toggle {
        Toggle::None => None,
        Toggle::Check(on) | Toggle::Radio(on) => Some(on),
    };
    response.widget_info(|| {
        let kind = match state {
            Some(_) => egui::WidgetType::Checkbox,
            None => egui::WidgetType::SelectableLabel,
        };
        egui::WidgetInfo::selected(kind, true, state.unwrap_or(marked), &found.label)
    });
    let painter = ui.painter().clone();
    if marked {
        painter.rect_filled(rect, 8.0, colors.control_background_hover());
    }
    let cy = rect.center().y;
    let (text, faint) = (colors.text(), colors.text_secondary());
    let icon = colors.accent_ink();
    let at = pos2(rect.left() + 20.0, cy);
    match picture {
        Some(picture) => {
            let square = Rect::from_center_size(at, egui::Vec2::splat(PICTURE));
            paint_cover(&painter, square, picture, 5);
        }
        None => paint_icon(ui, &painter, at, found.icon, 16.0, icon),
    }

    // From the right: a switch, the keys, the place.
    let mut right = rect.right() - 12.0;
    if let Some(on) = state {
        let glyph = match (found.toggle, on) {
            (Toggle::Radio(_), true) => icons::CIRCLE_DOT,
            (Toggle::Radio(_), false) => icons::CIRCLE,
            (_, true) => icons::SQUARE_CHECK,
            (_, false) => icons::SQUARE,
        };
        let color = if on { icon } else { faint };
        paint_icon(ui, &painter, pos2(right - 8.0, cy), glyph, 16.0, color);
        right -= 16.0 + 10.0;
    }
    if !found.keys.is_empty() {
        let keys = layout(ui, job(&found.keys, 11.0, Weight::SemiBold, faint));
        let chip = Rect::from_center_size(
            pos2(right - keys.size().x / 2.0 - 7.0, cy),
            keys.size() + vec2(14.0, 6.0),
        );
        painter.rect_stroke(
            chip,
            6.0,
            Stroke::new(1.0, colors.border()),
            StrokeKind::Inside,
        );
        painter.galley(chip.min + vec2(7.0, 3.0), keys, faint);
        right = chip.left() - 10.0;
    }
    let left = rect.left() + 40.0;
    let room = right - left;
    let whole = layout(ui, job(&found.label, 13.0, Weight::Normal, text));
    // The name comes first; where it is takes what is left, a third of the row at least.
    let least = if found.place.is_empty() {
        0.0
    } else {
        room / 3.0
    };
    let name_w = whole.size().x.min(room - least);
    let name = if whole.size().x > name_w {
        let cut = trimmed(&found.label, 13.0, Weight::Normal, text, name_w, 1);
        layout(ui, cut)
    } else {
        whole
    };
    let cut = name.elided;
    let name_right = left + name.size().x;
    painter.galley(pos2(left, cy - name.size().y / 2.0), name, text);
    if !found.place.is_empty() {
        let room = (right - name_right - 16.0).max(10.0);
        let place = layout(
            ui,
            trimmed(&found.place, 11.0, Weight::Normal, faint, room, 1),
        );
        let at = pos2(right - place.size().x, cy - place.size().y / 2.0);
        painter.galley(at, place, faint);
    }
    if cut {
        response.on_hover_text(&found.label)
    } else {
        response
    }
}

/// The keys, at the bottom of the card. `copies`: what the marked row puts into the clipboard.
fn footer(ui: &Ui, colors: &Colors, card: Rect, copies: Option<Text>) {
    let painter = ui.painter();
    let bar = Rect::from_min_max(pos2(card.left(), card.bottom() - FOOTER), card.max);
    painter.hline(
        bar.left() + 1.0..=bar.right() - 1.0,
        bar.top(),
        Stroke::new(1.0, colors.border()),
    );
    let color = colors.text_secondary();
    let mut x = bar.left() + 16.0;
    let command = command_key("");
    let arrows: &[char] = &[icons::ARROW_UP, icons::ARROW_DOWN];
    let enter: &[char] = &[icons::CORNER_DOWN_LEFT];
    let keys = [
        Some(("", arrows, port::FinderKeysChoose)),
        Some(("", enter, port::FinderKeysOpen)),
        copies.map(|copies| (command.as_str(), enter, copies)),
        Some(("", &[][..], port::FinderKeysClose)),
    ];
    for (held, glyphs, words) in keys.into_iter().flatten() {
        if !held.is_empty() {
            let held = layout(ui, job(held, 11.0, Weight::Normal, color));
            let at = pos2(x, bar.center().y - held.size().y / 2.0);
            x += held.size().x + 1.0;
            painter.galley(at, held, color);
        }
        for glyph in glyphs {
            paint_icon(
                ui,
                painter,
                pos2(x + 6.0, bar.center().y),
                *glyph,
                12.0,
                color,
            );
            x += 14.0;
        }
        x += if glyphs.is_empty() { 0.0 } else { 4.0 };
        let words = layout(ui, job(t(words), 11.0, Weight::Normal, color));
        let at = pos2(x, bar.center().y - words.size().y / 2.0);
        x += words.size().x + 18.0;
        painter.galley(at, words, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::myspace::actions::tests::offline_state;
    use crate::qa::{Look, ShotApp};
    use modlight_core::l10n::Language;

    type App = egui_kittest::Harness<'static, ShotApp>;

    /// The app on My space, in Polish, after Cmd+K.
    fn searching(skin: &str) -> App {
        let look = Look {
            skin: skin.into(),
            language: Language::Polish,
            ..Look::default()
        };
        let mut app = crate::qa::app("my-space", &look);
        app.key_press_modifiers(Modifiers::COMMAND, Key::K);
        app.run_steps(3);
        assert!(state(&app).finder.is_some());
        app
    }

    fn state(app: &App) -> &AppState {
        &app.state().app.state
    }

    fn write(app: &mut App, words: &str) {
        app.event(egui::Event::Text(words.into()));
        app.run_steps(3);
    }

    fn press(app: &mut App, key: Key) {
        app.key_press(key);
        app.run_steps(3);
    }

    /// The rows for `words`, as "name (place)".
    fn rows(state: &AppState, words: &str) -> Vec<String> {
        let mut finder = Finder::new(state);
        finder.text = words.into();
        finder.look();
        let row = |index: &usize| {
            let found = &finder.all[*index];
            format!("{} ({})", found.label, found.place)
        };
        finder.shown.iter().map(row).collect()
    }

    fn polish() -> AppState {
        let look = Look {
            language: Language::Polish,
            ..Look::default()
        };
        crate::qa::state(&look, true)
    }

    #[test]
    fn the_name_counts_more_than_what_is_around_it() {
        let rank = |name, more, words: &str| {
            let words: Vec<&str> = words.split_whitespace().collect();
            fit(name, more, &words)
        };
        assert_eq!(rank("kolor akcentu:", "motyw", "kolor  akcentu"), Some(0));
        assert_eq!(rank("kolor akcentu", "motyw", "kolor"), Some(1));
        assert_eq!(rank("kolor akcentu", "motyw", "akcentu kolor"), Some(2));
        assert_eq!(rank("uzywaj koloru", "motyw", "olor"), Some(3));
        assert_eq!(rank("kolor akcentu", "motyw", "motyw kolor"), Some(4));
        assert_eq!(rank("kolor akcentu", "motyw", "motyw"), Some(AROUND));
        assert_eq!(rank("kolor akcentu", "motyw", "motyw jasny"), None);
    }

    /// A setting is found by its name, without the accents too, and the row says where it is.
    #[test]
    fn a_single_setting_is_found_by_its_name() {
        let state = polish();
        let first = |words: &str| rows(&state, words).first().cloned().unwrap_or_default();
        assert_eq!(first("jezyk"), "Język (Język i zasobnik › Aplikacja)");
        assert!(first("jakosc jpeg").starts_with("Jakość JPEG ("));
        // A page by another word for it.
        let page = "Integracja z macOS (Ustawienia › Aplikacja)";
        assert_eq!(first("autostart"), page);
        assert!(first("skórka").starts_with("Skórka (Motyw i kolory"));
        // Only what is named, not every setting of a page that is called that.
        assert!(
            rows(&state, "proxy").len() < 4,
            "{:?}",
            rows(&state, "proxy")
        );
        assert!(rows(&state, "zupełnie nic").is_empty());
    }

    /// The commands of the menus are there with their keys, the Server tab for an administrator
    /// only, and My space for an account only.
    #[test]
    fn it_knows_what_this_account_can_do() {
        let state = polish();
        let tools = rows(&state, "edytor");
        assert!(
            tools.contains(&"Edytor obrazów (Narzędzia)".to_string()),
            "{tools:?}"
        );
        // The role came with the account in there.
        let app = searching("graphite");
        assert!(rows(self::state(&app), "").contains(&"Serwer ()".to_string()));
        // A folder in another one is found by its own name, and the row says where it is.
        let folder = rows(self::state(&app), "logos");
        assert_eq!(folder[0], "Logos (Moje pliki › Design)");
        let nobody = crate::qa::state(
            &Look {
                language: Language::Polish,
                ..Look::default()
            },
            false,
        );
        assert!(!rows(&nobody, "").contains(&"Serwer ()".to_string()));
        let trash = |state: &AppState| {
            let found = rows(state, "kosz");
            found.iter().any(|row| row == "Kosz (Moje pliki)")
        };
        assert!(!trash(&nobody));
        assert!(rows(&nobody, "zaloguj").len() == 1);
    }

    /// Enter opens the page of the setting, in the main window under Graphite and in a window
    /// of its own under the other skins, and the setting is framed there for a while.
    #[test]
    fn enter_opens_the_setting_on_its_page() {
        for skin in ["graphite", "default"] {
            let mut app = searching(skin);
            write(&mut app, "kolor akcentu");
            press(&mut app, Key::Enter);
            let state = state(&app);
            assert!(state.finder.is_none(), "{skin}");
            let window = state.windows.settings.as_ref().expect(skin);
            assert_eq!(window.section, "application.theme", "{skin}");
            assert_eq!(window.embedded, skin == "graphite");
        }
    }

    /// The arrows go down the list and round its ends; what they are on is what opens.
    #[test]
    fn the_arrows_choose() {
        let mut app = searching("graphite");
        press(&mut app, Key::ArrowDown);
        press(&mut app, Key::ArrowDown);
        assert_eq!(state(&app).finder.as_ref().unwrap().marked, 2);
        press(&mut app, Key::Enter);
        assert_eq!(state(&app).tab, Tab::Download);

        let mut app = searching("graphite");
        press(&mut app, Key::ArrowUp);
        let finder = state(&app).finder.as_ref().unwrap();
        assert_eq!(finder.marked, finder.shown.len() - 1);
        press(&mut app, Key::ArrowDown);
        assert_eq!(state(&app).finder.as_ref().unwrap().marked, 0);
        // Something else typed: from the top again.
        press(&mut app, Key::PageDown);
        write(&mut app, "zrzut");
        assert_eq!(state(&app).finder.as_ref().unwrap().marked, 0);
    }

    /// Escape, the keys that opened it and a click beside it put it away; My space under it
    /// does not take the Escape for itself.
    #[test]
    fn it_goes_away_and_leaves_the_page_as_it_was() {
        let mut app = searching("graphite");
        app.state_mut().app.state.space.select_file("4");
        press(&mut app, Key::Escape);
        assert!(state(&app).finder.is_none());
        assert_eq!(state(&app).space.selected_ids().len(), 1);

        app.key_press_modifiers(Modifiers::COMMAND, Key::K);
        app.run_steps(3);
        assert!(state(&app).finder.is_some());
        app.key_press_modifiers(Modifiers::COMMAND, Key::K);
        app.run_steps(3);
        assert!(state(&app).finder.is_none());

        let mut app = searching("graphite");
        for pressed in [true, false] {
            app.event(egui::Event::PointerButton {
                pos: pos2(20.0, 500.0),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            app.run_steps(1);
        }
        app.run_steps(2);
        assert!(state(&app).finder.is_none());
        assert_eq!(
            state(&app).page(),
            crate::side_panel::Page::Tab(Tab::MySpace)
        );
    }

    /// Something that is on or off can be turned several times in a row: the list stays, with
    /// the mark as it is now.
    #[test]
    fn a_switch_leaves_the_list_open() {
        let mut app = searching("graphite");
        write(&mut app, "kopiuj obraz do schowka");
        let mark = |app: &App| {
            let finder = state(app).finder.as_ref().expect("the list stays");
            finder.all[finder.shown[0]].toggle
        };
        let before = mark(&app);
        assert_ne!(before, Toggle::None);
        press(&mut app, Key::Enter);
        let after = mark(&app);
        assert_ne!(before, after);
        press(&mut app, Key::Enter);
        assert_eq!(mark(&app), before);
    }

    /// Cmd+comma opens the settings and Cmd with a digit a tab, wherever the window is; Cmd+F
    /// opens the search where the page has none of its own.
    #[test]
    fn the_window_has_its_keys() {
        let look = Look {
            skin: "graphite".into(),
            ..Look::default()
        };
        let mut app = crate::qa::app("tab-tools", &look);
        app.key_press_modifiers(Modifiers::COMMAND, Key::F);
        app.run_steps(3);
        assert!(state(&app).finder.is_some());
        app.key_press_modifiers(Modifiers::COMMAND, Key::Num1);
        app.run_steps(3);
        assert!(state(&app).finder.is_none());
        assert_eq!(state(&app).tab, Tab::MySpace);
        app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
        app.run_steps(3);
        assert_eq!(state(&app).page(), crate::side_panel::Page::Settings);
    }

    /// Files come while the list is open. The mark stays at the top, or on the row somebody
    /// put it on; the command key with Enter copies the link of what it is on.
    #[test]
    fn files_come_under_the_mark_and_not_in_its_place() {
        let look = Look {
            language: Language::Polish,
            ..Look::default()
        };
        let mut app = crate::qa::app("finder-files", &look);
        app.run_steps(2);
        let marked = |app: &App| {
            let finder = state(app).finder.as_ref().expect("it is open");
            let below = finder.below();
            (
                finder.marked,
                below[finder.marked - finder.shown.len()].clone(),
            )
        };
        assert!(state(&app).finder.as_ref().unwrap().shown.is_empty());
        assert_eq!(marked(&app), (0, "file-8".to_string()));
        let without = |app: &mut App, id: &str| {
            let finder = app.state_mut().app.state.finder.as_mut().unwrap();
            finder.things_change(|things| things.qa_without(id));
        };
        without(&mut app, "file-8");
        assert_eq!(marked(&app), (0, "capture-12".to_string()));
        press(&mut app, Key::ArrowDown);
        press(&mut app, Key::ArrowDown);
        let (at, id) = marked(&app);
        assert_eq!(at, 2);
        without(&mut app, "capture-12");
        assert_eq!(marked(&app), (1, id));

        let mut app = crate::qa::app("finder-files", &look);
        app.run_steps(2);
        app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
        app.run_steps(3);
        assert!(state(&app).finder.is_none());
        let title = t(port::FinderLinkCopied);
        assert!(state(&app).toasts.iter().any(|toast| toast.title == title));
    }

    /// The last row looks for files with the words, in all of My space, whatever was open there.
    #[test]
    fn the_words_can_be_looked_for_among_the_files() {
        let mut state = offline_state();
        state.tab = Tab::Tools;
        state.space.trashed = true;
        state.find_files("faktura maj".into());
        assert_eq!(state.tab, Tab::MySpace);
        assert!(!state.space.trashed);
        assert_eq!(state.space.search.text, "faktura maj");
        assert_eq!(state.space.search.needle, "faktura maj");
    }
}

//! The words of every screen, in English and Polish: `modlight_app::qa_words`.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use modlight_app::qa::{self, Look, WindowSize};
use modlight_core::l10n::{Language, is_text_in};
use modlight_core::theme::SKINS;

/// Every problem of every screen, with the places it is seen in (`screen/dpl`: dark,
/// Polish). A screen takes a moment, so they are shared out among threads.
fn problems() -> BTreeMap<String, Vec<String>> {
    let only = std::env::var("QA_SCREEN").ok();
    let screens: Vec<&str> = qa::SCREENS
        .iter()
        .copied()
        .filter(|screen| only.as_deref().is_none_or(|only| only == *screen))
        .collect();
    let jobs: Vec<(&str, Language, bool)> = screens
        .iter()
        .flat_map(|screen| {
            [Language::English, Language::Polish]
                .into_iter()
                .flat_map(move |language| [(*screen, language, true), (*screen, language, false)])
        })
        .collect();
    let next = AtomicUsize::new(0);
    let found = Mutex::new(BTreeMap::<String, Vec<String>>::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(2)) {
            scope.spawn(|| {
                while let Some((screen, language, graphite)) =
                    jobs.get(next.fetch_add(1, Ordering::Relaxed)).copied()
                {
                    let look = Look {
                        skin: if graphite { "graphite" } else { "default" }.into(),
                        language,
                        ..Look::default()
                    };
                    let mut words = qa::Words::new(screen, &look).unwrap();
                    let report = |place: String, problems: Vec<String>| {
                        for problem in problems {
                            let mut found = found.lock().unwrap();
                            found.entry(problem).or_default().push(place.clone());
                        }
                    };
                    // The window as small as it gets, and a long page to its end. A skin
                    // changes nothing in that, so one will do.
                    for size in [WindowSize::Smallest, WindowSize::Tall] {
                        if words.resize(size) {
                            let place = format!("{screen} {size:?} {}", language.code());
                            report(place, words.problems_now());
                        }
                    }
                    words.resize(WindowSize::Usual);
                    for skin in SKINS.iter().map(|skin| skin.id) {
                        if (skin == "graphite") != graphite {
                            continue;
                        }
                        for dark in [true, false] {
                            let mode = if dark { "dark" } else { "light" };
                            let place = format!("{screen} {skin} {mode} {}", language.code());
                            report(place, words.problems(skin, dark));
                        }
                    }
                }
            });
        }
    });
    found.into_inner().unwrap()
}

/// Screens with a window, a menu, a hint or a notice open over the page: what it lies on is
/// covered, and meant to be.
const OVER_A_PAGE: [&str; 25] = [
    "capture-menu",
    "download-youtube",
    "finder",
    "finder-files",
    "finder-found",
    "history-delete",
    "history-edit",
    "history-stats",
    "image-effects-add",
    "image-history-import",
    "image-history-settings",
    "metadata-strip",
    "my-space-details",
    "my-space-download",
    "my-space-drop",
    "my-space-menu",
    "my-space-unlocked",
    "ocr-services",
    "paste-languages",
    "settings-action-editor",
    "settings-copy-format-editor",
    "settings-hotkeys-reset",
    "settings-notification-buttons",
    "settings-watch-folder-editor",
    "toasts",
];

/// Screens with a button that cannot be pressed yet, which is faint on purpose, and the
/// little window for dropping files, which can be seen through.
const FAINT_ON_PURPOSE: [&str; 5] = [
    "drop-window",
    "my-space-locked",
    "my-space-locked-wrong",
    "print-settings",
    "sign-in-waiting",
];

/// Screens with a text box holding more than fits, which it scrolls.
const LONG_FIELDS: [&str; 6] = [
    "ffmpeg-options-advanced",
    "image-effects-packager",
    "output-box",
    "settings-paths",
    "settings-task-advanced",
    "settings-tools",
];

/// Choices longer than their box, some only in the smallest window, which show all of
/// themselves on hover and in the open list; and the hint of a search box.
const WHOLE_ON_HOVER: [&str; 5] = [
    "Ustawienie domyślne systemu",
    "Default .NET encoding (Fast encoding but average quality)",
    "Domyślne kodowanie .NET (szybkie kodowanie, ale średnia jakość)",
    "Rozpocznij/Zatrzymaj nagrywanie ekranu (GIF)",
    "Przeszukaj nazwy plików i tagi",
];

/// Every word can be read: nothing of the app's own is cut short, nothing lies over
/// something else and nothing has nearly the colour behind it, in either language, in all
/// the skins, light and dark.
///
/// When this was first asked, nineteen labels were cut short in Polish (and the time in
/// every row of the history in both languages), and in the light mode of deco and riso the
/// tabs of the window were black on dark blue. Asked about windows as small as they can be
/// made, it found the options of the image combiner closed up to nothing, the editor's start
/// screen cut on both sides and buttons beyond the edge of the history windows.
/// `QA_SCREEN=<screen>` asks about one screen; `--nocapture` also prints names and links
/// that were cut, which is no mistake.
#[test]
fn every_word_can_be_read() {
    let mut wrong = Vec::new();
    for (line, mut places) in problems() {
        places.retain(|place| {
            let screen = place.split(' ').next().unwrap_or_default();
            if line.starts_with("covered ") {
                !OVER_A_PAGE.contains(&screen)
            } else if line.starts_with("faint ") {
                !FAINT_ON_PURPOSE.contains(&screen)
            } else if line.starts_with("cut by ") {
                !LONG_FIELDS.contains(&screen)
            } else {
                let text = line.strip_prefix("short: ");
                !text.is_some_and(|text| WHOLE_ON_HOVER.contains(&text))
            }
        });
        let Some(place) = places.iter().min() else {
            continue;
        };
        let line = format!("{line}  [{place}, {} in all]", places.len());
        if line.starts_with("short data: ") {
            println!("{line}");
        } else {
            wrong.push(line);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// No Polish screen shows a text of the app in English. The history's buttons were
/// "Advanced", "Settings" and "Cancel", and the settings of every effect of the editor were
/// English too.
#[test]
fn polish_screens_are_in_polish() {
    // Words of the fixtures that the app has too: folders, the names somebody gave to their
    // own things, and what a picture's metadata or the history's file calls its fields.
    const NAMES: [&str; 11] = [
        "Documents",
        "File",
        "Glow",
        "HTML image",
        "Image",
        "Markdown link",
        "Modlight",
        "Orientation",
        "Public",
        "Screenshots",
        "Short links",
    ];
    let next = AtomicUsize::new(0);
    let found = Mutex::new(BTreeMap::<String, &str>::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).max(2)) {
            scope.spawn(|| {
                while let Some(screen) = qa::SCREENS.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let look = Look {
                        language: Language::Polish,
                        ..Look::default()
                    };
                    for text in qa::Words::new(screen, &look).unwrap().texts() {
                        if is_text_in(&text, Language::English)
                            && !is_text_in(&text, Language::Polish)
                            && !NAMES.contains(&text.as_str())
                        {
                            found.lock().unwrap().insert(text, screen);
                        }
                    }
                }
            });
        }
    });
    let found = found.into_inner().unwrap();
    assert!(found.is_empty(), "{found:#?}");
}

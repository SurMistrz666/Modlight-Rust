//! The custom uploaders page and its question windows, driven as a person does: clicks on
//! the painted words, typed text and keys. No window, no network.

use std::sync::{Arc, Mutex};

use modlight_app::app::{Mode, ModlightApp};
use modlight_app::custom_uploaders_page::SECTION;
use modlight_app::dialogs::uploader_question::{Asked, Outcome, UploaderQuestion};
use modlight_app::qa::{self, Look};
use modlight_app::state::AppState;
use modlight_core::custom_uploader::{
    Body, CustomUploaderItem, CustomUploaderStore, CustomUploaders, UploaderKind,
};
use modlight_core::tasks::upload_manager::ClipboardContent;

/// The settings window alone.
struct Page {
    app: ModlightApp,
}

impl eframe::App for Page {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let state = &mut self.app.state;
        state.time = ctx.input(|i| i.time);
        let _ = modlight_app::settings::ui(ui, state);
    }
}

struct Driver {
    harness: egui_kittest::Harness<'static, Page>,
    _profile: tempfile::TempDir,
}

impl Driver {
    fn new(config: CustomUploaders) -> Driver {
        let profile = tempfile::tempdir().unwrap();
        let mut state = qa::state(&Look::default(), true);
        state.env.profile = profile.path().to_path_buf();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(1120.0, 780.0))
            .build_eframe(|cc| Page {
                app: ModlightApp::new(cc, state, Mode::Headless),
            });
        harness.run_steps(3);
        let state = &mut harness.state_mut().app.state;
        state.uploads.custom_uploaders = CustomUploaderStore::in_memory(config);
        state.publish_custom_uploaders();
        state.show_settings(Some(SECTION));
        harness.run_steps(4);
        Driver {
            harness,
            _profile: profile,
        }
    }

    fn state(&mut self) -> &mut AppState {
        &mut self.harness.state_mut().app.state
    }

    fn config(&mut self) -> CustomUploaders {
        self.state().uploads.custom_uploaders.config().clone()
    }

    /// The words on the screen, with where they are and what they are cut to.
    fn words(&self) -> Vec<(String, egui::Rect, egui::Rect)> {
        fn walk(
            shape: &egui::Shape,
            clip: egui::Rect,
            out: &mut Vec<(String, egui::Rect, egui::Rect)>,
        ) {
            match shape {
                egui::Shape::Vec(list) => {
                    for shape in list {
                        walk(shape, clip, out);
                    }
                }
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_string(),
                    text.galley.rect.translate(text.pos.to_vec2()),
                    clip,
                )),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for shape in &self.harness.output().shapes {
            walk(&shape.shape, shape.clip_rect, &mut out);
        }
        out
    }

    /// Whether the words are on the screen, all of them.
    fn visible(&self, words: &str) -> bool {
        self.words()
            .iter()
            .any(|(text, rect, clip)| text.contains(words) && clip.contains_rect(*rect))
    }

    /// Click the words, the last ones drawn that say this.
    fn click(&mut self, words: &str) {
        self.click_one(words, false);
    }

    fn click_one(&mut self, words: &str, first: bool) {
        self.harness.run_steps(2);
        let mut found: Vec<egui::Rect> = self
            .words()
            .into_iter()
            .filter(|(text, _, _)| text == words)
            .map(|(_, rect, _)| rect)
            .collect();
        if !first {
            found.reverse();
        }
        let at = found
            .first()
            .unwrap_or_else(|| panic!("{words:?} is not on the screen"))
            .center();
        self.harness.hover_at(at);
        self.harness.run_steps(1);
        self.harness.drag_at(at);
        self.harness.run_steps(1);
        self.harness.drop_at(at);
        self.harness.run_steps(4);
    }

    fn focus(&mut self, field: &str) {
        let id = egui::Id::new(("custom-uploader", field));
        self.harness.ctx.memory_mut(|m| m.request_focus(id));
        self.harness.run_steps(2);
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.harness.event(egui::Event::Text(c.to_string()));
            self.harness.run_steps(2);
        }
    }

    fn wheel_to(&mut self, words: &str) {
        self.wheel(words, -60.0);
    }

    fn wheel_back_to(&mut self, words: &str) {
        self.wheel(words, 60.0);
    }

    fn wheel(&mut self, words: &str, by: f32) {
        for _ in 0..60 {
            if self.visible(words) {
                return;
            }
            self.harness
                .event(egui::Event::PointerMoved(egui::pos2(1090.0, 500.0)));
            self.harness.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, by),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
            self.harness.run_steps(6);
        }
        panic!("{words:?} never came into view");
    }
}

fn uploader(name: &str, kinds: &[UploaderKind], body: Body) -> CustomUploaderItem {
    let mut item = CustomUploaderItem::new();
    item.name = name.into();
    item.request_url = "https://up.example.com/api".into();
    item.body = body;
    item.file_form_name = "file".into();
    for kind in UploaderKind::ALL {
        item.destination_type.set(kind, kinds.contains(&kind));
    }
    item
}

fn on(list: &[CustomUploaderItem]) -> CustomUploaders {
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    for item in list {
        config.add(item.clone());
    }
    config
}

#[test]
fn a_json_body_can_be_typed() {
    let mut d = Driver::new(on(&[uploader("Text", &[UploaderKind::Text], Body::JSON)]));
    d.click("Text");
    d.focus("data");
    d.type_text("{\"a\":1}");
    d.focus("name");
    assert_eq!(d.config().list[0].data, "{\"a\":1}");
}

/// A body that was there is hidden until the button next to it is pressed.
#[test]
fn a_stored_body_is_shown_by_the_button_in_its_place() {
    let mut item = uploader("Host", &[UploaderKind::Text], Body::JSON);
    item.data = "{\"key\":\"hush\"}".into();
    let mut d = Driver::new(on(&[item]));
    d.click("Host");
    d.wheel_to("Hidden, because it can hold secrets.");
    assert!(!d.words().iter().any(|(text, _, _)| text.contains("hush")));
    d.click("Show");
    assert!(d.words().iter().any(|(text, _, _)| text.contains("hush")));
}

/// With a list longer than the window the answer to a click is on the screen.
#[test]
fn what_a_button_brings_comes_into_view() {
    let list: Vec<CustomUploaderItem> = (0..8)
        .map(|i| uploader(&format!("Host {i}"), &[UploaderKind::Image], Body::Binary))
        .collect();
    let mut d = Driver::new(on(&list));
    d.wheel_to("Import from clipboard");
    d.state().qa_clipboard = Some(ClipboardContent::Text("rubbish".into()));
    d.click("Import from clipboard");
    assert!(d.visible("This is not a custom uploader file (.sxcu)."));

    let valid = uploader("Imported", &[UploaderKind::Image], Body::Binary).to_sxcu();
    let valid = String::from_utf8(valid).unwrap();
    d.state().qa_clipboard = Some(ClipboardContent::Text(valid));
    d.click("Import from clipboard");
    assert!(d.visible("Import these uploaders?"));
    assert!(!d.visible("rubbish"));
    d.click("Import");
    assert_eq!(d.config().list.len(), 9);
    assert!(d.visible("Added. Choose above what to use it for."));

    d.wheel_to("New");
    d.click("New");
    assert_eq!(d.config().list.len(), 10);
    assert!(d.visible("Request URL"));
    // The name has the focus.
    d.type_text("Mine");
    d.focus("url");
    assert!(d.config().list[9].name.ends_with("Mine"));
}

/// A file copied in Finder or Explorer is imported, not its name.
#[test]
fn a_copied_file_is_imported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host.sxcu");
    let item = uploader("Copied", &[UploaderKind::Image], Body::Binary);
    std::fs::write(&path, item.to_sxcu()).unwrap();
    let mut d = Driver::new(on(&[]));
    d.state().qa_clipboard = Some(ClipboardContent::Files(vec![path]));
    d.click("Import from clipboard");
    assert!(d.visible("Copied"));
    assert!(d.config().list.is_empty(), "asked first");
}

/// The host and the warnings stay on the screen, whatever the name.
#[test]
fn a_hostile_name_hides_nothing() {
    let mut item = uploader("x", &[UploaderKind::Image], Body::Binary);
    item.name = "Safe\n".repeat(60) + &"\u{202e}".repeat(40) + &"x".repeat(900_000);
    item.request_url = "http://up.example.com/api".into();
    let mut d = Driver::new(on(&[]));
    let text = String::from_utf8(item.to_sxcu()).unwrap();
    d.state().qa_clipboard = Some(ClipboardContent::Text(text));
    d.click("Import from clipboard");
    assert!(d.visible("up.example.com"));
    assert!(d.visible("sends over http, not https"));
    d.click("Import");
    let item = d.config().list[0].clone();
    assert!(item.name.chars().count() <= 255);
    let shown = item.display_name();
    assert!(shown.chars().count() <= 81 && !shown.contains(['\n', '\u{202e}']));
}

#[test]
fn a_refused_file_is_not_a_question() {
    let mut d = Driver::new(on(&[]));
    let old = r#"{"Version":"12.0.0","Name":"Old","RequestURL":"https://a.example/u"}"#;
    d.state().qa_clipboard = Some(ClipboardContent::Text(old.into()));
    d.click("Import from clipboard");
    assert!(d.visible("Cannot be imported"));
    assert!(d.visible("older than 12.3.2"));
    assert!(!d.visible("Import these uploaders?"));
    d.click("Close");
    assert!(!d.visible("Cannot be imported"));
}

/// A secret is dots until its field has the focus.
#[test]
fn an_address_stays_readable_while_it_is_typed() {
    let mut item = uploader("Host", &[UploaderKind::Image], Body::Binary);
    item.request_url = "https://up.example.com/api?key=hush".into();
    let mut d = Driver::new(on(&[item]));
    d.click("Host");
    d.wheel_to("Request URL");
    assert!(d.visible("•••"));
    assert!(!d.words().iter().any(|(text, _, _)| text.contains("hush")));
    d.focus("url");
    d.type_text("x");
    assert!(d.words().iter().any(|(text, _, _)| text.contains("hush")));
    d.focus("name");
    assert!(!d.words().iter().any(|(text, _, _)| text.contains("hush")));
}

#[test]
fn a_kind_that_is_off_shows_no_choice_it_could_not_use() {
    let mut d = Driver::new(on(&[uploader(
        "Host",
        &[UploaderKind::Image],
        Body::Binary,
    )]));
    let count = |d: &Driver| {
        let words = d.words();
        words
            .iter()
            .filter(|(text, _, _)| text == "Not set")
            .count()
    };
    assert_eq!(count(&d), 3, "text, files and short links");
    d.click("Text");
    assert!(d.visible("No uploader is chosen."));
    assert_eq!(d.config().choice(UploaderKind::Text).selected, None);
}

#[test]
fn deleting_one_in_use_says_so_and_off_says_what_stays() {
    let mut config = on(&[uploader("Host", &[UploaderKind::Image], Body::Binary)]);
    config.select(UploaderKind::Image, Some(0));
    config.set_used(UploaderKind::Image, true);
    let mut d = Driver::new(config);
    d.click("Host");
    d.wheel_to("Delete");
    d.click("Delete");
    let question = d.state().windows.confirm.take().unwrap();
    assert!(question.text.contains("It is used for: images."));
    d.state().change_custom_uploaders(|c| c.enabled = false);
    d.harness.run_steps(3);
    let text = "Off: everything goes to Modlight. Saved uploaders: 1.";
    assert!(d.words().iter().any(|(words, _, _)| words == text));
}

#[test]
fn a_row_without_a_name_says_that_it_is_not_saved() {
    let mut item = uploader("Host", &[UploaderKind::Image], Body::Binary);
    item.headers = vec![("X-Key".into(), "value".into())];
    let mut d = Driver::new(on(&[item]));
    d.click("Host");
    let id = egui::Id::new(("custom-uploader", "headers", 0usize, "name"));
    d.harness.ctx.memory_mut(|m| m.request_focus(id));
    d.harness.run_steps(2);
    for _ in 0..8 {
        d.harness.key_press(egui::Key::Backspace);
        d.harness.run_steps(2);
    }
    let warning = "Enter a name, or the row will not be saved.";
    assert!(d.words().iter().any(|(words, _, _)| words == warning));
    d.focus("name");
    assert!(d.config().list[0].headers.is_empty());
}

/// A half typed address is no host to upload to: what is typed counts once the field is
/// left, with Enter, and on every way out of the editor. The switches count at once.
#[test]
fn what_is_typed_counts_when_the_field_is_left() {
    let address = "https://up.example.com/api";
    let start = || {
        let list = ["Host", "Other"].map(|n| uploader(n, &[UploaderKind::Image], Body::Binary));
        let mut config = on(&list);
        config.select(UploaderKind::Image, Some(0));
        config.set_used(UploaderKind::Image, true);
        let mut d = Driver::new(config);
        d.click("Host");
        d.wheel_to("Request URL");
        d.focus("url");
        d.type_text("/new");
        assert_eq!(
            d.config().list[0].request_url,
            address,
            "not while it is typed"
        );
        assert_eq!(
            d.state().uploads.ctx.custom_uploaders().unwrap().list[0].request_url,
            address
        );
        d
    };
    let changed = |d: &mut Driver| {
        let tasks = d.state().uploads.ctx.custom_uploaders().unwrap();
        assert_eq!(tasks.list[0].request_url, d.config().list[0].request_url);
        assert_ne!(d.config().list[0].request_url, address);
        d.config().list[0].request_url.clone()
    };
    // Another field, and Enter.
    let mut d = start();
    d.focus("name");
    assert!(changed(&mut d).contains("/new"));
    let mut d = start();
    d.harness.key_press(egui::Key::Enter);
    d.harness.run_steps(3);
    changed(&mut d);
    // A switch on the page: at once, with what was typed before it.
    let mut d = start();
    d.wheel_back_to("Use custom uploaders");
    d.click_one("Files", true);
    assert!(d.config().choice(UploaderKind::File).used);
    changed(&mut d);
    // Another uploader, another section, closing the window, quitting.
    let mut d = start();
    d.wheel_back_to("Other");
    d.click("Other");
    changed(&mut d);
    let mut d = start();
    d.click("Upload history");
    let ctx = d.harness.ctx.clone();
    d.state().pump_uploads(&ctx);
    changed(&mut d);
    let mut d = start();
    d.state().close_settings();
    changed(&mut d);
    let mut d = start();
    eframe::App::on_exit(&mut d.harness.state_mut().app);
    changed(&mut d);
}

/// An uploader without an address is not ready, and is said to be wherever it is chosen.
#[test]
fn an_uploader_without_an_address_is_not_ready() {
    for address in ["", "ftp://up.example.com", "https://"] {
        let mut item = uploader("Host", &[UploaderKind::Image], Body::Binary);
        item.request_url = address.into();
        let mut config = on(&[item]);
        config.select(UploaderKind::Image, Some(0));
        config.set_used(UploaderKind::Image, true);
        let mut d = Driver::new(config);
        assert!(d.visible("Not ready"), "{address}");
        assert!(d.visible("The chosen uploader is not ready"));
        let to = d.state().where_uploads_go();
        assert_eq!((to.uploads.as_deref(), to.problems.len()), (None, 1));
    }
    let mut item = uploader("Host", &[UploaderKind::Image], Body::Binary);
    item.request_url = "https://{random:a|b}.example.com/u".into();
    let mut d = Driver::new(on(&[item]));
    assert!(
        !d.visible("Not ready"),
        "a host made up by a function is one"
    );
    // Switched on, it is not picked either.
    d.state().change_custom_uploaders(|c| {
        let mut item = uploader("Empty", &[UploaderKind::Text], Body::JSON);
        item.request_url = String::new();
        c.add(item)
    });
    d.harness.run_steps(3);
    d.click("Text");
    assert_eq!(d.config().choice(UploaderKind::Text).selected, None);
}

/// The test offers what the uploader is for.
#[test]
fn a_test_starts_with_a_kind_of_the_uploader() {
    let links = uploader("Links", &[UploaderKind::UrlShortener], Body::JSON);
    let mut d = Driver::new(on(&[links]));
    d.click("Links");
    d.wheel_to("Send a sample");
    let words = d.words();
    let button = words
        .iter()
        .find(|(w, _, _)| w == "Send a sample")
        .unwrap()
        .1;
    let combo = words
        .iter()
        .find(|(_, r, _)| {
            (r.center().y - button.center().y).abs() < 4.0 && r.right() < button.left()
        })
        .unwrap();
    assert_eq!(combo.0, "Short links");
}

// ------------------------------------------------------------------ the questions

type Log = Arc<Mutex<(Vec<Outcome>, usize)>>;

fn question(asked: Asked) -> (egui_kittest::Harness<'static>, Log) {
    let colors = qa::state(&Look::default(), true).colors.clone();
    let mut window = UploaderQuestion::new("What?", "Uploader", "host.example", asked);
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(480.0, 420.0))
        .build_ui(move |ui| {
            if !ui.ctx().fonts(|f| f.definitions().families.len() > 2) {
                ui.ctx().set_fonts(modlight_app::theme::fonts());
                return;
            }
            let full = ui.ctx().content_rect();
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(full));
            let outcome = window.ui(&mut child, &colors);
            let mut seen = seen.lock().unwrap();
            seen.0.extend(outcome);
            if let Asked::Select(_, selected) = &window.asked {
                seen.1 = *selected;
            }
        });
    harness.run_steps(4);
    (harness, log)
}

fn press(harness: &mut egui_kittest::Harness<'static>, key: egui::Key) {
    harness.key_press(key);
    harness.run_steps(2);
}

/// Tab to the button left of OK, in the last row.
fn focus_other_button(harness: &mut egui_kittest::Harness<'static>) {
    for _ in 0..12 {
        press(harness, egui::Key::Tab);
        let rect = harness
            .ctx
            .memory(|m| m.focused())
            .and_then(|id| harness.ctx.read_response(id))
            .map(|r| r.rect);
        if rect.is_some_and(|r| (r.height() - 40.0).abs() < 0.5 && r.right() < 370.0) {
            return;
        }
    }
    panic!("the button never had the focus");
}

#[test]
fn enter_on_cancel_cancels() {
    for asked in [
        Asked::Input("secret".into()),
        Asked::Select(vec!["a".into(), "b".into()], 0),
    ] {
        let (mut harness, log) = question(asked);
        focus_other_button(&mut harness);
        press(&mut harness, egui::Key::Enter);
        assert_eq!(log.lock().unwrap().0, [Outcome::Cancel]);
    }
}

#[test]
fn enter_and_escape_answer_a_question() {
    let (mut harness, log) = question(Asked::Input("x".into()));
    press(&mut harness, egui::Key::Enter);
    assert_eq!(log.lock().unwrap().0, [Outcome::Ok]);
    let (mut harness, log) = question(Asked::Input("x".into()));
    press(&mut harness, egui::Key::Escape);
    assert_eq!(log.lock().unwrap().0, [Outcome::Cancel]);
    let (mut harness, log) = question(Asked::Output("text".into()));
    press(&mut harness, egui::Key::Enter);
    assert_eq!(log.lock().unwrap().0, [Outcome::Ok], "Enter closes it");
}

#[test]
fn the_arrows_choose() {
    let values: Vec<String> = (0..100).map(|i| format!("value {i}")).collect();
    let (mut harness, log) = question(Asked::Select(values, 0));
    for _ in 0..40 {
        press(&mut harness, egui::Key::ArrowDown);
    }
    press(&mut harness, egui::Key::ArrowUp);
    assert_eq!(log.lock().unwrap().1, 39);
    press(&mut harness, egui::Key::Enter);
    assert_eq!(log.lock().unwrap().0, [Outcome::Ok]);
}

/// Whatever the uploader says, the heading is this app's and the host comes first.
#[test]
fn a_question_says_who_asks() {
    let long = "x".repeat(400);
    let window = UploaderQuestion::new(&long, &long, "host.example", Asked::Input(String::new()));
    assert_eq!(window.heading(), "Enter a value");
    assert!(window.from.starts_with("Custom uploader: host.example ("));
    assert_eq!(window.prompt, long);
    let plain = UploaderQuestion::new("Enter a value", "U", "h", Asked::Input(String::new()));
    assert_eq!(plain.prompt, "");
}

// ------------------------------------------------------------------ the other windows

/// Draw a window, press Enter in it, and tell what came of it and what it says.
fn enter_in<W: 'static, O: 'static>(
    mut window: W,
    size: egui::Vec2,
    ui_of: impl Fn(&mut W, &mut egui::Ui, &modlight_app::theme::Colors) -> Option<O> + 'static,
) -> (Vec<O>, Vec<String>) {
    let colors = qa::state(&Look::default(), true).colors.clone();
    let outcomes: Arc<Mutex<Vec<O>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&outcomes);
    let mut harness = egui_kittest::Harness::builder()
        .with_size(size)
        .build_ui(move |ui| {
            if !ui.ctx().fonts(|f| f.definitions().families.len() > 2) {
                ui.ctx().set_fonts(modlight_app::theme::fonts());
                return;
            }
            let full = ui.ctx().content_rect();
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(full));
            seen.lock()
                .unwrap()
                .extend(ui_of(&mut window, &mut child, &colors));
        });
    harness.run_steps(4);
    let words = harness
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        })
        .collect();
    harness.key_press(egui::Key::Enter);
    harness.run_steps(2);
    drop(harness);
    let outcomes = Arc::try_unwrap(outcomes).ok().unwrap();
    (outcomes.into_inner().unwrap(), words)
}

/// Nobody chose one: the windows say so and cannot be answered with a sure failure.
#[test]
fn a_choice_that_is_missing_cannot_be_confirmed() {
    use modlight_app::dialogs::before_upload::BeforeUpload;
    use modlight_app::dialogs::shorten_url::{self, ShortenUrl};
    use modlight_core::custom_uploader::CustomTarget;
    use modlight_core::tasks::info::{DataType, TaskInfo};

    let links = UploaderKind::UrlShortener;
    let size = egui::vec2(shorten_url::WIDTH, 600.0);
    let shorten = |custom: Option<CustomTarget>| {
        let mut window = ShortenUrl::new(Some("example.com/long"));
        window.custom = custom;
        enter_in(window, size, |w: &mut ShortenUrl, ui, c| w.ui(ui, c))
    };
    let (outcomes, words) = shorten(Some(CustomTarget::NotSet(links)));
    assert!(outcomes.is_empty());
    assert!(words.iter().any(|w| w == links.not_set_text()));
    assert!(words.iter().any(|w| w == "Open settings"));
    // One that is chosen is named, and gets the address as it is: nothing is promised.
    let item = uploader("Links", &[links], Body::JSON);
    let (outcomes, words) = shorten(Some(CustomTarget::Uploader(Arc::new(item))));
    assert!(matches!(outcomes.as_slice(), [Some(_)]));
    assert!(
        words
            .iter()
            .any(|w| w.contains("from this uploader: Links"))
    );
    let (_, modlight) = shorten(None);
    let hint = modlight
        .iter()
        .find(|w| w.contains("https://") && w.contains(' '));
    assert!(hint.is_none_or(|hint| !words.contains(hint)));

    let mut info = TaskInfo::new(Default::default());
    info.data_type = DataType::Image;
    let mut config = on(&[]);
    config.set_used(UploaderKind::Image, true);
    config.select(UploaderKind::Image, None);
    info.custom_uploaders = Some(Arc::new(config));
    let window = BeforeUpload::new(1, info, false);
    let (outcomes, words) = enter_in(
        window,
        egui::vec2(900.0, 560.0),
        |w: &mut BeforeUpload, ui, c| w.ui(ui, c),
    );
    assert!(outcomes.is_empty());
    assert!(words.iter().any(|w| w == "Custom uploader (not chosen)"));
    assert!(words.iter().any(|w| w == "Open settings"));
}

/// More uploaders than the window is tall: the last one can be chosen.
#[test]
fn a_long_list_of_choices_scrolls() {
    let list: Vec<CustomUploaderItem> = (0..60)
        .map(|i| uploader(&format!("Host {i}"), &[UploaderKind::Image], Body::Binary))
        .collect();
    let mut d = Driver::new(on(&list));
    let combo = d
        .words()
        .into_iter()
        .find(|(text, _, _)| text == "Host 0")
        .unwrap()
        .1
        .center();
    d.harness.hover_at(combo);
    d.harness.run_steps(1);
    d.harness.drag_at(combo);
    d.harness.run_steps(1);
    d.harness.drop_at(combo);
    d.harness.run_steps(4);
    // The options that are on the screen, in the popup.
    let last = |d: &Driver| {
        d.words()
            .into_iter()
            .filter(|(text, rect, clip)| {
                text.starts_with("Host ") && clip.contains_rect(*rect) && rect.left() > 500.0
            })
            .max_by(|a, b| a.1.top().total_cmp(&b.1.top()))
            .unwrap()
    };
    assert!(last(&d).1.bottom() <= 780.0);
    for _ in 0..80 {
        if last(&d).0 == "Host 59" {
            break;
        }
        let at = last(&d).1.center();
        d.harness.event(egui::Event::PointerMoved(at));
        d.harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -80.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        d.harness.run_steps(6);
    }
    d.click("Host 59");
    assert_eq!(d.config().choice(UploaderKind::Image).selected, Some(59));
}

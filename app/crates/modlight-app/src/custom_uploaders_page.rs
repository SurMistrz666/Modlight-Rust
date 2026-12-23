//! Settings -> Sharing -> Custom uploaders (not upstream): the switch, the list of
//! ShareX-compatible uploaders with their editor, what goes to which, and importing a
//! `.sxcu` after showing what it does. Every change is saved at once, as on the other
//! pages; nothing is imported before the person agreed to it.

use std::path::Path;
use std::sync::Arc;

use egui::{Id, Sense, Ui, vec2};
use modlight_core::custom_uploader::import::{self, Import, Warning};
use modlight_core::custom_uploader::item::tidy_pairs;
use modlight_core::custom_uploader::redact;
use modlight_core::custom_uploader::{
    Body, CustomTarget, CustomUploaderItem, CustomUploaders, Payload, Report, RequestMethod,
    UploaderKind,
};
use modlight_core::icons;
use modlight_core::l10n::{Arg, Key, format, port, t};
use modlight_core::messages;
use modlight_core::tasks::settings::{ImageDestination, TaskSettings, TextDestination};
use modlight_core::tasks::upload_manager::ClipboardContent;
use modlight_core::tasks::worker::TaskData;
use tokio_util::sync::CancellationToken;

use crate::dialogs::confirm::{Confirm, ConfirmAction};
use crate::dialogs::{error_text, warning_text};
use crate::settings_kit::{card, compact_button, hint, list_frame, list_row, row, rule};
use crate::state::AppState;
use crate::theme::{Colors, Weight};
use crate::uploads::DroppedOn;
use crate::widgets::{
    Content, Field, Look, button, checkbox_weighted, combo, layout, paint_text_left, text_wrapped,
    trimmed,
};

pub const SECTION: &str = "application.custom-uploaders";
const LABEL: f32 = 150.0;
/// The list's tallest height before it scrolls: six rows.
const LIST_HEIGHT: f32 = 240.0;
/// The characters of an address that the import card shows.
const SHOWN_ADDRESS: usize = 200;
/// The uploader in the editor as it is typed: rows without a name yet stay on screen and
/// out of the file.
#[derive(Clone)]
struct Draft {
    index: usize,
    item: CustomUploaderItem,
    /// Something was typed that is not in effect yet: it is once the field is left.
    dirty: bool,
    /// The field it was typed in; `None` when nothing is typed (a check box, a choice).
    typed: Option<Id>,
    /// The data box is open: it was empty to begin with, or the person asked to see it.
    data_shown: bool,
}

/// What the page moves to once it is drawn.
#[derive(Clone, Copy, PartialEq)]
enum ScrollTo {
    Message,
    Editor,
}

/// What was read and waits for the person's yes.
pub struct PendingImport {
    pub import: Import,
    /// Also use them at once for the kinds they support.
    pub use_now: bool,
}

/// A test that runs; leaving the page's window stops it.
struct Running(CancellationToken);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// What a test came to, as it is shown: secrets are masked already.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestResult {
    pub sent: Vec<String>,
    pub status: String,
    pub links: Vec<(Key, String)>,
    pub errors: String,
}

/// "Test": one small sample through the selected uploader.
struct TestPanel {
    kind: UploaderKind,
    running: Option<Running>,
    generation: u64,
    result: Option<TestResult>,
}

impl Default for TestPanel {
    fn default() -> Self {
        TestPanel {
            kind: UploaderKind::Image,
            running: None,
            generation: 0,
            result: None,
        }
    }
}

impl TestPanel {
    /// A fresh panel: what still runs is stopped, its answer is not for this one.
    fn after(mut self, generation: u64) -> TestPanel {
        self.generation = generation + 1;
        self
    }
}

/// The sample a test sends: made here, nothing of the person's.
fn sample(kind: UploaderKind) -> Payload {
    let data = |file_name: &str, bytes: Vec<u8>| Payload::Data {
        file_name: file_name.to_string(),
        data: TaskData::Bytes(Arc::new(bytes)),
    };
    match kind {
        UploaderKind::Image => {
            let mut png = std::io::Cursor::new(Vec::new());
            let picture =
                image::RgbaImage::from_pixel(64, 64, image::Rgba([0x63, 0x66, 0xF1, 255]));
            let _ = picture.write_to(&mut png, image::ImageFormat::Png);
            data("modlight-test.png", png.into_inner())
        }
        UploaderKind::Text => data("modlight-test.txt", b"Modlight test".to_vec()),
        UploaderKind::File => data("modlight-test.bin", b"Modlight test file".to_vec()),
        UploaderKind::UrlShortener => Payload::Url("https://example.com/modlight-test".to_string()),
    }
}

fn test_result(report: Report) -> TestResult {
    let mut out = TestResult::default();
    if let Some(sent) = &report.sent {
        out.sent.push(format!("{} {}", sent.method, sent.url));
        for (name, value) in sent.headers.iter().chain(&sent.body) {
            out.sent.push(format!("{name}: {value}"));
        }
    }
    let result = report.result;
    if let Some(info) = &result.response_info {
        out.status = format!("{} {}", info.status, info.status_text)
            .trim()
            .to_string();
    }
    for (key, link) in [
        (port::CustomUploaderPageUrlField, result.url),
        (port::CustomUploaderPageThumbnailField, result.thumbnail_url),
        (port::CustomUploaderPageDeletionField, result.deletion_url),
        (port::CustomUploaderPageUseLinks, result.shortened_url),
    ] {
        if !link.is_empty() {
            out.links.push((key, link));
        }
    }
    out.errors = if report.stopped {
        t(port::CustomUploaderPageTestStopped).to_string()
    } else {
        result.errors.to_string()
    };
    out
}

/// Only web addresses are opened, whatever an answer says.
fn opens_in_browser(link: &str) -> bool {
    url::Url::parse(link).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

/// Between frames.
#[derive(Default)]
pub struct CustomUploadersPage {
    selected: Option<usize>,
    draft: Option<Draft>,
    pub pending: Option<PendingImport>,
    problem: Option<String>,
    /// Something that went well.
    notice: Option<&'static str>,
    scroll_to: Option<ScrollTo>,
    /// The row of the list to show.
    show_row: bool,
    /// The name box takes the focus.
    focus_name: bool,
    reveal: bool,
    test: TestPanel,
}

impl CustomUploadersPage {
    pub fn select(&mut self, index: Option<usize>) {
        if self.selected != index {
            self.reveal = false;
            self.test = TestPanel::default().after(self.test.generation);
        }
        self.selected = index;
        self.draft = None;
    }

    /// The uploader at `index` left a list that has `left` now: the selection follows.
    pub fn removed(&mut self, index: usize, left: usize) {
        self.draft = None;
        self.reveal = false;
        self.test = TestPanel::default().after(self.test.generation);
        self.selected = match self.selected {
            Some(i) if i > index => Some(i - 1),
            Some(_) if left == 0 => None,
            Some(i) => Some(i.min(left - 1)),
            None => None,
        };
    }
}

fn kind_label(kind: UploaderKind) -> Key {
    kind.label()
}

/// Whether it has an address that requests can go to (the host may be made up by a
/// function). Without one every upload to it is an error.
fn ready(item: &CustomUploaderItem) -> bool {
    let address = modlight_core::names::url_helpers::fix_prefix(item.request_url.trim());
    let lower = address.to_ascii_lowercase();
    let made_up = address.contains('{');
    (lower.starts_with("http://") || lower.starts_with("https://") || address.starts_with('{'))
        && (made_up || !item.host().is_empty())
}

/// The kinds an uploader can do, in order.
fn kinds_of(item: &CustomUploaderItem) -> Vec<UploaderKind> {
    UploaderKind::ALL
        .into_iter()
        .filter(|kind| fits(item, *kind))
        .collect()
}

/// What each uploader is called where one is picked: its name, with the host where the
/// name repeats, and the place where that repeats too.
pub fn labels(custom: &CustomUploaders) -> Vec<String> {
    let names: Vec<String> = custom.list.iter().map(|item| item.display_name()).collect();
    let mut count = std::collections::HashMap::new();
    for name in &names {
        *count.entry(name.as_str()).or_insert(0) += 1;
    }
    let with_host: Vec<String> = custom
        .list
        .iter()
        .zip(&names)
        .map(|(item, name)| {
            let host = item.host();
            if count[name.as_str()] > 1 && !host.is_empty() {
                format!("{name} ({host})")
            } else {
                name.clone()
            }
        })
        .collect();
    let mut count = std::collections::HashMap::new();
    for name in &with_host {
        *count.entry(name.as_str()).or_insert(0) += 1;
    }
    with_host
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if count[name.as_str()] > 1 {
                format!("{name} #{}", index + 1)
            } else {
                name.clone()
            }
        })
        .collect()
}

/// Where uploads go, in words.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WhereTo {
    /// Images, text and files: nothing when all of them go to Modlight.
    pub uploads: Option<String>,
    /// Short links, when they are custom.
    pub links: Option<String>,
    /// Kinds that go to a custom uploader nobody chose: these uploads fail.
    pub problems: Vec<&'static str>,
}

impl WhereTo {
    pub fn is_empty(&self) -> bool {
        *self == WhereTo::default()
    }

    /// What the drop overlay says: only what a dropped file can be.
    pub fn for_files(&self, problems: &[&'static str]) -> Option<String> {
        let mut parts: Vec<&str> = Vec::new();
        parts.extend(self.uploads.as_deref());
        parts.extend(problems);
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

fn body_label(body: Body) -> String {
    match body {
        Body::None => t(port::CustomUploaderPageBodyNone).to_string(),
        Body::MultipartFormData => t(port::CustomUploaderPageBodyMultipart).to_string(),
        Body::FormURLEncoded => t(port::CustomUploaderPageBodyForm).to_string(),
        Body::Binary => t(port::CustomUploaderPageBodyBinary).to_string(),
        Body::JSON | Body::XML => body.name().to_string(),
    }
}

/// Whether `item` can be chosen for `kind`.
fn fits(item: &CustomUploaderItem, kind: UploaderKind) -> bool {
    item.destination_type.has(kind) && kind.takes(item.body)
}

/// The bodies that work for every kind the uploader is for, and the one it has.
fn bodies(item: &CustomUploaderItem) -> Vec<Body> {
    Body::ALL
        .iter()
        .copied()
        .filter(|body| {
            *body == item.body
                || UploaderKind::ALL
                    .iter()
                    .filter(|kind| item.destination_type.has(**kind))
                    .all(|kind| kind.takes(*body))
        })
        .collect()
}

/// The item as it is stored: rows without a name are left out.
fn tidied(item: &CustomUploaderItem) -> CustomUploaderItem {
    let mut item = item.clone();
    item.parameters = tidy_pairs(&item.parameters);
    item.headers = tidy_pairs(&item.headers);
    item.arguments = tidy_pairs(&item.arguments);
    item
}

/// Whether the address shows more than where it goes (a query, a part like a token).
fn address_is_secret(address: &str) -> bool {
    url::Url::parse(address).is_ok() && redact::masked_url(address).contains(redact::MASK)
}

/// Add what was previewed; returns the first new place and whether the list took all.
fn add_imported(uploaders: &mut CustomUploaders, pending: &PendingImport) -> (Option<usize>, bool) {
    let mut first = None;
    let mut used: Vec<UploaderKind> = Vec::new();
    for preview in &pending.import.uploaders {
        let Some(index) = uploaders.add(preview.item.clone()) else {
            return (first, false);
        };
        first = first.or(Some(index));
        if !pending.use_now || preview.has_problems() {
            continue;
        }
        for kind in kinds_of(&preview.item) {
            if !used.contains(&kind) {
                uploaders.select(kind, Some(index));
                uploaders.set_used(kind, true);
                used.push(kind);
            }
        }
    }
    (first, true)
}

/// What is chosen for `kind` after it was switched on: the chosen one when it can do it,
/// else the only one that can, else none.
fn choice_when_used(custom: &CustomUploaders, kind: UploaderKind) -> Option<usize> {
    let mut fitting =
        (0..custom.list.len()).filter(|i| fits(&custom.list[*i], kind) && ready(&custom.list[*i]));
    let chosen = custom.choice(kind).selected;
    if chosen.is_some_and(|i| custom.list.get(i).is_some_and(|item| fits(item, kind))) {
        return chosen;
    }
    match (fitting.next(), fitting.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

impl AppState {
    #[cfg(test)]
    pub(crate) fn previews_an_import(&mut self) -> bool {
        let page = self.custom_uploaders_page();
        page.is_some_and(|page| page.pending.is_some())
    }

    fn custom_uploaders_page(&mut self) -> Option<&mut CustomUploadersPage> {
        self.windows.settings.as_mut().map(|w| &mut w.custom)
    }

    /// Where something of `kind` goes with `settings`: images and texts may go the way of
    /// files.
    fn target_with(
        &self,
        kind: UploaderKind,
        settings: &TaskSettings,
    ) -> Option<(UploaderKind, CustomTarget)> {
        let kind = match kind {
            UploaderKind::Image if settings.image_destination == ImageDestination::FileUploader => {
                UploaderKind::File
            }
            UploaderKind::Text if settings.text_destination == TextDestination::FileUploader => {
                UploaderKind::File
            }
            other => other,
        };
        let target = self.uploads.custom_uploaders.config().target(kind)?;
        Some((kind, target))
    }

    /// Whether images, text or files go to a custom uploader: then nothing about them
    /// needs a Modlight account.
    pub fn custom_takes_uploads(&self) -> bool {
        if !self.uploads.custom_uploaders.config().in_use() {
            return false;
        }
        let settings = self.default_task_settings();
        [UploaderKind::Image, UploaderKind::Text, UploaderKind::File]
            .into_iter()
            .any(|kind| self.target_with(kind, &settings).is_some())
    }

    /// Where uploads go with the default settings, in words; empty when everything goes to
    /// Modlight.
    pub fn where_uploads_go(&self) -> WhereTo {
        let mut out = WhereTo::default();
        let custom = self.uploads.custom_uploaders.config();
        if !custom.in_use() {
            return out;
        }
        let settings = self.default_task_settings();
        let labels = labels(custom);
        let name = |kind: UploaderKind| {
            custom
                .choice(kind)
                .selected
                .and_then(|i| labels.get(i))
                .cloned()
        };
        let mut parts = Vec::new();
        let mut rest = false;
        for kind in [UploaderKind::Image, UploaderKind::Text, UploaderKind::File] {
            match self.target_with(kind, &settings) {
                Some((_, CustomTarget::Uploader(item))) if !ready(&item) => {
                    let text = t(port::CustomUploaderPageNotReadyUsed);
                    if !out.problems.contains(&text) {
                        out.problems.push(text);
                    }
                }
                Some((effective, CustomTarget::Uploader(_))) => parts.push(format!(
                    "{} ({})",
                    t(kind.label()).to_lowercase(),
                    name(effective).unwrap_or_default()
                )),
                Some((effective, CustomTarget::NotSet(_))) => {
                    if !out.problems.contains(&effective.not_set_text()) {
                        out.problems.push(effective.not_set_text());
                    }
                }
                None => rest = true,
            }
        }
        if !parts.is_empty() {
            let mut text = format(
                t(port::CustomUploaderPageGoesTo),
                &[Arg::from(parts.join(", "))],
            );
            if rest {
                text.push(' ');
                text.push_str(t(if self.account.is_signed_in() {
                    port::CustomUploaderPageRest
                } else {
                    port::CustomUploaderPageRestSignIn
                }));
            }
            out.uploads = Some(text);
        }
        match custom.target(UploaderKind::UrlShortener) {
            Some(CustomTarget::Uploader(item)) if !ready(&item) => {
                out.problems.push(t(port::CustomUploaderPageNotReadyLinks));
            }
            Some(CustomTarget::Uploader(_)) => {
                out.links = Some(format(
                    t(port::CustomUploaderPageLinksFrom),
                    &[Arg::from(
                        name(UploaderKind::UrlShortener).unwrap_or_default(),
                    )],
                ));
            }
            Some(CustomTarget::NotSet(kind)) => out.problems.push(kind.not_set_text()),
            None => {}
        }
        out
    }

    /// The drop overlay's words about custom uploaders; `None`: today's text.
    pub fn where_dropped_files_go(&self) -> Option<String> {
        let all = self.where_uploads_go();
        let links = UploaderKind::UrlShortener.not_set_text();
        let problems: Vec<&'static str> = all
            .problems
            .iter()
            .copied()
            .filter(|p| *p != links)
            .collect();
        all.for_files(&problems)
    }

    /// Whether the page is open, in the main window or its own: a `.sxcu` dropped on
    /// either is for it, whether custom uploaders are on or off, and goes nowhere else.
    pub fn takes_dropped_sxcu(&self) -> bool {
        let settings = self.windows.settings.as_ref();
        settings.is_some_and(|w| w.section == SECTION)
    }

    /// Files dropped on the main window, on `folder` of My space when they were over one.
    /// A `.sxcu` goes to the page while it is open.
    /// Elsewhere it can hold keys, so with custom uploaders on the person is asked before
    /// it goes up as a file (the answer offered is No); with them off it goes up as
    /// before and a notice says what it is.
    pub fn drop_on_main_window(
        &mut self,
        mut paths: Vec<std::path::PathBuf>,
        folder: Option<String>,
    ) {
        let on = match folder {
            Some(id) => DroppedOn::Folder(id),
            None if self.shows_tab(crate::state::Tab::MySpace) => DroppedOn::MySpace,
            None => DroppedOn::Window,
        };
        let sxcu: Vec<std::path::PathBuf> = paths.extract_if(.., |p| is_sxcu(p)).collect();
        let file_name = |path: &Path| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let names = |sxcu: &[std::path::PathBuf]| {
            let names: Vec<String> = sxcu.iter().map(|p| file_name(p)).collect();
            names.join(", ")
        };
        if !sxcu.is_empty() {
            if self.takes_dropped_sxcu() {
                self.import_custom_uploader_files(&sxcu);
            } else if self.uploads.custom_uploaders.config().enabled {
                let text = format(
                    t(port::CustomUploaderPageDropQuestion),
                    &[Arg::from(names(&sxcu))],
                );
                self.ask_confirm(Confirm::new(
                    t(port::CustomUploaders),
                    &text,
                    ConfirmAction::UploadSxcu(sxcu, on.clone()),
                ));
            } else {
                let text = format(
                    t(port::CustomUploaderPageDropNotice),
                    &[Arg::from(names(&sxcu))],
                );
                self.show_notification_tip(&text, "Modlight", None);
                paths.extend(sxcu);
            }
        }
        if !paths.is_empty() {
            self.upload_dropped(paths, on);
        }
    }

    /// Send a sample through the uploader in the editor. The answer is shown only while
    /// the same uploader is still selected.
    fn test_custom_uploader(&mut self) {
        let ctx = self.uploads.ctx.clone();
        let Some(page) = self.custom_uploaders_page() else {
            return;
        };
        let Some(item) = page.draft.as_ref().map(|d| tidied(&d.item)) else {
            return;
        };
        let cancel = CancellationToken::new();
        let panel = &mut page.test;
        panel.generation += 1;
        panel.result = None;
        panel.running = Some(Running(cancel.clone()));
        let (kind, generation) = (panel.kind, panel.generation);
        self.rt.spawn(async move {
            let report =
                modlight_core::tasks::custom::test_run(&ctx, item, kind, sample(kind), cancel)
                    .await;
            Box::new(move |state: &mut AppState, _ctx: &egui::Context| {
                if let Some(page) = state.custom_uploaders_page()
                    && page.test.generation == generation
                {
                    page.test.running = None;
                    page.test.result = Some(test_result(report));
                }
            })
        });
    }

    /// Read `.sxcu` files and show what they do; nothing is saved yet. One of several that
    /// cannot be read is said by its name.
    pub fn import_custom_uploader_files(&mut self, paths: &[std::path::PathBuf]) {
        let mut imports = Vec::new();
        let mut problems = Vec::new();
        for path in paths {
            let outcome = match import::read_file(path) {
                Ok(bytes) => import::read(&bytes),
                Err(error) => Err(format(
                    t(port::CustomUploaderPageReadFailed),
                    &[Arg::from(messages::plain(&error.to_string()))],
                )),
            };
            match outcome {
                Ok(import) => imports.push(import),
                Err(error) if paths.len() == 1 => problems.push(error),
                Err(error) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    problems.push(format!("{name}: {error}"));
                }
            }
        }
        self.preview_import(imports, problems);
    }

    fn import_custom_uploader_clipboard(&mut self) {
        // The file itself may have been copied, not its text.
        let files: Vec<std::path::PathBuf> = match self.read_clipboard() {
            Some(ClipboardContent::Files(files)) => {
                files.into_iter().filter(|p| is_sxcu(p)).collect()
            }
            _ => Vec::new(),
        };
        if !files.is_empty() {
            self.import_custom_uploader_files(&files);
            return;
        }
        let outcome = match self.clipboard_text() {
            Some(text) => import::read_text(&text),
            None => Err(t(port::CustomUploaderPageClipboardEmpty).to_string()),
        };
        match outcome {
            Ok(import) => self.preview_import(vec![import], Vec::new()),
            Err(error) => self.preview_import(Vec::new(), vec![error]),
        }
    }

    /// Show what was read. One that still waits for its answer keeps waiting, above it.
    fn preview_import(&mut self, imports: Vec<Import>, problems: Vec<String>) {
        let Some(page) = self.custom_uploaders_page() else {
            return;
        };
        page.notice = None;
        page.problem = (!problems.is_empty()).then(|| problems.join("\n"));
        page.scroll_to = Some(ScrollTo::Message);
        for import in imports {
            match page.pending.as_mut() {
                Some(pending) => {
                    pending.import.uploaders.extend(import.uploaders);
                    pending.import.refused.extend(import.refused);
                }
                None => {
                    page.pending = Some(PendingImport {
                        import,
                        use_now: false,
                    })
                }
            }
        }
    }

    /// Put what was typed in the editor into effect, and save it.
    pub fn commit_custom_draft(&mut self) {
        let Some(page) = self.custom_uploaders_page() else {
            return;
        };
        let Some(draft) = page.draft.as_mut().filter(|d| d.dirty) else {
            return;
        };
        draft.dirty = false;
        let (index, item) = (draft.index, tidied(&draft.item));
        self.change_custom_uploaders(|c| c.replace(index, item));
    }

    /// The same once the page is not shown any more.
    pub fn commit_custom_draft_left(&mut self) {
        let settings = self.windows.settings.as_ref();
        if settings.is_some_and(|w| w.section != SECTION) {
            self.commit_custom_draft();
        }
    }

    /// The delete question was answered with Yes. Nothing when the list changed meanwhile.
    pub fn remove_custom_uploader(&mut self, index: usize, name: &str) {
        self.commit_custom_draft();
        let same = self
            .uploads
            .custom_uploaders
            .config()
            .list
            .get(index)
            .is_some_and(|item| item.display_name() == name);
        if !same {
            return;
        }
        let left = self.change_custom_uploaders(|c| {
            c.remove(index);
            c.list.len()
        });
        if let Some(page) = self.custom_uploaders_page() {
            page.removed(index, left);
        }
    }

    fn export_custom_uploader(&mut self, item: &CustomUploaderItem) -> Result<(), String> {
        let Some(path) = self.tool_save_path(
            t(port::CustomUploaderPageExport),
            &item.sxcu_file_name(),
            &[("*.sxcu", &["sxcu"])],
        ) else {
            return Ok(());
        };
        modlight_core::config::write_private_atomically(&path, &item.to_sxcu()).map_err(|error| {
            format(
                t(port::CustomUploaderPageExportFailed),
                &[Arg::from(messages::plain(&error.to_string()))],
            )
        })
    }
}

/// What the page wants done once it is drawn.
enum Ask {
    Enable(bool),
    Use(UploaderKind, bool),
    Choose(UploaderKind, Option<usize>),
    StripMetadata(bool),
    Select(usize),
    New,
    ImportFile,
    ImportClipboard,
    ImportConfirmed,
    ImportDropped,
    Duplicate(usize),
    Delete(usize),
    Export(usize),
    Move(usize, usize),
    Edited,
    Test,
    StopTest,
    Copy(String),
    Open(String),
    Dropped(Vec<std::path::PathBuf>),
    CloseMessage,
}

pub fn page(ui: &mut Ui, state: &mut AppState, colors: &Colors) {
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };
    let embedded = window.embedded;
    let mut page = std::mem::take(&mut window.custom);
    let custom = state.uploads.custom_uploaders.snapshot();
    page.selected = page.selected.filter(|i| *i < custom.list.len());
    let mut asks = Vec::new();

    card(ui, colors, "", true, |ui| {
        let mut enabled = custom.enabled;
        if checkbox_weighted(
            ui,
            colors,
            &mut enabled,
            Some(t(port::CustomUploaderPageEnable)),
            true,
            Weight::Normal,
        )
        .changed()
        {
            asks.push(Ask::Enable(enabled));
        }
        hint(ui, colors, t(port::CustomUploaderPageAbout));
        if !custom.enabled && !custom.list.is_empty() {
            let text = format(
                t(port::CustomUploaderPageOff),
                &[Arg::from(custom.list.len() as i64)],
            );
            text_wrapped(ui, &text, 12.0, Weight::SemiBold, colors.text());
        }
    });
    if custom.enabled {
        uses_card(ui, colors, &custom, &mut asks);
        let show_row = std::mem::take(&mut page.show_row);
        list_card(ui, colors, &custom, page.selected, show_row, &mut asks);
    }
    // What a button or a drop brought: under the buttons, and moved into view.
    let top = ui.cursor().min;
    if let Some(problem) = &page.problem {
        message_card(ui, colors, problem, error_text(colors), &mut asks);
    } else if let Some(notice) = page.notice {
        message_card(ui, colors, notice, colors.text(), &mut asks);
    }
    if let Some(pending) = page.pending.as_mut() {
        import_card(ui, colors, pending, custom.enabled, &mut asks);
    }
    if page.scroll_to == Some(ScrollTo::Message) {
        scroll_into_view(ui, top);
        page.scroll_to = None;
    }
    if custom.enabled
        && let Some(index) = page.selected
    {
        if page.draft.as_ref().is_none_or(|d| d.index != index) {
            let item = (*custom.list[index]).clone();
            page.draft = Some(Draft {
                index,
                dirty: false,
                typed: None,
                data_shown: item.data.is_empty(),
                item,
            });
        }
        let top = ui.cursor().min;
        if let Some(draft) = page.draft.as_mut() {
            // Not key by key: a half typed address would be a host that uploads go to.
            ui.data_mut(|d| d.remove::<Typing>(typing_id()));
            let changed = editor_card(ui, colors, draft, &mut page.reveal, &mut page.focus_name);
            let typing = ui.data(|d| d.get_temp::<Typing>(typing_id()).unwrap_or_default());
            if changed {
                draft.dirty = true;
                draft.typed = typing.changed;
            }
            if draft.dirty && (draft.typed.is_none() || typing.focused != draft.typed) {
                asks.push(Ask::Edited);
            }
            test_card(ui, colors, &mut page.test, &draft.item, &mut asks);
        }
        if page.scroll_to == Some(ScrollTo::Editor) {
            scroll_into_view(ui, top);
            page.scroll_to = None;
        }
    }
    // A .sxcu dropped on this window; in the main window the drop is handled there.
    if !embedded {
        let dropped: Vec<_> = ui.input(|i| {
            let files = i.raw.dropped_files.iter().map(|f| f.path());
            files
                .filter(|p| is_sxcu(p))
                .map(Path::to_path_buf)
                .collect()
        });
        if !dropped.is_empty() {
            asks.push(Ask::Dropped(dropped));
        }
    }

    if let Some(window) = state.windows.settings.as_mut() {
        window.custom = page;
    }
    for ask in asks {
        carry_out(state, ask);
    }
}

/// Move the page so that what was drawn from `top` on is on the screen, its head first.
fn scroll_into_view(ui: &mut Ui, top: egui::Pos2) {
    let bottom = ui.cursor().top().max(top.y + 1.0);
    let room = ui.clip_rect().height();
    let rect = egui::Rect::from_min_max(top, egui::pos2(top.x + 1.0, bottom));
    let align = if rect.height() > room {
        Some(egui::Align::TOP)
    } else {
        None
    };
    ui.scroll_to_rect_animation(rect, align, egui::style::ScrollAnimation::none());
}

fn message_card(
    ui: &mut Ui,
    colors: &Colors,
    text: &str,
    color: egui::Color32,
    asks: &mut Vec<Ask>,
) {
    card(ui, colors, "", true, |ui| {
        ui.horizontal(|ui| {
            let width = ui.available_width() - 40.0;
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(6.0);
                text_wrapped(ui, text, 13.0, Weight::Normal, color);
            });
            let look = Look::icon_button(colors, 32.0, 6.0, colors.control_background_hover());
            if button(ui, colors, &look, Content::icon(icons::X), true)
                .on_hover_text(t(port::CustomUploaderPageClose))
                .clicked()
            {
                asks.push(Ask::CloseMessage);
            }
        });
    });
}

fn carry_out(state: &mut AppState, ask: Ask) {
    // What was typed comes first, whatever is asked for.
    state.commit_custom_draft();
    match ask {
        Ask::Enable(on) => state.change_custom_uploaders(|c| c.enabled = on),
        Ask::Use(kind, on) => state.change_custom_uploaders(|c| {
            if on {
                let choice = choice_when_used(c, kind);
                c.select(kind, choice);
            }
            c.set_used(kind, on);
        }),
        Ask::CloseMessage => {
            if let Some(page) = state.custom_uploaders_page() {
                page.problem = None;
                page.notice = None;
            }
        }
        Ask::Choose(kind, index) => state.change_custom_uploaders(|c| c.select(kind, index)),
        Ask::StripMetadata(on) => state.change_custom_uploaders(|c| c.strip_metadata = on),
        Ask::Select(index) => {
            if let Some(page) = state.custom_uploaders_page() {
                page.select(Some(index));
            }
        }
        Ask::New => {
            let added = state.change_custom_uploaders(|c| c.add(CustomUploaderItem::new()));
            show_added(state, added, added.is_some());
            if added.is_some()
                && let Some(page) = state.custom_uploaders_page()
            {
                page.focus_name = true;
            }
        }
        Ask::ImportFile => {
            let path = state.tool_open_file(
                t(port::CustomUploaderPageImportFile),
                &[("*.sxcu", &["sxcu", "json"])],
            );
            if let Some(path) = path {
                state.import_custom_uploader_files(&[path]);
            }
        }
        Ask::ImportClipboard => state.import_custom_uploader_clipboard(),
        Ask::ImportDropped => {
            if let Some(page) = state.custom_uploaders_page() {
                page.pending = None;
            }
        }
        Ask::ImportConfirmed => {
            let Some(pending) = state.custom_uploaders_page().and_then(|p| p.pending.take()) else {
                return;
            };
            let (first, all) = state.change_custom_uploaders(|c| add_imported(c, &pending));
            show_added(state, first, all);
            let custom = state.uploads.custom_uploaders.config();
            let unused = first.is_some()
                && custom.enabled
                && !UploaderKind::ALL.iter().any(|kind| {
                    let choice = custom.choice(*kind);
                    choice.used && choice.selected >= first
                });
            if unused && let Some(page) = state.custom_uploaders_page() {
                page.notice = Some(t(port::CustomUploaderPageAdded));
                page.scroll_to = Some(ScrollTo::Message);
            }
        }
        Ask::Duplicate(index) => {
            let added = state.change_custom_uploaders(|c| c.duplicate(index));
            show_added(state, added, added.is_some());
        }
        Ask::Delete(index) => {
            let Some(name) = item_name(state, index) else {
                return;
            };
            let mut text = format(
                t(port::CustomUploaderPageDeleteQuestion),
                &[Arg::from(name.as_str())],
            );
            let custom = state.uploads.custom_uploaders.config();
            let used: Vec<String> = UploaderKind::ALL
                .into_iter()
                .filter(|kind| {
                    let choice = custom.choice(*kind);
                    choice.used && choice.selected == Some(index)
                })
                .map(|kind| t(kind.label()).to_lowercase())
                .collect();
            if !used.is_empty() {
                text.push(' ');
                text.push_str(&format(
                    t(port::CustomUploaderPageDeleteUsed),
                    &[Arg::from(used.join(", "))],
                ));
            }
            state.ask_confirm(Confirm::new(
                t(port::CustomUploaders),
                &text,
                ConfirmAction::DeleteCustomUploader(index, name),
            ));
        }
        Ask::Export(index) => {
            let item = state
                .uploads
                .custom_uploaders
                .config()
                .list
                .get(index)
                .cloned();
            if let Some(item) = item {
                let problem = state.export_custom_uploader(&item).err();
                if let Some(page) = state.custom_uploaders_page() {
                    page.notice = None;
                    page.problem = problem;
                    if page.problem.is_some() {
                        page.scroll_to = Some(ScrollTo::Message);
                    }
                }
            }
        }
        Ask::Move(from, to) => {
            if state.change_custom_uploaders(|c| c.move_to(from, to))
                && let Some(page) = state.custom_uploaders_page()
            {
                page.select(Some(to));
                page.show_row = true;
            }
        }
        Ask::Dropped(paths) => state.import_custom_uploader_files(&paths),
        Ask::Copy(text) => state.copy_text(&text),
        Ask::Open(link) => state.open_url(&link),
        Ask::Test => state.test_custom_uploader(),
        Ask::StopTest => {
            if let Some(page) = state.custom_uploaders_page() {
                page.test.running = None;
            }
        }
        // Done above.
        Ask::Edited => {}
    }
}

fn item_name(state: &AppState, index: usize) -> Option<String> {
    let list = &state.uploads.custom_uploaders.config().list;
    list.get(index).map(|item| item.display_name())
}

fn show_added(state: &mut AppState, first: Option<usize>, all: bool) {
    if let Some(page) = state.custom_uploaders_page() {
        page.notice = None;
        page.problem = (!all).then(|| t(port::CustomUploaderPageFull).to_string());
        if first.is_some() {
            page.select(first);
            page.show_row = true;
            page.scroll_to = Some(ScrollTo::Editor);
        } else {
            page.scroll_to = Some(ScrollTo::Message);
        }
    }
}

// ------------------------------------------------------------------ the cards

fn import_card(
    ui: &mut Ui,
    colors: &Colors,
    pending: &mut PendingImport,
    enabled: bool,
    asks: &mut Vec<Ask>,
) {
    let any = !pending.import.uploaders.is_empty();
    let title = t(if any {
        port::CustomUploaderPageImportTitle
    } else {
        port::CustomUploaderPageImportRefused
    });
    card(ui, colors, title, true, |ui| {
        for preview in &pending.import.uploaders {
            // One line, whatever the name: what follows is what matters.
            let width = ui.available_width();
            let name = layout(
                ui,
                trimmed(
                    &preview.name,
                    13.0,
                    Weight::SemiBold,
                    colors.text(),
                    width,
                    1,
                ),
            );
            let (rect, _) = ui.allocate_exact_size(vec2(width, name.size().y), Sense::hover());
            ui.painter().galley(rect.min, name, colors.text());
            let kinds: Vec<&str> = kinds_of(&preview.item)
                .into_iter()
                .map(|kind| t(kind_label(kind)))
                .collect();
            let mut line = vec![preview.host.clone(), kinds.join(", ")];
            if preview.https == Some(true) {
                line.push(t(port::CustomUploaderPageImportSecure).to_string());
            }
            line.retain(|part| !part.is_empty());
            hint(ui, colors, &line.join(" · "));
            // Where it really goes: the whole address as the request uses it (secrets
            // masked), so that a name in front of an `@` or a `\\` cannot pass for it.
            let mut address: String = preview.address.chars().take(SHOWN_ADDRESS).collect();
            if address.len() < preview.address.len() {
                address.push('…');
            }
            if !address.is_empty() {
                hint(ui, colors, &address);
            }
            for warning in &preview.warnings {
                let color = if warning.is_problem() {
                    error_text(colors)
                } else {
                    warning_text(colors)
                };
                text_wrapped(ui, &warning.text(), 12.0, Weight::Normal, color);
            }
            rule(ui, colors);
        }
        for refused in &pending.import.refused {
            text_wrapped(ui, refused, 12.0, Weight::Normal, error_text(colors));
        }
        let usable = pending
            .import
            .uploaders
            .iter()
            .filter(|p| !p.has_problems() && !kinds_of(&p.item).is_empty())
            .count();
        if any && !enabled {
            hint(ui, colors, t(port::CustomUploaderPageImportOff));
        } else if usable > 0 {
            checkbox_weighted(
                ui,
                colors,
                &mut pending.use_now,
                Some(t(port::CustomUploaderPageImportUse)),
                true,
                Weight::Normal,
            );
        }
        if any && enabled && pending.import.uploaders.iter().any(|p| p.has_problems()) {
            hint(ui, colors, t(port::CustomUploaderPageImportProblems));
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if any && compact_button(ui, colors, t(port::CustomUploaderPageImportConfirm)).clicked()
            {
                asks.push(Ask::ImportConfirmed);
            }
            let close = t(if any {
                port::CustomUploaderPageCancel
            } else {
                port::CustomUploaderPageClose
            });
            if compact_button(ui, colors, close).clicked() {
                asks.push(Ask::ImportDropped);
            }
        });
    });
}

fn uses_card(ui: &mut Ui, colors: &Colors, custom: &CustomUploaders, asks: &mut Vec<Ask>) {
    let labels = labels(custom);
    card(ui, colors, t(port::CustomUploaderPageUse), true, |ui| {
        for kind in UploaderKind::ALL {
            let choice = custom.choice(kind);
            // What was chosen for a kind that is off and cannot be used for it says nothing.
            let shown = choice.selected.filter(|i| {
                custom
                    .list
                    .get(*i)
                    .is_some_and(|item| choice.used || fits(item, kind))
            });
            ui.horizontal(|ui| {
                let mut used = choice.used;
                let start = ui.cursor().left();
                if checkbox_weighted(
                    ui,
                    colors,
                    &mut used,
                    Some(t(kind_label(kind))),
                    true,
                    Weight::Normal,
                )
                .changed()
                {
                    asks.push(Ask::Use(kind, used));
                }
                ui.add_space((start + 190.0 - ui.cursor().left()).max(0.0));
                let mut options: Vec<(Option<usize>, String)> =
                    vec![(None, t(port::CustomUploaderPageNotSet).to_string())];
                options.extend(
                    custom
                        .list
                        .iter()
                        .enumerate()
                        .filter(|(i, item)| shown == Some(*i) || fits(item, kind))
                        .map(|(i, _)| (Some(i), labels[i].clone())),
                );
                let id = format!("custom-uploader-{}", kind.name());
                if let Some(picked) = combo(ui, colors, &id, 320.0, &shown, &options) {
                    asks.push(Ask::Choose(kind, picked));
                }
            });
            if choice.used {
                match custom.selected(kind) {
                    None => {
                        text_wrapped(
                            ui,
                            t(port::CustomUploaderPageNotSetHere),
                            12.0,
                            Weight::Normal,
                            error_text(colors),
                        );
                    }
                    Some(item) if !fits(item, kind) => {
                        text_wrapped(
                            ui,
                            t(port::CustomUploaderPageDoesNotFit),
                            12.0,
                            Weight::Normal,
                            error_text(colors),
                        );
                    }
                    Some(item) if !ready(item) => {
                        text_wrapped(
                            ui,
                            t(port::CustomUploaderPageNotReadyHere),
                            12.0,
                            Weight::Normal,
                            error_text(colors),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
        rule(ui, colors);
        let mut strip = custom.strip_metadata;
        if checkbox_weighted(
            ui,
            colors,
            &mut strip,
            Some(t(port::CustomUploaderStripMetadata)),
            true,
            Weight::Normal,
        )
        .changed()
        {
            asks.push(Ask::StripMetadata(strip));
        }
        hint(ui, colors, t(port::CustomUploaderStripMetadataHint));
    });
}

fn list_card(
    ui: &mut Ui,
    colors: &Colors,
    custom: &CustomUploaders,
    selected: Option<usize>,
    show_row: bool,
    asks: &mut Vec<Ask>,
) {
    card(ui, colors, t(port::CustomUploaderPageList), true, |ui| {
        let empty = custom.list.is_empty().then(|| {
            (
                t(port::CustomUploaderPageEmpty),
                t(port::CustomUploaderPageEmptyExample),
            )
        });
        list_frame(ui, colors, 130.0, empty, |ui| {
            // The rows scroll, so that the buttons under them stay near.
            let rows = egui::ScrollArea::vertical()
                .id_salt("custom-uploader-list")
                .max_height(LIST_HEIGHT)
                .auto_shrink([false, true]);
            rows.show(ui, |ui| {
                for (index, item) in custom.list.iter().enumerate() {
                    let response = list_row(ui, colors, selected == Some(index), 40.0, |ui, r| {
                        let inner = r.shrink2(vec2(8.0, 3.0));
                        for (text, size, color, y) in [
                            (item.display_name(), 13.0, colors.text(), -8.0),
                            if ready(item) {
                                (item.host(), 12.0, colors.text_secondary(), 8.0)
                            } else {
                                let text = t(port::CustomUploaderPageNotReady).to_string();
                                (text, 12.0, error_text(colors), 8.0)
                            },
                        ] {
                            let galley = layout(
                                ui,
                                trimmed(&text, size, Weight::Normal, color, inner.width(), 1),
                            );
                            paint_text_left(
                                ui.painter(),
                                inner.left(),
                                inner.center().y + y,
                                galley,
                                color,
                            );
                        }
                    });
                    if response.clicked() {
                        asks.push(Ask::Select(index));
                    }
                    if show_row && selected == Some(index) {
                        ui.scroll_to_rect_animation(
                            response.rect,
                            None,
                            egui::style::ScrollAnimation::none(),
                        );
                    }
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
            if compact_button(ui, colors, t(port::CustomUploaderPageNew)).clicked() {
                asks.push(Ask::New);
            }
            if compact_button(ui, colors, t(port::CustomUploaderPageImportFile)).clicked() {
                asks.push(Ask::ImportFile);
            }
            if compact_button(ui, colors, t(port::CustomUploaderPageImportClipboard)).clicked() {
                asks.push(Ask::ImportClipboard);
            }
            let at = |ui: &mut Ui, key: Key, enabled: bool| {
                let look = Look {
                    string_text: Some(colors.text()),
                    ..Look::button(colors).height(32.0).padding(10.0)
                };
                button(ui, colors, &look, Content::label(t(key)), enabled).clicked()
            };
            let index = selected.unwrap_or(0);
            let some = selected.is_some();
            if at(ui, port::CustomUploaderPageDuplicate, some) {
                asks.push(Ask::Duplicate(index));
            }
            if at(ui, port::CustomUploaderPageExport, some) {
                asks.push(Ask::Export(index));
            }
            if at(ui, port::CustomUploaderPageDelete, some) {
                asks.push(Ask::Delete(index));
            }
            if at(ui, port::CustomUploaderPageMoveUp, some && index > 0) {
                asks.push(Ask::Move(index, index - 1));
            }
            let last = index + 1 >= custom.list.len();
            if at(ui, port::CustomUploaderPageMoveDown, some && !last) {
                asks.push(Ask::Move(index, index + 1));
            }
        });
        hint(ui, colors, t(port::CustomUploaderPageExportWarning));
    });
}

fn test_card(
    ui: &mut Ui,
    colors: &Colors,
    panel: &mut TestPanel,
    item: &CustomUploaderItem,
    asks: &mut Vec<Ask>,
) {
    // Only what it is for; everything while that is nothing.
    let kinds = match kinds_of(item) {
        kinds if kinds.is_empty() => UploaderKind::ALL.to_vec(),
        kinds => kinds,
    };
    if panel.running.is_none() && !kinds.contains(&panel.kind) {
        panel.kind = kinds[0];
    }
    card(ui, colors, t(port::CustomUploaderPageTest), true, |ui| {
        hint(ui, colors, t(port::CustomUploaderPageTestNote));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let options: Vec<(UploaderKind, String)> = kinds
                .iter()
                .map(|kind| (*kind, t(kind_label(*kind)).to_string()))
                .collect();
            let current = panel.kind;
            if let Some(kind) = combo(
                ui,
                colors,
                "custom-uploader-test",
                250.0,
                &current,
                &options,
            ) {
                panel.kind = kind;
            }
            if panel.running.is_some() {
                if compact_button(ui, colors, t(port::CustomUploaderPageCancel)).clicked() {
                    asks.push(Ask::StopTest);
                }
                ui.add(egui::Spinner::new().size(18.0).color(colors.accent_ink()));
            } else if compact_button(ui, colors, t(port::CustomUploaderPageTestSend)).clicked() {
                asks.push(Ask::Test);
            }
        });
        let Some(result) = &panel.result else {
            return;
        };
        rule(ui, colors);
        for line in &result.sent {
            text_wrapped(ui, line, 12.0, Weight::Normal, colors.text_secondary());
        }
        if !result.status.is_empty() {
            text_wrapped(ui, &result.status, 13.0, Weight::SemiBold, colors.text());
        }
        for (label, link) in &result.links {
            row(ui, colors, LABEL, t(*label), |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let galley = layout(
                    ui,
                    trimmed(link, 13.0, Weight::Normal, colors.text(), 380.0, 1),
                );
                let (rect, _) = ui.allocate_exact_size(vec2(380.0, 32.0), Sense::hover());
                paint_text_left(
                    ui.painter(),
                    rect.left(),
                    rect.center().y,
                    galley,
                    colors.text(),
                );
                if compact_button(ui, colors, t(port::CustomUploaderPageCopy)).clicked() {
                    asks.push(Ask::Copy(link.clone()));
                }
                if opens_in_browser(link)
                    && compact_button(ui, colors, t(port::CustomUploaderPageOpen)).clicked()
                {
                    asks.push(Ask::Open(link.clone()));
                }
            });
        }
        if !result.errors.is_empty() {
            text_wrapped(ui, &result.errors, 12.0, Weight::Normal, error_text(colors));
        }
    });
}

/// Whether a dropped file is a custom uploader's.
pub fn is_sxcu(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sxcu"))
}

// ------------------------------------------------------------------ the editor

fn field(
    ui: &mut Ui,
    colors: &Colors,
    id: &str,
    label: Key,
    value: &mut String,
    example: &str,
    secret: bool,
) -> bool {
    row(ui, colors, LABEL, t(label), |ui| {
        let id = Id::new(("custom-uploader", id));
        let response = Field {
            height: 32.0,
            hint: example,
            password: secret && !has_focus(ui, id),
            id: Some(id),
            ..Field::new(value)
        }
        .show(ui, colors);
        typed_in(ui, &response)
    })
}

/// The editor's field that has the focus this frame, and the one that changed.
#[derive(Clone, Copy, Default)]
struct Typing {
    focused: Option<Id>,
    changed: Option<Id>,
}

fn typing_id() -> Id {
    Id::new("custom-uploader-typing")
}

/// What a field of the editor came to: whether it changed, and that it is typed in.
fn typed_in(ui: &Ui, response: &egui::Response) -> bool {
    // Asked before the memory is locked: `has_focus` locks it too.
    let (focused, changed) = (response.has_focus(), response.changed());
    ui.data_mut(|d| {
        let typing = d.get_temp_mut_or_default::<Typing>(typing_id());
        if focused {
            typing.focused = Some(response.id);
        }
        if changed {
            typing.changed = Some(response.id);
        }
    });
    changed
}

/// A secret is in the open while it is typed, or a slip could not be seen.
fn has_focus(ui: &Ui, id: Id) -> bool {
    ui.memory(|m| m.has_focus(id))
}

/// Parameters, headers or arguments: a row each, and a button for one more.
fn pairs(
    ui: &mut Ui,
    colors: &Colors,
    id: &str,
    label: Key,
    list: &mut Vec<(String, String)>,
    masked: impl Fn(&str, &str) -> bool,
) -> bool {
    let mut changed = false;
    let mut remove = None;
    row(ui, colors, LABEL, t(label), |ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            let width = ui.available_width();
            for (index, (name, value)) in list.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let name_w = (width * 0.36).floor();
                    let response = Field {
                        height: 32.0,
                        width: Some(name_w),
                        hint: t(port::CustomUploaderPageRowName),
                        id: Some(Id::new(("custom-uploader", id, index, "name"))),
                        ..Field::new(name)
                    }
                    .show(ui, colors);
                    changed |= typed_in(ui, &response);
                    let value_id = Id::new(("custom-uploader", id, index, "value"));
                    let password = masked(name, value) && !has_focus(ui, value_id);
                    let response = Field {
                        height: 32.0,
                        width: Some(width - name_w - 32.0 - 10.0),
                        hint: t(port::CustomUploaderPageRowValue),
                        password,
                        id: Some(value_id),
                        ..Field::new(value)
                    }
                    .show(ui, colors);
                    changed |= typed_in(ui, &response);
                    let look =
                        Look::icon_button(colors, 32.0, 6.0, colors.control_background_hover());
                    if button(ui, colors, &look, Content::icon(icons::X), true)
                        .on_hover_text(t(port::CustomUploaderPageDelete))
                        .clicked()
                    {
                        remove = Some(index);
                    }
                });
                if name.trim().is_empty() && !value.is_empty() {
                    text_wrapped(
                        ui,
                        t(port::CustomUploaderPageRowUnnamed),
                        12.0,
                        Weight::Normal,
                        error_text(colors),
                    );
                }
            }
            if compact_button(ui, colors, t(port::CustomUploaderPageAddRow)).clicked() {
                list.push((String::new(), String::new()));
            }
        });
    });
    if let Some(index) = remove {
        list.remove(index);
        changed = true;
    }
    changed
}

/// The fields of the selected uploader; whether anything changed.
fn editor_card(
    ui: &mut Ui,
    colors: &Colors,
    draft: &mut Draft,
    reveal: &mut bool,
    focus_name: &mut bool,
) -> bool {
    let mut changed = false;
    let Draft {
        item, data_shown, ..
    } = draft;
    card(ui, colors, t(port::CustomUploaderPageRequest), true, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for warning in import::check(item) {
            // What an ordinary uploader does is no warning once it is one's own.
            let color = match warning {
                Warning::NotHttps => warning_text(colors),
                _ if warning.is_problem() => error_text(colors),
                _ => colors.text_secondary(),
            };
            text_wrapped(ui, &warning.text(), 12.0, Weight::Normal, color);
        }
        checkbox_weighted(
            ui,
            colors,
            reveal,
            Some(t(port::CustomUploaderPageReveal)),
            true,
            Weight::Normal,
        );
        let hidden = !*reveal;
        changed |= field(
            ui,
            colors,
            "name",
            port::CustomUploaderPageName,
            &mut item.name,
            "",
            false,
        );
        if std::mem::take(focus_name) {
            ui.memory_mut(|m| m.request_focus(Id::new(("custom-uploader", "name"))));
        }
        row(
            ui,
            colors,
            LABEL,
            t(port::CustomUploaderPageDestinations),
            |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for kind in UploaderKind::ALL {
                    let mut on = item.destination_type.has(kind);
                    if checkbox_weighted(
                        ui,
                        colors,
                        &mut on,
                        Some(t(kind_label(kind))),
                        true,
                        Weight::Normal,
                    )
                    .changed()
                    {
                        item.destination_type.set(kind, on);
                        changed = true;
                    }
                }
            },
        );
        row(ui, colors, LABEL, t(port::CustomUploaderPageMethod), |ui| {
            let options: Vec<(RequestMethod, String)> = RequestMethod::ALL
                .iter()
                .map(|m| (*m, m.name().to_string()))
                .collect();
            let current = item.request_method;
            if let Some(method) = combo(
                ui,
                colors,
                "custom-uploader-method",
                250.0,
                &current,
                &options,
            ) {
                item.request_method = method;
                changed = true;
            }
        });
        let secret = hidden && address_is_secret(&item.request_url);
        changed |= field(
            ui,
            colors,
            "url",
            port::CustomUploaderPageUrl,
            &mut item.request_url,
            "https://example.com/upload",
            secret,
        );
        changed |= pairs(
            ui,
            colors,
            "parameters",
            port::CustomUploaderPageParameters,
            &mut item.parameters,
            |n, v| hidden && redact::is_secret_pair(n, v),
        );
        changed |= pairs(
            ui,
            colors,
            "headers",
            port::CustomUploaderPageHeaders,
            &mut item.headers,
            |_, v| hidden && !v.is_empty(),
        );
        row(ui, colors, LABEL, t(port::CustomUploaderPageBody), |ui| {
            let options: Vec<(Body, String)> = bodies(item)
                .into_iter()
                .map(|b| (b, body_label(b)))
                .collect();
            let current = item.body;
            if let Some(body) = combo(
                ui,
                colors,
                "custom-uploader-body",
                320.0,
                &current,
                &options,
            ) {
                item.body = body;
                changed = true;
            }
        });
        if item.body == Body::MultipartFormData {
            changed |= field(
                ui,
                colors,
                "form",
                port::CustomUploaderPageFormName,
                &mut item.file_form_name,
                "file",
                false,
            );
        }
        if matches!(item.body, Body::MultipartFormData | Body::FormURLEncoded) {
            changed |= pairs(
                ui,
                colors,
                "arguments",
                port::CustomUploaderPageArguments,
                &mut item.arguments,
                |n, v| hidden && redact::is_secret_pair(n, v),
            );
        }
        if matches!(item.body, Body::JSON | Body::XML) {
            row(ui, colors, LABEL, t(port::CustomUploaderPageData), |ui| {
                if hidden && !*data_shown && !item.data.is_empty() {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if compact_button(ui, colors, t(port::CustomUploaderPageShow)).clicked() {
                        *data_shown = true;
                    }
                    text_wrapped(
                        ui,
                        t(port::CustomUploaderPageDataHidden),
                        12.0,
                        Weight::Normal,
                        colors.text_secondary(),
                    );
                } else {
                    changed |= data_box(ui, colors, &mut item.data);
                }
            });
        }
    });
    card(ui, colors, t(port::CustomUploaderPageAnswer), true, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        for (id, label, value, example) in [
            (
                "answer-url",
                port::CustomUploaderPageUrlField,
                &mut item.url,
                "{json:url}",
            ),
            (
                "answer-thumbnail",
                port::CustomUploaderPageThumbnailField,
                &mut item.thumbnail_url,
                "{json:thumbnail}",
            ),
            (
                "answer-deletion",
                port::CustomUploaderPageDeletionField,
                &mut item.deletion_url,
                "{json:delete}",
            ),
            (
                "answer-error",
                port::CustomUploaderPageErrorField,
                &mut item.error_message,
                "{json:message}",
            ),
        ] {
            changed |= field(ui, colors, id, label, value, example, false);
        }
        hint(ui, colors, t(port::CustomUploaderPageSyntax));
    });
    changed
}

fn data_box(ui: &mut Ui, colors: &Colors, data: &mut String) -> bool {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(colors.control_background())
        .stroke(egui::Stroke::new(1.0, colors.control_border()))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            let response = ui.add(
                egui::TextEdit::multiline(data)
                    .id(Id::new(("custom-uploader", "data")))
                    .frame(egui::Frame::NONE)
                    .font(egui::FontId::proportional(13.0))
                    .text_color(colors.text())
                    .desired_rows(5)
                    .desired_width(f32::INFINITY),
            );
            typed_in(ui, &response)
        })
        .inner
}

/// The lines on the Upload tab that say what goes elsewhere; nothing while none does. The
/// click that opens the page is the answer.
pub fn where_to_lines(ui: &mut Ui, colors: &Colors, to: &WhereTo, width: f32) -> bool {
    let mut open = false;
    let normal = to.uploads.iter().chain(&to.links).map(String::as_str);
    let lines = normal
        .map(|text| (text, colors.text_secondary(), icons::PLUG))
        .chain(
            to.problems
                .iter()
                .map(|text| (*text, error_text(colors), icons::TRIANGLE_ALERT)),
        );
    for (text, color, glyph) in lines {
        let galley = layout(
            ui,
            crate::widgets::wrapped(text, 12.0, Weight::Normal, color, width - 24.0),
        );
        let size = vec2(galley.size().x + 24.0, galley.size().y.max(16.0));
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let first_line = galley.rows.first().map_or(16.0, |row| row.height());
        crate::widgets::paint_icon(
            ui,
            ui.painter(),
            egui::pos2(rect.left() + 8.0, rect.top() + first_line / 2.0),
            glyph,
            14.0,
            if color == error_text(colors) {
                color
            } else {
                colors.accent_ink()
            },
        );
        ui.painter()
            .galley(egui::pos2(rect.left() + 24.0, rect.top()), galley, color);
        open |= response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t(port::CustomUploaderPageOpenSettings))
            .clicked();
        ui.add_space(4.0);
    }
    if !to.problems.is_empty() {
        open |= compact_button(ui, colors, t(port::CustomUploaderPageOpenSettings)).clicked();
    }
    open
}

/// A `.sxcu` the QA screens show (its key is made up).
const QA_SXCU: &str = r#"{"Version":"17.0.0","Name":"Example host","DestinationType":"ImageUploader, FileUploader","RequestMethod":"POST","RequestURL":"https://upload.example.com/api","Headers":{"Authorization":"Bearer 0123456789abcdef"},"Body":"MultipartFormData","Arguments":{"folder":"shots"},"FileFormName":"file","URL":"{json:url}","DeletionURL":"{json:delete}"}"#;
const QA_SXCU_HTTP: &str = r#"{"Version":"17.0.0","Name":"Short links","DestinationType":"URLShortener","RequestURL":"http://links.example.com/new","Body":"JSON","Data":"{\"u\":\"{input}\"}"}"#;

/// Set the page up for a QA screen.
pub fn qa_prepare(screen: &str, state: &mut AppState, page: &mut CustomUploadersPage) {
    if !matches!(
        screen,
        "settings-custom-uploaders"
            | "settings-custom-uploaders-import"
            | "settings-custom-uploaders-editor"
            | "settings-custom-uploaders-failed"
            | "settings-custom-uploaders-long"
    ) {
        return;
    }
    let mut config = CustomUploaders {
        enabled: true,
        ..CustomUploaders::default()
    };
    if let Ok(import) = import::read_text(QA_SXCU) {
        for preview in import.uploaders {
            config.add(preview.item);
        }
    }
    config.set_used(UploaderKind::Image, true);
    config.set_used(UploaderKind::UrlShortener, true);
    config.select(UploaderKind::UrlShortener, None);
    state.uploads.custom_uploaders =
        modlight_core::custom_uploader::CustomUploaderStore::in_memory(config);
    state.publish_custom_uploaders();
    let sent = vec![
        "POST https://upload.example.com/api".to_string(),
        format!("Authorization: {}", redact::MASK),
        "folder: shots".to_string(),
    ];
    let preview = |text: &str| {
        import::read_text(text).ok().map(|import| PendingImport {
            import,
            use_now: false,
        })
    };
    match screen {
        "settings-custom-uploaders-import" => page.pending = preview(QA_SXCU_HTTP),
        // A name meant to push the rest off the screen.
        "settings-custom-uploaders-long" => {
            let name = "A very long name of an uploader\\n".repeat(60);
            page.pending = preview(&QA_SXCU.replace("Example host", &name));
            page.scroll_to = Some(ScrollTo::Message);
        }
        "settings-custom-uploaders-failed" => {
            page.select(Some(0));
            page.test.result = Some(TestResult {
                sent,
                status: "403 Forbidden".to_string(),
                links: Vec::new(),
                errors: format(
                    t(port::CustomUploaderRefused),
                    &[
                        Arg::from("upload.example.com"),
                        Arg::from(403_i64),
                        Arg::from("Forbidden"),
                    ],
                ),
            });
        }
        _ => {
            page.select(Some(0));
            page.test.result = Some(TestResult {
                sent,
                status: "200 OK".to_string(),
                links: vec![(
                    port::CustomUploaderPageUrlField,
                    "https://i.example.com/q8.png".to_string(),
                )],
                errors: String::new(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uploader(name: &str, kinds: &[UploaderKind], body: Body) -> CustomUploaderItem {
        let mut item = CustomUploaderItem::new();
        item.name = name.to_string();
        item.request_url = "https://example.com/upload".to_string();
        item.body = body;
        for kind in UploaderKind::ALL {
            item.destination_type.set(kind, kinds.contains(&kind));
        }
        item
    }

    #[test]
    fn the_selection_follows_a_deleted_uploader() {
        let mut page = CustomUploadersPage::default();
        page.select(Some(2));
        page.removed(0, 2);
        assert_eq!(page.selected, Some(1));
        page.removed(1, 1);
        assert_eq!(page.selected, Some(0), "the last one left is selected");
        page.removed(0, 0);
        assert_eq!(page.selected, None);
    }

    #[test]
    fn only_uploaders_that_can_do_a_kind_are_offered_for_it() {
        let image = [UploaderKind::Image];
        assert!(fits(
            &uploader("a", &image, Body::MultipartFormData),
            UploaderKind::Image
        ));
        assert!(!fits(
            &uploader("a", &image, Body::MultipartFormData),
            UploaderKind::File
        ));
        assert!(!fits(
            &uploader("a", &image, Body::JSON),
            UploaderKind::Image
        ));
    }

    #[test]
    fn the_editor_offers_the_bodies_its_kinds_take_and_the_one_it_has() {
        let item = uploader("a", &[UploaderKind::Image], Body::JSON);
        let offered = bodies(&item);
        assert!(offered.contains(&Body::JSON));
        assert!(offered.contains(&Body::Binary));
        assert!(!offered.contains(&Body::XML));
    }

    #[test]
    fn an_import_is_not_used_unless_the_person_asks() {
        let text = serde_json::json!({
            "Version": "14.0.0", "Name": "Host", "DestinationType": "ImageUploader",
            "RequestURL": "https://example.com/u", "Body": "MultipartFormData",
            "FileFormName": "f"
        })
        .to_string();
        for use_now in [false, true] {
            let mut uploaders = CustomUploaders {
                enabled: true,
                ..CustomUploaders::default()
            };
            let pending = PendingImport {
                import: import::read_text(&text).unwrap(),
                use_now,
            };
            assert_eq!(add_imported(&mut uploaders, &pending), (Some(0), true));
            assert_eq!(uploaders.target(UploaderKind::Image).is_some(), use_now);
            assert!(uploaders.target(UploaderKind::File).is_none());
        }
    }

    #[test]
    fn leaving_an_uploader_stops_its_test_and_drops_its_answer() {
        let mut page = CustomUploadersPage::default();
        page.select(Some(0));
        let token = CancellationToken::new();
        page.test.running = Some(Running(token.clone()));
        let before = page.test.generation;
        page.select(Some(1));
        assert!(token.is_cancelled());
        assert!(page.test.generation > before);
    }

    #[test]
    fn only_web_links_of_an_answer_can_be_opened() {
        assert!(opens_in_browser("https://example.com/a.png"));
        assert!(opens_in_browser("http://example.com"));
        assert!(!opens_in_browser("file:///etc/hosts"));
        assert!(!opens_in_browser("javascript:alert(1)"));
        assert!(!opens_in_browser("not a link"));
    }

    /// The before-upload window sends the person to this page to choose an uploader: once
    /// one is chosen the waiting upload takes it. The window kept saying none was.
    #[test]
    fn a_waiting_upload_takes_the_uploader_chosen_meanwhile() {
        use crate::dialogs::before_upload::BeforeUpload;
        use modlight_core::tasks::info::DataType;
        use modlight_core::tasks::worker::WorkerTask;

        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(uploader(
            "My host",
            &[UploaderKind::Image],
            Body::MultipartFormData,
        ));
        config.select(UploaderKind::Image, None);
        config.set_used(UploaderKind::Image, true);
        state.uploads.custom_uploaders =
            modlight_core::custom_uploader::CustomUploaderStore::in_memory(config);
        state.publish_custom_uploaders();

        let settings = state.default_task_settings();
        let task = WorkerTask::data_upload(DataType::Image, vec![1], "a.png", settings);
        task.with(|s| s.info.custom_uploaders = state.uploads.ctx.custom_uploaders());
        state.uploads.tasks.tasks.push(task.clone());
        let window = BeforeUpload::new(task.id, task.info(), false);
        assert!(window.misses_uploader());
        state.uploads.windows.before_upload = Some(window);

        state.change_custom_uploaders(|c| c.select(UploaderKind::Image, Some(0)));
        let window = state.uploads.windows.before_upload.as_ref().unwrap();
        assert!(!window.misses_uploader());
        assert_eq!(window.destination_names(), ["My host"]);
        let target = task.info().custom_uploader().expect("a custom uploader");
        assert_eq!(target.name(), "My host");
    }

    /// Signed out, with images on a custom uploader: nothing about them asks to sign in or
    /// says Modlight. With the master switch off everything is as before.
    #[test]
    fn what_goes_to_a_custom_uploader_needs_no_account_and_says_its_name() {
        use crate::dialogs::after_capture::AfterCapture;
        use crate::dialogs::before_upload::BeforeUpload;
        use modlight_core::tasks::info::{DataType, TaskInfo, TaskMetadata};

        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(uploader(
            "My host",
            &[UploaderKind::Image],
            Body::MultipartFormData,
        ));
        config.select(UploaderKind::Image, Some(0));
        config.set_used(UploaderKind::Image, true);
        for enabled in [true, false] {
            config.enabled = enabled;
            state.uploads.custom_uploaders =
                modlight_core::custom_uploader::CustomUploaderStore::in_memory(config.clone());
            state.publish_custom_uploaders();
            assert_eq!(state.custom_takes_uploads(), enabled);
            let line = state.where_uploads_go().uploads;
            assert_eq!(line.is_some_and(|l| l.contains("My host")), enabled);

            let mut info = TaskInfo::new(state.default_task_settings());
            info.data_type = DataType::Image;
            info.custom_uploaders = state.uploads.ctx.custom_uploaders();
            let names = BeforeUpload::new(1, info, false).destination_names();
            assert_eq!(names, if enabled { vec!["My host"] } else { vec![] });

            let mut settings = state.default_task_settings();
            let names = |settings: &modlight_core::tasks::settings::TaskSettings| {
                let metadata = TaskMetadata::default();
                AfterCapture::new(1, settings, &metadata, None, &state.uploads.ctx)
                    .destination_names()
            };
            let first = if enabled { "My host" } else { "Modlight" };
            assert_eq!(names(&settings), [first, "Modlight"]);
            settings.modlight_only = true;
            assert_eq!(names(&settings), ["Modlight", "Modlight"]);
        }
    }

    /// The Shorten URL window hides Modlight's options when short links are custom, and
    /// then asks for none of them.
    #[test]
    fn the_shorten_window_names_the_custom_shortener() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), true);
        state.open_shorten_url();
        assert_eq!(
            state.uploads.windows.shorten_url.take().unwrap().custom,
            None
        );
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        config.add(uploader("Links", &[UploaderKind::UrlShortener], Body::JSON));
        config.select(UploaderKind::UrlShortener, Some(0));
        config.set_used(UploaderKind::UrlShortener, true);
        state.uploads.custom_uploaders =
            modlight_core::custom_uploader::CustomUploaderStore::in_memory(config);
        state.open_shorten_url();
        assert_eq!(
            state
                .uploads
                .windows
                .shorten_url
                .take()
                .unwrap()
                .custom
                .map(|target| target.name()),
            Some("Links".to_string())
        );
    }

    #[test]
    fn unnamed_rows_stay_out_of_the_file() {
        let mut item = uploader("a", &[UploaderKind::Image], Body::MultipartFormData);
        item.headers = vec![
            (String::new(), "x".to_string()),
            ("Authorization".to_string(), "y".to_string()),
        ];
        assert_eq!(tidied(&item).headers.len(), 1);
    }

    #[test]
    fn an_address_with_a_token_in_its_query_is_masked() {
        assert!(address_is_secret(
            "https://example.com/u?key=abcdef0123456789"
        ));
        assert!(!address_is_secret("https://example.com/upload"));
        assert!(!address_is_secret("https:/"));
    }

    #[test]
    fn an_exported_uploader_reads_back_the_same() {
        let item = uploader("a", &[UploaderKind::Text], Body::JSON);
        let back = import::read(&item.to_sxcu()).unwrap();
        assert!(back.uploaders[0].item == item);
    }

    fn with(config: CustomUploaders, signed_in: bool) -> AppState {
        let mut state = crate::qa::state(&crate::qa::Look::default(), signed_in);
        state.uploads.custom_uploaders =
            modlight_core::custom_uploader::CustomUploaderStore::in_memory(config);
        state.publish_custom_uploaders();
        state
    }

    fn using(
        list: &[CustomUploaderItem],
        used: &[(UploaderKind, Option<usize>)],
    ) -> CustomUploaders {
        let mut config = CustomUploaders {
            enabled: true,
            ..CustomUploaders::default()
        };
        for item in list {
            config.add(item.clone());
        }
        for (kind, index) in used {
            config.select(*kind, *index);
            config.set_used(*kind, true);
        }
        config
    }

    /// Each combination says exactly what goes where, on the tab and in the drop overlay.
    #[test]
    fn where_uploads_go_is_exact() {
        use UploaderKind::{File, Image, Text, UrlShortener};
        let host = uploader("Host", &UploaderKind::ALL, Body::MultipartFormData);
        let list = [host];
        let chosen = Some(0);
        let to = |used: &[(UploaderKind, Option<usize>)], signed_in: bool| {
            let state = with(using(&list, used), signed_in);
            let overlay = state.where_dropped_files_go();
            (
                state.where_uploads_go(),
                overlay,
                state.custom_takes_uploads(),
            )
        };
        assert_eq!(to(&[], true), (WhereTo::default(), None, false));
        // Short links alone: nothing about files.
        let (all, overlay, takes) = to(&[(UrlShortener, chosen)], false);
        assert_eq!(all.uploads, None);
        assert_eq!(all.links.as_deref(), Some("Short links come from: Host."));
        assert_eq!((overlay, takes), (None, false));
        // Images alone: the rest is said too, as it is for who is (not) signed in.
        let (all, overlay, takes) = to(&[(Image, chosen)], true);
        let text = "To custom uploaders: images (Host). The rest goes to Modlight.";
        assert_eq!(all.uploads.as_deref(), Some(text));
        assert_eq!((overlay.as_deref(), takes), (Some(text), true));
        let (all, _, _) = to(&[(Image, chosen)], false);
        assert_eq!(
            all.uploads.as_deref(),
            Some("To custom uploaders: images (Host). The rest needs signing in.")
        );
        // All of them: there is no rest.
        let (all, overlay, _) = to(
            &[
                (Image, chosen),
                (Text, chosen),
                (File, chosen),
                (UrlShortener, chosen),
            ],
            true,
        );
        let text = "To custom uploaders: images (Host), text (Host), files (Host).";
        assert_eq!(all.uploads.as_deref(), Some(text));
        assert!(all.links.is_some());
        assert_eq!(overlay.as_deref(), Some(text));
        // Nobody chose one: an error, not a name; that of short links is not the drop's.
        let (all, overlay, _) = to(&[(File, None), (UrlShortener, None)], true);
        assert_eq!(all.uploads, None);
        assert_eq!(
            all.problems,
            [File.not_set_text(), UrlShortener.not_set_text()]
        );
        assert_eq!(overlay.as_deref(), Some(File.not_set_text()));
    }

    /// Images that the settings send the way of files go where files go.
    #[test]
    fn images_that_go_as_files_are_said_so() {
        let host = uploader("Host", &UploaderKind::ALL, Body::MultipartFormData);
        let mut state = with(using(&[host], &[(UploaderKind::Image, Some(0))]), true);
        let mut defaults = match state.config.get("DefaultTaskSettings") {
            Some(serde_json::Value::Object(map)) => map.clone(),
            _ => Default::default(),
        };
        defaults.insert("ImageDestination".into(), "FileUploader".into());
        state
            .config
            .set("DefaultTaskSettings", serde_json::Value::Object(defaults));
        assert!(!state.custom_takes_uploads());
        assert!(state.where_uploads_go().is_empty());
    }

    #[test]
    fn same_names_are_told_apart() {
        let mut other = uploader("Same", &[UploaderKind::Image], Body::Binary);
        other.request_url = "https://other.example.org/u".into();
        let same = uploader("Same", &[UploaderKind::Image], Body::Binary);
        let config = using(&[same.clone(), other, same], &[]);
        assert_eq!(
            labels(&config),
            [
                "Same (example.com) #1",
                "Same (other.example.org)",
                "Same (example.com) #3"
            ]
        );
    }

    #[test]
    fn a_kind_switched_on_takes_the_only_uploader_that_can_do_it() {
        let image = uploader("I", &[UploaderKind::Image], Body::Binary);
        let text = uploader("T", &[UploaderKind::Text], Body::JSON);
        let config = using(&[image.clone(), text.clone()], &[]);
        assert_eq!(choice_when_used(&config, UploaderKind::Image), Some(0));
        assert_eq!(choice_when_used(&config, UploaderKind::Text), Some(1));
        assert_eq!(choice_when_used(&config, UploaderKind::File), None);
        // Two that can, and a third that is chosen and cannot: the person chooses.
        let mut config = using(&[image, text.clone(), text], &[]);
        assert_eq!(choice_when_used(&config, UploaderKind::Text), None);
        config.select(UploaderKind::Text, Some(2));
        assert_eq!(choice_when_used(&config, UploaderKind::Text), Some(2));
    }

    /// A second file does not push the first one out before it was answered, and one that
    /// cannot work is not used right away.
    #[test]
    fn imports_wait_together_and_broken_ones_are_not_used() {
        let mut state = with(using(&[], &[]), true);
        state.show_settings(Some(SECTION));
        let dir = tempfile::tempdir().unwrap();
        for (name, address) in [
            ("One", "https://example.com/u"),
            ("Two", "ftp://example.com/u"),
        ] {
            let mut item = uploader(name, &[UploaderKind::Image], Body::Binary);
            item.request_url = address.into();
            let path = dir.path().join(format!("{name}.sxcu"));
            std::fs::write(&path, item.to_sxcu()).unwrap();
            state.import_custom_uploader_files(&[path]);
        }
        let pending = state
            .custom_uploaders_page()
            .unwrap()
            .pending
            .take()
            .unwrap();
        let names: Vec<&str> = pending
            .import
            .uploaders
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert_eq!(names, ["One", "Two"]);
        assert!(pending.import.uploaders[1].has_problems());
        let only_broken = PendingImport {
            import: Import {
                uploaders: vec![pending.import.uploaders[1].clone()],
                refused: Vec::new(),
            },
            use_now: true,
        };
        let mut uploaders = using(&[], &[]);
        assert_eq!(add_imported(&mut uploaders, &only_broken), (Some(0), true));
        assert!(uploaders.target(UploaderKind::Image).is_none());
    }

    /// Several files at once, one of them unreadable: only the good one was heard of.
    #[test]
    fn a_file_that_cannot_be_read_is_named_beside_the_good_ones() {
        let mut state = with(using(&[], &[]), false);
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good.sxcu");
        let item = uploader("Host", &[UploaderKind::Image], Body::Binary);
        std::fs::write(&good, item.to_sxcu()).unwrap();
        let broken = dir.path().join("broken.sxcu");
        std::fs::write(&broken, "<html>").unwrap();
        state.open_files(vec![broken.clone(), good]);
        let page = state.custom_uploaders_page().unwrap();
        assert_eq!(page.pending.take().unwrap().import.uploaders.len(), 1);
        let problem = page.problem.take().expect("the broken one is mentioned");
        assert!(problem.starts_with("broken.sxcu: "), "{problem}");
        // Alone it needs no name.
        state.open_files(vec![broken]);
        let page = state.custom_uploaders_page().unwrap();
        let alone = page.problem.take().unwrap();
        assert_eq!(problem, format!("broken.sxcu: {alone}"));
    }

    /// A `.sxcu` dropped while the page is open is for it, on or off. Elsewhere it is asked
    /// about with custom uploaders on, and goes up as before with them off.
    #[test]
    fn a_dropped_sxcu_is_never_uploaded_unasked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keys.sxcu");
        let item = uploader("Host", &[UploaderKind::Image], Body::Binary);
        std::fs::write(&path, item.to_sxcu()).unwrap();
        for enabled in [true, false] {
            let mut config = using(&[], &[]);
            config.enabled = enabled;
            let mut state = with(config, true);
            state.show_settings(Some(SECTION));
            assert!(state.takes_dropped_sxcu());
            state.drop_on_main_window(vec![path.clone()], None);
            assert!(state.uploads.tasks.tasks.is_empty());
            assert!(state.windows.confirm.is_none());
            assert!(state.custom_uploaders_page().unwrap().pending.is_some());

            state.close_settings();
            state.drop_on_main_window(vec![path.clone()], None);
            if enabled {
                assert!(state.uploads.tasks.tasks.is_empty());
                let question = state.windows.confirm.take().unwrap();
                assert!(question.text.contains("keys.sxcu"));
                assert!(matches!(question.action, ConfirmAction::UploadSxcu(..)));
            } else {
                assert_eq!(state.uploads.tasks.tasks.len(), 1);
                assert!(state.windows.confirm.is_none());
                assert!(state.windows.notification.is_some());
            }
        }
    }
}

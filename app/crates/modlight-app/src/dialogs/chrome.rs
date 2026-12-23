//! Pieces the upload windows share: the toolbar-coloured header band with a 40 px icon
//! tile and a heading, and the bordered input card.

use egui::{Rect, Stroke, StrokeKind, Ui, pos2, vec2};

use crate::theme::{Colors, Weight};
use crate::widgets::{layout, paint_icon, trimmed, wrapped};

/// Whether Enter is for the default button (`IsDefault`): a control with the focus takes
/// it for itself, a text field lets go of the focus first. To be asked once the window's
/// controls are drawn.
pub fn enter_is_for_the_default(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter)) && ui.memory(|m| m.focused()).is_none()
}

/// Whether Escape is for the window: a list or a menu that is open in it takes the key for
/// itself, as upstream's do. To be asked before the window's controls are drawn, for with
/// them goes the list.
pub fn escape_is_for_the_window(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Escape)) && !egui::Popup::is_any_open(ui.ctx())
}

/// The header band (`Background.Toolbar`, padding 18,12): a 40 px tile with the icon in
/// the accent colour, the heading (19 semibold, accent) and an optional line under it
/// (an unstyled TextBlock: the global 13 px SemiBold Text.Secondary), wrapped where the
/// window wraps it and kept to one line elsewhere. Returns the band's rect.
#[allow(clippy::too_many_arguments)]
pub fn header_band(
    ui: &Ui,
    colors: &Colors,
    top_left: egui::Pos2,
    width: f32,
    glyph: char,
    heading: &str,
    heading_size: f32,
    subtitle: Option<&str>,
    tile_radius: f32,
    subtitle_wraps: bool,
) -> Rect {
    let text_width = (width - 18.0 - 40.0 - 10.0 - 18.0).max(40.0);
    let title = layout(
        ui,
        trimmed(
            heading,
            heading_size,
            Weight::SemiBold,
            colors.heading(),
            text_width,
            1,
        ),
    );
    let sub = subtitle.map(|text| {
        let job = if subtitle_wraps {
            wrapped(
                text,
                13.0,
                Weight::SemiBold,
                colors.text_secondary(),
                text_width,
            )
        } else {
            trimmed(
                text,
                13.0,
                Weight::SemiBold,
                colors.text_secondary(),
                text_width,
                1,
            )
        };
        layout(ui, job)
    });
    let text_height = title.size().y + sub.as_ref().map(|g| 2.0 + g.size().y).unwrap_or(0.0);
    let height = 12.0 + text_height.max(40.0) + 12.0;
    let band = Rect::from_min_size(top_left, vec2(width, height));
    let painter = ui.painter();
    painter.rect_filled(band, 0.0, colors.background_toolbar());
    let tile = Rect::from_min_size(
        pos2(band.left() + 18.0, band.center().y - 20.0),
        vec2(40.0, 40.0),
    );
    painter.rect_filled(tile, tile_radius, colors.background_panel());
    paint_icon(ui, painter, tile.center(), glyph, 20.0, colors.accent_ink());
    let left = tile.right() + 10.0;
    let top = band.center().y - text_height / 2.0;
    let title_height = title.size().y;
    painter.galley(pos2(left, top), title, colors.heading());
    if let Some(sub) = sub {
        painter.galley(
            pos2(left, top + title_height + 2.0),
            sub,
            colors.text_secondary(),
        );
    }
    band
}

/// `Border.input-card`: panel fill, 1 px border, 6 px corners.
pub fn input_card(ui: &Ui, colors: &Colors, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect, 6.0, colors.background_panel());
    painter.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, colors.border()),
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::{confirm, folder_delete, link_settings, prompt};

    /// A window after `tabs` times the Tab key; its state is what it answers.
    fn tabbed<T: Clone + 'static>(
        tabs: usize,
        mut window: impl FnMut(&mut Ui, &Colors) -> Option<T> + 'static,
    ) -> egui_kittest::Harness<'static, Option<T>> {
        let look = crate::qa::Look::default();
        let colors = crate::qa::state(&look, true).colors.clone();
        // The first pass runs while the harness is built, before the app's fonts are in.
        let fonts_in = std::rc::Rc::new(std::cell::Cell::new(false));
        let ready = fonts_in.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(600.0, 700.0))
            .build_ui_state(
                move |ui, answer: &mut Option<T>| {
                    if ready.get()
                        && let Some(said) = window(ui, &colors)
                    {
                        *answer = Some(said);
                    }
                },
                None,
            );
        harness.ctx.set_fonts(crate::theme::fonts());
        harness.step();
        fonts_in.set(true);
        harness.run_steps(3);
        for _ in 0..tabs {
            harness.key_press(egui::Key::Tab);
            harness.run_steps(2);
        }
        harness
    }

    fn enter_after<T: Clone + 'static>(
        tabs: usize,
        window: impl FnMut(&mut Ui, &Colors) -> Option<T> + 'static,
    ) -> Option<T> {
        let mut harness = tabbed(tabs, window);
        harness.key_press(egui::Key::Enter);
        harness.step();
        harness.state().clone()
    }

    /// And it can be seen which button that is.
    #[test]
    fn the_button_with_the_focus_is_marked() {
        use confirm::{Confirm, ConfirmAction};
        let shapes = |tabs| {
            let mut window = Confirm::new("Trash", "Sure?", ConfirmAction::Trash(Vec::new()));
            let window = tabbed(tabs, move |ui, colors| window.ui(ui, colors));
            window.output().shapes.len()
        };
        assert_eq!(shapes(1), shapes(0) + 1, "a ring around the button");
    }

    /// Enter presses the button that has the focus; the default one only when none has it.
    /// Tab to Cancel and Enter deleted the folder.
    #[test]
    fn enter_presses_the_button_with_the_focus() {
        use folder_delete::{FolderDelete, FolderDeleteChoice::*};
        let folder = |tabs| {
            let mut window = FolderDelete::new("f", "Holidays", 3, 0, 0.0);
            // Six seconds on: "delete with contents" is armed.
            enter_after(tabs, move |ui, colors| window.ui(ui, colors, 6.0))
        };
        let answers = [KeepContents, KeepContents, WithContents, Cancel];
        assert_eq!([0, 1, 2, 3].map(folder), answers.map(Some));

        use prompt::{Prompt, PromptOutcome::*, PromptPurpose};
        let name = |tabs| {
            let new = PromptPurpose::NewFolder { parent: None };
            let mut window = Prompt::new("New folder", "", "Name", "Create", "a", "", 64, new);
            enter_after(tabs, move |ui, colors| window.ui(ui, colors))
        };
        let made = || Some(Confirmed("a".to_string()));
        assert_eq!([0, 1, 2].map(name), [made(), Some(Cancelled), made()]);

        use confirm::{Confirm, ConfirmAction, ConfirmOutcome::*};
        let question = |tabs| {
            let mut window = Confirm::new("Trash", "Sure?", ConfirmAction::Trash(Vec::new()));
            enter_after(tabs, move |ui, colors| window.ui(ui, colors))
        };
        assert_eq!([0, 1, 2].map(question), [No, Yes, No].map(Some));

        use link_settings::{LinkSettings, LinkSettingsOutcome};
        let settings = |tabs| {
            let mut window = LinkSettings::new(&modlight_core::library::CloudFile::new(
                modlight_api::Upload::default(),
            ));
            window.wants_view_limit = true;
            enter_after(tabs, move |ui, colors| {
                window.ui(ui, colors, crate::qa::frozen_now())
            })
        };
        let cancel = Some(LinkSettingsOutcome::Cancel);
        let cancels = (1..25).filter(|tabs| settings(*tabs) == cancel);
        assert_eq!(cancels.count(), 1, "one of the stops is Cancel");
    }

    /// Escape with a list or a menu open closed the whole window: the paste and the address
    /// with its options were gone, the upload was cancelled.
    #[test]
    fn escape_closes_an_open_list_and_not_the_window() {
        use crate::dialogs::{before_upload, paste, shorten_url};
        use modlight_core::tasks::info::{DataType, TaskInfo};

        fn escape<T: Clone + 'static>(
            window: &mut egui_kittest::Harness<'static, Option<T>>,
        ) -> Option<T> {
            window.key_press(egui::Key::Escape);
            window.run_steps(2);
            window.state().clone()
        }

        let mut paste = paste::PasteWindow::new(Some("an hour of work".into()));
        paste.language_open = true;
        let mut paste = tabbed(0, move |ui, colors| paste.ui(ui, colors));
        assert_eq!(escape(&mut paste), None, "the list of languages");
        assert_eq!(escape(&mut paste), Some(paste::PasteOutcome::Cancel));

        let mut shorten = shorten_url::ShortenUrl::new(Some("https://example.com/long"));
        let mut shorten = tabbed(0, move |ui, colors| shorten.ui(ui, colors));
        let expiry = egui::Id::new(("settings-combo", "shorten-expiry"));
        egui::Popup::open_id(&shorten.ctx, expiry);
        shorten.run_steps(2);
        assert!(egui::Popup::is_id_open(&shorten.ctx, expiry));
        assert_eq!(escape(&mut shorten), None, "how long the link lasts");
        assert!(!egui::Popup::is_id_open(&shorten.ctx, expiry));
        assert_eq!(escape(&mut shorten), Some(None));

        let mut info = TaskInfo::new(Default::default());
        info.data_type = DataType::Image;
        info.metadata.image = Some(std::sync::Arc::new(image::RgbaImage::new(64, 32)));
        let seen = crate::dialogs::upload_file::Seen::before(&info);
        let mut before = before_upload::BeforeUpload::new(1, info, true);
        before.file_seen(seen);
        let mut before = tabbed(0, move |ui, colors| before.ui(ui, colors));
        // A right click finds the picture somewhere in the window.
        let opened = (0..14)
            .flat_map(|x| (0..14).map(move |y| (x, y)))
            .any(|(x, y)| {
                let at = pos2(20.0 + x as f32 * 42.0, 20.0 + y as f32 * 48.0);
                before.hover_at(at);
                for pressed in [true, false] {
                    before.event(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    });
                    before.step();
                }
                before.run_steps(2);
                egui::Popup::is_any_open(&before.ctx)
            });
        assert!(opened, "the picture's menu");
        assert_eq!(escape(&mut before), None, "the picture's menu");
        assert_eq!(
            escape(&mut before),
            Some(before_upload::BeforeUploadOutcome::Cancel)
        );
    }

    /// Whether Enter on some control of the window answers `wanted`.
    fn some_stop<T: Clone + PartialEq + 'static, W>(
        wanted: Option<T>,
        window: impl Fn() -> W,
    ) -> bool
    where
        W: FnMut(&mut Ui, &Colors) -> Option<T> + 'static,
    {
        (1..40).any(|tabs| enter_after(tabs, window()) == wanted)
    }

    /// Enter with the focus on Cancel uploaded the picture, went on with the capture or
    /// wrote over the file, and on a check box it did the same instead of ticking it.
    #[test]
    fn cancel_is_there_for_the_keyboard_too() {
        use crate::dialogs::{
            after_capture, already_there, before_upload, clipboard_upload, file_exists,
            upload_confirm,
        };
        use modlight_core::tasks::host::CopyChoice;
        use modlight_core::tasks::info::{TaskInfo, TaskMetadata};
        use modlight_core::tasks::upload_manager::ClipboardContent;

        assert!(some_stop(
            Some(before_upload::BeforeUploadOutcome::Cancel),
            || {
                let info = TaskInfo::new(Default::default());
                let mut window = before_upload::BeforeUpload::new(1, info, true);
                move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors)
            }
        ));
        assert!(some_stop(
            Some(after_capture::AfterCaptureOutcome::Cancel),
            || {
                let state = crate::qa::state(&crate::qa::Look::default(), false);
                let settings = state.default_task_settings();
                let metadata = TaskMetadata::default();
                let ctx = &state.uploads.ctx;
                let mut window =
                    after_capture::AfterCapture::new(1, &settings, &metadata, None, ctx);
                move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors)
            }
        ));
        assert!(some_stop(
            Some(clipboard_upload::ClipboardOutcome::Cancel),
            || {
                let text = ClipboardContent::Text("a".into());
                let mut window = clipboard_upload::ClipboardUpload::new(Some(text), true);
                move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors)
            }
        ));
        assert!(some_stop(Some(None), || {
            let (path, unique) = ("/a/film.mp4".into(), "/a/film (2).mp4".into());
            let mut window = file_exists::FileExists::new(path, unique);
            move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors)
        }));
        let there = || {
            let existing = modlight_api::ExistingFile::default();
            let now = crate::qa::frozen_now();
            let mut window = already_there::AlreadyThere::new(1, "a.png", &existing, true, now);
            move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors).map(|o| o.choice)
        };
        for choice in [CopyChoice::UploadAgain, CopyChoice::Skip] {
            assert!(some_stop(Some(choice), there), "{choice:?}");
        }
        // The check box only.
        assert!(some_stop(None, || {
            let question = upload_confirm::UploadQuestion::LargeFile;
            let mut window = upload_confirm::UploadConfirm::new(question);
            move |ui: &mut Ui, colors: &Colors| window.ui(ui, colors).map(|o| o.go_on)
        }));
    }
}

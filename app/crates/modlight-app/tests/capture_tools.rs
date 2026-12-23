//! The annotation tools of the region capture, through the overlay's own
//! `input`, `ui` and `toolbar`, in the order `capture_windows.rs` calls them.
//! Presses went through the toolbar onto the desktop under it, its sticker, colour and
//! clipboard functions did nothing, and several keys did the editor's work, or cancelled
//! the capture, instead of what they were pressed for.

use std::sync::Arc;

use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use modlight_app::region_overlay::{OverlayPurpose, RegionOverlay};
use modlight_app::theme::Colors;
use modlight_core::capture::geometry::IRect;
use modlight_core::capture::region::{RegionKind, RegionRequest, RegionSession};
use modlight_core::capture::source::{ScreenInfo, WindowInfo};
use modlight_core::tasks::settings::TaskSettings;
use modlight_editor::model::EditorTool;

struct App {
    overlay: RegionOverlay,
    colors: Colors,
    fonts: bool,
}

fn harness_with(options: modlight_editor::options::ImageEditorOptions) -> Harness<'static, App> {
    modlight_core::l10n::set_thread_language(Some(modlight_core::l10n::Language::English));
    let bounds = IRect::new(0, 0, 1000, 700);
    let request = RegionRequest {
        kind: RegionKind::Default,
        screen_bounds: bounds,
        scale: 1.0,
        image: Some(Arc::new(image::RgbaImage::from_pixel(
            1000,
            700,
            image::Rgba([200, 210, 220, 255]),
        ))),
        options: Default::default(),
        enable_annotations: true,
        windows: Vec::new(),
        screens: vec![ScreenInfo {
            id: 1,
            bounds,
            working_area: bounds,
            scale: 1.0,
            primary: true,
            name: String::new(),
            pixel_size: None,
        }],
        show_cursor: false,
        leave_out: Default::default(),
        last_region: IRect::default(),
        pointer: (10, 10),
    };
    let mut overlay = RegionOverlay::new(
        RegionSession::new(request),
        OverlayPurpose::Capture,
        TaskSettings::default(),
        0.0,
    );
    overlay.enable_workspace(options);
    let colors = Colors::new(&modlight_core::theme::resolve(
        &Default::default(),
        Some(true),
        None,
    ));
    let app = App {
        overlay,
        colors,
        fonts: false,
    };
    let mut h = Harness::builder()
        .with_size(vec2(1000.0, 700.0))
        .with_max_steps(8)
        .build_ui_state(
            |ui, app: &mut App| {
                if !app.fonts {
                    app.fonts = true;
                    ui.ctx().set_fonts(modlight_app::theme::fonts());
                    ui.ctx().request_repaint();
                    return;
                }
                let rect = ui.ctx().content_rect();
                let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                let now = ui.input(|i| i.time) + 10.0;
                app.overlay.tick(now);
                for screen in app.overlay.screens() {
                    app.overlay.input(&ui, &screen, now);
                    app.overlay.ui(&mut ui, &app.colors, &screen);
                    if app.overlay.toolbar(&mut ui, &app.colors, &screen, true) {
                        app.overlay.session.region_tool_active = true;
                    }
                }
            },
            app,
        );
    h.run_steps(4);
    h
}

fn harness() -> Harness<'static, App> {
    harness_with(Default::default())
}

fn button(h: &mut Harness<'_, App>, p: Pos2, b: PointerButton, pressed: bool) {
    h.event(Event::PointerButton {
        pos: p,
        button: b,
        pressed,
        modifiers: Modifiers::NONE,
    });
    h.step();
}
fn move_to(h: &mut Harness<'_, App>, p: Pos2) {
    h.event(Event::PointerMoved(p));
    h.step();
}
fn click(h: &mut Harness<'_, App>, p: Pos2) {
    move_to(h, p);
    button(h, p, PointerButton::Primary, true);
    button(h, p, PointerButton::Primary, false);
    h.run_steps(2);
}
fn drag(h: &mut Harness<'_, App>, from: Pos2, to: Pos2) {
    move_to(h, from);
    button(h, from, PointerButton::Primary, true);
    for i in 1..=5 {
        move_to(h, from + (to - from) * (i as f32 / 5.0));
    }
    button(h, to, PointerButton::Primary, false);
    h.run_steps(2);
}
fn key(h: &mut Harness<'_, App>, k: egui::Key, m: Modifiers) {
    h.key_press_modifiers(m, k);
    h.run_steps(2);
}
fn editor<'a>(h: &'a Harness<'_, App>) -> &'a modlight_editor::editor::Editor {
    &h.state().overlay.workspace.as_ref().unwrap().editor
}
/// The middle of a tool's button in the capture's strip.
fn tool_button(h: &Harness<'_, App>, tool: EditorTool) -> Pos2 {
    // `toolbar` and `tool_strip`: 45 points of the region tool, then the tools.
    let items: Vec<_> = editor(h)
        .visible_toolbar_items()
        .filter(|i| {
            i.tool
                .is_some_and(|t| !matches!(t, EditorTool::Crop | EditorTool::CutOut))
        })
        .cloned()
        .collect();
    let mut x = 4.0;
    let mut center = None;
    for (index, item) in items.iter().enumerate() {
        if index > 0 && item.separator_visible() {
            x += 5.0;
        }
        if item.tool == Some(tool) {
            center = Some(x + 20.0);
        }
        x += 44.0;
    }
    let strip = x - 4.0 + 4.0 + 1.0;
    let left = 500.0 - (45.0 + strip) / 2.0 + 45.0;
    pos2(left + center.expect("the tool is in the strip"), 25.0)
}
fn option_id(name: &str) -> egui::Id {
    egui::Id::new(("editor-option", name))
}
fn click_id(h: &mut Harness<'_, App>, id: egui::Id) {
    let r = h
        .ctx
        .read_response(id)
        .unwrap_or_else(|| panic!("{id:?} is not shown"))
        .rect;
    click(h, r.center());
}

/// The test's own footing: the strip's buttons are where `tool_button` says.
#[test]
fn the_strip_selects_tools_and_draws() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Ellipse);
    click(&mut h, p);
    assert!(!h.state().overlay.session.region_tool_active);
    assert_eq!(editor(&h).tools.active_tool, EditorTool::Ellipse);
    drag(&mut h, pos2(200.0, 200.0), pos2(400.0, 300.0));
    assert_eq!(editor(&h).core.annotations().len(), 1);
}

/// C and U are the keys of Crop and Cut out, which upstream takes out of the capture's
/// toolbar with their keys (`SetHostToolbarFilter`).
#[test]
fn the_crop_key_does_not_crop_the_frozen_desktop() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 200.0), pos2(400.0, 300.0));
    key(&mut h, egui::Key::C, Modifiers::NONE);
    assert_ne!(editor(&h).tools.active_tool, EditorTool::Crop);
    drag(&mut h, pos2(150.0, 150.0), pos2(600.0, 400.0));
    assert_eq!(
        editor(&h).image_size(),
        (1000, 700),
        "the desktop was cropped"
    );
}

/// The picture after C: what the capture hands on.
#[test]
fn the_capture_has_the_area_chosen_after_the_crop_key() {
    use modlight_core::capture::region::RegionOutcome;
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 200.0), pos2(400.0, 300.0));
    key(&mut h, egui::Key::C, Modifiers::NONE);
    drag(&mut h, pos2(150.0, 150.0), pos2(600.0, 400.0));
    // Back to the region tool, the area 100,100 to 700,500, Enter.
    click(&mut h, pos2(500.0 - 800.0 / 2.0, 25.0));
    h.state_mut().overlay.session.region_tool_active = true;
    drag(&mut h, pos2(100.0, 100.0), pos2(700.0, 500.0));
    key(&mut h, egui::Key::Enter, Modifiers::NONE);
    let outcome = h.state().overlay.session.outcome.clone();
    let Some(RegionOutcome::Completed { image_rect, .. }) = outcome else {
        panic!("{outcome:?}");
    };
    let picture = h.state_mut().overlay.annotated_image().expect("annotated");
    let taken = modlight_core::capture::region::crop(&picture, image_rect);
    assert_eq!(
        taken.dimensions(),
        (image_rect.width as u32, image_rect.height as u32)
    );
}

/// The sticker button of the strip.
#[test]
fn the_sticker_button_leaves_the_tools_working() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Emoji);
    click(&mut h, p);
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 200.0), pos2(400.0, 300.0));
    assert_eq!(
        editor(&h).core.annotations().len(),
        1,
        "nothing can be drawn any more"
    );
}

/// Escape after the sticker button: it closes the picker upstream.
#[test]
fn escape_after_the_sticker_button_keeps_the_capture() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 200.0), pos2(400.0, 300.0));
    let p = tool_button(&h, EditorTool::Emoji);
    click(&mut h, p);
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(
        h.state().overlay.session.outcome.is_none(),
        "the capture was cancelled"
    );
}

/// Keys typed into the hex box of a colour.
#[test]
fn typing_a_colour_does_not_delete_the_annotation() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 300.0), pos2(400.0, 500.0));
    assert!(editor(&h).has_selection());
    click_id(&mut h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    click_id(&mut h, panel.with(("tab", 2usize)));
    click_id(&mut h, panel.with("hex"));
    assert!(h.ctx.text_edit_focused());
    key(&mut h, egui::Key::Backspace, Modifiers::NONE);
    assert_eq!(
        editor(&h).core.annotations().len(),
        1,
        "Backspace in the box deleted it"
    );
}

/// Escape with a colour open.
#[test]
fn escape_that_closes_a_colour_keeps_the_capture() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 300.0), pos2(400.0, 500.0));
    // Nothing selected: the click lands beside the rectangle.
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(!editor(&h).has_selection());
    click_id(&mut h, option_id("stroke"));
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(
        h.state().overlay.session.outcome.is_none(),
        "the capture was cancelled"
    );
}

/// The settings' "Right click" (default: remove the shape, or cancel).
#[test]
fn a_right_click_removes_the_annotation_under_it() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 300.0), pos2(400.0, 500.0));
    let p = pos2(200.0, 400.0);
    move_to(&mut h, p);
    button(&mut h, p, PointerButton::Secondary, true);
    button(&mut h, p, PointerButton::Secondary, false);
    h.run_steps(2);
    assert_eq!(
        editor(&h).core.annotations().len(),
        0,
        "the right click did nothing"
    );
}

/// Flatten bakes the drawing into the picture; the capture still has to have it.
#[test]
fn a_flattened_drawing_is_in_the_capture() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 300.0), pos2(400.0, 500.0));
    key(
        &mut h,
        egui::Key::F,
        Modifiers {
            command: true,
            shift: true,
            ..Modifiers::NONE
        },
    );
    assert_eq!(editor(&h).core.annotations().len(), 0, "flattened");
    assert!(
        h.state_mut().overlay.annotated_image().is_some(),
        "the drawing is lost"
    );
}

/// The options row changes the annotation that is selected, as in the editor.
#[test]
fn the_options_change_the_selected_annotation() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(200.0, 300.0), pos2(400.0, 500.0));
    assert!(editor(&h).has_selection(), "a drawn rectangle is selected");
    let before = editor(&h).core.annotations()[0].stroke_color.clone();
    click_id(&mut h, option_id("stroke"));
    assert!(
        editor(&h).has_selection(),
        "opening the colour took the selection"
    );
    let panel = option_id("stroke").with("panel");
    let r = h
        .ctx
        .read_response(panel.with(("tab", 0usize)))
        .unwrap()
        .rect;
    // The palette: the third colour of the first row.
    click(
        &mut h,
        pos2(r.left() + 2.5 * 300.0 / 8.0, r.bottom() + 8.0 + 20.0),
    );
    let after = editor(&h).core.annotations()[0].stroke_color.clone();
    assert_ne!(after, before, "the rectangle kept its colour");
}

/// A press on the strip or the options row does not reach the desktop under it.
#[test]
fn a_drag_on_the_options_row_draws_nothing() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    let r = h.ctx.read_response(option_id("active-tool")).unwrap().rect;
    drag(&mut h, r.center(), r.center() + vec2(120.0, 200.0));
    assert_eq!(
        editor(&h).core.annotations().len(),
        0,
        "drew under the toolbar"
    );
}

/// Nobody reads the text of a frozen desktop, so nothing offers to look for private data in
/// it: the button would have said "looking" for good.
#[test]
fn private_data_is_not_offered_over_a_frozen_desktop() {
    use egui_kittest::kittest::Queryable;
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Blur);
    click(&mut h, p);
    h.run_steps(2);
    assert!(editor(&h).visibility().strength);
    assert!(!editor(&h).visibility().private_data);
    let label = modlight_core::l10n::t(modlight_core::l10n::port::CoverPrivateData);
    assert!(h.query_by_label(label).is_none());
}

/// The region tool's button places no step under itself.
#[test]
fn the_region_button_places_no_step() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Step);
    click(&mut h, p);
    assert_eq!(
        editor(&h).core.annotations().len(),
        0,
        "the click on the strip placed a step"
    );
    drag(&mut h, pos2(300.0, 300.0), pos2(300.0, 300.0));
    assert_eq!(editor(&h).core.annotations().len(), 1);
    // The region tool's button is left of the strip, 45 points wide.
    let strip = h
        .ctx
        .read_response(egui::Id::new("capture-tool-strip"))
        .unwrap()
        .rect;
    click(&mut h, pos2(strip.left() - 20.0, 25.0));
    assert!(h.state().overlay.session.region_tool_active);
    assert_eq!(
        editor(&h).core.annotations().len(),
        1,
        "a step under the region tool's button"
    );
}

/// A sticker chosen in the picker is placed on the frozen desktop.
#[test]
fn a_sticker_can_be_placed() {
    use egui_kittest::kittest::NodeT;
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Emoji);
    click(&mut h, p);
    h.run_steps(4);
    // The first sticker of the picker's grid: its buttons are square and in the card.
    let first = h
        .root()
        .children_recursive()
        .filter_map(|n| n.accesskit_node().bounding_box())
        .filter(|r| r.y0 > 250.0 && r.width() > 20.0 && (r.width() - r.height()).abs() < 1.0)
        .min_by(|a, b| (a.y0, a.x0).partial_cmp(&(b.y0, b.x0)).unwrap())
        .expect("a sticker to choose");
    click(
        &mut h,
        pos2(
            ((first.x0 + first.x1) / 2.0) as f32,
            ((first.y0 + first.y1) / 2.0) as f32,
        ),
    );
    assert_eq!(editor(&h).core.annotations().len(), 1);
    assert!(editor(&h).modal.is_none());
    assert!(h.state().overlay.session.outcome.is_none());
}

/// Letters typed into a colour's hex box do not switch the tool.
#[test]
fn letters_typed_in_a_box_stay_there() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    click_id(&mut h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    click_id(&mut h, panel.with(("tab", 2usize)));
    click_id(&mut h, panel.with("hex"));
    assert!(h.ctx.text_edit_focused());
    key(&mut h, egui::Key::E, Modifiers::NONE);
    assert_eq!(editor(&h).tools.active_tool, EditorTool::Rectangle);
}

/// `RunAnnotationRightClickAction`: by default a right click beside the annotations
/// cancels the capture, and "Swap tool type" goes back to the region tool.
#[test]
fn a_right_click_beside_the_annotations() {
    use modlight_core::capture::options::RegionCaptureAction;
    let right_click = |h: &mut Harness<'_, App>, p: Pos2| {
        move_to(h, p);
        button(h, p, PointerButton::Secondary, true);
        button(h, p, PointerButton::Secondary, false);
        h.run_steps(2);
    };
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    right_click(&mut h, pos2(700.0, 600.0));
    assert!(h.state().overlay.session.outcome.is_some(), "not cancelled");

    let mut h = harness();
    h.state_mut()
        .overlay
        .session
        .request
        .options
        .region_capture_action_right_click = RegionCaptureAction::SwapToolType;
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    right_click(&mut h, pos2(700.0, 600.0));
    assert!(h.state().overlay.session.region_tool_active, "not swapped");
    assert!(h.state().overlay.session.outcome.is_none());
}

/// Cmd+Shift+C and Cmd+V double the selected annotation, Cmd+X takes it away.
#[test]
fn annotations_can_be_copied_and_pasted() {
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Rectangle);
    click(&mut h, p);
    drag(&mut h, pos2(300.0, 300.0), pos2(420.0, 380.0));
    assert_eq!(editor(&h).core.annotations().len(), 1);
    let count = |h: &Harness<'_, App>| editor(h).core.annotations().len();
    h.event_modifiers(Event::Copy, Modifiers::COMMAND | Modifiers::SHIFT);
    h.run_steps(2);
    h.event_modifiers(Event::Paste(String::new()), Modifiers::COMMAND);
    h.run_steps(2);
    // The app looks at the clipboard: no picture there.
    let overlay = &mut h.state_mut().overlay;
    assert!(overlay.take_paste() && !overlay.take_paste());
    overlay.paste(None);
    h.run_steps(2);
    assert_eq!(count(&h), 2, "nothing was pasted");
    h.event_modifiers(Event::Cut, Modifiers::COMMAND);
    h.run_steps(2);
    assert_eq!(count(&h), 1, "nothing was cut");
}

/// A picture on the clipboard goes into the middle of the display, at its own size, and is
/// in the capture. The desktop stays as large as it is, whatever the editor asks about the
/// place of an inserted picture.
#[test]
fn a_picture_on_the_clipboard_is_put_into_the_capture() {
    let red = image::Rgba([255, 0, 0, 255]);
    for asks in [true, false] {
        let mut h = harness_with(modlight_editor::options::ImageEditorOptions {
            show_insert_image_dialog: asks,
            ..Default::default()
        });
        // With the region tool Cmd+V is not for the annotations.
        h.state_mut().overlay.paste_pressed();
        assert!(!h.state_mut().overlay.take_paste());
        let p = tool_button(&h, EditorTool::Rectangle);
        click(&mut h, p);
        h.state_mut().overlay.paste_pressed();
        assert!(h.state_mut().overlay.take_paste());
        let picture = image::RgbaImage::from_pixel(100, 60, red);
        h.state_mut().overlay.paste(Some(picture));
        h.run_steps(2);
        assert!(editor(&h).modal.is_none());
        let taken = h.state_mut().overlay.annotated_image().expect("annotated");
        assert_eq!(taken.dimensions(), (1000, 700));
        let count = taken.pixels().filter(|p| **p == red).count();
        assert_eq!(count, 100 * 60);
        assert_eq!(*taken.get_pixel(451, 321), red);
        assert_eq!(*taken.get_pixel(549, 379), red);
    }
}

/// "Pick color from screen": the next click takes the pixel under it, and is no click of
/// the tool.
#[test]
fn a_colour_is_picked_from_the_frozen_desktop() {
    use egui_kittest::kittest::NodeT;
    let boxes = |h: &Harness<'_, App>| -> Vec<egui::Rect> {
        let nodes = h.root().children_recursive();
        let boxes = nodes.filter_map(|n| n.accesskit_node().bounding_box());
        boxes
            .map(|r| {
                let min = pos2(r.x0 as f32, r.y0 as f32);
                egui::Rect::from_min_max(min, pos2(r.x1 as f32, r.y1 as f32))
            })
            .collect()
    };
    let mut h = harness();
    let p = tool_button(&h, EditorTool::Step);
    click(&mut h, p);
    let before = editor(&h).tools.selected_color.clone();
    let pick = |h: &mut Harness<'_, App>| {
        let before = boxes(h);
        click_id(h, option_id("stroke"));
        h.run_steps(3);
        // The lowest of what is new is the panel's button.
        let button = boxes(h)
            .into_iter()
            .filter(|r| !before.contains(r) && (r.height() - 40.0).abs() < 2.0)
            .max_by(|a, b| a.top().total_cmp(&b.top()))
            .expect("the colour panel's button");
        click(h, button.center());
        assert!(
            h.ctx.read_response(option_id("stroke")).is_none(),
            "the bar is gone"
        );
    };
    // Escape gives the picking up, not the capture.
    pick(&mut h);
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(h.state().overlay.session.outcome.is_none());
    assert_eq!(editor(&h).tools.selected_color, before);
    pick(&mut h);
    click(&mut h, pos2(600.0, 500.0));
    assert_eq!(editor(&h).tools.selected_color, "#FFC8D2DC");
    assert!(
        editor(&h).core.annotations().is_empty(),
        "the click placed a step"
    );
    // And the tool goes on.
    click(&mut h, pos2(600.0, 500.0));
    assert_eq!(editor(&h).core.annotations().len(), 1);
}

/// With the region tool in use, as every capture opens, a click on the toolbar went to the
/// desktop under it as well: a window lying there was taken on the spot, and the tool that
/// was clicked never came to be used. The toolbar's clicks are its own, as upstream's
/// (its toolbar lies over the surface that hears the pointer).
#[test]
fn a_click_on_the_toolbar_does_not_take_the_window_under_it() {
    let mut h = harness();
    h.state_mut().overlay.session.request.windows = vec![WindowInfo {
        id: 7,
        title: "Browser".into(),
        rect: IRect::new(0, 0, 1000, 700),
        on_screen: true,
        ..WindowInfo::default()
    }];
    let p = tool_button(&h, EditorTool::Ellipse);
    click(&mut h, p);
    assert_eq!(
        h.state().overlay.session.outcome,
        None,
        "the window under the toolbar was taken"
    );
    assert!(!h.state().overlay.session.region_tool_active);
    assert_eq!(editor(&h).tools.active_tool, EditorTool::Ellipse);

    // Nor does the right button cancel the capture there.
    let mut h = harness();
    move_to(&mut h, p);
    button(&mut h, p, PointerButton::Secondary, true);
    button(&mut h, p, PointerButton::Secondary, false);
    assert_eq!(h.state().overlay.session.outcome, None, "cancelled");

    // An area drawn from the desktop onto the toolbar is still an area.
    let mut h = harness();
    drag(&mut h, pos2(100.0, 300.0), p);
    assert!(matches!(
        h.state().overlay.session.outcome,
        Some(modlight_core::capture::region::RegionOutcome::Completed { .. })
    ));
}

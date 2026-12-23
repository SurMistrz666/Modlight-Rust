//! What a person does in the editor and what became of it: presses on the bars, Escape in a
//! drop-down, texts that grow, pictures at any zoom.

use egui::{Event, Modifiers, PointerButton, Pos2};
use egui_kittest::Harness;
use modlight_editor::editor::{Editor, EditorConfig, Request};
use modlight_editor::geom::Point;
use modlight_editor::model::{EditorTool, Kind};
use modlight_editor::options::ImageEditorOptions;
use modlight_editor::ui::{Colors, EditorView};

struct App {
    editor: Editor,
    view: EditorView,
    colors: Colors,
    frames: u32,
}

fn harness() -> Harness<'static, App> {
    harness_with(modlight_editor::qa::sample_image(640, 400), 1.0)
}

fn harness_with(image: image::RgbaImage, ppp: f32) -> Harness<'static, App> {
    modlight_core::l10n::set_thread_language(Some(modlight_core::l10n::Language::English));
    modlight_editor::text::set_system_fonts_enabled(false);
    let options = ImageEditorOptions {
        show_notifications: false,
        quick_crop: false,
        ..ImageEditorOptions::default()
    };
    let mut editor = Editor::new(options, EditorConfig::default());
    editor.load_image(image, None);
    let app = App {
        editor,
        view: EditorView::new(),
        colors: Colors::default_skin(true),
        frames: 0,
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(1200.0, 800.0))
        .with_pixels_per_point(ppp)
        .with_max_steps(8)
        .build_ui_state(
            |ui, app: &mut App| {
                if app.frames == 0 {
                    modlight_editor::ui::style::install(ui.ctx(), &app.colors);
                } else {
                    let rect = ui.ctx().content_rect();
                    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                    app.view.show(&mut child, &mut app.editor, &app.colors);
                }
                app.frames += 1;
            },
            app,
        );
    h.run_steps(3);
    h
}

fn at(h: &Harness<'_, App>, x: f32, y: f32) -> Pos2 {
    h.state()
        .view
        .canvas
        .geometry
        .expect("the canvas was laid out")
        .to_screen(Point::new(x, y))
}

fn move_to(h: &mut Harness<'_, App>, p: Pos2) {
    h.event(Event::PointerMoved(p));
    h.step();
}

fn button(h: &mut Harness<'_, App>, p: Pos2, b: PointerButton, pressed: bool, m: Modifiers) {
    h.event(Event::PointerButton {
        pos: p,
        button: b,
        pressed,
        modifiers: m,
    });
    h.step();
}

fn drag(h: &mut Harness<'_, App>, from: Pos2, to: Pos2) {
    move_to(h, from);
    button(h, from, PointerButton::Primary, true, Modifiers::NONE);
    for i in 1..=5 {
        let t = i as f32 / 5.0;
        move_to(h, from + (to - from) * t);
    }
    button(h, to, PointerButton::Primary, false, Modifiers::NONE);
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, App>, p: Pos2) {
    move_to(h, p);
    button(h, p, PointerButton::Primary, true, Modifiers::NONE);
    button(h, p, PointerButton::Primary, false, Modifiers::NONE);
    h.run_steps(2);
}

fn key(h: &mut Harness<'_, App>, k: egui::Key, m: Modifiers) {
    h.key_press_modifiers(m, k);
    h.run_steps(2);
}

/// Escape in a text box only closes the box: upstream's `KeyUp` handler marks it handled.
#[test]
fn escape_in_an_empty_text_box_does_not_close_the_editor() {
    let mut h = harness();
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 120.0);
    click(&mut h, p);
    assert!(h.state().editor.text_editing.is_some());
    let _ = h.state_mut().editor.take_requests();
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(h.state().editor.text_editing.is_none());
    let requests = h.state_mut().editor.take_requests();
    assert!(!requests.contains(&Request::Close), "{requests:?}");
}

#[test]
fn escape_in_a_text_box_keeps_the_text_selected() {
    let mut h = harness();
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 120.0);
    click(&mut h, p);
    h.event(Event::Text("Hello".into()));
    h.run_steps(2);
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(h.state().editor.text_editing.is_none());
    assert_eq!(h.state().editor.core.annotations().len(), 1);
    assert!(
        h.state().editor.has_selection(),
        "Enter keeps it selected, Escape did not"
    );
    assert!(h.state().editor.modal.is_none());
}

// ------------------------------------------------------------------ model level

use modlight_editor::editor::input as ei;
use modlight_editor::editor::{Button, Modifiers as EM};
use modlight_editor::frame::{self, BackgroundState};
use modlight_editor::model::Annotation;

fn plain(w: u32, h: u32) -> Editor {
    modlight_editor::text::set_system_fonts_enabled(false);
    let options = ImageEditorOptions {
        quick_crop: false,
        show_notifications: false,
        ..ImageEditorOptions::default()
    };
    let mut e = Editor::new(options, EditorConfig::default());
    e.load_image(
        image::RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255])),
        None,
    );
    let _ = e.take_requests();
    e
}

fn pt(x: f32, y: f32) -> Point {
    Point::new(x, y)
}

fn edrag(e: &mut Editor, from: Point, to: Point) {
    ei::pointer_pressed(e, from, Button::Left, EM::NONE, 1);
    for i in 1..=5 {
        let t = i as f32 / 5.0;
        ei::pointer_moved(
            e,
            pt(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t),
            false,
            EM::NONE,
        );
    }
    ei::pointer_released(e, to, Button::Left, EM::NONE);
    e.settle_edit();
}

fn eclick(e: &mut Editor, p: Point) {
    ei::pointer_pressed(e, p, Button::Left, EM::NONE, 1);
    ei::pointer_released(e, p, Button::Left, EM::NONE);
    e.settle_edit();
}

#[test]
fn selecting_a_step_leaves_the_next_rectangles_fill_alone() {
    let mut e = plain(400, 300);
    let fill = e.options.fill_color_hex.clone();
    e.select_tool(EditorTool::Step);
    eclick(&mut e, pt(100.0, 100.0));
    assert_eq!(e.options.fill_color_hex, fill, "after drawing the step");
    e.select_tool(EditorTool::Select);
    eclick(&mut e, pt(300.0, 250.0));
    eclick(&mut e, pt(100.0, 100.0));
    assert!(e.has_selection());
    e.select_tool(EditorTool::Rectangle);
    edrag(&mut e, pt(200.0, 50.0), pt(300.0, 120.0));
    assert_eq!(e.core.annotations().last().unwrap().fill_color, fill);
}

#[test]
fn a_chosen_ratio_is_the_exported_ratio() {
    let o = ImageEditorOptions::default();
    let state = BackgroundState {
        active: true,
        margin: o.background_margin,
        padding: o.background_padding,
        output_ratio: Some(16.0 / 9.0),
        ..BackgroundState::default()
    };
    let (w, h) = frame::snapshot_size(&frame::layout(&state, (1000.0, 1000.0)));
    let ratio = w as f64 / h as f64;
    assert!((ratio - 16.0 / 9.0).abs() < 0.005, "{w}x{h} is {ratio:.3}");
}

#[test]
fn flatten_with_the_background_panel_open_keeps_the_picture() {
    let mut e = plain(400, 300);
    e.set_settings_panel_open(true);
    e.select_tool(EditorTool::Rectangle);
    edrag(&mut e, pt(50.0, 50.0), pt(150.0, 120.0));
    let before = e.snapshot().unwrap().dimensions();
    e.flatten();
    assert_eq!(
        e.image_size(),
        (400, 300),
        "the frame was baked into the picture"
    );
    assert_eq!(e.snapshot().unwrap().dimensions(), before);
}

#[test]
fn a_right_click_shows_the_clicked_annotations_options() {
    let mut e = plain(400, 300);
    e.select_tool(EditorTool::Arrow);
    edrag(&mut e, pt(20.0, 20.0), pt(120.0, 60.0));
    let arrow = e.selected();
    let mut t = Annotation::text();
    t.start = pt(200.0, 200.0);
    t.end = pt(300.0, 260.0);
    t.text_data_mut().unwrap().text = "Hi".into();
    let id = t.id;
    e.core.add_annotation(t);
    e.pump();
    e.select_tool(EditorTool::Select);
    eclick(&mut e, pt(70.0, 40.0));
    assert_eq!(e.selected(), arrow, "the arrow is selected");
    ei::pointer_pressed(&mut e, pt(250.0, 230.0), Button::Right, EM::NONE, 1);
    ei::pointer_released(&mut e, pt(250.0, 230.0), Button::Right, EM::NONE);
    assert_eq!(e.selected(), Some(id), "the right click selects the text");
    assert_eq!(e.vm_selected, Some(id));
    assert!(e.visibility().font_size, "the text's options are shown");
}

fn rect_of(h: &Harness<'_, App>, id: egui::Id) -> Option<egui::Rect> {
    h.ctx.read_response(id).map(|r| r.rect)
}
fn click_id(h: &mut Harness<'_, App>, id: egui::Id) {
    let r = rect_of(h, id).unwrap_or_else(|| panic!("{id:?} is not on the screen"));
    click(h, r.center());
}
fn option_id(name: &str) -> egui::Id {
    egui::Id::new(("editor-option", name))
}
fn type_text(h: &mut Harness<'_, App>, text: &str) {
    for c in text.chars() {
        h.event(Event::Text(c.to_string()));
        h.step();
    }
    h.run_steps(2);
}

/// The preview of an effect that makes the picture larger is seen whole. The canvas kept
/// the size of the picture before: the preview began in the middle of the window, and what
/// went past its edge could not be scrolled to.
#[test]
fn a_larger_preview_can_be_seen_whole() {
    use modlight_editor::effects::ParamValue;
    let frame = |h: &Harness<'_, App>| {
        let g = h.state().view.canvas.geometry.unwrap();
        (g.frame.x, g.frame.y)
    };
    let mut h = harness();
    assert_eq!(frame(&h), (640.0, 400.0));
    let e = &mut h.state_mut().editor;
    e.run_effect("resize_canvas");
    e.set_effect_value("right", ParamValue::Number(2000.0));
    e.set_effect_value("bottom", ParamValue::Number(1500.0));
    h.run_steps(2);
    assert_eq!(frame(&h), (2640.0, 1900.0));
    // Its last pixel comes into the view with the wheel, and with "Zoom to fit".
    let corner = |h: &Harness<'_, App>| {
        let host = h.state().view.canvas.geometry.unwrap().host;
        host.expand(1.0).contains(at(h, 2640.0, 1900.0))
    };
    assert!(!corner(&h));
    h.state_mut().view.canvas.scroll = egui::vec2(9999.0, 9999.0);
    h.run_steps(2);
    assert!(corner(&h));
    h.state_mut().view.canvas.scroll = egui::Vec2::ZERO;
    h.state_mut().editor.zoom_to_fit_requested = true;
    h.run_steps(3);
    assert!(corner(&h));
    h.state_mut().editor.close_effects_panel();
    h.run_steps(2);
    assert_eq!(frame(&h), (640.0, 400.0));
}

/// While a dialog shows the picture further right and down (a canvas that grows, a frame),
/// what is drawn on it is there too, for the eye and for the pointer.
#[test]
fn what_is_drawn_goes_with_the_preview() {
    use modlight_editor::effects::ParamValue;
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (from, to) = (at(&h, 100.0, 80.0), at(&h, 200.0, 160.0));
    drag(&mut h, from, to);
    key(&mut h, egui::Key::V, Modifiers::NONE);
    let e = &mut h.state_mut().editor;
    let id = e.core.annotations()[0].id;
    e.run_effect("resize_canvas");
    e.set_effect_value("left", ParamValue::Number(90.0));
    e.set_effect_value("top", ParamValue::Number(40.0));
    modlight_editor::editor::input::clear_selection(e);
    h.run_steps(2);
    let seen = h.state().editor.scene_annotations().0[0].start;
    assert_eq!((seen.x.round(), seen.y.round()), (190.0, 120.0));
    // The middle of its left side on the screen: the larger canvas begins at `origin`.
    let g = h.state().view.canvas.geometry.unwrap();
    click(&mut h, g.origin + egui::vec2(190.0, 160.0) * g.z);
    assert_eq!(h.state().editor.selected(), Some(id));
    let e = &mut h.state_mut().editor;
    let shown = e.snapshot().unwrap();
    e.apply_effect_dialog();
    assert_eq!(e.core.annotations()[0].start.x.round(), 190.0);
    assert_eq!(e.snapshot().unwrap(), shown);
    // The same with the picture half as large (it is 730 by 440 now).
    e.run_effect("resize_image");
    e.set_effect_value("width", ParamValue::Number(365.0));
    e.set_effect_value("height", ParamValue::Number(220.0));
    modlight_editor::editor::input::clear_selection(e);
    h.run_steps(2);
    let g = h.state().view.canvas.geometry.unwrap();
    click(&mut h, g.origin + egui::vec2(95.0, 80.0) * g.z);
    assert_eq!(h.state().editor.selected(), Some(id));
    let e = &mut h.state_mut().editor;
    let shown = e.snapshot().unwrap();
    e.apply_effect_dialog();
    assert_eq!(e.core.annotations()[0].start.x.round(), 95.0);
    assert_eq!(e.snapshot().unwrap(), shown);
}

/// The hex box of a colour: select all, type a colour with alpha, Enter.
#[test]
fn a_colour_can_be_typed_into_the_hex_box() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    click_id(&mut h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    click_id(&mut h, panel.with(("tab", 2usize)));
    click_id(&mut h, panel.with("hex"));
    key(&mut h, egui::Key::A, Modifiers::COMMAND);
    type_text(&mut h, "80FF0000");
    key(&mut h, egui::Key::Enter, Modifiers::NONE);
    assert_eq!(h.state().editor.tools.selected_color, "#80FF0000");
}

/// The same with a colour of six digits, without Enter.
#[test]
fn a_colour_of_six_digits_can_be_typed_into_the_hex_box() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    click_id(&mut h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    click_id(&mut h, panel.with(("tab", 2usize)));
    click_id(&mut h, panel.with("hex"));
    key(&mut h, egui::Key::A, Modifiers::COMMAND);
    type_text(&mut h, "00FF00");
    key(&mut h, egui::Key::Enter, Modifiers::NONE);
    assert_eq!(h.state().editor.tools.selected_color, "#FF00FF00");
}

/// Part of the colour that is there is changed: the last two digits are deleted and typed
/// again.
#[test]
fn the_last_digits_of_the_hex_box_can_be_changed() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    h.state_mut().editor.set_selected_color("#FFF23C3C");
    h.run_steps(2);
    click_id(&mut h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    click_id(&mut h, panel.with(("tab", 2usize)));
    click_id(&mut h, panel.with("hex"));
    key(&mut h, egui::Key::End, Modifiers::NONE);
    key(&mut h, egui::Key::Backspace, Modifiers::NONE);
    key(&mut h, egui::Key::Backspace, Modifiers::NONE);
    type_text(&mut h, "00");
    key(&mut h, egui::Key::Enter, Modifiers::NONE);
    assert_eq!(h.state().editor.tools.selected_color, "#FFF23C00");
}

/// Escape that closes the context menu leaves the selection alone.
#[test]
fn escape_that_closes_the_context_menu_keeps_the_selection() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    assert!(h.state().editor.has_selection());
    let p = at(&h, 100.0, 120.0);
    move_to(&mut h, p);
    button(&mut h, p, PointerButton::Secondary, true, Modifiers::NONE);
    button(&mut h, p, PointerButton::Secondary, false, Modifiers::NONE);
    h.run_steps(2);
    let menu = egui::Id::new("editor-context-menu");
    assert!(egui::Popup::is_id_open(&h.ctx, menu), "the menu opened");
    assert!(h.state().editor.has_selection());
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(!egui::Popup::is_id_open(&h.ctx, menu), "the menu closed");
    assert!(h.state().editor.has_selection(), "the selection went too");
}

/// Escape that closes a colour drop-down does not close the editor.
#[test]
fn escape_that_closes_a_colour_drop_down_does_not_close_the_editor() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    click_id(&mut h, option_id("stroke"));
    let _ = h.state_mut().editor.take_requests();
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    let requests = h.state_mut().editor.take_requests();
    assert!(!requests.contains(&Request::Close), "{requests:?}");
}

/// After Tab has given a button the focus, the tools' keys still work.
#[test]
fn shortcuts_work_after_tab() {
    let mut h = harness();
    key(&mut h, egui::Key::E, Modifiers::NONE);
    assert_eq!(h.state().editor.tools.active_tool, EditorTool::Ellipse);
    key(&mut h, egui::Key::Tab, Modifiers::NONE);
    key(&mut h, egui::Key::L, Modifiers::NONE);
    assert_eq!(h.state().editor.tools.active_tool, EditorTool::Line);
}

/// The options row changes the annotation that is selected.
#[test]
fn opening_a_colour_keeps_the_selection() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    assert!(h.state().editor.has_selection());
    click_id(&mut h, option_id("stroke"));
    assert!(
        h.state().editor.has_selection(),
        "opening the colour took the selection"
    );
}

/// A drag that starts on the options row draws nothing on the picture under it (a picture
/// zoomed in reaches under the bars).
#[test]
fn a_drag_on_the_options_row_draws_nothing() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    h.state_mut().editor.set_zoom(3.0);
    h.run_steps(3);
    let r = rect_of(&h, option_id("active-tool")).unwrap();
    drag(&mut h, r.center(), r.center() + egui::vec2(120.0, 200.0));
    assert_eq!(
        h.state().editor.core.annotations().len(),
        0,
        "drew under the bar"
    );
}

/// The same on the bottom bar.
#[test]
fn a_press_on_the_bottom_bar_keeps_the_selection() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    assert!(h.state().editor.has_selection());
    h.state_mut().editor.set_zoom(3.0);
    h.run_steps(3);
    click(&mut h, egui::pos2(600.0, 800.0 - 24.0));
    assert!(h.state().editor.has_selection());
}

/// The whole flow: select, open the colour, pick one.
fn pick_a_palette_colour(h: &mut Harness<'_, App>) {
    click_id(h, option_id("stroke"));
    let panel = option_id("stroke").with("panel");
    let r = rect_of(h, panel.with(("tab", 0usize))).unwrap();
    click(
        h,
        egui::pos2(r.left() + 2.5 * 300.0 / 8.0, r.bottom() + 8.0 + 20.0),
    );
}

#[test]
fn a_colour_picked_goes_to_the_selected_annotation() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    let before = h.state().editor.core.annotations()[0].stroke_color.clone();
    pick_a_palette_colour(&mut h);
    let after = h.state().editor.core.annotations()[0].stroke_color.clone();
    assert_ne!(after, before, "the rectangle kept its colour");
}

/// The same with the Select tool, the annotation clicked.
#[test]
fn a_colour_picked_goes_to_the_clicked_annotation() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    key(&mut h, egui::Key::V, Modifiers::NONE);
    let p = at(&h, 100.0, 120.0);
    click(&mut h, p);
    assert!(h.state().editor.has_selection());
    let before = h.state().editor.core.annotations()[0].stroke_color.clone();
    pick_a_palette_colour(&mut h);
    let after = h.state().editor.core.annotations()[0].stroke_color.clone();
    assert_ne!(after, before, "the rectangle kept its colour");
}

/// Bold and Italic: plain buttons of the options row.
#[test]
fn bold_goes_to_the_selected_text() {
    use egui_kittest::kittest::NodeT;
    let mut h = harness();
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 120.0);
    click(&mut h, p);
    h.event(Event::Text("Hello".into()));
    h.run_steps(2);
    key(&mut h, egui::Key::Enter, Modifiers::NONE);
    assert!(
        h.state().editor.has_selection(),
        "Enter keeps the text selected"
    );
    // The 40-point buttons of the row: Bold, Italic, Shadow.
    let row = rect_of(&h, egui::Id::new("editor-options-row")).unwrap();
    let mut buttons: Vec<_> = h
        .root()
        .children_recursive()
        .filter_map(|n| n.accesskit_node().bounding_box())
        .filter(|r| {
            r.y0 as f32 >= row.top()
                && r.y1 as f32 <= row.bottom()
                && (r.width() - 40.0).abs() < 0.5
        })
        .collect();
    buttons.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    let bold_before =
        matches!(&h.state().editor.core.annotations()[0].kind, Kind::Text(t) if t.bold);
    let r = buttons[0];
    click(
        &mut h,
        egui::pos2((r.x0 + 20.0) as f32, (r.y0 + 20.0) as f32),
    );
    let e = &h.state().editor;
    let bold_after = matches!(&e.core.annotations()[0].kind, Kind::Text(t) if t.bold);
    assert_ne!(
        bold_before,
        bold_after,
        "the text stayed as it was; selected: {}",
        e.has_selection()
    );
}

/// The buttons between two heights of the window, from left to right.
fn bar_buttons(h: &Harness<'_, App>, top: f32, bottom: f32) -> Vec<egui::Rect> {
    use egui_kittest::kittest::NodeT;
    let mut list: Vec<egui::Rect> = h
        .root()
        .children_recursive()
        .filter_map(|n| n.accesskit_node().bounding_box())
        .map(|r| {
            egui::Rect::from_min_max(
                egui::pos2(r.x0 as f32, r.y0 as f32),
                egui::pos2(r.x1 as f32, r.y1 as f32),
            )
        })
        .filter(|r| {
            r.top() >= top && r.bottom() <= bottom && r.width() < 100.0 && r.height() > 30.0
        })
        .collect();
    list.sort_by(|a, b| a.left().total_cmp(&b.left()));
    list
}

/// A button of the bottom bar places no step under itself.
#[test]
fn a_button_places_no_step() {
    let mut h = harness();
    key(&mut h, egui::Key::N, Modifiers::NONE);
    h.state_mut().editor.select_tool(EditorTool::Step);
    h.run_steps(2);
    let p = at(&h, 100.0, 100.0);
    click(&mut h, p);
    assert_eq!(h.state().editor.core.annotations().len(), 1);
    let bottom = bar_buttons(&h, 700.0, 800.0);
    let last = bottom.last().unwrap().center();
    click(&mut h, last);
    let list = h.state().editor.core.annotations();
    assert_eq!(
        list.len(),
        1,
        "a step at {:?}",
        list.last().unwrap().bounds()
    );
}

/// The same with the picture zoomed in, as it reaches under the bar: the step is in the
/// picture that is copied or saved.
#[test]
fn a_button_changes_nothing_in_the_picture() {
    let mut h = harness();
    h.state_mut().editor.select_tool(EditorTool::Step);
    h.state_mut().editor.set_zoom(3.0);
    h.run_steps(3);
    let before = h.state_mut().editor.snapshot().unwrap();
    let bottom = bar_buttons(&h, 700.0, 800.0);
    let last = bottom.last().unwrap().center();
    click(&mut h, last);
    let after = h.state_mut().editor.snapshot().unwrap();
    assert!(
        before == after,
        "the picture has a step the person never placed"
    );
}

/// The text tool: a click on a toolbar button opens no text box under it.
#[test]
fn a_button_opens_no_text_box() {
    let mut h = harness();
    h.state_mut().editor.select_tool(EditorTool::Text);
    h.run_steps(2);
    let r = rect_of(&h, option_id("active-tool")).unwrap();
    click(&mut h, r.center());
    assert!(
        h.state().editor.text_editing.is_none(),
        "a text box under the bar"
    );
}

/// The crop's confirm button.
#[test]
fn the_confirm_button_crops() {
    let mut h = harness();
    h.state_mut().editor.select_tool(EditorTool::Crop);
    h.run_steps(2);
    // Quick crop is off: the area starts as the whole picture; its bottom right corner is
    // pulled in.
    let (a, b) = (at(&h, 640.0, 400.0), at(&h, 300.0, 200.0));
    drag(&mut h, a, b);
    use egui_kittest::kittest::NodeT;
    let nodes: Vec<_> = h
        .root()
        .children_recursive()
        .filter_map(|n| n.accesskit_node().bounding_box())
        .filter(|r| r.y0 > 100.0 && r.y1 < 740.0)
        .collect();
    let r = nodes
        .iter()
        .rfind(|r| r.width() < 80.5)
        .expect("the confirm button");
    click(
        &mut h,
        egui::pos2(((r.x0 + r.x1) / 2.0) as f32, ((r.y0 + r.y1) / 2.0) as f32),
    );
    assert_eq!(h.state().editor.image_size(), (300, 200));
}

/// How many pixels of the picture are not the background.
fn inked(e: &mut Editor) -> usize {
    let picture = e.snapshot().unwrap();
    picture
        .pixels()
        .filter(|p| p.0 != [255, 255, 255, 255])
        .count()
}

/// A text of `size` points at (40, 40) of a white picture.
fn with_text(text: &str, size: f32) -> Editor {
    let mut e = plain(800, 400);
    e.select_tool(EditorTool::Text);
    e.set_font_size(size, false);
    ei::pointer_pressed(&mut e, pt(40.0, 40.0), Button::Left, EM::NONE, 1);
    ei::pointer_released(&mut e, pt(40.0, 40.0), Button::Left, EM::NONE);
    e.text_editing.as_mut().expect("the text box").text = text.into();
    ei::commit_text_edit(&mut e);
    e.settle_edit();
    assert!(e.has_selection());
    e
}

/// Text made larger is all there, as text typed at that size.
#[test]
fn a_larger_font_size_keeps_the_whole_text() {
    let typed = inked(&mut with_text("Hello", 72.0));
    let mut e = with_text("Hello", 30.0);
    e.set_font_size(72.0, true);
    e.settle_edit();
    let changed = inked(&mut e);
    assert!(
        changed as f64 > typed as f64 * 0.95,
        "{changed} pixels of ink instead of {typed}"
    );
}

/// A word added to a text shows.
#[test]
fn a_word_added_to_a_text_shows() {
    let typed = inked(&mut with_text("Hello world", 30.0));
    let mut e = with_text("Hello", 30.0);
    let id = e.selected().unwrap();
    ei::pointer_pressed(&mut e, pt(60.0, 60.0), Button::Left, EM::NONE, 2);
    ei::pointer_released(&mut e, pt(60.0, 60.0), Button::Left, EM::NONE);
    let edit = e.text_editing.as_mut().expect("the text box");
    assert_eq!(edit.id, id);
    edit.text = "Hello world".into();
    ei::commit_text_edit(&mut e);
    e.settle_edit();
    let changed = inked(&mut e);
    assert!(
        changed as f64 > typed as f64 * 0.95,
        "{changed} pixels of ink instead of {typed}"
    );
}

/// Cmd+Shift+C copies the selected annotation, as its menu entry says. egui-winit hands it
/// over as `Event::Copy`, as it does Cmd+C, without a key press of C.
#[test]
fn cmd_shift_c_copies_the_annotation() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (a, b) = (at(&h, 100.0, 80.0), at(&h, 260.0, 180.0));
    drag(&mut h, a, b);
    assert!(h.state().editor.has_selection());
    let _ = h.state_mut().editor.take_requests();
    h.event_modifiers(Event::Copy, Modifiers::COMMAND | Modifiers::SHIFT);
    h.run_steps(2);
    let requests = h.state_mut().editor.take_requests();
    assert!(
        !requests.contains(&Request::CopyImage),
        "the whole picture was copied: {requests:?}"
    );
    assert!(h.state().editor.has_clipboard_annotation());
}

/// Cmd+C stays the picture's.
#[test]
fn cmd_c_copies_the_picture() {
    let mut h = harness();
    let _ = h.state_mut().editor.take_requests();
    h.event_modifiers(Event::Copy, Modifiers::COMMAND);
    h.run_steps(2);
    let requests = h.state_mut().editor.take_requests();
    assert!(requests.contains(&Request::CopyImage), "{requests:?}");
}

/// A sticker appears where one looks, as an inserted picture does: in the middle of what
/// the window shows, not in the middle of a long screenshot.
#[test]
fn a_sticker_appears_in_the_visible_part() {
    let mut h = harness_with(
        image::RgbaImage::from_pixel(800, 6000, image::Rgba([255, 255, 255, 255])),
        1.0,
    );
    h.state_mut().editor.set_zoom(1.0);
    h.run_steps(3);
    // Scrolled to the top, as after opening.
    h.state_mut().view.canvas.scroll = egui::Vec2::ZERO;
    h.run_steps(2);
    h.state_mut()
        .editor
        .show_emoji_picker(modlight_editor::editor::EmojiTarget::Insert);
    h.run_steps(2);
    h.state_mut().editor.emoji_picked("1F600", "grinning face");
    h.run_steps(2);
    let sticker = h.state().editor.core.annotations().last().unwrap().bounds();
    let g = h.state().view.canvas.geometry.unwrap();
    let on_screen = g.rect_to_screen(&sticker);
    assert!(
        egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 800.0)).intersects(on_screen),
        "the sticker is at {on_screen:?}, the window is 1200 by 800"
    );
}

/// The columns and rows from the first to the last pixel that is not background.
fn ink_box(e: &mut Editor) -> (u32, u32, u32, u32) {
    let picture = e.snapshot().unwrap();
    let mut r = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in picture.enumerate_pixels() {
        if p.0[..3].iter().any(|c| *c < 200) {
            r = (r.0.min(x), r.1.min(y), r.2.max(x), r.3.max(y));
        }
    }
    r
}

/// A picture made half as large has the whole text, half as large.
#[test]
fn a_text_survives_a_smaller_picture() {
    let mut e = with_text("Hello world", 30.0);
    let before = ink_box(&mut e);
    assert!(e.core.resize_image(400, 200));
    e.pump();
    let after = ink_box(&mut e);
    assert!(
        (after.2 as f32 - before.2 as f32 / 2.0).abs() < 3.0
            && (after.3 as f32 - before.3 as f32 / 2.0).abs() < 3.0,
        "the text covered {before:?} and now {after:?}"
    );
}

/// The same in a picture made narrower only, and for a box somebody made narrower, whose
/// text runs over several lines.
#[test]
fn a_text_survives_other_pictures() {
    let mut e = with_text("Hello world", 30.0);
    assert!(e.core.resize_image(400, 400));
    e.pump();
    let narrow = ink_box(&mut e);
    let whole = ink_box(&mut with_text("Hello world", 30.0));
    assert!(
        narrow.2 - narrow.0 + 8 > whole.2 - whole.0,
        "the text covered {whole:?} and now {narrow:?}"
    );

    let mut e = with_text("Hello world and all", 30.0);
    let id = e.selected().unwrap();
    let mut a = e.annotation(id).unwrap().clone();
    a.end = pt(a.start.x + 120.0, a.start.y + 160.0);
    *e.core.annotation_mut(id).unwrap() = a;
    let before = ink_box(&mut e);
    assert!(e.core.resize_image(400, 200));
    e.pump();
    let after = ink_box(&mut e);
    assert!(
        (after.3 as f32 - before.3 as f32 / 2.0).abs() < 4.0,
        "the lines covered {before:?} and now {after:?}"
    );
    // Larger letters in that box: more lines, all of them there.
    let mut e = with_text("Hello world and all", 30.0);
    let id = e.selected().unwrap();
    let mut a = e.annotation(id).unwrap().clone();
    a.end = pt(a.start.x + 120.0, a.start.y + 160.0);
    *e.core.annotation_mut(id).unwrap() = a;
    let small = inked(&mut e);
    e.set_font_size(45.0, true);
    e.settle_edit();
    let large = inked(&mut e);
    assert!(large as f64 > small as f64 * 1.4, "{large} after {small}");
    // One undo step, box and letters.
    e.undo();
    assert_eq!(inked(&mut e), small);
}

/// Everything on the screen a pointer can meet, as rectangles in points.
fn boxes(h: &Harness<'_, App>) -> Vec<egui::Rect> {
    use egui_kittest::kittest::NodeT;
    h.root()
        .children_recursive()
        .filter_map(|n| n.accesskit_node().bounding_box())
        .map(|r| {
            egui::Rect::from_min_max(
                egui::pos2(r.x0 as f32, r.y0 as f32),
                egui::pos2(r.x1 as f32, r.y1 as f32),
            )
        })
        .collect()
}

/// Opens the colour behind `id` and presses its "Pick color from screen".
fn pick_from_screen(h: &mut Harness<'_, App>, id: egui::Id) -> Vec<Request> {
    let before = boxes(h);
    click_id(h, id);
    h.run_steps(3);
    // The lowest of what is new is the panel's button.
    let pick = boxes(h)
        .into_iter()
        .filter(|r| !before.contains(r) && (r.height() - 40.0).abs() < 2.0)
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .expect("the colour panel's button");
    let _ = h.state_mut().editor.take_requests();
    click(h, pick.center());
    h.state_mut().editor.take_requests()
}

/// "Pick color from screen" in the colour of an effect ("Resize canvas" has one, and
/// so have frames, borders, shadows, ...) asks for a colour from the screen.
#[test]
fn an_effects_colour_can_be_picked_from_the_screen() {
    // As the line colour does.
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let requests = pick_from_screen(&mut h, option_id("stroke"));
    assert!(
        matches!(requests[..], [Request::PickScreenColor(_)]),
        "{requests:?}"
    );

    let mut h = harness();
    h.state_mut().editor.run_effect("resize_canvas");
    h.run_steps(4);
    let id = egui::Id::new(("effect-param", "resize_canvas", "background_color"));
    let requests = pick_from_screen(&mut h, id);
    assert!(
        matches!(requests[..], [Request::PickScreenColor(_)]),
        "nothing asked for a colour: {requests:?}"
    );
}

/// The same in the "New image" dialog.
#[test]
fn a_new_images_colour_can_be_picked_from_the_screen() {
    use modlight_editor::editor::{Modal, NewImageState};
    let mut h = harness();
    h.state_mut().editor.modal = Some(Modal::NewImage(NewImageState {
        transparent: false,
        ..NewImageState::default()
    }));
    h.run_steps(4);
    let requests = pick_from_screen(&mut h, egui::Id::new("new-image-color"));
    assert!(
        matches!(requests[..], [Request::PickScreenColor(_)]),
        "nothing asked for a colour: {requests:?}"
    );
}

/// The start screen's "Load image from URL", an address, Load, Cancel while it loads,
/// and another address.
#[test]
fn another_address_after_a_cancelled_one() {
    let mut h = harness();
    h.state_mut().editor.show_start_screen();
    h.run_steps(4);
    let column = |h: &Harness<'_, App>, height: f32| {
        let mut found: Vec<_> = boxes(h)
            .into_iter()
            .filter(|r| (r.height() - height).abs() < 0.5)
            .collect();
        found.sort_by(|a, b| {
            (a.top(), a.left())
                .partial_cmp(&(b.top(), b.left()))
                .unwrap()
        });
        found
    };
    let from_url = column(&h, 42.0)[3];
    let address = egui::Id::new("start-url");
    for (n, url) in ["https://example.com/1.png", "https://example.com/2.png"]
        .into_iter()
        .enumerate()
    {
        click(&mut h, from_url.center());
        h.run_steps(3);
        click_id(&mut h, address);
        type_text(&mut h, url);
        let _ = h.state_mut().editor.take_requests();
        key(&mut h, egui::Key::Enter, Modifiers::NONE);
        let requests = h.state_mut().editor.take_requests();
        assert_eq!(requests, [Request::LoadFromUrl(url.into())], "address {n}");
        // "Cancel", the last button of the row under the box.
        let under = rect_of(&h, address).unwrap().bottom();
        let row: Vec<_> = column(&h, 40.0)
            .into_iter()
            .filter(|r| r.top() > under)
            .collect();
        let top = row[0].top();
        let cancel = row.iter().rfind(|r| (r.top() - top).abs() < 1.0).unwrap();
        click(&mut h, cancel.center());
        h.run_steps(3);
        match &h.state().editor.modal {
            Some(modlight_editor::editor::Modal::StartScreen(s)) => {
                assert!(!s.url_input_visible, "Cancel closed the box");
            }
            other => panic!("the start screen is gone: {other:?}"),
        }
    }
}

/// The dialog that turns the picture turns what is drawn on it as well, and shows it where
/// Apply puts it. The picture turned under the arrows, and they jumped after it on Apply.
#[test]
fn what_is_drawn_turns_with_the_preview() {
    use modlight_editor::effects::ParamValue;
    for (angle, larger) in [(30.0, true), (90.0, true), (-45.0, false)] {
        let mut h = harness();
        key(&mut h, egui::Key::R, Modifiers::NONE);
        let (from, to) = (at(&h, 100.0, 80.0), at(&h, 300.0, 160.0));
        drag(&mut h, from, to);
        key(&mut h, egui::Key::V, Modifiers::NONE);
        let e = &mut h.state_mut().editor;
        let id = e.core.annotations()[0].id;
        e.run_effect("rotate_custom_angle");
        e.set_effect_value("auto_resize", ParamValue::Bool(larger));
        e.set_effect_value("angle", ParamValue::Number(angle));
        modlight_editor::editor::input::clear_selection(e);
        h.run_steps(2);
        let seen = h.state().editor.scene_annotations().0[0].clone();
        assert_eq!(
            seen.rotation.rem_euclid(360.0),
            angle.rem_euclid(360.0) as f32
        );
        // Nothing is taken hold of while it is shown like that, wherever one clicks: here in
        // the middle of its left side.
        let g = h.state().view.canvas.geometry.unwrap();
        let bounds = seen.bounds();
        let place = Point::new(bounds.left, bounds.center().y)
            .rotate_around(bounds.center(), seen.rotation);
        click(&mut h, g.origin + egui::vec2(place.x, place.y) * g.z);
        assert_eq!(h.state().editor.selected(), None);
        let e = &mut h.state_mut().editor;
        let shown = e.snapshot().unwrap();
        e.apply_effect_dialog();
        assert_eq!(e.core.annotations()[0].bounds(), seen.bounds(), "{angle}");
        assert_eq!(e.snapshot().unwrap(), shown, "{angle}");
        // Then it can be, as ever.
        h.run_steps(2);
        let place = at(&h, place.x, place.y);
        click(&mut h, place);
        assert_eq!(h.state().editor.selected(), Some(id), "{angle}");
    }
}

/// The start screen waits behind the panel that asks for a file: when the panel is
/// cancelled, or the file is no picture, it is still there. It had closed, and left an empty
/// window without a word.
#[test]
fn the_start_screen_stays_until_a_picture_opens() {
    let mut h = harness();
    h.state_mut().editor.show_start_screen();
    h.run_steps(4);
    let mut buttons: Vec<_> = boxes(&h)
        .into_iter()
        .filter(|r| (r.height() - 42.0).abs() < 0.5)
        .collect();
    buttons.sort_by(|a, b| a.top().total_cmp(&b.top()));
    let _ = h.state_mut().editor.take_requests();
    click(&mut h, buttons[1].center());
    h.run_steps(3);
    assert_eq!(
        h.state_mut().editor.take_requests(),
        [Request::OpenImage],
        "the second button opens a file"
    );
    assert!(matches!(
        h.state().editor.modal,
        Some(modlight_editor::editor::Modal::StartScreen(_))
    ));
}

/// Black and white columns one pixel wide: any shift by a part of a pixel turns them grey.
fn columns(w: u32, h: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(w, h, |x, _| {
        let v = if x % 2 == 0 { 0 } else { 255 };
        image::Rgba([v, v, v, 255])
    })
}

fn greys(picture: &image::RgbaImage) -> usize {
    picture
        .pixels()
        .filter(|p| (40..216).contains(&p.0[0]))
        .count()
}

/// A picture put into another one (pasted, dropped, "Insert image") keeps its pixels:
/// the middle of the visible part is hardly ever a whole number of pixels.
#[test]
fn an_inserted_picture_stays_sharp() {
    let mut h = harness_with(
        image::RgbaImage::from_pixel(640, 400, image::Rgba([255; 4])),
        1.0,
    );
    h.state_mut().editor.options.show_insert_image_dialog = false;
    h.state_mut()
        .editor
        .insert_external_image(columns(101, 51), None);
    h.run_steps(2);
    let e = &mut h.state_mut().editor;
    let at = e.core.annotations().last().unwrap().bounds();
    let shot = e.snapshot().unwrap();
    let n = greys(&shot);
    assert!(
        n == 0,
        "{n} of {} pixels are grey, the picture is at {at:?}",
        101 * 51
    );
}

/// And after it was dragged at other zooms than 100 %.
#[test]
fn a_dragged_picture_stays_sharp() {
    let mut found = Vec::new();
    for zoom in [0.75, 0.9, 1.25, 1.5, 2.0, 3.0] {
        for dx in [7.0, 31.0, 58.0] {
            let white = image::RgbaImage::from_pixel(640, 400, image::Rgba([255; 4]));
            let mut h = harness_with(white, 1.0);
            h.state_mut().editor.set_zoom(zoom);
            h.run_steps(2);
            h.state_mut().editor.insert_image_annotation(
                std::sync::Arc::new(columns(100, 50)),
                Some(Point::new(200.0, 150.0)),
                false,
            );
            h.run_steps(2);
            let from = at(&h, 250.0, 175.0);
            drag(&mut h, from, from + egui::vec2(dx, 17.0));
            let e = &mut h.state_mut().editor;
            let at = e.core.annotations().last().unwrap().bounds();
            let shot = e.snapshot().unwrap();
            let n = greys(&shot);
            if n > 0 {
                found.push(format!(
                    "zoom {zoom}, {dx}: {n} of 5000 grey, left {}, width {}",
                    at.left,
                    at.width()
                ));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// What lies under the highlighter stays as sharp as it was, at whatever zoom the
/// highlighter was drawn.
#[test]
fn highlighted_text_stays_sharp() {
    let mut found = Vec::new();
    for zoom in [0.75, 0.9, 1.0, 1.25, 1.5, 2.0] {
        for dx in [201.0, 160.0] {
            let mut h = harness_with(columns(640, 400), 1.0);
            h.state_mut().editor.set_zoom(zoom);
            h.run_steps(2);
            h.state_mut().editor.select_tool(EditorTool::Highlight);
            h.run_steps(2);
            let from = at(&h, 200.0, 150.0) + egui::vec2(1.0, 1.0);
            drag(&mut h, from, from + egui::vec2(dx, 41.0));
            let e = &mut h.state_mut().editor;
            let b = e.core.annotations().last().unwrap().bounds();
            let shot = e.snapshot().unwrap();
            let n = greys(&shot);
            let all = (b.width() * b.height()) as usize;
            if n > 0 {
                found.push(format!(
                    "zoom {zoom}: {n} of {all} grey, left {}, width {}",
                    b.left,
                    b.width()
                ));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// The keys of Preview and of the browsers; there were none to zoom with.
#[test]
fn cmd_plus_minus_and_zero_zoom() {
    let mut h = harness();
    h.state_mut().editor.set_zoom(0.9);
    let mut zoom = |k: egui::Key, m: Modifiers| {
        key(&mut h, k, m);
        h.state().editor.zoom
    };
    let shifted = Modifiers::COMMAND | Modifiers::SHIFT;
    assert_eq!(zoom(egui::Key::Plus, shifted), 1.0);
    assert_eq!(zoom(egui::Key::Equals, Modifiers::COMMAND), 1.25);
    assert_eq!(zoom(egui::Key::Minus, Modifiers::COMMAND), 1.0);
    assert_eq!(zoom(egui::Key::Minus, Modifiers::COMMAND), 0.75);
    assert_eq!(zoom(egui::Key::Num0, Modifiers::COMMAND), 1.0);
    let fitted = zoom(egui::Key::Num9, Modifiers::COMMAND);
    assert!(fitted > 1.2 && fitted < 2.0, "{fitted}");
    // Without Cmd they are not for the zoom, and not in a text box.
    assert_eq!(zoom(egui::Key::Num0, Modifiers::NONE), fitted);
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 120.0);
    click(&mut h, p);
    key(&mut h, egui::Key::Num0, Modifiers::COMMAND);
    assert_eq!(h.state().editor.zoom, fitted);
}

/// In a window of 700 points a third of the tools was beyond its edge with nothing to say
/// so and no way to them.
#[test]
fn every_tool_can_be_reached_in_a_narrow_window() {
    let mut h = harness();
    h.set_size(egui::vec2(700.0, 500.0));
    h.run_steps(4);
    // The chevron is narrower than the tools; there is nothing on the left yet.
    let mut ends = bar_buttons(&h, 0.0, 50.0);
    ends.retain(|r| r.width() < 30.0);
    let [right] = ends[..] else {
        panic!("{ends:?}");
    };
    assert!(right.left() > 600.0 && right.right() <= 700.0, "{ends:?}");
    // The chevron on the right, until the last of the bar is there.
    for _ in 0..4 {
        click(&mut h, right.center());
    }
    let last = right.center() - egui::vec2(46.0, 0.0);
    assert!(!h.state().editor.is_effects_panel_open);
    click(&mut h, last);
    assert!(
        h.state().editor.is_effects_panel_open,
        "the last of the bar"
    );
    h.state_mut().editor.close_effects_panel();
    h.run_steps(2);
    // Two fingers go back to the first ones.
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(900.0, 0.0),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::NONE,
    });
    h.run_steps(30);
    // The chevron there, "File", and the first tool.
    let first = egui::pos2(5.0 + 24.0 + 54.0 + 4.0 + 20.0, right.center().y);
    h.state_mut().editor.select_tool(EditorTool::Rectangle);
    click(&mut h, first);
    assert_eq!(h.state().editor.tools.active_tool, EditorTool::Select);
}

/// A balloon and what was written in it right away were two steps: one undo left it
/// standing empty.
#[test]
fn a_new_balloon_and_its_first_text_are_one_step() {
    let write = |e: &mut Editor, text: &str| {
        e.text_editing.as_mut().expect("the balloon's box").text = text.into();
        ei::commit_text_edit(e);
    };
    let texts = |e: &Editor| -> Vec<String> {
        let list = e.core.annotations().iter();
        list.map(|a| a.text_data().unwrap().text.clone()).collect()
    };
    let mut e = plain(600, 400);
    e.select_tool(EditorTool::SpeechBalloon);
    edrag(&mut e, pt(50.0, 50.0), pt(300.0, 200.0));
    // The button is up long before the text is written.
    e.settle_edit();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write(&mut e, "Look here");
    let id = e.core.annotations()[0].id;
    ei::show_balloon_text_editor(&mut e, id);
    write(&mut e, "Look there");
    assert_eq!(texts(&e), ["Look there"]);
    e.undo();
    assert_eq!(texts(&e), ["Look here"], "the second text is a step");
    e.undo();
    assert_eq!(texts(&e), [""; 0], "the first one is not");
    e.redo();
    assert_eq!(texts(&e), ["Look here"]);
}

/// What was copied from a part that is out of sight, or was cropped away since, was pasted
/// there: nothing seemed to happen. A second copy covered the first one.
#[test]
fn a_pasted_annotation_is_in_sight() {
    let mut e = plain(800, 6000);
    e.select_tool(EditorTool::Rectangle);
    edrag(&mut e, pt(100.0, 100.0), pt(200.0, 160.0));
    e.copy_annotation();
    let last = |e: &Editor| e.core.annotations().last().unwrap().bounds().top_left();
    e.set_visible_area(modlight_editor::geom::Rect::new(0.0, 0.0, 800.0, 600.0));
    e.paste_annotation();
    assert_eq!(last(&e), pt(120.0, 120.0));
    e.paste_annotation();
    assert_eq!(last(&e), pt(140.0, 140.0));
    e.set_visible_area(modlight_editor::geom::Rect::new(0.0, 3000.0, 800.0, 3600.0));
    e.paste_annotation();
    assert_eq!(last(&e), pt(350.0, 3270.0));
    e.paste_annotation();
    assert_eq!(last(&e), pt(370.0, 3290.0));
}

// ------------------------------------------------------------------ a drag that is broken off

/// Presses at `from` and moves to `to`; the button stays down.
fn hold(h: &mut Harness<'_, App>, from: Pos2, to: Pos2) {
    move_to(h, from);
    button(h, from, PointerButton::Primary, true, Modifiers::NONE);
    for i in 1..=5 {
        move_to(h, from + (to - from) * (i as f32 / 5.0));
    }
}

fn let_go(h: &mut Harness<'_, App>, at: Pos2) {
    button(h, at, PointerButton::Primary, false, Modifiers::NONE);
    h.run_steps(2);
}

/// What the canvas shows, the shape being drawn included.
fn shown(h: &Harness<'_, App>) -> usize {
    h.state().editor.scene_annotations().0.len()
}

/// "C" pressed while a rectangle is drawn: the rectangle stayed on the canvas for good. It
/// could not be selected or deleted, and the saved picture did not have it.
#[test]
fn another_tool_in_the_middle_of_drawing_leaves_no_ghost() {
    for tool in [egui::Key::C, egui::Key::U, egui::Key::E, egui::Key::J] {
        let mut h = harness();
        key(&mut h, egui::Key::R, Modifiers::NONE);
        let (from, to) = (at(&h, 100.0, 100.0), at(&h, 260.0, 200.0));
        hold(&mut h, from, to);
        assert_eq!(shown(&h), 1, "drawing");
        key(&mut h, tool, Modifiers::NONE);
        let_go(&mut h, to);
        assert_eq!(
            shown(&h),
            h.state().editor.core.annotations().len(),
            "{tool:?}: a shape that is not in the picture"
        );
        assert!(!h.state().editor.input.is_drawing(), "{tool:?}");
        // Nor does it draw on by itself afterwards.
        h.state_mut().editor.close_modal();
        let elsewhere = at(&h, 300.0, 220.0);
        move_to(&mut h, elsewhere);
        assert!(h.state().editor.input.pending.is_none(), "{tool:?}");
    }
}

/// Escape while a shape is drawn: with nothing else unsaved the editor closed (and a task
/// that waited for it was cancelled).
#[test]
fn escape_in_the_middle_of_drawing_drops_the_shape_only() {
    let mut h = harness();
    key(&mut h, egui::Key::N, Modifiers::NONE);
    let _ = h.state_mut().editor.take_requests();
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 260.0, 200.0));
    hold(&mut h, from, to);
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert_eq!(shown(&h), 0);
    let_go(&mut h, to);
    assert_eq!(shown(&h), 0, "letting go drew it after all");
    assert_eq!(
        h.state().editor.tools.number_counter,
        1,
        "the step's number"
    );
    let requests = h.state_mut().editor.take_requests();
    assert!(!requests.contains(&Request::Close), "{requests:?}");
    assert!(h.state().editor.modal.is_none());
    assert!(!h.state().editor.is_dirty);
    // The next one is drawn as ever, and Escape without a drag closes as ever.
    drag(&mut h, from, to);
    assert_eq!(h.state().editor.core.annotations().len(), 1);
}

/// Escape while an annotation is moved or resized takes that back; it left it half way and
/// only dropped the selection.
#[test]
fn escape_in_the_middle_of_a_move_puts_it_back() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 260.0, 200.0));
    drag(&mut h, from, to);
    key(&mut h, egui::Key::V, Modifiers::NONE);
    let middle = at(&h, 180.0, 150.0);
    click(&mut h, middle);
    let id = h.state().editor.selected().expect("selected");
    let before = h.state().editor.core.annotations().to_vec();
    let steps = h.state().editor.core.history().undo_len();
    for grip in [middle, to] {
        let away = grip + egui::vec2(70.0, 40.0);
        hold(&mut h, grip, away);
        assert_ne!(h.state().editor.core.annotations(), &before[..]);
        key(&mut h, egui::Key::Escape, Modifiers::NONE);
        assert_eq!(h.state().editor.core.annotations(), &before[..]);
        move_to(&mut h, away + egui::vec2(9.0, 9.0));
        let_go(&mut h, away);
        assert_eq!(h.state().editor.core.annotations(), &before[..]);
        assert_eq!(h.state().editor.selected(), Some(id));
        assert_eq!(h.state().editor.core.history().undo_len(), steps);
    }
    assert!(h.state().editor.modal.is_none());
}

/// A dialog that came up in the middle of a drag took the release: once it was closed, the
/// shape went on following the pointer with no button held.
#[test]
fn a_dialog_in_the_middle_of_a_drag_ends_it() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (from, to) = (at(&h, 100.0, 100.0), at(&h, 260.0, 200.0));
    drag(&mut h, from, to);
    key(&mut h, egui::Key::V, Modifiers::NONE);
    let middle = at(&h, 180.0, 150.0);
    hold(&mut h, middle, middle + egui::vec2(40.0, 0.0));
    h.state_mut().editor.open_toolbar_customization();
    h.run_steps(2);
    let_go(&mut h, middle);
    h.state_mut().editor.close_modal();
    h.run_steps(2);
    let left = h.state().editor.core.annotations().to_vec();
    move_to(&mut h, middle + egui::vec2(-90.0, 60.0));
    assert_eq!(h.state().editor.core.annotations(), &left[..], "it moves");
    assert!(!h.state().editor.input.is_interacting());
}

/// A right click while a new text is written: the menu was about the new text, not about
/// the annotation under the pointer, so "Delete" took the wrong one.
#[test]
fn a_right_click_finishes_the_text_and_is_about_what_it_hit() {
    let mut h = harness();
    key(&mut h, egui::Key::R, Modifiers::NONE);
    let (from, to) = (at(&h, 40.0, 40.0), at(&h, 160.0, 120.0));
    drag(&mut h, from, to);
    let rectangle = h.state().editor.core.annotations()[0].id;
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 200.0);
    click(&mut h, p);
    type_text(&mut h, "Hello");
    let middle = at(&h, 100.0, 80.0);
    move_to(&mut h, middle);
    button(
        &mut h,
        middle,
        PointerButton::Secondary,
        true,
        Modifiers::NONE,
    );
    button(
        &mut h,
        middle,
        PointerButton::Secondary,
        false,
        Modifiers::NONE,
    );
    h.run_steps(2);
    let e = &h.state().editor;
    assert_eq!(e.core.annotations().len(), 2, "the text is kept");
    assert_eq!(e.selected(), Some(rectangle));
}

/// The same on a speech balloon, whose own box opened in the place of the text's: what had
/// been written was gone.
#[test]
fn a_right_click_on_a_balloon_keeps_the_text_being_written() {
    let mut h = harness();
    let mut balloon = Annotation::speech_balloon();
    balloon.start = pt(40.0, 40.0);
    balloon.end = pt(200.0, 140.0);
    h.state_mut().editor.core.add_annotation(balloon);
    h.state_mut().editor.pump();
    key(&mut h, egui::Key::T, Modifiers::NONE);
    let p = at(&h, 340.0, 200.0);
    click(&mut h, p);
    type_text(&mut h, "Hello");
    let middle = at(&h, 100.0, 80.0);
    move_to(&mut h, middle);
    button(
        &mut h,
        middle,
        PointerButton::Secondary,
        true,
        Modifiers::NONE,
    );
    button(
        &mut h,
        middle,
        PointerButton::Secondary,
        false,
        Modifiers::NONE,
    );
    h.run_steps(2);
    let annotations = h.state().editor.core.annotations();
    let texts = annotations.iter().filter_map(|a| a.text_data());
    let texts: Vec<&str> = texts.map(|t| t.text.as_str()).collect();
    assert_eq!(texts, ["", "Hello"]);
}

/// A side dragged past the opposite one and back was off by as much as it had been past it.
#[test]
fn a_side_dragged_too_far_comes_back_under_the_pointer() {
    let make: [fn() -> Annotation; 4] = [
        Annotation::rectangle,
        Annotation::speech_balloon,
        Annotation::spotlight,
        Annotation::text,
    ];
    for make in make {
        let mut e = plain(400, 300);
        let mut a = make();
        a.start = pt(100.0, 100.0);
        a.end = pt(200.0, 180.0);
        if let Some(t) = a.text_data_mut() {
            t.text = "Hi".into();
        }
        let id = a.id;
        e.core.add_annotation(a);
        e.pump();
        for (from, past, back, expected) in [
            // The right side, the top left corner, the lower side.
            (
                pt(200.0, 140.0),
                pt(20.0, 140.0),
                pt(170.0, 140.0),
                [100.0, 100.0, 170.0, 180.0],
            ),
            (
                pt(100.0, 100.0),
                pt(300.0, 290.0),
                pt(80.0, 90.0),
                [80.0, 90.0, 170.0, 180.0],
            ),
            (
                pt(125.0, 180.0),
                pt(125.0, 10.0),
                pt(125.0, 200.0),
                [80.0, 90.0, 170.0, 200.0],
            ),
        ] {
            ei::set_selected_shape(&mut e, id);
            ei::commit_text_edit(&mut e);
            ei::pointer_pressed(&mut e, from, Button::Left, EM::NONE, 1);
            ei::pointer_moved(&mut e, past, false, EM::NONE);
            ei::pointer_moved(&mut e, back, false, EM::NONE);
            ei::pointer_released(&mut e, back, Button::Left, EM::NONE);
            let b = e.annotation(id).unwrap().bounds();
            let got = [b.left, b.top, b.right, b.bottom];
            let kind = &e.annotation(id).unwrap().tool;
            assert_eq!(got, expected, "{kind:?}");
        }
    }
}

/// The box of "Customize toolbar" took "-", "," or an arrow and then called it invalid, and
/// OK did nothing. So it did with Shift or Cmd on its own, before the key they were held
/// for. Escape in it was written down as a shortcut and closed the dialog with every change
/// in it.
#[test]
fn a_shortcut_can_be_any_key_the_box_takes() {
    use modlight_editor::editor::Modal;
    use modlight_editor::editor::toolbar::{format_hotkey, parse_hotkey};
    for key in egui::Key::ALL {
        let hotkey = modlight_editor::editor::toolbar::Hotkey {
            key: *key,
            ctrl: true,
            shift: false,
            alt: false,
            meta: false,
        };
        let text = format_hotkey(&hotkey);
        assert_eq!(parse_hotkey(&text), Some(hotkey), "{text}");
    }
    let mut h = harness();
    h.state_mut().editor.open_toolbar_customization();
    h.run_steps(3);
    click_id(&mut h, egui::Id::new(("toolbar-hotkey", 1usize)));
    let hotkey = |h: &Harness<'_, App>| match &h.state().editor.modal {
        Some(Modal::ToolbarCustomization(items)) => items[1].hotkey.clone(),
        other => panic!("the dialog is gone: {other:?}"),
    };
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert_eq!(hotkey(&h), "V", "Escape is no shortcut");
    // Not listening any more: this Escape closes the dialog.
    key(&mut h, egui::Key::Minus, Modifiers::NONE);
    assert_eq!(hotkey(&h), "V");
    click_id(&mut h, egui::Id::new(("toolbar-hotkey", 1usize)));
    key(&mut h, egui::Key::Minus, Modifiers::NONE);
    assert_eq!(hotkey(&h), "Minus");
    click_id(&mut h, egui::Id::new(("toolbar-hotkey", 1usize)));
    h.event(Event::Key {
        key: egui::Key::SuperLeft,
        physical_key: Some(egui::Key::SuperLeft),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::COMMAND,
    });
    h.run_steps(2);
    key(&mut h, egui::Key::K, Modifiers::COMMAND);
    assert_eq!(hotkey(&h), "Ctrl+K");
    key(&mut h, egui::Key::Escape, Modifiers::NONE);
    assert!(h.state().editor.modal.is_none());
}

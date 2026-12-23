//! Settings -> Keyboard shortcuts (`HotkeySettingsView` with its view model and the
//! Avalonia service): the toolbar, the "hotkeys are disabled" notice, one row per hotkey
//! with its task menu, its key capture button and its registration state, and the reset
//! question.
//!
//! A key is captured from the window's own key events. While one is being captured
//! every hotkey is unregistered (upstream only ignores them): a combination the system
//! holds for this app (`RegisterHotKey`, Carbon's hotkeys) is otherwise delivered as a
//! hotkey, never as a key press, so a shortcut could not be typed again.
//!
//! On Windows Ctrl is `Keys.Control`, as upstream. egui reports neither Print Screen,
//! Scroll Lock and Pause nor the Win key, so those cannot be typed here yet (a binding
//! that has them, upstream's defaults among them, still shows and registers). On a Mac
//! Command is `Keys.Control`, Control is Win, and F13 to F15 stand for Print Screen,
//! Scroll Lock and Pause.

use egui::{
    Align, Color32, Layout, Order, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use modlight_core::hotkeys::{
    HotkeyCategory, HotkeyInfo, HotkeySettings, HotkeyStatus, HotkeyType, gesture,
};
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, s, t};

use crate::commands::Command;
use crate::menus::{Entry, Toggle};
use crate::state::AppState;
use crate::theme::{Colors, Weight};
use crate::widgets::{Content, Look, button, button_at, layout, paint_icon, trimmed, wrapped};

/// The settings section that holds this page.
pub const HOTKEYS_SECTION: &str = "hotkeys.list";

/// The page's own state: the selected row, the row whose key is being captured, the
/// reset question, the open task menu.
#[derive(Clone, Debug, Default)]
pub struct HotkeyPageState {
    pub selected: Option<usize>,
    pub capturing: Option<usize>,
    pub confirm_reset: bool,
    pub task_menu: Option<usize>,
    /// Where the capturing row's button was last drawn (a click elsewhere ends it).
    pub capture_rect: Option<Rect>,
}

/// What a click asked for.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Add,
    Remove,
    EditTask(usize),
    Duplicate,
    Move(i64),
    Reset,
    ConfirmReset,
    CancelReset,
    EnableHotkeys,
    Select(usize),
    SetTask(usize, HotkeyType),
    Capture(usize),
}

/// The WinForms name of a key egui reports (`ConvertGesture`'s `KeyName`); `None` for
/// keys a hotkey cannot use.
pub fn key_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key as K;
    Some(match key {
        K::A => "A",
        K::B => "B",
        K::C => "C",
        K::D => "D",
        K::E => "E",
        K::F => "F",
        K::G => "G",
        K::H => "H",
        K::I => "I",
        K::J => "J",
        K::K => "K",
        K::L => "L",
        K::M => "M",
        K::N => "N",
        K::O => "O",
        K::P => "P",
        K::Q => "Q",
        K::R => "R",
        K::S => "S",
        K::T => "T",
        K::U => "U",
        K::V => "V",
        K::W => "W",
        K::X => "X",
        K::Y => "Y",
        K::Z => "Z",
        K::Num0 => "D0",
        K::Num1 => "D1",
        K::Num2 => "D2",
        K::Num3 => "D3",
        K::Num4 => "D4",
        K::Num5 => "D5",
        K::Num6 => "D6",
        K::Num7 => "D7",
        K::Num8 => "D8",
        K::Num9 => "D9",
        K::F1 => "F1",
        K::F2 => "F2",
        K::F3 => "F3",
        K::F4 => "F4",
        K::F5 => "F5",
        K::F6 => "F6",
        K::F7 => "F7",
        K::F8 => "F8",
        K::F9 => "F9",
        K::F10 => "F10",
        K::F11 => "F11",
        K::F12 => "F12",
        K::F13 => "F13",
        K::F14 => "F14",
        K::F15 => "F15",
        K::F16 => "F16",
        K::F17 => "F17",
        K::F18 => "F18",
        K::F19 => "F19",
        K::F20 => "F20",
        K::ArrowLeft => "Left",
        K::ArrowUp => "Up",
        K::ArrowRight => "Right",
        K::ArrowDown => "Down",
        K::Tab => "Tab",
        K::Space => "Space",
        K::Enter => "Return",
        K::Backspace => "Back",
        K::Delete => "Delete",
        K::Insert => "Insert",
        K::Home => "Home",
        K::End => "End",
        K::PageUp => "PageUp",
        K::PageDown => "PageDown",
        K::Minus => "OemMinus",
        K::Plus | K::Equals => "Oemplus",
        K::Comma => "Oemcomma",
        K::Period => "OemPeriod",
        K::Semicolon => "OemSemicolon",
        K::Slash => "OemQuestion",
        K::Backslash => "OemPipe",
        K::OpenBracket => "OemOpenBrackets",
        K::CloseBracket => "OemCloseBrackets",
        K::Quote => "OemQuotes",
        K::Backtick => "Oemtilde",
        _ => return None,
    })
}

/// The modifiers egui reports, as `Keys.Control`, `Keys.Shift`, `Keys.Alt` and Win: on
/// Windows Ctrl, Shift and Alt (egui has no Win key); on a Mac Command, Shift, Option
/// and Control.
fn modifier_bits(m: egui::Modifiers) -> (bool, bool, bool, bool) {
    if cfg!(windows) {
        (m.ctrl, m.shift, m.alt, false)
    } else {
        (m.mac_cmd, m.shift, m.alt, m.ctrl)
    }
}

/// Windows: whether a Win key is held (egui has no Win modifier). The keyboard hook that
/// knows is installed in normal mode only, so QA and tests never read the real keyboard.
#[cfg(windows)]
fn win_held() -> bool {
    crate::platform::keys::monitoring() && crate::platform::keys::win_down()
}

#[cfg(not(windows))]
fn win_held() -> bool {
    false
}

/// The binding of a key press the system itself reported: on Windows every key, on a Mac
/// those egui gets wrong (`platform::keys`).
fn binding(key: crate::platform::keys::KeyPress) -> HotkeyInfo {
    use modlight_core::hotkeys::Keys;
    let mut bits = key.key;
    if key.ctrl {
        bits |= Keys::CONTROL;
    }
    if key.shift {
        bits |= Keys::SHIFT;
    }
    if key.alt {
        bits |= Keys::ALT;
    }
    HotkeyInfo {
        hotkey: Keys(bits),
        win: key.win,
    }
}

/// The binding while only modifiers are down (`LeftCtrl` and friends): "Ctrl + ..." on
/// Windows, "Cmd + ..." on a Mac.
fn modifiers_only(m: egui::Modifiers) -> HotkeyInfo {
    let (control, shift, alt, win) = modifier_bits(m);
    let control_key = if cfg!(windows) {
        control
    } else {
        m.mac_cmd || m.command && !m.ctrl
    };
    let key = if control_key {
        Some("ControlKey")
    } else if shift {
        Some("ShiftKey")
    } else if alt {
        Some("Menu")
    } else {
        None
    };
    gesture(key, control, shift, alt, win)
}

/// The task menu (`OnTaskClick`): None, then a submenu per category, radio marks.
fn task_menu(current: HotkeyType) -> (Vec<Entry>, Vec<HotkeyType>) {
    let mut jobs: Vec<HotkeyType> = Vec::new();
    let item = |job: HotkeyType, jobs: &mut Vec<HotkeyType>| {
        let entry = Entry::Item {
            label: job.text(),
            icon: Some(job.icon()),
            enabled: true,
            toggle: Toggle::Radio(job == current),
            command: Some(Command::Local(jobs.len())),
        };
        jobs.push(job);
        entry
    };
    let mut entries = vec![item(HotkeyType::None, &mut jobs)];
    let mut groups: Vec<(HotkeyCategory, Vec<Entry>)> = Vec::new();
    for job in HotkeyType::ALL
        .iter()
        .copied()
        .filter(|j| *j != HotkeyType::None)
    {
        let category = job.category();
        if category == HotkeyCategory::None {
            continue;
        }
        let entry = item(job, &mut jobs);
        match groups.iter_mut().find(|(c, _)| *c == category) {
            Some((_, list)) => list.push(entry),
            None => groups.push((category, vec![entry])),
        }
    }
    for (category, list) in groups {
        entries.push(Entry::Submenu {
            label: category.text().to_string(),
            icon: None,
            enabled: true,
            children: list,
        });
    }
    (entries, jobs)
}

fn compact(colors: &Colors) -> Look {
    Look::button(colors)
        .height(34.0)
        .padding(9.0)
        .icon(14.0, None)
        .spacing(7.0)
}

/// Draw the page; `rows` are the hotkeys as the manager has them.
pub fn page(ui: &mut Ui, state: &mut AppState, colors: &Colors, area: Rect) {
    let Some(window) = state.windows.settings.as_mut() else {
        return;
    };
    let mut page = std::mem::take(&mut window.hotkeys);
    let disabled = state.captures.hotkeys.disabled;
    let rows: Vec<HotkeySettings> = state.captures.hotkeys.hotkeys.clone();
    let mut asks = Vec::new();
    if page.selected.is_some_and(|i| i >= rows.len()) {
        page.selected = None;
    }
    if page.capturing.is_some() {
        capture_keys(ui, state, &mut page);
    }
    let rows: Vec<HotkeySettings> = if page.capturing.is_some() {
        state.captures.hotkeys.hotkeys.clone()
    } else {
        rows
    };

    toolbar(ui, colors, &page, rows.len(), &mut asks);
    ui.add_space(8.0);
    if disabled {
        disabled_notice(ui, colors, &mut asks);
        ui.add_space(8.0);
    }
    list(ui, colors, &mut page, &rows, &mut asks);
    if page.confirm_reset {
        reset_question(ui, colors, area, &mut asks);
    }

    if let Some(window) = state.windows.settings.as_mut() {
        window.hotkeys = page;
    }
    for ask in asks {
        state.hotkey_page_ask(ask);
    }
}

fn toolbar(
    ui: &mut Ui,
    colors: &Colors,
    page: &HotkeyPageState,
    count: usize,
    asks: &mut Vec<Ask>,
) {
    let has = page.selected.is_some();
    let can_move = has && count > 1;
    let width = ui.available_width();
    egui::Frame::new()
        .fill(colors.background_popup())
        .stroke(Stroke::new(1.0, colors.border()))
        .corner_radius(egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 4,
            se: 4,
        })
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let look = compact(colors);
                if button(
                    ui,
                    colors,
                    &look,
                    Content::both(icons::PLUS, t(s::HotkeySettingsWindow_Add)),
                    true,
                )
                .clicked()
                {
                    asks.push(Ask::Add);
                }
                if button(
                    ui,
                    colors,
                    &look,
                    Content::both(icons::TRASH_2, t(s::HotkeySettingsWindow_Remove)),
                    has,
                )
                .clicked()
                {
                    asks.push(Ask::Remove);
                }
                if button(
                    ui,
                    colors,
                    &look,
                    Content::both(icons::SETTINGS_2, t(s::HotkeySettingsWindow_EditTask)),
                    has,
                )
                .clicked()
                    && let Some(index) = page.selected
                {
                    asks.push(Ask::EditTask(index));
                }
                if button(
                    ui,
                    colors,
                    &look,
                    Content::both(icons::COPY_PLUS, t(s::HotkeySettingsWindow_Duplicate)),
                    has,
                )
                .clicked()
                {
                    asks.push(Ask::Duplicate);
                }
                let square = Look::button(colors)
                    .height(34.0)
                    .width(34.0)
                    .padding(0.0)
                    .icon(16.0, None);
                if button(
                    ui,
                    colors,
                    &square,
                    Content::icon(icons::CHEVRON_UP),
                    can_move,
                )
                .on_hover_text(t(s::HotkeySettingsWindow_MoveUp))
                .clicked()
                {
                    asks.push(Ask::Move(-1));
                }
                if button(
                    ui,
                    colors,
                    &square,
                    Content::icon(icons::CHEVRON_DOWN),
                    can_move,
                )
                .on_hover_text(t(s::HotkeySettingsWindow_MoveDown))
                .clicked()
                {
                    asks.push(Ask::Move(1));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if button(
                        ui,
                        colors,
                        &look,
                        Content::both(
                            icons::ROTATE_CCW,
                            t(s::HotkeySettingsWindow_ResetWithEllipsis),
                        ),
                        true,
                    )
                    .clicked()
                    {
                        asks.push(Ask::Reset);
                    }
                });
            });
        });
}

fn disabled_notice(ui: &mut Ui, colors: &Colors, asks: &mut Vec<Ask>) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(colors.control_background())
        .stroke(Stroke::new(1.0, colors.cancel_border()))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 9.0;
                crate::widgets::icon(ui, icons::TRIANGLE_ALERT, 18.0, colors.cancel_border());
                let look = Look {
                    string_text: Some(colors.text()),
                    ..compact(colors)
                };
                let enable = t(s::HotkeySettingsWindow_EnableHotkeys);
                let button_w = crate::widgets::button_width(ui, &look, Content::label(enable));
                let text_w = ui.available_width() - button_w - 9.0;
                let galley = layout(
                    ui,
                    wrapped(
                        t(s::HotkeySettingsWindow_GlobalHotkeysAreCurrentlyDisabled),
                        13.0,
                        Weight::Normal,
                        colors.text(),
                        text_w,
                    ),
                );
                let (r, _) =
                    ui.allocate_exact_size(vec2(text_w, galley.size().y.max(34.0)), Sense::hover());
                ui.painter().galley(
                    pos2(r.left(), r.center().y - galley.size().y / 2.0),
                    galley,
                    colors.text(),
                );
                if button(ui, colors, &look, Content::label(enable), true).clicked() {
                    asks.push(Ask::EnableHotkeys);
                }
            });
        });
}

/// The width of the hotkey column (`SharedSizeGroup="HotkeyGroupWidth"`): the widest
/// capture button's text, 16 padding each side, then 4 and the 32 wide state icon.
fn hotkey_column(ui: &Ui, rows: &[HotkeySettings], page: &HotkeyPageState) -> f32 {
    let mut widest = layout(
        ui,
        crate::widgets::job(
            t(s::HotkeySettingsWindow_Hotkey),
            12.0,
            Weight::Normal,
            Color32::WHITE,
        ),
    )
    .size()
    .x;
    for (index, row) in rows.iter().enumerate() {
        let text = display_text(row, page.capturing == Some(index));
        widest = widest.max(
            layout(
                ui,
                crate::widgets::job(&text, 13.0, Weight::Normal, Color32::WHITE),
            )
            .size()
            .x + 32.0
                + 4.0
                + 32.0,
        );
    }
    widest.min(320.0)
}

fn display_text(row: &HotkeySettings, capturing: bool) -> String {
    if capturing {
        t(s::HotkeySettingsWindow_PressAHotkey).to_string()
    } else {
        row.info.text()
    }
}

fn list(
    ui: &mut Ui,
    colors: &Colors,
    page: &mut HotkeyPageState,
    rows: &[HotkeySettings],
    asks: &mut Vec<Ask>,
) {
    let width = ui.available_width();
    let hotkey_w = hotkey_column(ui, rows, page);
    egui::Frame::new()
        .fill(colors.background_popup())
        .stroke(Stroke::new(1.0, colors.border()))
        .corner_radius(4)
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_width(width - 18.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            // The column headings, 4 in and 2 above the rows.
            let (heading, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
            let task_heading = layout(
                ui,
                crate::widgets::job(
                    t(s::HotkeySettingsWindow_Task),
                    12.0,
                    Weight::Normal,
                    colors.text_secondary(),
                ),
            );
            ui.painter().galley(
                pos2(heading.left() + 4.0, heading.top()),
                task_heading,
                colors.text_secondary(),
            );
            let key_heading = layout(
                ui,
                crate::widgets::job(
                    t(s::HotkeySettingsWindow_Hotkey),
                    12.0,
                    Weight::Normal,
                    colors.text_secondary(),
                ),
            );
            ui.painter().galley(
                pos2(heading.right() - 4.0 - hotkey_w, heading.top()),
                key_heading,
                colors.text_secondary(),
            );
            ui.add_space(6.0);
            if rows.is_empty() {
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 160.0), Sense::hover());
                paint_icon(
                    ui,
                    ui.painter(),
                    pos2(r.center().x, r.center().y - 18.0),
                    icons::KEYBOARD,
                    42.0,
                    colors.text_secondary(),
                );
                let text = layout(
                    ui,
                    crate::widgets::job(
                        t(s::HotkeySettingsWindow_AddAHotkeyToCreateAWorkflow),
                        13.0,
                        Weight::Normal,
                        colors.text_secondary(),
                    ),
                );
                ui.painter().galley(
                    pos2(r.center().x - text.size().x / 2.0, r.center().y + 12.0),
                    text,
                    colors.text_secondary(),
                );
                return;
            }
            for index in 0..rows.len() {
                row(ui, colors, page, index, rows, hotkey_w, asks);
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut Ui,
    colors: &Colors,
    page: &mut HotkeyPageState,
    index: usize,
    rows: &[HotkeySettings],
    hotkey_w: f32,
    asks: &mut Vec<Ask>,
) {
    let hotkey = &rows[index];
    // `Border.hotkey-item`: 4,3 padding, the hover colour when selected or hovered.
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 34.0 + 6.0), Sense::click());
    let selected = page.selected == Some(index);
    if selected || response.hovered() {
        ui.painter()
            .rect_filled(rect, 4.0, colors.control_background_hover());
    }
    if response.clicked() {
        asks.push(Ask::Select(index));
    }
    let inner = rect.shrink2(vec2(4.0, 3.0));
    let key_rect = Rect::from_min_max(pos2(inner.right() - hotkey_w, inner.top()), inner.max);
    let task_rect = Rect::from_min_max(inner.min, pos2(key_rect.left() - 4.0, inner.bottom()));
    let edit_rect = Rect::from_min_max(
        pos2(task_rect.right() - 34.0, task_rect.top()),
        task_rect.max,
    );
    let selector = Rect::from_min_max(
        task_rect.min,
        pos2(edit_rect.left() - 4.0, task_rect.bottom()),
    );

    // The task selector: the task's icon, its name, a pencil when it has its own
    // settings, a chevron.
    let job = hotkey.job();
    let look = Look::button(colors).height(34.0).padding(8.0);
    let selector_response = button_at(
        ui,
        colors,
        &look,
        Content {
            icon: None,
            label: None,
        },
        true,
        selector,
    );
    let painter = ui.painter();
    paint_icon(
        ui,
        painter,
        pos2(selector.left() + 8.0 + 9.0, selector.center().y),
        job.icon(),
        16.0,
        colors.accent_ink(),
    );
    let customized = !hotkey.is_using_default_settings();
    let right_icons = if customized { 14.0 + 7.0 + 14.0 } else { 14.0 };
    let name_w = selector.width() - 8.0 - 18.0 - 7.0 - 7.0 - right_icons - 8.0;
    let name = layout(
        ui,
        trimmed(
            &job.text(),
            13.0,
            Weight::Normal,
            colors.text(),
            name_w.max(10.0),
            1,
        ),
    );
    let cut = name.elided;
    painter.galley(
        pos2(
            selector.left() + 8.0 + 18.0 + 7.0,
            selector.center().y - name.size().y / 2.0,
        ),
        name,
        colors.text(),
    );
    paint_icon(
        ui,
        painter,
        pos2(selector.right() - 8.0 - 7.0, selector.center().y),
        icons::CHEVRON_DOWN,
        14.0,
        colors.text_secondary(),
    );
    if customized {
        let pencil = pos2(
            selector.right() - 8.0 - 14.0 - 7.0 - 7.0,
            selector.center().y,
        );
        paint_icon(
            ui,
            painter,
            pencil,
            icons::PENCIL,
            14.0,
            colors.accent_ink(),
        );
        let tip = ui.interact(
            Rect::from_center_size(pencil, vec2(16.0, 16.0)),
            ui.id().with(("customized", index)),
            Sense::hover(),
        );
        tip.on_hover_text(t(s::HotkeySettingsWindow_ThisTaskHasCustomSettings));
    }
    if cut {
        selector_response.clone().on_hover_text(job.text());
    }
    if selector_response.clicked() {
        asks.push(Ask::Select(index));
        page.task_menu = Some(index);
    }
    if page.task_menu == Some(index) {
        let mut open = true;
        let (entries, jobs) = task_menu(job);
        if let Some(Command::Local(pick)) =
            crate::menus::popup_open_left(colors, &selector_response, &mut open, || entries)
            && let Some(job) = jobs.get(pick)
        {
            asks.push(Ask::SetTask(index, *job));
            open = false;
        }
        if !open {
            page.task_menu = None;
        }
    }

    // Edit task settings.
    let edit_look = Look::button(colors)
        .height(34.0)
        .width(34.0)
        .padding(0.0)
        .icon(17.0, None);
    if button_at(
        ui,
        colors,
        &edit_look,
        Content::icon(icons::PENCIL),
        true,
        edit_rect,
    )
    .on_hover_text(t(s::HotkeySettingsWindow_EditTaskSettings))
    .clicked()
    {
        asks.push(Ask::EditTask(index));
    }

    // The capture button and the registration state.
    let capture_rect = Rect::from_min_max(
        key_rect.min,
        pos2(key_rect.right() - 32.0 - 4.0, key_rect.bottom()),
    );
    let capturing = page.capturing == Some(index);
    let capture_look = Look {
        string_text: Some(colors.text()),
        ..Look::button(colors).height(34.0).padding(16.0)
    };
    let text = display_text(hotkey, capturing);
    let capture = button_at(
        ui,
        colors,
        &capture_look,
        Content::label(&text),
        true,
        capture_rect,
    );
    if capturing {
        page.capture_rect = Some(capture_rect);
        ui.painter().rect_stroke(
            capture_rect,
            10.0,
            Stroke::new(1.5, colors.focus()),
            StrokeKind::Inside,
        );
    }
    if capture.clicked() {
        asks.push(Ask::Capture(index));
    }
    if capturing {
        capture.on_hover_text(t(port::HotkeyTypingHint));
    }
    let state_rect =
        Rect::from_min_max(pos2(key_rect.right() - 32.0, key_rect.top()), key_rect.max);
    let (glyph, color, tip) = match hotkey.status {
        HotkeyStatus::Registered => (
            icons::CIRCLE_CHECK,
            colors.continue_border(),
            t(s::HotkeySettingsWindow_Registered),
        ),
        HotkeyStatus::Failed => (
            icons::CIRCLE_X,
            colors.cancel_border(),
            t(s::HotkeySettingsWindow_RegistrationFailed),
        ),
        HotkeyStatus::NotConfigured => (
            icons::CIRCLE_DASHED,
            colors.text_secondary(),
            t(s::HotkeySettingsWindow_NotConfigured),
        ),
    };
    paint_icon(ui, ui.painter(), state_rect.center(), glyph, 19.0, color);
    ui.interact(state_rect, ui.id().with(("state", index)), Sense::hover())
        .on_hover_text(holder(rows, index).unwrap_or_else(|| tip.to_string()));
}

/// Not upstream, where it only says that it did not work: the row that has the key this one
/// failed to get.
fn holder(rows: &[HotkeySettings], index: usize) -> Option<String> {
    let row = &rows[index];
    let has_it = |other: &&HotkeySettings| {
        other.status == HotkeyStatus::Registered && other.info == row.info
    };
    let holder = (rows.iter().find(has_it)).filter(|_| row.status == HotkeyStatus::Failed)?;
    let name = holder.description();
    Some(format(t(port::HotkeyTakenBy), &[Arg::from(name.as_str())]))
}

fn reset_question(ui: &mut Ui, colors: &Colors, area: Rect, asks: &mut Vec<Ask>) {
    let ctx = ui.ctx().clone();
    egui::Area::new(egui::Id::new("hotkeys-reset-veil"))
        .order(Order::Foreground)
        .fixed_pos(area.min)
        .show(&ctx, |ui| {
            let (veil, _) = ui.allocate_exact_size(area.size(), Sense::click_and_drag());
            ui.painter().rect_filled(veil, 0.0, colors.overlay_modal());
            let inner_w = 390.0 - 36.0;
            let heading = layout(
                ui,
                wrapped(
                    t(s::HotkeySettingsWindow_ResetHotkeysQuestion),
                    15.0,
                    Weight::SemiBold,
                    colors.text(),
                    inner_w - 30.0,
                ),
            );
            let text = layout(
                ui,
                wrapped(
                    t(s::HotkeySettingsWindow_ResetHotkeysDescription),
                    13.0,
                    Weight::Normal,
                    colors.text_secondary(),
                    inner_w,
                ),
            );
            let height =
                18.0 + heading.size().y.max(20.0) + 12.0 + text.size().y + 12.0 + 40.0 + 18.0;
            let panel = Rect::from_center_size(veil.center(), vec2(390.0, height));
            ui.painter()
                .rect_filled(panel, 4.0, colors.background_popup());
            ui.painter().rect_stroke(
                panel,
                4.0,
                Stroke::new(1.0, colors.border()),
                StrokeKind::Inside,
            );
            let inner = panel.shrink(18.0);
            let head_h = heading.size().y.max(20.0);
            paint_icon(
                ui,
                ui.painter(),
                pos2(inner.left() + 10.0, inner.top() + head_h / 2.0),
                icons::ROTATE_CCW,
                20.0,
                colors.accent_ink(),
            );
            ui.painter().galley(
                pos2(
                    inner.left() + 30.0,
                    inner.top() + (head_h - heading.size().y) / 2.0,
                ),
                heading,
                colors.text(),
            );
            let text_top = inner.top() + head_h + 12.0;
            let text_h = text.size().y;
            ui.painter()
                .galley(pos2(inner.left(), text_top), text, colors.text_secondary());
            let row = Rect::from_min_max(
                pos2(inner.left(), text_top + text_h + 12.0),
                pos2(inner.right(), inner.bottom()),
            );
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(row)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            child.spacing_mut().item_spacing.x = 8.0;
            let danger = Look::button(colors).danger(colors);
            if button(
                &mut child,
                colors,
                &danger,
                Content::label(t(s::HotkeySettingsWindow_Reset)),
                true,
            )
            .clicked()
            {
                asks.push(Ask::ConfirmReset);
            }
            let cancel = Look {
                string_text: Some(colors.text()),
                ..Look::button(colors)
            };
            if button(
                &mut child,
                colors,
                &cancel,
                Content::label(t(s::HotkeySettingsWindow_Cancel)),
                true,
            )
            .clicked()
            {
                asks.push(Ask::CancelReset);
            }
        });
    // The key is used up: the settings window would close with it.
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        asks.push(Ask::CancelReset);
    }
}

/// `Keys.Escape`.
const ESCAPE: u32 = 27;

/// While a row captures: key presses become its binding (`OnHotkeyKeyDown`), Escape
/// clears it, a click elsewhere or another window in front ends the capture
/// (`OnHotkeyLostFocus`).
fn capture_keys(ui: &mut Ui, state: &mut AppState, page: &mut HotkeyPageState) {
    let Some(index) = page.capturing else {
        return;
    };
    let events = ui.input(|i| i.events.clone());
    let modifiers = ui.input(|i| i.modifiers);
    // Another program came to the front: no key is registered while one is typed, and the
    // person would press the others there in vain.
    let window_left = events.contains(&egui::Event::WindowFocused(false));
    let mut done = false;
    let mut seen_key = false;
    if let Some(key) = crate::platform::keys::take_key() {
        seen_key = true;
        done = true;
        let escape = key.key == ESCAPE;
        if escape {
            state.captures.typed_over = None;
        } else {
            state.set_hotkey_binding(index, binding(key));
        }
    }
    for event in events {
        if done {
            break;
        }
        if let egui::Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } = event
        {
            seen_key = true;
            if key == egui::Key::Escape {
                state.captures.typed_over = None;
                state.set_hotkey_binding(index, HotkeyInfo::default());
                done = true;
                break;
            }
            // With Shift the 1 is "!" to egui, which no hotkey can be: its place says which
            // key it is. A Mac registers a place on the keyboard, whatever the key types;
            // Windows (which mostly tells the key itself, above) registers what it types.
            let (place, types) = (physical_key.and_then(key_name), key_name(key));
            let name = if cfg!(windows) {
                types.or(place)
            } else {
                place.or(types)
            };
            let Some(name) = name else {
                continue;
            };
            let (control, shift, alt, win) = modifier_bits(modifiers);
            let info = gesture(Some(name), control, shift, alt, win || win_held());
            state.set_hotkey_binding(index, info);
            if info.is_valid() {
                done = true;
                break;
            }
        }
    }
    if !done && !seen_key {
        let current = state
            .captures
            .hotkeys
            .hotkeys
            .get(index)
            .map(|h| h.info)
            .unwrap_or_default();
        let wanted = if modifiers.is_none() {
            HotkeyInfo::default()
        } else {
            modifiers_only(modifiers)
        };
        if current != wanted && (current.key_code() == 0 || current.is_only_modifiers()) {
            state.set_hotkey_binding(index, wanted);
        }
    }
    // Keys typed here go nowhere else (focus stays on the capture).
    ui.ctx().input_mut(|i| {
        i.events
            .retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
    });
    let pressed_at = ui.input(|i| {
        if i.pointer.any_pressed() {
            i.pointer.interact_pos()
        } else {
            None
        }
    });
    let clicked_away =
        pressed_at.is_some_and(|p| !page.capture_rect.is_some_and(|r| r.contains(p)));
    if done || clicked_away || window_left {
        state.stop_hotkey_capture(page);
    }
}

impl AppState {
    /// `TaskSettingsIntegration.Show(settings, false, closed)`: one hotkey's settings in
    /// the settings shell. One such window at a time; asking again while it is open
    /// leaves it as it is (upstream activates it).
    pub fn open_hotkey_task_settings(&mut self, index: usize) {
        if self.windows.hotkey_task.is_some() {
            self.bring_forward("hotkey-task-settings");
            return;
        }
        let defaults = self
            .config
            .get("DefaultTaskSettings")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let Some(hotkey) = self.captures.hotkeys.hotkeys.get_mut(index) else {
            return;
        };
        modlight_core::hotkeys::set_default_settings(&mut hotkey.task, &defaults);
        let title = modlight_core::l10n::format(
            t(s::TaskSettingsWindow_ShareXTaskSettingsFor0),
            &[modlight_core::l10n::Arg::from(hotkey.description())],
        );
        self.windows.hotkey_task = Some(crate::settings::SettingsWindow::for_hotkey(
            hotkey.serial,
            title,
            &self.options.skin,
        ));
    }

    /// The hotkey window closed: the list is written (`SaveHotkeysConfigAsync`).
    pub fn close_hotkey_task_settings(&mut self) {
        if self.windows.hotkey_task.take().is_some() {
            self.save_hotkeys();
        }
    }

    /// The list changed: an open hotkey window goes with its hotkey.
    pub(crate) fn hotkey_window_follows(&mut self) {
        let target = self.windows.hotkey_task.as_ref().map(|w| w.target);
        if let Some(crate::task_pages::TaskTarget::Hotkey(serial)) = target
            && self.hotkey_mut(serial).is_none()
        {
            self.close_hotkey_task_settings();
        }
    }

    /// A key capture whose page went away (the window closed, another page shown) ends
    /// as upstream's does when the button loses focus or the view is released
    /// (`StopCapture`): the hotkeys are registered again and heard again. Without this
    /// they stayed unregistered and ignored until the app restarted. Before every frame.
    pub fn end_orphaned_hotkey_capture(&mut self) {
        if !self.captures.hotkeys.ignore {
            return;
        }
        match self.windows.settings.as_mut() {
            Some(window) if window.hotkeys.capturing.is_some() => {
                if window.section == HOTKEYS_SECTION {
                    return;
                }
                let mut page = std::mem::take(&mut window.hotkeys);
                self.stop_hotkey_capture(&mut page);
                if let Some(window) = self.windows.settings.as_mut() {
                    window.hotkeys = page;
                }
            }
            // The row's state went with the window.
            _ => self.finish_typed_hotkey(),
        }
    }

    fn set_hotkey_binding(&mut self, index: usize, info: HotkeyInfo) {
        if let Some(hotkey) = self.captures.hotkeys.hotkeys.get_mut(index) {
            hotkey.info = info;
        }
    }

    /// `StopCapture`.
    fn stop_hotkey_capture(&mut self, page: &mut HotkeyPageState) {
        if page.capturing.take().is_some() {
            crate::platform::keys::capture(false);
            self.finish_typed_hotkey();
        }
    }

    /// `FinalizeHotkey`: modifiers alone mean no hotkey; everything is registered again and
    /// the document written. Not upstream, where a click on the button and then elsewhere left
    /// the task without its key: Escape removes a key, and a row nothing was typed for keeps
    /// the one it had.
    fn finish_typed_hotkey(&mut self) {
        let typed_over = self.captures.typed_over.take();
        for hotkey in &mut self.captures.hotkeys.hotkeys {
            if hotkey.info.is_only_modifiers() {
                hotkey.info = HotkeyInfo::default();
            }
            if let Some((serial, before)) = typed_over
                && serial == hotkey.serial
                && !hotkey.info.is_valid()
            {
                hotkey.info = before;
            }
        }
        self.captures.hotkeys.ignore = false;
        // While hotkeys are disabled this takes the "Disable hotkeys" key alone
        // (`RegisterHotkey`), which the capture had unregistered with the rest.
        self.captures.hotkeys.register_all();
        self.save_hotkeys();
    }

    fn hotkey_page_ask(&mut self, ask: Ask) {
        let mut page = self
            .windows
            .settings
            .as_mut()
            .map(|w| std::mem::take(&mut w.hotkeys))
            .unwrap_or_default();
        match ask {
            Ask::Select(index) => page.selected = Some(index),
            Ask::Add => {
                self.stop_hotkey_capture(&mut page);
                let index = self
                    .captures
                    .hotkeys
                    .add(HotkeySettings::new(HotkeyType::None, 0));
                page.selected = Some(index);
                self.save_hotkeys();
            }
            Ask::Remove => {
                if let Some(index) = page.selected {
                    self.stop_hotkey_capture(&mut page);
                    self.captures.hotkeys.remove(index);
                    self.hotkey_window_follows();
                    let count = self.captures.hotkeys.hotkeys.len();
                    page.selected = if count == 0 {
                        None
                    } else {
                        Some(index.min(count - 1))
                    };
                    self.save_hotkeys();
                }
            }
            Ask::Duplicate => {
                if let Some(source) = page
                    .selected
                    .and_then(|i| self.captures.hotkeys.hotkeys.get(i))
                    .cloned()
                {
                    let mut task = source.task.clone();
                    if task.is_object() {
                        task["WatchFolderEnabled"] = serde_json::json!(false);
                        task["WatchFolderList"] = serde_json::json!([]);
                    }
                    let duplicate = HotkeySettings {
                        task,
                        ..HotkeySettings::new(HotkeyType::None, 0)
                    };
                    let index = self.captures.hotkeys.add(duplicate);
                    page.selected = Some(index);
                    self.save_hotkeys();
                }
            }
            Ask::Move(offset) => {
                if let Some(index) = page.selected {
                    let to = self.captures.hotkeys.move_by(index, offset);
                    page.selected = Some(to);
                    self.save_hotkeys();
                }
            }
            Ask::EditTask(index) => {
                page.selected = Some(index);
                self.open_hotkey_task_settings(index);
            }
            Ask::SetTask(index, job) => {
                page.selected = Some(index);
                if let Some(hotkey) = self.captures.hotkeys.hotkeys.get_mut(index)
                    && hotkey.job() != job
                {
                    hotkey.set_job(job);
                    self.captures.hotkeys.follow_tasks();
                    self.save_hotkeys();
                }
            }
            Ask::Capture(index) => {
                page.selected = Some(index);
                if page.capturing == Some(index) {
                    self.stop_hotkey_capture(&mut page);
                } else {
                    self.stop_hotkey_capture(&mut page);
                    page.capturing = Some(index);
                    crate::platform::keys::capture(true);
                    // `SetCaptureMode(true)`, and nothing registered (above).
                    self.captures.hotkeys.ignore = true;
                    self.captures.hotkeys.unregister_all(false);
                    let hotkey = self.captures.hotkeys.hotkeys.get(index);
                    self.captures.typed_over = hotkey.map(|h| (h.serial, h.info));
                    self.set_hotkey_binding(index, HotkeyInfo::default());
                }
            }
            Ask::Reset => page.confirm_reset = true,
            Ask::CancelReset => page.confirm_reset = false,
            Ask::ConfirmReset => {
                self.stop_hotkey_capture(&mut page);
                self.captures.hotkeys.reset();
                self.hotkey_window_follows();
                page.confirm_reset = false;
                page.selected = None;
                self.save_hotkeys();
                // `ResetHotkeys`: disabled hotkeys are turned on again.
                if self.captures.hotkeys.disabled {
                    self.toggle_hotkeys();
                }
            }
            Ask::EnableHotkeys => {
                if self.captures.hotkeys.disabled {
                    self.toggle_hotkeys();
                }
            }
        }
        if let Some(window) = self.windows.settings.as_mut() {
            window.hotkeys = page;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_map_to_winforms_names() {
        assert_eq!(key_name(egui::Key::Num2), Some("D2"));
        assert_eq!(key_name(egui::Key::Enter), Some("Return"));
        assert_eq!(key_name(egui::Key::F13), Some("F13"));
        assert_eq!(key_name(egui::Key::Escape), None);
        for key in [
            egui::Key::A,
            egui::Key::Minus,
            egui::Key::Backtick,
            egui::Key::PageDown,
        ] {
            let name = key_name(key).unwrap();
            assert!(modlight_core::hotkeys::key_code(name).is_some(), "{name}");
        }
    }

    /// What the system says was pressed is what gets bound: the number pad's 5 is not the
    /// other 5, and Ctrl+Shift+C (Cmd+Shift+C on a Mac) is a key like any other.
    #[test]
    fn a_reported_key_is_bound_as_it_is() {
        let press = |key, ctrl, shift| crate::platform::keys::KeyPress {
            key,
            ctrl,
            shift,
            alt: false,
            win: false,
        };
        let five = binding(press(101, false, false));
        assert!(five.is_valid());
        assert_eq!(five.hotkey.to_value(), serde_json::json!("NumPad5"));
        let copy = binding(press(67, true, true));
        assert_eq!(
            copy.hotkey.to_value(),
            serde_json::json!("C, Shift, Control")
        );
    }

    #[test]
    fn modifiers_alone_show_as_an_unfinished_binding() {
        // What egui reports for Ctrl+Shift on Windows and Cmd+Shift on a Mac.
        let m = if cfg!(windows) {
            egui::Modifiers {
                ctrl: true,
                command: true,
                shift: true,
                ..Default::default()
            }
        } else {
            egui::Modifiers {
                mac_cmd: true,
                command: true,
                shift: true,
                ..Default::default()
            }
        };
        let info = modifiers_only(m);
        assert!(info.is_only_modifiers());
        assert!(!info.is_valid());
        assert!(info.text().ends_with("..."));
        assert!(info.control() && info.shift() && !info.win);
    }

    #[cfg(windows)]
    #[test]
    fn ctrl_is_control_on_windows() {
        modlight_core::l10n::set_thread_language(Some(modlight_core::l10n::Language::English));
        let ctrl_shift = egui::Modifiers {
            ctrl: true,
            command: true,
            shift: true,
            ..Default::default()
        };
        let (control, shift, alt, win) = modifier_bits(ctrl_shift);
        let info = gesture(key_name(egui::Key::Num2), control, shift, alt, win);
        assert_eq!(info.text(), "Ctrl + Shift + 2");
        assert_eq!(
            info.hotkey.to_value(),
            serde_json::json!("D2, Shift, Control")
        );
        // F13 is F13 on Windows.
        let f13 = gesture(key_name(egui::Key::F13), false, false, false, false);
        assert_eq!(f13.text(), "F13");
        modlight_core::l10n::set_thread_language(None);
    }

    #[test]
    fn the_task_menu_has_every_job_once() {
        let (entries, jobs) = task_menu(HotkeyType::RectangleRegion);
        assert_eq!(jobs[0], HotkeyType::None);
        assert!(entries.len() > 3);
        let mut unique = jobs.clone();
        unique.dedup();
        assert_eq!(unique.len(), jobs.len());
    }

    use modlight_core::hotkeys::{FakeBackend, HotkeyManager, Keys, default_hotkeys};
    use std::sync::{Arc, Mutex};

    type Registered = Arc<Mutex<Vec<(u32, HotkeyInfo)>>>;

    /// A QA state whose hotkeys register with a fake backend; the defaults plus a
    /// "Disable hotkeys" key.
    fn state_with_hotkeys(disabled: bool) -> (AppState, Registered) {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let backend = FakeBackend::default();
        let registered = backend.registered.clone();
        let mut list = default_hotkeys();
        list.push(HotkeySettings::new(
            HotkeyType::DisableHotkeys,
            Keys::CONTROL | Keys::SHIFT | 48,
        ));
        state.captures.hotkeys = HotkeyManager::new(Box::new(backend), list, disabled);
        state.captures.hotkeys.register_all();
        state.show_settings(Some(HOTKEYS_SECTION));
        (state, registered)
    }

    fn count(registered: &Registered) -> usize {
        registered.lock().unwrap().len()
    }

    /// Upstream's capture ends when the button loses focus or the view is released
    /// (`OnHotkeyLostFocus`, `Dispose` -> `StopCapture`). Closing the window or leaving
    /// the page while a key was being typed left every hotkey unregistered and ignored
    /// until the app restarted.
    #[test]
    fn leaving_the_page_while_typing_a_key_brings_the_hotkeys_back() {
        let (mut state, registered) = state_with_hotkeys(false);
        assert_eq!(count(&registered), 6);
        state.hotkey_page_ask(Ask::Capture(1));
        assert!(state.captures.hotkeys.ignore);
        assert_eq!(count(&registered), 0, "nothing registered while typing");
        // Still on the page: the capture goes on.
        state.end_orphaned_hotkey_capture();
        assert!(state.captures.hotkeys.ignore);
        // The window closes before a key came.
        state.close_settings();
        state.end_orphaned_hotkey_capture();
        assert!(!state.captures.hotkeys.ignore);
        // Every key is back, the one of that row too.
        assert_eq!(count(&registered), 6);
        assert!(state.captures.hotkeys.hotkeys[1].info.is_valid());

        // Another page shown while typing.
        let (mut state, registered) = state_with_hotkeys(false);
        state.hotkey_page_ask(Ask::Capture(0));
        state.show_settings(Some("application.general"));
        state.end_orphaned_hotkey_capture();
        assert!(!state.captures.hotkeys.ignore);
        assert_eq!(count(&registered), 6);
        let window = state.windows.settings.as_ref().unwrap();
        assert_eq!(window.hotkeys.capturing, None);
    }

    /// Runs one frame of the page's typing with these events.
    fn typing(state: &mut AppState, events: Vec<egui::Event>) {
        let mut page = std::mem::take(&mut state.windows.settings.as_mut().unwrap().hotkeys);
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut output = egui::Context::default().run_ui(input, |ui| {
            capture_keys(ui, state, &mut page);
        });
        output.textures_delta.clear();
        state.windows.settings.as_mut().unwrap().hotkeys = page;
    }

    /// Clicking the button to see what it does, and then elsewhere, took the task's key away
    /// (as upstream does), and that was written down at once. Escape is for that.
    #[test]
    fn a_hotkey_nothing_was_typed_for_keeps_its_key() {
        let (mut state, registered) = state_with_hotkeys(false);
        let before = state.captures.hotkeys.hotkeys[1].info;
        let click = |at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            vec![egui::Event::PointerMoved(at), button(true), button(false)]
        };
        state.hotkey_page_ask(Ask::Capture(1));
        assert!(!state.captures.hotkeys.hotkeys[1].info.is_valid());
        typing(&mut state, click(pos2(400.0, 400.0)));
        assert!(!state.captures.hotkeys.ignore, "a click elsewhere ends it");
        assert_eq!(state.captures.hotkeys.hotkeys[1].info, before);
        assert_eq!(count(&registered), 6);

        // Another row's button, and the same one a second time.
        state.hotkey_page_ask(Ask::Capture(1));
        state.hotkey_page_ask(Ask::Capture(2));
        assert_eq!(state.captures.hotkeys.hotkeys[1].info, before);
        state.hotkey_page_ask(Ask::Capture(2));
        assert_eq!(count(&registered), 6);

        // Escape takes the key away.
        state.hotkey_page_ask(Ask::Capture(1));
        let escape = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        typing(&mut state, vec![escape]);
        assert!(!state.captures.hotkeys.ignore);
        assert!(!state.captures.hotkeys.hotkeys[1].info.is_valid());
        assert_eq!(count(&registered), 5);
    }

    /// `RegisterHotkey` takes the "Disable hotkeys" key even while hotkeys are off, so
    /// they can be turned on again with it; typing a key on the page dropped it.
    #[test]
    fn the_disable_hotkeys_key_stays_registered_after_typing_a_key() {
        let (mut state, registered) = state_with_hotkeys(true);
        assert_eq!(count(&registered), 1, "only the switch while disabled");
        state.hotkey_page_ask(Ask::Capture(0));
        assert_eq!(count(&registered), 0);
        state.hotkey_page_ask(Ask::Capture(0));
        assert!(!state.captures.hotkeys.ignore);
        assert_eq!(count(&registered), 1);
        assert_eq!(
            state.captures.hotkeys.hotkeys[5].status,
            HotkeyStatus::Registered
        );
    }

    /// Opening the settings window builds upstream's `HotkeySettingsAvaloniaService`,
    /// which tries the keys that failed again (`RegisterFailedHotkeys`): a key another
    /// app has let go of since works without a restart.
    #[test]
    fn opening_the_settings_tries_failed_keys_again() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let key = default_hotkeys()[0].info;
        let backend = FakeBackend::default();
        let registered = backend.registered.clone();
        // Another app holds the region key.
        registered.lock().unwrap().push((9999, key));
        state.captures.hotkeys = HotkeyManager::new(Box::new(backend), default_hotkeys(), false);
        state.captures.hotkeys.register_all();
        assert_eq!(state.captures.hotkeys.failed().len(), 1);
        // It lets go of it.
        registered.lock().unwrap().retain(|(id, _)| *id != 9999);
        state.show_settings(Some(HOTKEYS_SECTION));
        assert!(state.captures.hotkeys.failed().is_empty());
        assert_eq!(
            state.captures.hotkeys.hotkeys[0].status,
            HotkeyStatus::Registered
        );
    }

    /// Two rows with one key: the first has it, the second shows it as taken. With the first
    /// one removed the second stayed "failed", and did nothing, until the settings were
    /// opened again.
    #[test]
    fn removing_a_hotkey_leaves_its_key_to_the_row_that_waited_for_it() {
        let (mut state, _) = state_with_hotkeys(false);
        let key = state.captures.hotkeys.hotkeys[0].info;
        let waiting = HotkeySettings {
            info: key,
            ..HotkeySettings::new(HotkeyType::ScreenColorPicker, 0)
        };
        let index = state.captures.hotkeys.add(waiting);
        let rows = &state.captures.hotkeys.hotkeys;
        let said = holder(rows, index).expect("it is said who has it");
        assert!(said.contains(&rows[0].description()), "{said}");
        assert_eq!(holder(rows, 0), None);
        assert_eq!(
            state.captures.hotkeys.hotkeys[index].status,
            HotkeyStatus::Failed
        );
        state.hotkey_page_ask(Ask::Select(0));
        state.hotkey_page_ask(Ask::Remove);
        assert_eq!(state.captures.hotkeys.hotkeys[index - 1].info, key);
        assert_eq!(
            state.captures.hotkeys.hotkeys[index - 1].status,
            HotkeyStatus::Registered
        );
    }

    /// While hotkeys are disabled only "Disable hotkeys" is taken. A row given that task
    /// then did not work until the app restarted, and one it was taken from went on working
    /// although hotkeys were off.
    #[test]
    fn a_task_chosen_while_hotkeys_are_disabled_counts_at_once() {
        let (mut state, registered) = state_with_hotkeys(true);
        assert_eq!(count(&registered), 1);
        state.hotkey_page_ask(Ask::SetTask(0, HotkeyType::DisableHotkeys));
        assert_eq!(count(&registered), 2);
        assert_eq!(
            state.captures.hotkeys.hotkeys[0].status,
            HotkeyStatus::Registered
        );
        state.hotkey_page_ask(Ask::SetTask(0, HotkeyType::RectangleRegion));
        assert_eq!(count(&registered), 1);
        assert_eq!(
            state.captures.hotkeys.hotkeys[0].status,
            HotkeyStatus::NotConfigured
        );
    }

    /// Cmd+Shift+1, a default of the app itself, could not be typed: egui names a key by
    /// what it types with Shift, and "!" is no key of a hotkey. What the system takes is a
    /// place on the keyboard, so the place is what gets bound.
    #[test]
    fn a_key_that_types_another_character_with_shift_can_be_bound() {
        let typed = |key, physical_key| {
            let (mut state, _) = state_with_hotkeys(false);
            state.hotkey_page_ask(Ask::Capture(0));
            let modifiers = egui::Modifiers {
                shift: true,
                ..Default::default()
            };
            let mut page = std::mem::take(&mut state.windows.settings.as_mut().unwrap().hotkeys);
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: Some(physical_key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let mut output = egui::Context::default().run_ui(input, |ui| {
                capture_keys(ui, &mut state, &mut page);
            });
            output.textures_delta.clear();
            state.captures.hotkeys.hotkeys[0].info.hotkey.to_value()
        };
        use egui::Key;
        assert_eq!(
            typed(Key::Exclamationmark, Key::Num1),
            serde_json::json!("D1, Shift")
        );
        assert_eq!(
            typed(Key::Questionmark, Key::Slash),
            serde_json::json!("OemQuestion, Shift")
        );
        // A German keyboard: Shift+7 types "/", and what a Mac registers is still the 7.
        if cfg!(not(windows)) {
            assert_eq!(typed(Key::Slash, Key::Num7), serde_json::json!("D7, Shift"));
        }
    }

    /// The window's own keys were quicker than the shortcut being typed. With the settings in
    /// the main window (Graphite) Cmd+Shift+2, the app's own default for a region, opened the
    /// Upload tab; in the settings window Cmd+Shift+F and Cmd+Shift+K went to its search.
    #[test]
    fn the_keys_of_the_window_wait_while_a_hotkey_is_typed() {
        let modifiers = egui::Modifiers {
            ctrl: cfg!(windows),
            mac_cmd: cfg!(not(windows)),
            command: true,
            shift: true,
            alt: false,
        };
        for (screen, skin) in [("settings-hotkeys", "default"), ("tab-tools", "graphite")] {
            let look = crate::qa::Look {
                skin: skin.into(),
                ..Default::default()
            };
            let mut app = crate::qa::app(screen, &look);
            let state = &mut app.state_mut().app.state;
            // Nobody signed in: opening the settings asks no server.
            state.account = modlight_core::account::AccountStore::in_memory(Default::default(), "");
            state.captures.hotkeys.hotkeys = default_hotkeys();
            state.show_settings(Some(HOTKEYS_SECTION));
            app.run_steps(3);
            let tab = app.state().app.state.tab;
            for (key, bound) in [
                (egui::Key::K, "K, Shift, Control"),
                (egui::Key::F, "F, Shift, Control"),
                (egui::Key::Num2, "D2, Shift, Control"),
                (egui::Key::Comma, "Oemcomma, Shift, Control"),
            ] {
                let state = &mut app.state_mut().app.state;
                state.hotkey_page_ask(Ask::Capture(0));
                app.run_steps(2);
                app.key_press_modifiers(modifiers, key);
                app.run_steps(3);
                let state = &app.state().app.state;
                assert_eq!(
                    state.captures.hotkeys.hotkeys[0].info.hotkey.to_value(),
                    serde_json::json!(bound),
                    "{skin}"
                );
                assert!(!state.captures.hotkeys.ignore, "{skin}: {bound}");
                assert!(state.finder.is_none() && state.tab == tab, "{skin}");
            }
        }
    }

    /// The button was clicked and then another program: every hotkey stayed unregistered for
    /// as long as that one was in use. Upstream's capture ends with the window's focus.
    #[test]
    fn another_program_in_front_ends_the_typing_of_a_hotkey() {
        let (mut state, registered) = state_with_hotkeys(false);
        let before = state.captures.hotkeys.hotkeys[1].info;
        state.hotkey_page_ask(Ask::Capture(1));
        assert_eq!(count(&registered), 0);
        typing(&mut state, vec![egui::Event::WindowFocused(false)]);
        assert!(!state.captures.hotkeys.ignore);
        assert_eq!(state.captures.hotkeys.hotkeys[1].info, before);
        assert_eq!(count(&registered), 6);
    }

    /// `HotkeyManager.ResetHotkeys` turns hotkeys back on when they were disabled
    /// (`TaskHelpers.ToggleHotkeys`).
    #[test]
    fn resetting_disabled_hotkeys_turns_them_on() {
        let (mut state, registered) = state_with_hotkeys(true);
        state.hotkey_page_ask(Ask::ConfirmReset);
        assert!(!state.captures.hotkeys.disabled);
        assert_eq!(
            state.config.get("DisableHotkeys").and_then(|v| v.as_bool()),
            Some(false)
        );
        assert_eq!(count(&registered), default_hotkeys().len());
    }
}

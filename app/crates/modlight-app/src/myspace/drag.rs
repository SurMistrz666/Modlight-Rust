//! Moving cards onto a folder by dragging them (`MainWindow.MySpace.DragDrop.cs`): the
//! press that may become a drag, the folder under the pointer, and the ghost that
//! follows it with a picture, a count and a sentence saying what a drop would do.
//!
//! Not upstream: a folder can be dragged as well, into another one or to "All files", which is
//! the top level; and the path above the files takes both, so that things can go up again.

use egui::{Color32, Modifiers, Order, Pos2, Rect, Response, Stroke, StrokeKind, Ui, pos2, vec2};
use modlight_core::l10n::{Arg, format, port, s, t};
use modlight_core::library::{CloudFolder, FolderMove, MAX_FOLDER_DEPTH, NoMove};

use crate::commands::Command;
use crate::state::AppState;
use crate::theme::Weight;
use crate::widgets::{layout, paint_icon, trimmed};

/// How far a press may travel and still be a click (`FolderClickSlop`).
pub const CLICK_SLOP: f32 = 6.0;
/// The ghost's distance from the pointer.
pub const GHOST_OFFSET: f32 = 16.0;

/// The top level, where a folder can be dropped, as [`Over::folder`].
pub const TOP: &str = "";

#[derive(Clone, Debug, PartialEq)]
pub struct Press {
    /// A file, or a folder.
    pub id: String,
    pub is_folder: bool,
    pub at: Pos2,
    pub modifiers: Modifiers,
}

/// A folder the pointer is over while cards are dragged.
#[derive(Clone, Debug, PartialEq)]
pub struct Over {
    /// The folder's id in the listing (the unfiled shelf has its own).
    pub folder: String,
    pub accepts: bool,
    pub hint: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drag {
    pub press: Option<Press>,
    /// The ids being carried, once the press travelled.
    pub moving: Vec<String>,
    /// The folder being carried in their place.
    pub folder: Option<String>,
    pub over: Option<Over>,
    /// The over-target found this frame (folders report themselves while drawing).
    pub over_next: Option<Over>,
}

impl Drag {
    pub fn is_active(&self) -> bool {
        !self.moving.is_empty() || self.folder.is_some()
    }

    pub fn clear(&mut self) {
        self.press = None;
        self.moving.clear();
        self.folder = None;
        self.over = None;
        self.over_next = None;
    }
}

impl AppState {
    /// Whether the carried files would actually move into `folder` (`CanDropCloudFiles`).
    pub fn can_drop_on(&self, folder: &CloudFolder) -> bool {
        let target = folder.is_real_folder().then(|| folder.id.clone());
        self.drag
            .moving
            .iter()
            .filter_map(|id| self.space.file(id))
            .any(|file| file.folder_id != target)
    }

    /// Files from Finder: the overlay while they hover, an upload into the open folder, or
    /// the one they were over, when they land.
    pub fn files_from_finder(&mut self, ctx: &egui::Context) {
        let (hovering, dropped) =
            ctx.input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.clone()));
        // Over the open custom uploaders page, files that can be imported there.
        self.drop_import = hovering
            && self.takes_dropped_sxcu()
            && ctx.input(|i| {
                i.raw.hovered_files.iter().all(|f| {
                    let path = f.path.as_deref();
                    path.is_some_and(crate::custom_uploaders_page::is_sxcu)
                })
            });
        self.drop_hover = hovering
            && (self.drop_import || self.account.is_signed_in() || self.custom_takes_uploads());
        self.drop_at = None;
        if self.drop_hover {
            let (inside, native) = ctx.input(|i| {
                let viewport = i.viewport();
                (viewport.inner_rect, viewport.native_pixels_per_point)
            });
            if let Some(inside) = inside.filter(|_| !self.drop_import) {
                self.drop_at = Some(pointer_in_window(
                    self.captures.source.cursor_position(),
                    inside,
                    native.unwrap_or(1.0),
                    ctx.pixels_per_point(),
                ));
            }
            // Nothing else says that the pointer moved.
            ctx.request_repaint();
        }
        let paths: Vec<std::path::PathBuf> = dropped
            .iter()
            .map(|f| f.path().to_path_buf())
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if !paths.is_empty() {
            // `DragDropUpload`: the default settings; the open folder is the ambient
            // target the task picks up. Over a folder, where the last frame said.
            let folder = self.folder_under_drop().map(str::to_string);
            self.drop_on_main_window(paths, folder);
        }
    }

    /// A folder tile or row was drawn: `response` is over it while cards, or files of
    /// another program, are dragged over the window.
    pub fn note_drag_over(&mut self, ui: &Ui, response: &Response, folder: &CloudFolder) {
        if self.drag.folder.is_some() {
            if folder.is_real_folder() {
                self.note_folder_over(response, Some(folder));
            }
            return;
        }
        if self.drag.is_active() {
            if !response.contains_pointer() {
                return;
            }
        } else {
            // Only a real folder can be aimed at: over the shelf of loose files the answer
            // is that of the window.
            let on_top = |at| ui.ctx().layer_id_at(at) == Some(response.layer_id);
            let over = |at: &Pos2| response.interact_rect.contains(*at) && on_top(*at);
            if self.drop_at.filter(over).is_some() && folder.is_real_folder() {
                self.drag.over_next = Some(Over {
                    folder: folder.id.clone(),
                    accepts: true,
                    hint: format(
                        t(s::MySpace_DragUploadTo),
                        &[Arg::from(folder.name.as_str())],
                    ),
                });
            }
            return;
        }
        let accepts = self.can_drop_on(folder);
        let hint = if !accepts {
            t(s::MySpace_DragMoveAlreadyHere).to_string()
        } else if folder.is_real_folder() {
            format(t(s::MySpace_DragMoveTo), &[Arg::from(folder.name.as_str())])
        } else {
            t(s::MySpace_DragMoveOut).to_string()
        };
        self.drag.over_next = Some(Over {
            folder: folder.id.clone(),
            accepts,
            hint,
        });
    }

    /// A folder is carried, and `response` is of a place it could go to: another folder, or
    /// the top level.
    pub fn note_folder_over(&mut self, response: &Response, place: Option<&CloudFolder>) {
        let Some(id) = self.drag.folder.as_deref() else {
            return;
        };
        let to = place.map(|f| f.id.as_str());
        // Over itself, where every drag begins, the ghost says what to do.
        if !response.contains_pointer() || to == Some(id) {
            return;
        }
        let Some(moving) = FolderMove::of(&self.space.folders, id) else {
            return;
        };
        let answer = moving.to(to);
        let hint = match (answer, place) {
            (Ok(()), Some(place)) => {
                let name = Arg::from(place.name.as_str());
                format(t(s::MySpace_DragMoveTo), &[name])
            }
            (Ok(()), None) => t(port::MySpaceDragToTop).to_string(),
            (Err(NoMove::Here), Some(_)) => t(s::MySpace_DragMoveAlreadyHere).to_string(),
            (Err(NoMove::Here), None) => t(port::MySpaceAlreadyAtTop).to_string(),
            (Err(NoMove::Inside), _) => t(port::MySpaceFolderInside).to_string(),
            (Err(NoMove::TooDeep), _) => {
                let limit = Arg::from(MAX_FOLDER_DEPTH);
                format(t(port::MySpaceFolderTooDeep), &[limit])
            }
        };
        self.drag.over_next = Some(Over {
            folder: to.unwrap_or(TOP).to_string(),
            accepts: answer.is_ok(),
            hint,
        });
    }

    /// Not upstream: the open folder and the others, for the overlay's words. `None`: neither
    /// is there.
    pub fn where_my_space_puts_dropped_files(&self) -> Option<String> {
        let open = self.space.current_folder_view();
        let open = open.filter(|f| f.is_real_folder() && self.space.can_upload());
        let into = match open {
            Some(folder) => format(
                t(port::MySpaceDropIntoOpen),
                &[Arg::from(folder.name.as_str())],
            ),
            None => t(s::MainWindow_FilesDroppedUploadDescription).to_string(),
        };
        let folders = self.space.visible_folders();
        if self.folders_section && folders.iter().any(|f| f.is_real_folder()) {
            return Some(format!("{into}\n{}", t(port::MySpaceDropOnFolder)));
        }
        open.map(|_| into)
    }

    /// The folder that files of another program would go to if they were let go now.
    pub fn folder_under_drop(&self) -> Option<&str> {
        let over = self.drag.over.as_ref();
        over.filter(|_| !self.drag.is_active())
            .map(|over| over.folder.as_str())
    }

    pub fn is_drop_target(&self, folder_id: &str) -> bool {
        self.drag
            .over
            .as_ref()
            .is_some_and(|o| o.folder == folder_id && o.accepts)
    }

    /// Per frame, after everything that can be dropped on has been drawn: start a drag
    /// that travelled far enough, finish one whose button came up.
    pub fn update_drag(&mut self, ctx: &egui::Context) {
        let (pointer, down, released) = ctx.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
            )
        });
        self.drag.over = self.drag.over_next.take();

        if !self.drag.is_active() {
            self.show_held_up();
            let Some(press) = &self.drag.press else {
                return;
            };
            if !down {
                // Not upstream: a press on one of several selected cards leaves them
                // selected, since they may be about to be dragged. It was a click, so
                // now it is that card alone.
                if let Some(press) = self.drag.press.take()
                    && !press.is_folder
                    && !press.modifiers.command
                    && !press.modifiers.shift
                    && self.space.file(&press.id).is_some()
                {
                    self.space.select_file(&press.id);
                }
                return;
            }
            let Some(at) = pointer else { return };
            if (at.x - press.at.x).abs() <= CLICK_SLOP && (at.y - press.at.y).abs() <= CLICK_SLOP {
                return;
            }
            if self.space.trashed {
                self.drag.press = None;
                return;
            }
            if press.is_folder {
                self.drag.folder = Some(press.id.clone());
                self.drag.press = None;
                ctx.request_repaint();
                return;
            }
            let moving = self.space.selected_ids();
            self.drag.press = None;
            if moving.is_empty() {
                return;
            }
            self.details.pending_open = None;
            self.drag.moving = moving;
            ctx.request_repaint();
            return;
        }

        if released || !down {
            let moving = std::mem::take(&mut self.drag.moving);
            let folder = self.drag.folder.take();
            let over = self.drag.over.take();
            self.drag.clear();
            if let Some(over) = over.filter(|o| o.accepts) {
                let target = self
                    .space
                    .find(&over.folder)
                    .filter(|f| f.is_real_folder())
                    .map(|f| f.id.clone());
                self.push(match folder {
                    Some(folder) => Command::MoveFolder(folder, target),
                    None => Command::MoveTo(moving, target),
                });
            }
            return;
        }
        ctx.set_cursor_icon(if self.drag.over.as_ref().is_some_and(|o| o.accepts) {
            egui::CursorIcon::Move
        } else {
            egui::CursorIcon::Grabbing
        });
        ctx.request_repaint();
    }

    /// Paint the ghost next to the pointer (`ShowDragGhost`).
    pub fn paint_drag_ghost(&self, ctx: &egui::Context) {
        if !self.drag.is_active() {
            self.paint_drop_hint(ctx);
            return;
        }
        let Some(pointer) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let colors = &self.colors;
        let hint = self
            .drag
            .over
            .as_ref()
            .map(|o| o.hint.clone())
            .unwrap_or_else(|| t(s::MySpace_DragMoveHint).to_string());
        let first = self.drag.moving.first().and_then(|id| self.space.file(id));
        let folder = self.drag.folder.as_deref();
        let folder = folder.and_then(|id| self.space.find(id));
        let count = self.drag.moving.len();
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::new("drag-ghost"))
            .order(Order::Tooltip)
            .interactable(false)
            .fixed_pos(pos2(0.0, 0.0))
            .show(ctx, |ui| {
                let galley = layout(
                    ui,
                    trimmed(&hint, 13.0, Weight::SemiBold, colors.text(), 260.0, 1),
                );
                let size = vec2(9.0 + 40.0 + 10.0 + galley.size().x + 9.0, 9.0 + 40.0 + 9.0);
                let x = (pointer.x + GHOST_OFFSET)
                    .min(screen.right() - size.x - 4.0)
                    .max(4.0);
                let y = (pointer.y + GHOST_OFFSET)
                    .min(screen.bottom() - size.y - 4.0)
                    .max(4.0);
                let rect = Rect::from_min_size(pos2(x, y), size);
                let mut painter = ui.painter().clone();
                painter.set_opacity(0.96);
                painter.rect_filled(rect, 10.0, colors.background_popup());
                painter.rect_stroke(
                    rect,
                    10.0,
                    Stroke::new(1.0, colors.accent_start()),
                    StrokeKind::Inside,
                );
                let picture = Rect::from_min_size(rect.min + vec2(9.0, 9.0), vec2(40.0, 40.0));
                painter.rect_filled(picture, 8.0, colors.control_background());
                if let Some(folder) = folder {
                    let (at, color) = (picture.center(), colors.text_secondary());
                    paint_icon(ui, &painter, at, folder.icon(), 17.0, color);
                } else if let Some(file) = first {
                    if let Some(texture) = self.media.thumbs.get(&file.id) {
                        paint_cover(&painter, picture, texture, 8.0);
                    } else {
                        paint_icon(
                            ui,
                            &painter,
                            picture.center(),
                            file.icon,
                            17.0,
                            colors.text_secondary(),
                        );
                    }
                }
                if count > 1 {
                    let label = count.to_string();
                    let text = layout(
                        ui,
                        crate::widgets::job(
                            &label,
                            11.0,
                            Weight::SemiBold,
                            colors.accent_foreground(),
                        ),
                    );
                    let w = (text.size().x + 10.0).max(20.0);
                    let badge = Rect::from_min_size(
                        pos2(picture.right() + 6.0 - w, picture.bottom() + 5.0 - 18.0),
                        vec2(w, 18.0),
                    );
                    painter.rect_filled(badge, 9.0, colors.accent_start());
                    painter.galley(
                        badge.center() - text.size() / 2.0,
                        text,
                        colors.accent_foreground(),
                    );
                }
                painter.galley(
                    pos2(
                        picture.right() + 10.0,
                        rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    colors.text(),
                );
            });
    }

    /// "Upload to X" (`ShowDragHint`). Not upstream: above the pointer, since the system
    /// draws what is dragged under it.
    fn paint_drop_hint(&self, ctx: &egui::Context) {
        let (Some(at), Some(over)) = (self.drop_at, &self.drag.over) else {
            return;
        };
        let colors = &self.colors;
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::new("drop-hint"))
            .order(Order::Tooltip)
            .interactable(false)
            .fixed_pos(pos2(0.0, 0.0))
            .show(ctx, |ui| {
                let galley = layout(
                    ui,
                    trimmed(&over.hint, 13.0, Weight::SemiBold, colors.text(), 260.0, 1),
                );
                let size = galley.size() + vec2(18.0, 18.0);
                let room = screen.shrink(4.0);
                let corner = pos2(
                    (at.x + GHOST_OFFSET).min(room.right() - size.x),
                    at.y - 2.0 * GHOST_OFFSET - size.y,
                );
                let rect = Rect::from_min_size(corner.max(room.min), size);
                let painter = ui.painter();
                painter.rect_filled(rect, 10.0, colors.background_popup());
                painter.rect_stroke(
                    rect,
                    10.0,
                    Stroke::new(1.0, colors.accent_start()),
                    StrokeKind::Inside,
                );
                painter.galley(rect.min + vec2(9.0, 9.0), galley, colors.text());
            });
    }
}

/// Where the pointer is in the window whose inside is `inside`. A Mac gives the pointer in
/// the desktop's points, Windows in its pixels.
pub fn pointer_in_window(
    pointer: (i32, i32),
    inside: Rect,
    native_scale: f32,
    pixels_per_point: f32,
) -> Pos2 {
    let unit = if cfg!(target_os = "macos") {
        native_scale
    } else {
        1.0
    };
    let pointer = vec2(pointer.0 as f32, pointer.1 as f32) * unit / pixels_per_point;
    (pointer - inside.min.to_vec2()).to_pos2()
}

/// Paint a texture filling `rect` with the edges cut off (`Stretch.UniformToFill`),
/// corners rounded by `radius` (top-left, top-right, bottom-right, bottom-left).
pub fn paint_cover(
    painter: &egui::Painter,
    rect: Rect,
    texture: &egui::TextureHandle,
    radius: impl Into<egui::CornerRadius>,
) {
    let size = texture.size_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let scale = (rect.width() / size.x).max(rect.height() / size.y);
    let shown = size * scale;
    let uv_w = (rect.width() / shown.x).min(1.0);
    let uv_h = (rect.height() / shown.y).min(1.0);
    let uv = Rect::from_min_size(
        pos2((1.0 - uv_w) / 2.0, (1.0 - uv_h) / 2.0),
        vec2(uv_w, uv_h),
    );
    let shape = egui::epaint::RectShape::filled(rect, radius, Color32::WHITE)
        .with_texture(texture.id(), uv);
    painter.add(shape);
}

/// Paint a texture inside `rect` keeping all of it (`Stretch.Uniform`), centred.
pub fn paint_contain(painter: &egui::Painter, rect: Rect, texture: &egui::TextureHandle) -> Rect {
    let size = texture.size_vec2();
    if size.x <= 0.0 || size.y <= 0.0 {
        return rect;
    }
    let scale = (rect.width() / size.x).min(rect.height() / size.y);
    let shown = Rect::from_center_size(rect.center(), size * scale);
    painter.image(
        texture.id(),
        shown,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    shown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::myspace::actions::tests::{listing, offline_state};
    use crate::uploads::DroppedOn;
    use modlight_core::capture::source::FakeSource;

    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        fn bytes(&self) -> Result<Vec<u8>, String> {
            Err("the app takes the path".into())
        }
    }

    /// The window in the middle of the desktop, with a folder on the shelf and in the panel.
    fn window() -> egui_kittest::Harness<'static, AppState> {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 1, &["a"]);
        let folder = |id: &str| {
            CloudFolder::new(&modlight_api::Folder {
                id: Some(id.into()),
                name: Some(id.into()),
                ..Default::default()
            })
        };
        state.space.folders = vec![folder("one"), folder("two")];
        state.space.unfiled = Some(CloudFolder::unfiled("root", 1, 100));
        let fonts_in = std::rc::Rc::new(std::cell::Cell::new(false));
        let ready = fonts_in.clone();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(1200.0, 800.0))
            .build_ui_state(
                move |ui, state: &mut AppState| {
                    if ready.get() {
                        state.time = ui.input(|i| i.time);
                        state.files_from_finder(ui.ctx());
                        crate::myspace::view::ui(ui, state);
                        state.update_drag(ui.ctx());
                        state.paint_drag_ghost(ui.ctx());
                    }
                },
                state,
            );
        harness.ctx.set_fonts(crate::theme::fonts());
        harness.step();
        fonts_in.set(true);
        harness.run_steps(3);
        harness
    }

    /// Hold a file over `at`, a place in the window.
    fn hold(harness: &mut egui_kittest::Harness<'static, AppState>, at: Pos2) {
        let corner = vec2(100.0, 60.0);
        let source = FakeSource::sample();
        let place = at + corner;
        source.set_cursor(place.x.round() as i32, place.y.round() as i32);
        harness.state_mut().captures.source = std::sync::Arc::new(source);
        let input = harness.input_mut();
        let viewport = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        viewport.inner_rect = Some(Rect::from_min_size(corner.to_pos2(), vec2(1200.0, 800.0)));
        viewport.native_pixels_per_point = Some(1.0);
        input.hovered_files = vec![egui::HoveredFile {
            path: Some("/tmp/photo.png".into()),
            ..Default::default()
        }];
        harness.run_steps(2);
    }

    fn tile(harness: &egui_kittest::Harness<'static, AppState>, id: &str) -> Rect {
        let id = egui::Id::new(("folder-tile", id));
        harness.ctx.read_response(id).expect("it is drawn").rect
    }

    /// Carry what is at `from` to `to` and let it go there: what the ghost said, and what was
    /// asked for.
    fn carry(
        harness: &mut egui_kittest::Harness<'static, AppState>,
        from: Pos2,
        to: Pos2,
    ) -> (Option<Over>, Vec<Command>) {
        harness.state_mut().pending.clear();
        harness.hover_at(from);
        harness.step();
        harness.drag_at(from);
        harness.step();
        for at in [from + vec2(12.0, 0.0), to, to] {
            harness.hover_at(at);
            harness.step();
        }
        let over = harness.state().drag.over.clone();
        harness.drop_at(to);
        harness.run_steps(2);
        assert!(!harness.state().drag.is_active());
        let asked = harness.state_mut().pending.drain(..);
        let moves = |c: &Command| matches!(c, Command::MoveFolder(..) | Command::MoveTo(..));
        (over, asked.filter(moves).collect())
    }

    /// Only files could be dragged, and only onto a folder that is shown: a folder stayed
    /// where it was made.
    #[test]
    fn a_folder_is_dragged_into_another_one_and_up_the_path() {
        let mut harness = window();
        let (one, two) = (
            tile(&harness, "one").center(),
            tile(&harness, "two").center(),
        );
        let (over, asked) = carry(&mut harness, two, one);
        assert!(over.unwrap().accepts);
        let to_one = Some("one".to_string());
        assert_eq!(asked, [Command::MoveFolder("two".into(), to_one.clone())]);

        // Let go over itself, and over the shelf of the files that are in none.
        let beside = two + vec2(20.0, 4.0);
        assert_eq!(carry(&mut harness, two, beside), (None, Vec::new()));
        let shelf = tile(&harness, "root").center();
        assert_eq!(carry(&mut harness, two, shelf), (None, Vec::new()));

        // Inside "one": "two" up to the top, and a file, which has no place there, does not go.
        let space = &mut harness.state_mut().space;
        space.folders[1].parent_id = to_one.clone();
        space.folders[1].depth = 1;
        space.current_folder = to_one;
        harness.run_steps(2);
        let crumb = |harness: &egui_kittest::Harness<'static, AppState>, id: Option<&str>| {
            let id = egui::Id::new(("crumb", id.map(str::to_string)));
            let path = harness.ctx.read_response(id).expect("it is drawn");
            path.rect.center()
        };
        let (top, here) = (crumb(&harness, None), crumb(&harness, Some("one")));
        let two = tile(&harness, "two").center();
        let (over, asked) = carry(&mut harness, two, top);
        assert_eq!(over.unwrap().hint, t(port::MySpaceDragToTop));
        assert_eq!(asked, [Command::MoveFolder("two".into(), None)]);
        let (over, asked) = carry(&mut harness, two, here);
        assert_eq!(over.unwrap().hint, t(s::MySpace_DragMoveAlreadyHere));
        assert_eq!(asked, Vec::new());
        let card = egui::Id::new(("cloud-card", "a"));
        let card = harness.ctx.read_response(card).expect("it is drawn").rect;
        assert_eq!(carry(&mut harness, card.center(), top).1, Vec::new());
        let (_, asked) = carry(&mut harness, card.center(), two);
        let to_two = Some("two".to_string());
        assert_eq!(asked, [Command::MoveTo(vec!["a".into()], to_two)]);
    }

    /// Escape calls a drag off, as everywhere. It only took the selection away, and the files
    /// went where they were let go.
    #[test]
    fn escape_calls_a_drag_off() {
        let mut harness = window();
        let ctx = harness.ctx.clone();
        let one = tile(&harness, "one").center();
        let card = egui::Id::new(("cloud-card", "a"));
        let card = harness.ctx.read_response(card).expect("it is drawn").rect;
        for from in [card.center(), tile(&harness, "two").center()] {
            harness.state_mut().pending.clear();
            harness.hover_at(from);
            harness.step();
            harness.drag_at(from);
            harness.step();
            let selected = harness.state().space.selected_ids();
            for at in [from + vec2(12.0, 0.0), one, one] {
                harness.hover_at(at);
                harness.step();
            }
            assert!(harness.state().drag.is_active());
            let state = harness.state_mut();
            state.my_space_key(&ctx, egui::Key::Escape, Modifiers::NONE);
            harness.run_steps(2);
            assert!(!harness.state().drag.is_active());
            assert_eq!(harness.state().space.selected_ids(), selected);
            harness.drop_at(one);
            harness.run_steps(2);
            let moves = |c: &Command| matches!(c, Command::MoveFolder(..) | Command::MoveTo(..));
            let pending = &harness.state().pending;
            assert!(!pending.iter().any(moves), "{pending:?}");
        }
    }

    /// The system tells nothing of the pointer during a drag from Finder, and a file let go
    /// over a folder went to the one that was open.
    #[test]
    fn a_file_from_finder_goes_to_the_folder_it_is_over() {
        let mut harness = window();
        let under = |harness: &egui_kittest::Harness<'static, AppState>| {
            harness.state().folder_under_drop().map(str::to_string)
        };
        let at = tile(&harness, "two").center();
        hold(&mut harness, at);
        assert_eq!(under(&harness).as_deref(), Some("two"));
        assert!(harness.state().is_drop_target("two"));

        // Beside it, and over the shelf of the files that are in none: the whole window.
        let at = tile(&harness, "two").right_top() + vec2(6.0, 20.0);
        hold(&mut harness, at);
        assert_eq!(under(&harness), None);
        assert!(harness.state().drop_hover);
        let at = tile(&harness, "root").center();
        hold(&mut harness, at);
        assert_eq!(under(&harness), None);

        // Taken away again, nothing is left of it; let go, it goes there.
        let at = tile(&harness, "one").center();
        hold(&mut harness, at);
        harness.input_mut().hovered_files.clear();
        harness.step();
        assert_eq!(under(&harness), None);
        assert!(!harness.state().drop_hover);
        hold(&mut harness, at);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("photo.txt");
        std::fs::write(&file, "a").unwrap();
        let input = harness.input_mut();
        input.hovered_files.clear();
        input.dropped_files.push(std::sync::Arc::new(Dropped(file)));
        harness.step();
        let tasks = &harness.state().uploads.tasks.tasks;
        assert_eq!(tasks.len(), 1);
        let settings = tasks[0].info().settings;
        assert_eq!(settings.modlight_folder_id.as_deref(), Some("one"));
    }

    #[test]
    fn what_was_under_the_files_says_where_they_go() {
        let state = offline_state();
        for (on, folder, my_space) in [
            (DroppedOn::Folder("one".into()), Some("one"), true),
            (DroppedOn::MySpace, None, true),
            (DroppedOn::Window, None, false),
        ] {
            let settings = state.settings_of_drop(on);
            assert_eq!(settings.modlight_folder_id.as_deref(), folder);
            assert_eq!(settings.modlight_only, my_space);
        }
    }

    #[test]
    fn the_pointer_is_found_in_the_window() {
        let inside = Rect::from_min_size(pos2(100.0, 60.0), vec2(900.0, 600.0));
        let pointer = if cfg!(target_os = "macos") {
            (150, 80)
        } else {
            (300, 160)
        };
        let at = pointer_in_window(pointer, inside, 2.0, 2.0);
        assert_eq!(at, pos2(50.0, 20.0));
    }
}

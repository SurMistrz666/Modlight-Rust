//! `Core/History`: undo and redo with mementos, exactly as `EditorHistory` keeps them.
//!
//! - An annotations memento holds deep copies of the annotations and the selected id.
//! - A canvas memento (before crop, cut-out, image operations) also holds the image.
//! - At most 50 mementos are kept, and at most 5 of them with an image; the limits apply
//!   from the newest down, and everything older than the first one dropped goes with it.
//! - A new memento clears the redo stack. Undo of an annotations memento saves the
//!   current annotations for redo; undo of a canvas memento saves the whole state.
//!
//! Not upstream: a change of an annotation that is already there (moved, resized, turned,
//! restyled, retyped) is a step of its own, an *edit*. Upstream recorded none of them, so
//! undoing took the last addition away instead of the move just made, and the move with
//! it. Edits have a limit of their own, so they never push out a step upstream would keep.

use std::sync::Arc;
use std::time::{Duration, Instant};

use image::RgbaImage;

use crate::model::{Annotation, AnnotationId};

pub const MAX_CANVAS_MEMENTOS: usize = 5;
pub const MAX_ANNOTATION_MEMENTOS: usize = 50;
pub const MAX_EDIT_MEMENTOS: usize = 100;

/// Changes of the same thing this close together are one step: clicks on a stepper,
/// arrow keys, a digit typed after another.
const SAME_EDIT_WITHIN: Duration = Duration::from_millis(1000);

/// What an edit changed. Changes of the same thing made in one go make one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditKey {
    pub annotation: AnnotationId,
    pub what: &'static str,
}

/// The edit whose "before" is the newest step, while more of it may come.
#[derive(Clone, Copy, Debug)]
struct OpenEdit {
    key: EditKey,
    at: Instant,
    /// The pointer has not been let go since the last change.
    held: bool,
    /// The first change is still to come, however long it takes.
    awaited: bool,
}

/// `EditorMemento`.
#[derive(Clone, Debug)]
pub struct Memento {
    pub annotations: Vec<Annotation>,
    pub canvas_size: (f32, f32),
    pub canvas: Option<Arc<RgbaImage>>,
    pub selected: Option<AnnotationId>,
    /// The step is an edit of what was there (see the module's comment).
    pub edit: bool,
}

#[derive(Default, Debug)]
pub struct History {
    undo: Vec<Memento>,
    redo: Vec<Memento>,
    open_edit: Option<OpenEdit>,
}

impl History {
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// The next undo takes back an edit, so what it was made on is still there after it.
    pub fn undoes_an_edit(&self) -> bool {
        self.undo.last().is_some_and(|m| m.edit)
    }

    pub fn redoes_an_edit(&self) -> bool {
        self.redo.last().is_some_and(|m| m.edit)
    }

    /// True when a change of `key` made at `now` belongs to the step the history already
    /// has: nothing to record.
    pub fn continues_edit(&mut self, key: EditKey, now: Instant) -> bool {
        match &mut self.open_edit {
            Some(open)
                if open.key == key
                    && (open.held
                        || open.awaited
                        || now.saturating_duration_since(open.at) < SAME_EDIT_WITHIN) =>
            {
                open.at = now;
                open.held = true;
                open.awaited = false;
                true
            }
            _ => false,
        }
    }

    /// Records the state before an edit.
    pub fn add_edit(&mut self, key: EditKey, now: Instant, memento: Memento) {
        self.undo.push(Memento {
            edit: true,
            ..memento
        });
        if self.undo.iter().filter(|m| m.edit).count() > MAX_EDIT_MEMENTOS
            && let Some(oldest) = self.undo.iter().position(|m| m.edit)
        {
            // Every memento holds the whole state, so leaving one out only joins its step
            // with the one before it.
            self.undo.remove(oldest);
        }
        self.redo.clear();
        self.open_edit = Some(OpenEdit {
            key,
            at: now,
            held: true,
            awaited: false,
        });
    }

    /// The first change of `key` finishes the newest step (the text of a balloon that was
    /// just drawn), unless something else is changed before it.
    pub fn await_edit(&mut self, key: EditKey, now: Instant) {
        self.open_edit = Some(OpenEdit {
            key,
            at: now,
            held: false,
            awaited: true,
        });
    }

    /// The pointer is up: only what follows shortly still belongs to the last edit.
    pub fn release_edit(&mut self) {
        if let Some(open) = &mut self.open_edit {
            open.held = false;
        }
    }

    /// The next change is a step of its own, whatever it is.
    pub fn close_edit(&mut self) {
        self.open_edit = None;
    }

    /// The state before the edit that is being made, taken off the steps; nothing when none
    /// is open or it has not changed anything yet.
    pub fn take_open_edit(&mut self) -> Option<Memento> {
        let open = self.open_edit.take()?;
        if open.awaited {
            return None;
        }
        self.undo.pop()
    }

    /// `AddMemento`: push, apply the limits newest first, clear redo.
    pub fn add(&mut self, memento: Memento) {
        self.open_edit = None;
        self.undo.push(memento);
        let mut kept = 0usize;
        let mut kept_canvas = 0usize;
        // Walk from the newest (end) to the oldest (start).
        let mut cut_at: Option<usize> = None;
        for index in (0..self.undo.len()).rev() {
            let m = &self.undo[index];
            if m.edit {
                continue;
            }
            let keep = if kept < MAX_ANNOTATION_MEMENTOS {
                if m.canvas.is_some() {
                    if kept_canvas < MAX_CANVAS_MEMENTOS {
                        kept_canvas += 1;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                }
            } else {
                false
            };
            if keep {
                kept += 1;
            } else {
                cut_at = Some(index);
                break;
            }
        }
        if let Some(index) = cut_at {
            // Discard this one and everything older (history is linear).
            self.undo.drain(..=index);
        }
        self.redo.clear();
    }

    pub fn pop_undo(&mut self) -> Option<Memento> {
        self.open_edit = None;
        self.undo.pop()
    }

    pub fn pop_redo(&mut self) -> Option<Memento> {
        self.open_edit = None;
        self.redo.pop()
    }

    pub fn push_redo(&mut self, memento: Memento) {
        self.redo.push(memento);
    }

    /// Redo pushes straight onto the undo stack, without the limits (as upstream does).
    pub fn push_undo_raw(&mut self, memento: Memento) {
        self.undo.push(memento);
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.open_edit = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memento(canvas: bool) -> Memento {
        Memento {
            annotations: Vec::new(),
            canvas_size: (1.0, 1.0),
            canvas: canvas.then(|| Arc::new(RgbaImage::new(1, 1))),
            selected: None,
            edit: false,
        }
    }

    const MOVE: EditKey = EditKey {
        annotation: 1,
        what: "move",
    };

    /// One drag, a slider held down, a run of clicks on a stepper: one step each.
    #[test]
    fn changes_of_the_same_thing_in_one_go_are_one_step() {
        let mut h = History::default();
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        assert!(!h.continues_edit(MOVE, at(0)));
        h.add_edit(MOVE, at(0), memento(false));
        // Held down: however long the pause.
        assert!(h.continues_edit(MOVE, at(5000)));
        h.release_edit();
        assert!(h.continues_edit(MOVE, at(5900)));
        h.release_edit();
        assert!(!h.continues_edit(MOVE, at(7000)));
        // Another annotation, or another of its settings, is another step.
        h.add_edit(MOVE, at(7000), memento(false));
        assert!(!h.continues_edit(
            EditKey {
                annotation: 2,
                ..MOVE
            },
            at(7001)
        ));
        assert!(!h.continues_edit(
            EditKey {
                what: "color",
                ..MOVE
            },
            at(7001)
        ));
        // So is the same change after an undo, after another step, or once it was closed.
        h.close_edit();
        assert!(!h.continues_edit(MOVE, at(7002)));
        h.add_edit(MOVE, at(7002), memento(false));
        h.add(memento(false));
        assert!(!h.continues_edit(MOVE, at(7003)));
        h.add_edit(MOVE, at(7003), memento(false));
        h.pop_undo();
        assert!(!h.continues_edit(MOVE, at(7004)));
    }

    /// A long run of moves takes nothing from the steps upstream keeps.
    #[test]
    fn edits_never_push_out_the_other_steps() {
        let mut h = History::default();
        let t = Instant::now();
        for _ in 0..50 {
            h.add(memento(false));
        }
        for _ in 0..3 * MAX_EDIT_MEMENTOS {
            h.add_edit(MOVE, t, memento(false));
        }
        assert_eq!(h.undo_len(), 50 + MAX_EDIT_MEMENTOS);
        h.add(memento(false));
        // The oldest of the 51 is gone, as upstream drops it.
        assert_eq!(h.undo_len(), 50 + MAX_EDIT_MEMENTOS);
        let mut steps = 0;
        while let Some(m) = h.pop_undo() {
            steps += usize::from(!m.edit);
        }
        assert_eq!(steps, 50);
    }

    #[test]
    fn keeps_fifty_annotation_mementos() {
        let mut h = History::default();
        for _ in 0..60 {
            h.add(memento(false));
        }
        assert_eq!(h.undo_len(), 50);
    }

    #[test]
    fn a_sixth_canvas_memento_drops_everything_older() {
        let mut h = History::default();
        h.add(memento(false));
        for _ in 0..5 {
            h.add(memento(true));
        }
        h.add(memento(false));
        assert_eq!(h.undo_len(), 7);
        h.add(memento(true));
        // The newest canvas memento, the annotation one, then four canvas mementos: the
        // fifth older canvas memento and the first annotation memento are discarded.
        assert_eq!(h.undo_len(), 6);
    }

    #[test]
    fn new_memento_clears_redo() {
        let mut h = History::default();
        h.push_redo(memento(false));
        assert!(h.can_redo());
        h.add(memento(false));
        assert!(!h.can_redo());
    }
}

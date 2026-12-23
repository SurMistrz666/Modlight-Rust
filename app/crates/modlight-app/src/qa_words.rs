//! What is wrong with the words of a drawn screen, found from its shapes instead of by
//! eye: a label cut short, words that reach out of their place sideways, two texts over
//! one another, and words that hardly stand out from what is behind them.
//! `tests/words.rs` goes through every screen in both languages with it.

use egui::epaint::{ClippedShape, Shape, TextShape};
use egui::{Color32, Rect};

use crate::theme::contrast;

/// One line of a text on the screen.
struct Word {
    text: String,
    /// The part of it that is inside its place.
    seen: Rect,
}

/// `over` painted on `under`.
fn painted(under: Color32, over: Color32) -> Color32 {
    let rest = 1.0 - over.a() as f32 / 255.0;
    let part = |u: u8, o: u8| (o as f32 + u as f32 * rest).round().min(255.0) as u8;
    Color32::from_rgb(
        part(under.r(), over.r()),
        part(under.g(), over.g()),
        part(under.b(), over.b()),
    )
}

/// The problems of a frame, each on a line of its own: `kind: text`.
pub fn problems(shapes: &[ClippedShape]) -> Vec<String> {
    let mut found = Finder::default();
    for clipped in shapes {
        found.visit(&clipped.shape, clipped.clip_rect);
    }
    found.half_covered();
    found.problems.sort();
    found.problems.dedup();
    found.problems
}

/// The texts of a frame, as they were written.
pub fn texts(shapes: &[ClippedShape]) -> Vec<String> {
    fn visit(shape: &Shape, texts: &mut Vec<String>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, texts)),
            Shape::Text(text) => texts.push(text.galley.text().to_string()),
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for clipped in shapes {
        visit(&clipped.shape, &mut texts);
    }
    texts.sort();
    texts.dedup();
    texts
}

/// An area of one colour, or of about one.
struct Area {
    rect: Rect,
    /// As it looks, on what was there before; `None` for a picture.
    color: Option<Color32>,
    /// Whether nothing under it is seen.
    solid: bool,
    /// How many words were drawn before it.
    after: usize,
}

#[derive(Default)]
struct Finder {
    words: Vec<Word>,
    areas: Vec<Area>,
    problems: Vec<String>,
}

impl Finder {
    fn visit(&mut self, shape: &Shape, clip: Rect) {
        match shape {
            Shape::Vec(shapes) => {
                for shape in shapes {
                    self.visit(shape, clip);
                }
            }
            Shape::Rect(rect) if rect.brush.is_some() => {
                self.area(rect.rect.intersect(clip), None, rect.fill.a() == 255);
            }
            Shape::Rect(rect) if rect.fill.a() > 0 && rect.blur_width < 1.0 => {
                self.area(
                    rect.rect.intersect(clip),
                    Some(rect.fill),
                    rect.fill.a() == 255,
                );
            }
            Shape::Mesh(mesh) if !mesh.vertices.is_empty() => {
                let area = mesh.calc_bounds().intersect(clip);
                let solid = mesh.vertices.iter().all(|v| v.color.a() == 255);
                let count = mesh.vertices.len() as u32;
                let sum = mesh.vertices.iter().fold([0u32; 4], |sum, v| {
                    let c = v.color.to_array();
                    std::array::from_fn(|i| sum[i] + c[i] as u32)
                });
                let [r, g, b, a] = sum.map(|part| (part / count) as u8);
                let plain = mesh.texture_id == egui::TextureId::default();
                let color = Color32::from_rgba_premultiplied(r, g, b, a);
                self.area(area, plain.then_some(color), solid);
            }
            Shape::Circle(circle) if circle.fill.a() > 0 => {
                let area =
                    Rect::from_center_size(circle.center, egui::Vec2::splat(circle.radius * 1.6));
                self.area(
                    area.intersect(clip),
                    Some(circle.fill),
                    circle.fill.a() == 255,
                );
            }
            Shape::Path(path) if path.closed && path.fill.a() > 0 => {
                let area = Rect::from_points(&path.points);
                self.area(area.intersect(clip), Some(path.fill), path.fill.a() == 255);
            }
            Shape::Text(text) => self.text(text, clip),
            _ => {}
        }
    }

    fn area(&mut self, rect: Rect, color: Option<Color32>, solid: bool) {
        if !rect.is_positive() {
            return;
        }
        let color = match color {
            Some(color) if !solid => self.behind(rect).map(|under| painted(under, color)),
            color => color,
        };
        self.areas.push(Area {
            rect,
            color,
            solid,
            after: self.words.len(),
        });
    }

    /// Words that something drawn after them covers in part.
    fn half_covered(&mut self) {
        for (index, word) in self.words.iter().enumerate() {
            let later = |area: &&Area| area.solid && area.after > index;
            if self
                .areas
                .iter()
                .filter(later)
                .any(|a| a.rect.expand(1.0).contains_rect(word.seen))
            {
                continue;
            }
            let part = self.areas.iter().filter(later).find_map(|area| {
                let both = area.rect.intersect(word.seen);
                (both.is_positive() && both.width() > 3.0 && both.height() > 3.0)
                    .then(|| both.area() / word.seen.area())
            });
            if let Some(part) = part {
                self.problems
                    .push(format!("covered {:.0}%: {}", part * 100.0, word.text));
            }
        }
    }

    /// The colour behind `rect` so far, if there is one.
    fn behind(&self, rect: Rect) -> Option<Color32> {
        let under = |area: &&Area| area.rect.expand(0.5).contains_rect(rect);
        self.areas.iter().rev().find(under)?.color
    }

    fn text(&mut self, shape: &TextShape, clip: Rect) {
        let all = shape.galley.text().trim();
        if all.is_empty() || shape.opacity_factor < 0.05 {
            return;
        }
        let whole = shape.visual_bounding_rect();
        if !whole.is_positive() || !clip.intersects(whole) {
            return;
        }
        let icon = all.chars().all(|c| ('\u{e000}'..='\u{f8ff}').contains(&c));
        let name: String = if icon {
            format!("<icon {:x}>", all.chars().next().unwrap_or(' ') as u32)
        } else {
            all.replace('\n', " / ")
        };
        if shape.galley.elided {
            let own = modlight_core::l10n::is_own_text(all);
            let kind = if own { "short" } else { "short data" };
            self.problems.push(format!("{kind}: {name}"));
        }
        let (left, right) = (clip.left() - whole.left(), whole.right() - clip.right());
        if left > 1.0 || right > 1.0 {
            self.problems
                .push(format!("cut by {:.0}: {name}", left.max(right)));
        }
        let color = shape.override_text_color.or_else(|| {
            let section = shape.galley.job.sections.first()?;
            Some(section.format.color)
        });
        let color = match color {
            Some(Color32::PLACEHOLDER) | None => shape.fallback_color,
            Some(color) => color,
        };
        for row in &shape.galley.rows {
            let line = row
                .visuals
                .mesh_bounds
                .translate(row.pos.to_vec2() + shape.pos.to_vec2());
            let seen = line.intersect(clip);
            if !line.is_positive() || !seen.is_positive() {
                continue;
            }
            for (index, other) in self.words.iter().enumerate() {
                let both = other.seen.intersect(seen);
                if !both.is_positive() || both.width() < 2.0 || both.height() < 2.0 {
                    continue;
                }
                let share = both.area() / other.seen.area().min(seen.area());
                let covered = self.areas.iter().any(|area| {
                    area.solid && area.after > index && area.rect.expand(1.0).contains_rect(both)
                });
                if share > 0.12 && !covered && other.text != name {
                    self.problems
                        .push(format!("over one another: {} | {name}", other.text));
                }
            }
            self.words.push(Word {
                text: name.clone(),
                seen,
            });
            if !icon
                && color.a() > 200
                && let Some(back) = self.behind(seen)
            {
                let ratio = contrast(color, back);
                if ratio < 2.5 {
                    self.problems.push(format!(
                        "faint {ratio:.1} ({} on {}): {name}",
                        color.to_hex(),
                        back.to_hex()
                    ));
                }
            }
        }
    }
}

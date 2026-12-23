//! Not upstream: the private data of the picture (addresses, numbers, passwords) covered in
//! one go. The host reads the picture's text and says where such things are; here they get a
//! blur or a pixelation each, in one undo step.

use image::RgbaImage;
use modlight_core::l10n::{Arg, format, port, t};
use modlight_core::read_text::Place;

use crate::geom::{Point, Rect};
use crate::model::{Annotation, EditorTool, EffectKind};
use crate::ui::icons;

use super::{Editor, EditorConfig, NOTIFICATION_DURATION, Notification, Request, input, tools};

/// How long "looking" stays: reading a large picture takes seconds, the first one of a day
/// longer (the system prepares its engine).
const LOOKING: std::time::Duration = std::time::Duration::from_secs(180);
/// What was covered is said a little longer than other things: there is more to read.
const TOLD: std::time::Duration = std::time::Duration::from_secs(6);

/// What the host found.
#[derive(Clone, Debug, PartialEq)]
pub struct PrivateData {
    /// Of which picture (`EditorCore::generation`).
    pub generation: u64,
    pub places: Vec<Place>,
    /// The kinds of them, in words.
    pub kinds: String,
}

/// The picture with these places pixelated for good; `None` when there is nothing to cover. For
/// a capture that nobody opens in the editor.
pub fn covered(image: &RgbaImage, places: &[Place]) -> Option<RgbaImage> {
    let mut editor = Editor::new(Default::default(), EditorConfig::default());
    editor.load_image(image.clone(), None);
    (editor.cover_places(EffectKind::Pixelate, places) > 0).then(|| editor.snapshot())?
}

impl Editor {
    /// Asks the host where the private data is. What covers it is the tool in hand when it
    /// is the pixelation, else the blur.
    pub fn cover_private_data(&mut self) {
        if self.covering.is_some() || !self.has_image() {
            return;
        }
        input::commit_text_edit(self);
        self.covering = Some(match self.tools.active_tool {
            EditorTool::Pixelate => EffectKind::Pixelate,
            _ => EffectKind::Blur,
        });
        self.requests.push(Request::FindPrivateData);
        self.say(t(port::PrivateDataLooking), LOOKING);
    }

    /// Whether the host is still looking.
    pub fn is_covering(&self) -> bool {
        self.covering.is_some()
    }

    /// The host's answer to [`Request::FindPrivateData`].
    pub fn private_data_found(&mut self, found: Result<PrivateData, String>) {
        let Some(effect) = self.covering else {
            return;
        };
        let found = match found {
            // Cropped or turned meanwhile: the places are of another picture.
            Ok(found) if found.generation != self.core.generation() => {
                self.requests.push(Request::FindPrivateData);
                return;
            }
            Ok(found) => found,
            Err(error) => {
                self.covering = None;
                let text = format(t(port::PrivateDataFailed), &[Arg::from(error.as_str())]);
                self.say(&text, TOLD);
                return;
            }
        };
        self.covering = None;
        if found.places.is_empty() {
            self.say(t(port::PrivateDataNone), TOLD);
            return;
        }
        let covered = self.cover_places(effect, &found.places);
        if covered == 0 {
            self.say(t(port::PrivateDataAlready), NOTIFICATION_DURATION);
            return;
        }
        let text = format(
            t(port::PrivateDataCovered),
            &[Arg::from(covered as i64), Arg::from(found.kinds.as_str())],
        );
        self.say(&text, TOLD);
    }

    /// Lays the effect over the places that are not covered yet; says how many there were.
    fn cover_places(&mut self, effect: EffectKind, places: &[Place]) -> usize {
        let Some(source) = self.core.source().cloned() else {
            return 0;
        };
        let new: Vec<Rect> = (places.iter())
            .filter_map(|place| text_at(&source, place))
            .filter(|r| !self.core.annotations().iter().any(|a| hides(a, r)))
            .collect();
        if new.is_empty() {
            return 0;
        }
        let (tool, share) = tool_and_share(effect);
        let set = match effect {
            EffectKind::Pixelate => self.options.pixelate_strength,
            _ => self.options.blur_strength,
        };
        let amounts = amounts(&new, share);
        let annotations: Vec<Annotation> = (new.iter().zip(amounts))
            .map(|(r, amount)| {
                let mut a = Annotation::effect(effect);
                let edge = (r.height() * 0.15).max(2.0);
                a.start = Point::new(
                    (r.left - edge).max(0.0).floor(),
                    (r.top - edge).max(0.0).floor(),
                );
                a.end = Point::new(
                    (r.right + edge).min(source.width() as f32).ceil(),
                    (r.bottom + edge).min(source.height() as f32).ceil(),
                );
                if let Some(data) = a.effect_data_mut() {
                    data.amount = set.max(amount).min(tools::max_effect_strength(tool));
                }
                a
            })
            .collect();
        let ids: Vec<_> = annotations.iter().map(|a| a.id).collect();
        // Over the other effects (a magnifier shows the picture as it is), under what was
        // drawn: an arrow that points at an address still does.
        let list = self.core.annotations();
        let effects = list.iter().rposition(Annotation::is_effect);
        let drawn = list.iter().position(|a| !a.is_effect());
        let index = effects.map_or(0, |i| i + 1);
        self.core
            .insert_annotations(index.max(drawn.unwrap_or(list.len())), annotations);
        for id in &ids {
            self.refresh_effect(*id);
        }
        self.pump();
        ids.len()
    }

    /// A notice the option about notices does not switch off: it is the only answer.
    fn say(&mut self, text: &str, duration: std::time::Duration) {
        self.notification = Some(Notification {
            message: text.to_string(),
            icon: Some(icons::PRIVATE_DATA),
            shown_at: std::time::Instant::now(),
            duration,
            hovered: false,
            closing_since: None,
        });
        self.invalidate();
    }
}

/// The tool of an effect, and how strong it has to be for the height of the words under it.
fn tool_and_share(effect: EffectKind) -> (EditorTool, f32) {
    match effect {
        EffectKind::Pixelate => (EditorTool::Pixelate, 0.9),
        _ => (EditorTool::Blur, 0.5),
    }
}

/// Whether nobody can read what is at the place because of this annotation: a blur or a
/// pixelation over all of it, as strong as one laid there now would be. A weak one, or one
/// turned off the words, had them called covered while they could be read.
fn hides(a: &Annotation, place: &Rect) -> bool {
    let (Some(effect @ (EffectKind::Blur | EffectKind::Pixelate)), Some(data)) =
        (a.effect_kind(), a.effect_data())
    else {
        return false;
    };
    let (tool, share) = tool_and_share(effect);
    let cover = a.bounds();
    let corners = [
        Point::new(place.left, place.top),
        Point::new(place.right, place.top),
        Point::new(place.left, place.bottom),
        Point::new(place.right, place.bottom),
    ];
    data.amount >= (place.height() * share).min(tools::max_effect_strength(tool))
        && (corners.iter())
            .map(|p| p.rotate_around(cover.center(), -a.rotation))
            .all(|p| cover.contains_inclusive(p))
}

/// How strong the effect has to be over each of the places, for nobody to read back what is
/// there: a blur that makes one of two letters, a block of about two. Each strength is a
/// copy of the whole picture, so there are three at most: the highest place's, and those of
/// places half and a quarter as high.
fn amounts(places: &[Rect], share: f32) -> Vec<f32> {
    let highest = places.iter().map(|r| r.height()).fold(1.0, f32::max);
    let class = |r: &Rect| (highest / r.height().max(1.0)).log2().min(2.0) as i32;
    let of_class = |c: i32| {
        let heights = places.iter().filter(|r| class(r) == c).map(|r| r.height());
        (heights.fold(1.0, f32::max) * share).ceil()
    };
    places.iter().map(|r| of_class(class(r))).collect()
}

/// The place in pixels, without the empty rows and columns the engine put around the text
/// and without the edge of the line above or below. `None` when it is outside the picture.
fn text_at(source: &RgbaImage, place: &Place) -> Option<Rect> {
    let (width, height) = source.dimensions();
    let at = |part: f32, all: u32| (part * all as f32).clamp(0.0, all as f32);
    let (left, right) = (
        at(place.left, width) as u32,
        at(place.right, width).ceil() as u32,
    );
    let (top, bottom) = (
        at(place.top, height) as u32,
        at(place.bottom, height).ceil() as u32,
    );
    if left >= right || top >= bottom {
        return None;
    }
    // What most of the edge has is what the text stands on.
    let mut edge: Vec<[u8; 4]> = (left..right)
        .flat_map(|x| [(x, top), (x, bottom - 1)])
        .chain((top..bottom).flat_map(|y| [(left, y), (right - 1, y)]))
        .map(|(x, y)| source.get_pixel(x, y).0)
        .collect();
    edge.sort_unstable();
    let ground = (edge.chunk_by(|a, b| a == b)).max_by_key(|same| same.len())?[0];
    let marked = |x: u32, y: u32| {
        let p = source.get_pixel(x, y).0;
        (0..4).map(|i| p[i].abs_diff(ground[i]) as u32).sum::<u32>() > 24
    };
    let rows: Vec<bool> = (top..bottom)
        .map(|y| (left..right).any(|x| marked(x, y)))
        .collect();
    let (first, last) = middle_line(&rows)?;
    let (from, to) = (top + first as u32, top + last as u32 + 1);
    let column = |x: &u32| (from..to).any(|y| marked(*x, y));
    Some(Rect {
        left: (left..right).find(column)? as f32,
        top: from as f32,
        right: (left..right).rev().find(column)? as f32 + 1.0,
        bottom: to as f32,
    })
    .or(Some(Rect {
        left: left as f32,
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
    }))
}

/// The first and the last row of the line in the middle: marks beyond a clear gap in the
/// outer third belong to another line.
fn middle_line(rows: &[bool]) -> Option<(usize, usize)> {
    let gap = (rows.len() / 10).max(2);
    let third = rows.len() / 3;
    let clear = |from: usize| rows[from..from + gap].iter().all(|marked| !marked);
    let from = (0..third.saturating_sub(gap))
        .rev()
        .find(|i| clear(*i))
        .unwrap_or(0);
    let until = (rows.len() - third..rows.len().saturating_sub(gap))
        .find(|i| clear(*i))
        .map_or(rows.len(), |i| i + gap);
    let first = (from..until).find(|i| rows[*i])?;
    let last = (from..until).rev().find(|i| rows[*i])?;
    Some((first, last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::EditorConfig;
    use image::Rgba;

    /// White, with black bars where words would be: x, y, width and height of each.
    fn page(words: &[[u32; 4]]) -> RgbaImage {
        let mut page = RgbaImage::from_pixel(400, 200, Rgba([255, 255, 255, 255]));
        for [x, y, w, h] in words {
            for (x, y) in (*y..y + h).flat_map(|y| (*x..x + w).map(move |x| (x, y))) {
                // Strokes, not a block: something to smear.
                if x % 4 < 2 {
                    page.put_pixel(x, y, Rgba([0, 0, 0, 255]));
                }
            }
        }
        page
    }

    fn place(x: f32, y: f32, w: f32, h: f32) -> Place {
        Place {
            left: x / 400.0,
            top: y / 200.0,
            right: (x + w) / 400.0,
            bottom: (y + h) / 200.0,
        }
    }

    fn editor(words: &[[u32; 4]], tool: EditorTool) -> Editor {
        let mut editor = Editor::new(Default::default(), EditorConfig::default());
        editor.load_image(page(words), None);
        editor.select_tool(tool);
        editor.take_requests();
        editor
    }

    fn answer(editor: &mut Editor, places: Vec<Place>) {
        let generation = editor.core.generation();
        editor.private_data_found(Ok(PrivateData {
            generation,
            places,
            kinds: "e-mail".into(),
        }));
    }

    #[test]
    fn what_was_found_is_covered_in_one_step() {
        let words = [[40, 50, 100, 16], [200, 120, 80, 16]];
        let mut e = editor(&words, EditorTool::Pixelate);
        e.cover_private_data();
        e.cover_private_data();
        assert_eq!(e.take_requests(), [Request::FindPrivateData]);
        assert!(e.is_covering());
        // As loose as an engine's boxes are.
        answer(
            &mut e,
            vec![
                place(32.0, 42.0, 116.0, 32.0),
                place(196.0, 116.0, 90.0, 24.0),
            ],
        );
        assert!(!e.is_covering());
        let covers = e.core.annotations();
        assert_eq!(covers.len(), 2);
        assert!(
            covers
                .iter()
                .all(|a| a.effect_kind() == Some(EffectKind::Pixelate))
        );
        let first = covers[0].bounds();
        assert!(first.left <= 40.0 && first.right >= 138.0, "{first:?}");
        assert!(first.top >= 46.0 && first.top <= 50.0, "{first:?}");
        assert!(first.bottom >= 66.0 && first.bottom <= 70.0, "{first:?}");
        // Blocks as high as the words, whatever the tool is set to.
        assert!(covers[0].effect_data().unwrap().amount >= 14.0);
        let picture = e.snapshot().unwrap();
        let stroke = |x: u32| picture.get_pixel(x, 58).0;
        assert!(
            (40..138).any(|x| stroke(x) == stroke(x + 2)),
            "the strokes are gone"
        );
        assert!(e.is_dirty);
        e.undo();
        assert_eq!(e.core.annotations().len(), 0, "one step");
    }

    #[test]
    fn the_same_place_is_covered_once() {
        let mut e = editor(&[[40, 50, 100, 16]], EditorTool::Blur);
        for (round, message) in [port::PrivateDataCovered, port::PrivateDataAlready]
            .iter()
            .enumerate()
        {
            e.cover_private_data();
            answer(&mut e, vec![place(38.0, 48.0, 104.0, 20.0)]);
            assert_eq!(e.core.annotations().len(), 1, "round {round}");
            let start = t(*message).split('{').next().unwrap();
            let said = &e.notification.as_ref().unwrap().message;
            assert!(said.starts_with(start), "{said}");
        }
    }

    /// A blur too weak to hide the words, or one turned off them, does not cover them. The
    /// notice said they were covered already, and they could be read.
    #[test]
    fn what_can_still_be_read_is_not_covered_already() {
        for (amount, rotation, covers) in [(1.0, 0.0, 2), (30.0, 90.0, 2), (30.0, 0.0, 1)] {
            let mut e = editor(&[[40, 50, 100, 16]], EditorTool::Blur);
            let mut weak = Annotation::effect(EffectKind::Blur);
            (weak.start, weak.end) = (Point::new(20.0, 30.0), Point::new(160.0, 90.0));
            weak.effect_data_mut().unwrap().amount = amount;
            weak.rotation = rotation;
            e.core.add_annotation(weak);
            for _ in 0..2 {
                e.cover_private_data();
                answer(&mut e, vec![place(38.0, 48.0, 104.0, 20.0)]);
                let now = e.core.annotations().len();
                assert_eq!(now, covers, "strength {amount}, turned {rotation}");
            }
        }
    }

    /// The answer is about the picture there was when it was asked for.
    #[test]
    fn a_picture_changed_meanwhile_is_read_again() {
        let mut e = editor(&[[40, 50, 100, 16]], EditorTool::Blur);
        e.cover_private_data();
        let generation = e.core.generation();
        e.take_requests();
        e.core.rotate_180();
        e.pump();
        e.private_data_found(Ok(PrivateData {
            generation,
            places: vec![place(38.0, 48.0, 104.0, 20.0)],
            kinds: String::new(),
        }));
        assert!(e.core.annotations().is_empty());
        assert!(e.is_covering());
        assert_eq!(e.take_requests(), [Request::FindPrivateData]);
        e.private_data_found(Err("no engine".into()));
        assert!(!e.is_covering());
        assert!(
            e.notification
                .as_ref()
                .unwrap()
                .message
                .contains("no engine")
        );
    }

    /// An arrow that shows where an address is stays above what covers it.
    #[test]
    fn covers_go_under_what_was_drawn() {
        let mut e = editor(&[[40, 50, 100, 16]], EditorTool::Blur);
        let mut arrow = Annotation::arrow();
        (arrow.start, arrow.end) = (Point::new(300.0, 100.0), Point::new(90.0, 58.0));
        e.core.add_annotation(arrow);
        e.cover_private_data();
        answer(&mut e, vec![place(38.0, 48.0, 104.0, 20.0)]);
        let tools: Vec<EditorTool> = e.core.annotations().iter().map(|a| a.tool).collect();
        assert_eq!(tools, [EditorTool::Blur, EditorTool::Arrow]);
    }

    #[test]
    fn the_line_above_is_not_covered_with_it() {
        let row = |marks: &str| marks.chars().map(|c| c == '#').collect::<Vec<bool>>();
        // The feet of the letters above, a gap, the line itself.
        assert_eq!(
            middle_line(&row("###....##############......")),
            Some((7, 20))
        );
        assert_eq!(middle_line(&row("..##########..")), Some((2, 11)));
        // The dot of an i is a part of its line.
        assert_eq!(middle_line(&row("#.#############")), Some((0, 14)));
        assert_eq!(middle_line(&row("........")), None);
        assert_eq!(middle_line(&row("#")), Some((0, 0)));
    }

    #[test]
    fn a_large_line_does_not_smear_the_small_ones() {
        let of = |height: f32| Rect {
            left: 0.0,
            top: 0.0,
            right: 100.0,
            bottom: height,
        };
        let found = amounts(&[of(100.0), of(20.0), of(18.0), of(30.0)], 0.5);
        assert_eq!(found, [50.0, 10.0, 10.0, 15.0]);
    }
}

//! Not upstream: where a picture's private data is, for the editor to cover
//! (`Request::FindPrivateData`): its text read by the system's engine, piece by piece when
//! the picture is long, and searched by [`modlight_tools::private_data`]. The captures of
//! whoever wants that are covered here at once (`TaskQuestion::CoverPrivateData`).

use std::sync::Arc;

use image::RgbaImage;
use modlight_core::l10n::{Key, port, t};
use modlight_core::read_text::{self, Line, Place, Word};
use modlight_tools::private_data::{self, Kind};

use super::ocr::Recognizer;
use crate::state::AppState;

/// The most the engine reads at once, in pixels: of a longer picture it makes a smaller
/// copy first, and small print is gone.
const PIECE: (u32, u32) = (3_600, 2_400);
/// What two pieces have in common: a key as long as they come, a line of text.
const COMMON: (u32, u32) = (1_600, 160);
/// A picture no wider than this may be of a display that is not Retina: its letters are
/// read better twice as large.
const SMALL: u32 = 2_200;

pub struct PrivateDataReader {
    recognizer: Recognizer,
    languages: Vec<String>,
}

impl AppState {
    /// Reads in the language of text recognition, the app's and English.
    pub fn private_data_reader(&self) -> PrivateDataReader {
        let settings = self.default_task_settings();
        let options: modlight_tools::settings::OcrOptions =
            modlight_tools::settings::read(Some(&settings.capture_settings.ocr_options));
        let known = self.ocr_languages();
        let mut languages: Vec<String> = Vec::new();
        for wanted in [
            &options.language,
            modlight_core::l10n::language().code(),
            "en",
        ] {
            let tag = modlight_tools::ocr::select_language(&known, wanted).map(|i| &known[i].tag);
            if let Some(tag) = tag
                && !languages.contains(tag)
            {
                languages.push(tag.clone());
            }
        }
        PrivateDataReader {
            recognizer: self.ocr_recognizer(),
            languages,
        }
    }
}

impl PrivateDataReader {
    /// The places, and what is there in words ("e-mail, card number").
    pub fn find(&self, image: &RgbaImage) -> Result<(Vec<Place>, String), String> {
        let mut found: Vec<(Kind, Place)> = Vec::new();
        for piece in pieces(image.width(), image.height()) {
            for (kind, place) in private_data::places(&self.read(image, piece)?) {
                let place = in_whole(place, piece, image);
                // Two pieces have it both, one of them perhaps cut.
                match found.iter_mut().find(|(_, p)| same(p, &place)) {
                    Some((_, p)) => *p = p.union(&place),
                    None => found.push((kind, place)),
                }
            }
        }
        let mut kinds: Vec<Kind> = found.iter().map(|(kind, _)| *kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let kinds: Vec<&str> = kinds.into_iter().map(|kind| t(name(kind))).collect();
        Ok((
            found.into_iter().map(|(_, p)| p).collect(),
            kinds.join(", "),
        ))
    }

    /// The picture with all that covered, and what it was in words; `None` when there is
    /// nothing. For a capture that goes out without anybody looking at it.
    pub fn cover(&self, image: &RgbaImage) -> Result<Option<(Arc<RgbaImage>, String)>, String> {
        super::boxes::caught(|| {
            let (places, kinds) = self.find(image)?;
            let covered = modlight_editor::editor::private_data::covered(image, &places);
            Ok(covered.map(|picture| (Arc::new(picture), kinds)))
        })
        .unwrap_or_else(|_| Err(t(port::PrivateDataBroke).to_string()))
    }

    /// All there is to read, a line of the picture on each.
    pub fn text(&self, image: &RgbaImage) -> Result<String, String> {
        let mut lines: Vec<(Place, String)> = Vec::new();
        for piece in pieces(image.width(), image.height()) {
            for line in self.read(image, piece)? {
                let place = in_whole(line.place, piece, image);
                // Two pieces have it both, one of them perhaps cut.
                match lines.iter_mut().find(|(p, _)| same(p, &place)) {
                    Some(known) if known.1.len() < line.text.len() => *known = (place, line.text),
                    Some(_) => {}
                    None => lines.push((place, line.text)),
                }
            }
        }
        let lines: Vec<String> = lines.into_iter().map(|(_, text)| text).collect();
        Ok(lines.join("\n"))
    }

    fn read(
        &self,
        image: &RgbaImage,
        [x, y, width, height]: [u32; 4],
    ) -> Result<Vec<Line>, String> {
        match &self.recognizer {
            Recognizer::Fixed(text) => Ok(fixed_lines(text)),
            Recognizer::Vision => {
                let part = image::imageops::crop_imm(image, x, y, width, height).to_image();
                let part = modlight_tools::ocr::scale(&part, factor(image.width()) as f64);
                let png = modlight_tools::images::png(&part);
                let languages: Vec<&str> = self.languages.iter().map(String::as_str).collect();
                crate::platform::ocr::read_lines(&png, &languages)
            }
        }
    }
}

fn name(kind: Kind) -> Key {
    match kind {
        Kind::Email => port::PrivateEmail,
        Kind::Phone => port::PrivatePhone,
        Kind::Card => port::PrivateCard,
        Kind::Account => port::PrivateAccount,
        Kind::Document => port::PrivateDocument,
        Kind::Address => port::PrivateAddress,
        Kind::Secret => port::PrivateSecret,
    }
}

/// How many times larger a picture this wide is read.
fn factor(width: u32) -> u32 {
    if width <= SMALL { 2 } else { 1 }
}

/// The picture cut into pieces the engine reads whole: x, y, width, height.
fn pieces(width: u32, height: u32) -> Vec<[u32; 4]> {
    let factor = factor(width);
    let cuts = |length: u32, side: u32, common: u32| {
        let (side, common) = (side / factor, common / factor);
        let mut cuts = vec![(0, length.min(side))];
        while let Some((from, size)) = cuts.last().copied()
            && from + size < length
        {
            let next = from + side - common;
            cuts.push((next, side.min(length - next)));
        }
        cuts
    };
    let columns = cuts(width, PIECE.0, COMMON.0);
    cuts(height, PIECE.1, COMMON.1)
        .into_iter()
        .flat_map(|(y, h)| columns.iter().map(move |(x, w)| [*x, y, *w, h]))
        .collect()
}

fn in_whole(place: Place, [x, y, width, height]: [u32; 4], image: &RgbaImage) -> Place {
    let along = |at: f32, from: u32, size: u32, all: u32| {
        (from as f32 + at * size as f32) / all.max(1) as f32
    };
    Place {
        left: along(place.left, x, width, image.width()),
        top: along(place.top, y, height, image.height()),
        right: along(place.right, x, width, image.width()),
        bottom: along(place.bottom, y, height, image.height()),
    }
}

/// Of the same row, and the smaller of the two is half in the other.
fn same(a: &Place, b: &Place) -> bool {
    let common = a.right.min(b.right) - a.left.max(b.left);
    let narrower = (a.right - a.left).min(b.right - b.left);
    a.beside(b) >= 0.5 && common > 0.0 && common >= narrower / 2.0
}

/// QA runs: the lines of a text one under another, eighty letters across.
fn fixed_lines(text: &str) -> Vec<Line> {
    let rows = text.lines().count().max(1) as f32;
    let row = |(i, text): (usize, &str)| {
        let at = |byte: usize| text[..byte].chars().count() as f32 / 80.0;
        let place = |from: usize, to: usize| Place {
            left: at(from),
            top: (i as f32 + 0.2) / rows,
            right: at(to),
            bottom: (i as f32 + 0.8) / rows,
        };
        Line {
            place: place(0, text.len()),
            words: read_text::words(text)
                .map(|range| Word {
                    place: place(range.start, range.end),
                    range,
                })
                .collect(),
            text: text.to_string(),
        }
    };
    text.lines().enumerate().map(row).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_picture_is_read_in_pieces_with_something_in_common() {
        assert_eq!(pieces(1200, 800), [[0, 0, 1200, 800]]);
        assert_eq!(pieces(5120, 2880).len(), 4);
        for (width, height) in [(1100, 8400), (3000, 9000), (7680, 1440), (2200, 1701)] {
            let part = |of: u32| of / factor(width);
            let list = pieces(width, height);
            assert!(list.len() > 1);
            let ends = |[x, y, w, h]: &[u32; 4]| (x + w, y + h);
            assert!((list.iter()).all(|p| p[2] <= part(PIECE.0) && p[3] <= part(PIECE.1)));
            assert_eq!(list.iter().map(ends).max(), Some((width, height)));
            for p in &list {
                let below = list.iter().find(|q| q[0] == p[0] && q[1] > p[1]);
                assert!(below.is_none_or(|q| p[1] + p[3] == q[1] + part(COMMON.1)));
                let beside = list.iter().find(|q| q[1] == p[1] && q[0] > p[0]);
                assert!(beside.is_none_or(|q| p[0] + p[2] == q[0] + part(COMMON.0)));
            }
        }
    }

    #[test]
    fn what_two_pieces_both_have_is_one_place() {
        let reader = PrivateDataReader {
            recognizer: Recognizer::Fixed("Napisz: ola@example.com\nHasło: kot\n\n".into()),
            languages: Vec::new(),
        };
        let (places, kinds) = reader.find(&RgbaImage::new(400, 300)).unwrap();
        assert_eq!(places.len(), 2, "{places:?}");
        assert_eq!(
            kinds,
            format!("{}, {}", t(port::PrivateEmail), t(port::PrivateSecret))
        );
        let text = reader.text(&RgbaImage::new(400, 300)).unwrap();
        assert_eq!(text, "Napisz: ola@example.com\nHasło: kot\n");
        let a = Place {
            left: 0.1,
            top: 0.1,
            right: 0.4,
            bottom: 0.12,
        };
        assert!(same(&a, &Place { left: 0.12, ..a }));
        assert!(!same(
            &a,
            &Place {
                left: 0.39,
                right: 0.8,
                ..a
            }
        ));
        assert!(!same(
            &a,
            &Place {
                top: 0.13,
                bottom: 0.15,
                ..a
            }
        ));
    }

    /// Run by hand (`MODLIGHT_OCR_SAMPLE=… cargo test -p modlight-app --lib -- --ignored
    /// private_data --nocapture`): the system's engine on a picture, and on the same
    /// picture with everything found covered. With `MODLIGHT_OCR_OUT` the covered one is
    /// kept.
    #[test]
    #[ignore]
    fn what_was_covered_cannot_be_read_again() {
        use modlight_editor::editor::private_data::PrivateData;
        use modlight_editor::editor::{Editor, EditorConfig};
        use modlight_editor::model::EditorTool;

        let sample = std::env::var("MODLIGHT_OCR_SAMPLE").expect("a sample PNG");
        let image = image::open(sample).expect("readable").to_rgba8();
        let reader = PrivateDataReader {
            recognizer: Recognizer::Vision,
            languages: vec!["pl-PL".into(), "en-US".into()],
        };
        for tool in [EditorTool::Blur, EditorTool::Pixelate] {
            let mut editor = Editor::new(Default::default(), EditorConfig::default());
            editor.load_image(image.clone(), None);
            editor.select_tool(tool);
            editor.cover_private_data();
            let started = std::time::Instant::now();
            let (places, kinds) = reader.find(&image).unwrap();
            println!(
                "{tool:?}: {} places, {kinds}, {:.1?}",
                places.len(),
                started.elapsed()
            );
            editor.private_data_found(Ok(PrivateData {
                generation: editor.core.generation(),
                places,
                kinds,
            }));
            println!("{}", editor.notification.as_ref().unwrap().message);
            let covered = editor.snapshot().unwrap();
            if let Ok(out) = std::env::var("MODLIGHT_OCR_OUT") {
                covered.save(format!("{out}-{tool:?}.png")).unwrap();
            }
            let (left, kinds) = reader.find(&covered).unwrap();
            assert!(left.is_empty(), "{left:?} {kinds}");
        }

        // As a capture is covered, without an editor to look at.
        let started = std::time::Instant::now();
        let (covered, kinds) = reader.cover(&image).unwrap().expect("something to cover");
        println!("A capture: {kinds}, {:.1?}", started.elapsed());
        assert_eq!(covered.dimensions(), image.dimensions());
        if let Ok(out) = std::env::var("MODLIGHT_OCR_OUT") {
            covered.save(format!("{out}-capture.png")).unwrap();
        }
        let (left, kinds) = reader.find(&covered).unwrap();
        assert!(left.is_empty(), "{left:?} {kinds}");
    }
}

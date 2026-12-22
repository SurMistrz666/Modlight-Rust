//! Emoji written into a text on a Mac, whose emoji font holds pictures and no outlines.
//! A test binary of its own, because the library's unit tests switch the system's fonts
//! off for the whole process.
//!
//! `EMOJI_DUMP=<folder>` saves the pictures for a look.

#![cfg(target_os = "macos")]

use image::{Rgba, RgbaImage};
use modlight_editor::geom::Point;
use modlight_editor::model::{Annotation, Kind, TextAlign};
use modlight_editor::text::{FontRequest, TextLayout, layout, pictures};

fn laid(text: &str) -> TextLayout {
    let request = FontRequest {
        family: "Segoe UI".into(),
        bold: false,
        italic: false,
    };
    layout(text, &request, 100.0, None, TextAlign::Left)
}

/// How many glyphs of the text are pictures, and how many no font has.
fn counts(text: &str) -> (usize, usize) {
    let laid = laid(text);
    let glyphs = || laid.lines.iter().flat_map(|l| &l.glyphs);
    (
        glyphs().filter(|g| g.picture).count(),
        glyphs().filter(|g| g.glyph == 0).count(),
    )
}

/// What is an emoji by itself, or was asked for as one, is one picture, however many
/// characters it takes; signs that are text unless asked otherwise stay text.
#[test]
fn emoji_and_text_signs_are_told_apart() {
    for (text, expected) in [
        ("\u{1F600}", 1),
        ("ok \u{2705}\u{1F44D}\u{1F3FB}!", 2),
        ("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", 1),
        ("\u{1F1F5}\u{1F1F1}\u{1F1EA}\u{1F1FA}", 2),
        ("1\u{FE0F}\u{20E3} 1", 1),
        ("\u{2764}\u{FE0F}", 1),
        ("\u{2764}", 0),
        ("\u{231A}", 1),
        ("\u{231A}\u{FE0E}", 0),
        ("Za\u{17C}\u{F3}\u{142}\u{107} 123 #*", 0),
        ("e\u{301} \u{438}\u{306}", 0),
    ] {
        assert_eq!(counts(text), (expected, 0), "{text}");
    }
}

/// An emoji takes the place CoreText gives it at this size: one em wide, an eighth of an
/// em below the baseline.
#[test]
fn emoji_stand_where_the_system_puts_them() {
    let laid = laid("a\u{1F600}b");
    let glyphs = &laid.lines[0].glyphs;
    let placed = pictures(&laid, 10.0, 20.0, 1.0);
    let (picture, place) = &placed[0];
    assert_eq!(picture.width(), 160);
    assert!((place.left - (10.0 + glyphs[1].x)).abs() < 0.01);
    assert!((place.width() - 100.0).abs() < 0.01);
    assert!((glyphs[2].x - glyphs[1].x - 100.0).abs() < 0.01);
    let baseline = 20.0 + laid.lines[0].ascent;
    assert!((place.bottom - (baseline + 12.5)).abs() < 0.01);
    assert!((place.top - (baseline - 87.5)).abs() < 0.01);
}

fn drawn(mut a: Annotation, text: &str, name: &str) -> usize {
    a.start = Point::new(20.0, 20.0);
    a.end = Point::new(380.0, 180.0);
    match &mut a.kind {
        Kind::Text(t) => t.text = text.into(),
        Kind::SpeechBalloon(b) => b.text.text = text.into(),
        _ => unreachable!(),
    }
    let source = RgbaImage::from_pixel(400, 200, Rgba([255, 255, 255, 255]));
    let image = modlight_editor::frame::snapshot(
        &modlight_editor::frame::BackgroundState::default(),
        &source,
        &[a],
        None,
    );
    if let Ok(folder) = std::env::var("EMOJI_DUMP") {
        image
            .save(std::path::Path::new(&folder).join(format!("{name}.png")))
            .unwrap();
    }
    // The yellow of a face.
    image
        .pixels()
        .filter(|p| p[0] > 200 && p[1] > 140 && p[2] < 120)
        .count()
}

/// Texts and balloons show their emoji in colour. A Mac drew an empty box for each.
#[test]
fn texts_and_balloons_show_emoji() {
    assert!(drawn(Annotation::text(), "Hi \u{1F600}", "text") > 500);
    assert!(drawn(Annotation::text(), "\u{1F600}", "alone") > 500);
    // A balloon writes smaller.
    assert!(drawn(Annotation::speech_balloon(), "Hi \u{1F600}", "balloon") > 100);
    assert_eq!(drawn(Annotation::text(), "Hi", "plain"), 0);
}

/// An emoji annotation being resized is drawn from a picture near its size, a few for the
/// whole drag, and from the exact one once it is let go. The port kept no picture during
/// the drag: every step rendered a new one, the slowest thing in a drag of a large emoji.
#[test]
fn resizing_an_emoji_uses_a_few_pictures_and_ends_with_the_exact_one() {
    use modlight_editor::editor::input::{self, Button, HandleTag, Modifiers};
    use modlight_editor::editor::{Editor, EditorConfig};
    use modlight_editor::options::ImageEditorOptions;
    let mut e = Editor::new(ImageEditorOptions::default(), EditorConfig::default());
    e.load_image(
        RgbaImage::from_pixel(900, 900, Rgba([255, 255, 255, 255])),
        None,
    );
    e.insert_emoji("1f600", "grinning face", Some(Point::new(100.0, 100.0)));
    let id = e.selected().unwrap();
    let corner = |e: &Editor| {
        input::selection_handles(e)
            .into_iter()
            .find(|(tag, _)| *tag == HandleTag::BottomRight)
            .unwrap()
            .1
    };
    let kept = |e: &Editor| match &e.annotation(id).unwrap().kind {
        Kind::Emoji { bitmap, .. } => bitmap.as_ref().map(|b| b.width()),
        _ => unreachable!(),
    };
    let from = corner(&e);
    input::pointer_pressed(&mut e, from, Button::Left, Modifiers::NONE, 1);
    let mut used = std::collections::BTreeSet::new();
    for step in 1..=60 {
        let p = Point::new(from.x + step as f32 * 2.0, from.y + step as f32 * 2.0);
        input::pointer_moved(&mut e, p, false, Modifiers::NONE);
        let side = e.annotation(id).unwrap().bounds().width();
        let picture = kept(&e).expect("a picture while it is dragged") as f32;
        assert!((picture - side).abs() <= 6.5, "{picture} for {side}");
        used.insert(picture as u32);
    }
    assert!(used.len() <= 16, "{} pictures for 60 steps", used.len());
    let end = Point::new(from.x + 120.0, from.y + 120.0);
    input::pointer_released(&mut e, end, Button::Left, Modifiers::NONE);
    assert_eq!(kept(&e), None, "the exact size is drawn from now on");
    assert_eq!(e.annotation(id).unwrap().bounds().width(), 280.0);
    e.undo();
    assert_eq!(e.annotation(id).unwrap().bounds().width(), 160.0);
}

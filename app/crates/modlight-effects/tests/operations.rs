//! This crate's effects in the editor's dialogs. The operations (crop, resize, canvas, turn,
//! flip) are shown by them, and Apply runs them in the editor's core: both have to come to
//! the same picture. The others are applied as they are shown. What is drawn on the picture
//! goes with it.

use image::{Rgba, RgbaImage};
use modlight_editor::editor::{Editor, EditorConfig};
use modlight_editor::effects::{Category, EffectContext, ParamValue, ParamValues};
use modlight_editor::geom::Point;
use modlight_editor::model::{Annotation, EffectKind};

/// A picture in a plain frame, all kinds of colours in it and, when asked, see-through
/// parts.
fn picture(w: u32, h: u32, see_through: bool) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        if x < 3 || y < 2 || x + 4 > w || y + 3 > h {
            return match see_through {
                false => Rgba([40, 50, 60, 255]),
                // Cut out of its background, whose colours are still there.
                true => Rgba([(x * 41) as u8, (y * 67) as u8, 60, 0]),
            };
        }
        let a = if see_through && (x / 5 + y / 4) % 3 == 0 {
            (x * 19 + y * 7) as u8
        } else {
            255
        };
        Rgba([(x * 5) as u8, (y * 6) as u8, (x * 3 + y * 2) as u8, a])
    })
}

fn filled(start: (f32, f32), end: (f32, f32)) -> Annotation {
    let mut a = Annotation::rectangle();
    a.fill_color = "#FF1040E0".into();
    a.start = Point::new(start.0, start.1);
    a.end = Point::new(end.0, end.1);
    a
}

fn number(key: &'static str, value: f64) -> (&'static str, ParamValue) {
    (key, ParamValue::Number(value))
}

fn check(key: &'static str, value: bool) -> (&'static str, ParamValue) {
    (key, ParamValue::Bool(value))
}

/// With a box drawn on it, but not in the dialog of a turn: that shows it where it was, and
/// only Apply turns it.
#[test]
fn an_operation_applies_what_its_dialog_shows() {
    modlight_effects::register();
    let mut sets: Vec<(&str, Vec<(&str, ParamValue)>)> = Vec::new();
    for tolerance in [0.0, 30.0, 120.0, 255.0] {
        sets.push(("auto_crop_image", vec![number("tolerance", tolerance)]));
    }
    for (x, y, w, h) in [
        (0.0, 0.0, 10.0, 10.0),
        (7.0, 5.0, 20.0, 13.0),
        (50.0, 30.0, 100.0, 100.0),
        (0.0, 0.0, 1000.0, 1000.0),
        (59.0, 40.0, 1.0, 1.0),
        (60.0, 0.0, 5.0, 5.0),
    ] {
        sets.push((
            "crop_image",
            vec![
                number("x", x),
                number("y", y),
                number("width", w),
                number("height", h),
            ],
        ));
    }
    for (t, r, b, l) in [
        (0.0, 0.0, 0.0, 0.0),
        (5.0, 6.0, 7.0, 8.0),
        (-5.0, 6.0, -7.0, 8.0),
        (-10.0, -20.0, -10.0, -20.0),
        (-50.0, 0.0, 0.0, 0.0),
    ] {
        sets.push((
            "resize_canvas",
            vec![
                number("top", t),
                number("right", r),
                number("bottom", b),
                number("left", l),
            ],
        ));
    }
    for (w, h, keep) in [
        (30.0, 20.0, false),
        (120.0, 82.0, false),
        (33.0, 0.0, true),
        (0.0, 33.0, true),
        (30.0, 10.0, true),
        (7.0, 90.0, true),
        (61.0, 41.0, false),
    ] {
        for width_last in [false, true] {
            let mut set = vec![check("maintain_aspect_ratio", keep)];
            let (w, h) = (number("width", w), number("height", h));
            set.extend(if width_last { [h, w] } else { [w, h] });
            sets.push(("resize_image", set));
        }
    }
    for (w, h) in [(50.0, 0.0), (0.0, 70.0), (180.0, 60.0), (100.0, 0.0)] {
        let set = [
            number("width_percentage", w),
            number("height_percentage", h),
        ];
        sets.push(("scale", set.into()));
    }
    for angle in [
        0.0, 0.4, 13.0, 45.0, 90.0, 137.5, -30.0, 180.0, -90.0, 270.0,
    ] {
        for grow in [false, true] {
            // A quarter turn about the middle of 60 x 41 falls between the pixels: the
            // preview may take the one before and the result the one after.
            if !grow && f64::abs(angle) % 180.0 == 90.0 {
                continue;
            }
            sets.push((
                "rotate_custom_angle",
                vec![number("angle", angle), check("auto_resize", grow)],
            ));
        }
    }

    let mut wrong = Vec::new();
    for source in [
        picture(60, 41, false),
        picture(60, 41, true),
        picture(25, 100, false),
        picture(100, 25, true),
    ] {
        for (id, set) in &sets {
            let mut editor = Editor::new(Default::default(), EditorConfig::default());
            editor.load_image(source.clone(), None);
            if *id != "rotate_custom_angle" {
                editor.core.add_annotation(filled((9.0, 8.0), (21.0, 19.0)));
            }
            editor.run_effect(id);
            for (key, value) in set {
                editor.set_effect_value(key, value.clone());
            }
            let shown = editor.snapshot().unwrap();
            editor.apply_effect_dialog();
            let made = editor.snapshot().unwrap();
            let said = format!("{id} of {:?} with {set:?}", source.dimensions());
            if shown.dimensions() != made.dimensions() {
                wrong.push(format!(
                    "{said}: {:?} shown, {:?} made",
                    shown.dimensions(),
                    made.dimensions()
                ));
                continue;
            }
            // As seen: what little shows of an almost clear pixel may differ.
            let seen = |p: &Rgba<u8>, c: usize| p[c] as f32 * p[3] as f32 / 255.0;
            let count = shown
                .pixels()
                .zip(made.pixels())
                .filter(|(a, b)| {
                    a[3].abs_diff(b[3]) > 3 || (0..3).any(|c| (seen(a, c) - seen(b, c)).abs() > 3.0)
                })
                .count();
            // Turned pixels that fall between two others may go to either.
            let all = shown.width() as usize * shown.height() as usize;
            if count > all / 100 {
                wrong.push(format!(
                    "{said}: {count} of {all} pixels are not those shown"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// What is drawn on the picture stays on it when an effect puts something round it. It
/// stayed where it was: with the frame of a window an arrow pointed 78 pixels above its
/// target, and what a filled box or a blur hid came out from under it.
#[test]
fn a_frame_takes_what_is_drawn_along() {
    modlight_effects::register();
    let plain = RgbaImage::from_pixel(240, 200, Rgba([225, 228, 231, 255]));
    let mut secret = plain.clone();
    for (x, y) in (80..100).flat_map(|y| (100..130).map(move |x| (x, y))) {
        secret.put_pixel(x, y, Rgba([200, 20, 120, 255]));
    }
    let (mut framed, mut wrong) = (0, Vec::new());
    for effect in modlight_effects::effects() {
        // The strips of a sliced picture go each its own way, the others keep it in place.
        if effect.category() == Category::Manipulations || effect.id() == "slice" {
            continue;
        }
        let values = ParamValues::defaults(&effect.parameters());
        let make = |image| effect.apply(image, &values, &EffectContext::default());
        let (with, without) = (make(&secret).unwrap(), make(&plain).unwrap());
        if with.dimensions() == secret.dimensions() {
            continue;
        }
        framed += 1;
        let differs = |x: &u32, y: &u32| with.get_pixel(*x, *y) != without.get_pixel(*x, *y);
        let rows = 0..with.height() * 2 / 3;
        let places: Vec<(u32, u32)> = rows
            .flat_map(|y| (0..with.width()).map(move |x| (x, y)))
            .filter(|(x, y)| differs(x, y))
            .collect();
        let left = places.iter().map(|p| p.0).min().unwrap() as f32;
        let top = places.iter().map(|p| p.1).min().unwrap() as f32;

        let mut editor = Editor::new(Default::default(), EditorConfig::default());
        editor.load_image(secret.clone(), None);
        editor
            .core
            .add_annotation(filled((100.0, 80.0), (130.0, 100.0)));
        editor.run_effect(effect.id());
        let shown = editor.snapshot().unwrap();
        editor.apply_effect_dialog();
        let start = editor.core.annotations()[0].start;
        if (start.x - left).abs() > 1.0 || (start.y - top).abs() > 1.0 {
            wrong.push(format!(
                "{}: at {start:?}, what it covers at {left}, {top}",
                effect.id()
            ));
        }
        if editor.snapshot().unwrap() != shown {
            wrong.push(format!("{}: not as its dialog showed it", effect.id()));
        }
        editor.undo();
        assert_eq!(editor.core.annotations()[0].start, Point::new(100.0, 80.0));
        assert_eq!(editor.image_size(), (240, 200));
    }
    assert!(framed > 25, "{framed}");
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// A blur or a mosaic goes on hiding what it hid when the picture gets another size or a
/// frame, in the dialog and after it. With "Scale" and with every frame it stayed behind.
#[test]
fn what_is_hidden_stays_hidden() {
    modlight_effects::register();
    let secret = Rgba([200, 20, 120, 255]);
    let mut picture = RgbaImage::from_pixel(240, 200, Rgba([225, 228, 231, 255]));
    for (x, y) in (80..100).flat_map(|y| (100..130).map(move |x| (x, y))) {
        if (x / 3 + y / 3) % 2 == 0 {
            picture.put_pixel(x, y, secret);
        }
    }
    let bare = |image: &RgbaImage| {
        let near = |p: &&Rgba<u8>| (0..3).all(|c| p[c].abs_diff(secret[c]) < 25);
        image.pixels().filter(near).count()
    };
    for kind in [EffectKind::Blur, EffectKind::Pixelate] {
        for (id, set) in [
            ("scale", vec![number("width_percentage", 60.0)]),
            ("scale", vec![number("width_percentage", 250.0)]),
            ("scale", vec![number("height_percentage", 250.0)]),
            ("resize_image", vec![number("height", 90.0)]),
            ("resize_image", vec![number("width", 700.0)]),
            (
                "resize_canvas",
                vec![number("left", 77.0), number("top", 5.0)],
            ),
            ("crop_image", vec![number("x", 70.0), number("y", 60.0)]),
            ("macos_window", vec![]),
            ("polaroid_frame", vec![]),
            ("border", vec![]),
        ] {
            let mut editor = Editor::new(Default::default(), EditorConfig::default());
            editor.load_image(picture.clone(), None);
            assert!(bare(&editor.snapshot().unwrap()) > 200);
            let mut hides = Annotation::effect(kind);
            (hides.start, hides.end) = (Point::new(95.0, 75.0), Point::new(135.0, 105.0));
            hides.effect_data_mut().unwrap().amount = 20.0;
            editor.core.add_annotation(hides);
            // The picture is new to the annotation: made as when it is drawn.
            editor.core.update_source_image(picture.clone());
            editor.pump();
            assert_eq!(bare(&editor.snapshot().unwrap()), 0);
            editor.run_effect(id);
            for (key, value) in &set {
                editor.set_effect_value(key, value.clone());
            }
            let said = format!("{kind:?}, {id} {set:?}");
            assert_eq!(bare(&editor.snapshot().unwrap()), 0, "the preview: {said}");
            editor.apply_effect_dialog();
            assert_eq!(bare(&editor.snapshot().unwrap()), 0, "applied: {said}");
        }
    }
}

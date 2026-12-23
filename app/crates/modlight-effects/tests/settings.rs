//! Settings that did nothing, or not what they say, in upstream too (its own pictures in
//! `tests/golden` show it).

use image::{Rgba, RgbaImage};
use modlight_editor::effects::{EffectContext, ImageEffect, ParamKind, ParamValue, ParamValues};

fn applied(id: &str, picture: &RgbaImage, set: &[(&str, ParamValue)]) -> RgbaImage {
    let effect = modlight_effects::find(id).unwrap();
    let mut values = ParamValues::defaults(&effect.parameters());
    for (key, value) in set {
        values.set(key, value.clone());
    }
    effect
        .apply(picture, &values, &EffectContext::default())
        .unwrap()
}

fn plain() -> RgbaImage {
    RgbaImage::from_pixel(200, 120, Rgba([250, 250, 252, 255]))
}

/// The pixels of a frame of `border` around the picture.
fn frame(framed: &RgbaImage, border: u32) -> Vec<Rgba<u8>> {
    let (w, h) = framed.dimensions();
    framed
        .enumerate_pixels()
        .filter(|(x, y, _)| *x < border || *y < border || *x >= w - border || *y >= h - border)
        .map(|(_, _, p)| *p)
        .collect()
}

/// "Lava molten border" was a frame of dark rock: not one of its pixels had the colour of
/// lava, whatever the lava colour, the cracks, the glow and the sparks were set to.
#[test]
fn the_lava_border_has_lava() {
    let share = |set: &[(&str, ParamValue)]| {
        let framed = applied("lava_molten_border", &plain(), set);
        let frame = frame(&framed, 56);
        let hot = frame.iter().filter(|p| p[0] > 150).count();
        hot as f64 / frame.len() as f64
    };
    let normal = share(&[]);
    assert!((0.05..0.6).contains(&normal), "{normal}");
    // More cracks, more lava.
    let few = share(&[("crack_density", ParamValue::Number(10.0))]);
    let many = share(&[("crack_density", ParamValue::Number(100.0))]);
    assert!(few < normal && normal < many, "{few} {normal} {many}");
    // The sparks fly near the cracks.
    let sparks = applied("lava_molten_border", &plain(), &[]);
    let none = applied(
        "lava_molten_border",
        &plain(),
        &[("ember_sparks", ParamValue::Bool(false))],
    );
    let other = sparks
        .pixels()
        .zip(none.pixels())
        .filter(|(a, b)| a != b)
        .count();
    assert!(other > 100, "{other}");
}

/// The scratches of "Film strip frame" lay between the pixels, where a line that thin
/// covers none: the switch changed nothing. They stay off the picture.
#[test]
fn the_film_strip_has_its_scratches() {
    let with = applied("film_strip_frame", &plain(), &[]);
    let without = applied(
        "film_strip_frame",
        &plain(),
        &[("scratches", ParamValue::Bool(false))],
    );
    let scratched: std::collections::BTreeSet<u32> = with
        .enumerate_pixels()
        .filter(|(x, y, p)| *p != without.get_pixel(*x, *y))
        .map(|(x, y, _)| {
            let on_the_picture = (40..240).contains(&x) && (40..160).contains(&y);
            assert!(!on_the_picture, "a scratch on the picture at {x},{y}");
            x
        })
        .collect();
    assert!((8..=10).contains(&scratched.len()), "{scratched:?}");
}

/// The frame of "Ornate scroll border" was painted over the shadow of the picture: with
/// both on, as they are to begin with, there was none.
#[test]
fn the_ornate_border_has_its_shadow() {
    let beside = |shadow: bool| {
        let set = [("shadow", ParamValue::Bool(shadow))];
        let framed = applied("ornate_scroll_border", &plain(), &set);
        // To the right of the picture and under it.
        (
            framed.get_pixel(48 + 200 + 1, 48 + 60).0,
            framed.get_pixel(48 + 100, 48 + 120 + 1).0,
        )
    };
    let (right, below) = beside(true);
    let (plain_right, plain_below) = beside(false);
    assert_eq!(plain_right, [245, 240, 220, 255]);
    assert_eq!(plain_below, [245, 240, 220, 255]);
    assert!(right[0] < 235 && below[0] < 235, "{right:?} {below:?}");
    assert_eq!((right[3], below[3]), (255, 255));
}

/// The copies of "Ghost trail" were drawn behind the picture and cut off at its edges: an
/// opaque one, as most screenshots are, hid them all, whatever was set.
#[test]
fn ghosts_look_out_from_behind_the_picture() {
    let picture = RgbaImage::from_fn(60, 40, |x, y| Rgba([(x * 4) as u8, (y * 6) as u8, 90, 255]));
    let trail = |x: f64, y: f64| {
        let set = [
            ("offset_x", ParamValue::Number(x)),
            ("offset_y", ParamValue::Number(y)),
        ];
        applied("ghost_trail", &picture, &set)
    };
    // Three copies, each fainter than the last.
    let made = trail(15.0, 5.0);
    assert_eq!(made.dimensions(), (60 + 45, 40 + 15));
    let alpha = |x: u32| made.get_pixel(x, 30).0[3];
    let (first, second, third) = (alpha(62), alpha(80), alpha(100));
    assert!(
        first > second && second > third && third > 0,
        "{first} {second} {third}"
    );
    // The picture is whole, wherever the copies go.
    for (x, y, left, top) in [
        (15.0, 5.0, 0, 0),
        (-15.0, 5.0, 45, 0),
        (15.0, -5.0, 0, 15),
        (-15.0, -5.0, 45, 15),
    ] {
        let made = trail(x, y);
        assert_eq!(made.dimensions(), (105, 55), "{x} {y}");
        let whole = image::imageops::crop_imm(&made, left, top, 60, 40).to_image();
        assert!(whole == picture, "{x} {y}");
    }
    // A copy too faint to be seen takes no room.
    let set = [
        ("copies", ParamValue::Number(8.0)),
        ("fade", ParamValue::Number(90.0)),
    ];
    let faint = applied("ghost_trail", &picture, &set);
    assert_eq!(faint.dimensions(), (60 + 30, 40 + 10));
}

/// The exposure counts in stops, each twice as bright, from -10 to 10, and its slider went
/// from -100 to 100 in whole ones: the least step doubled the light, and nine tenths of it
/// were black or white. Three more sliders went on where nothing changes any more.
#[test]
fn a_slider_goes_as_far_as_its_effect() {
    let picture = RgbaImage::from_fn(96, 64, |x, y| {
        Rgba([
            40 + x as u8,
            30 + (y * 2) as u8,
            ((x + y) % 16) as u8 * 9,
            255,
        ])
    });
    for (id, key) in [
        ("exposure", "amount"),
        ("duotone_gradient_map", "gamma"),
        ("heat_haze_refraction", "blur_radius"),
        ("paper_stencil_mask", "feather_radius"),
    ] {
        let defs = modlight_effects::find(id).unwrap().parameters();
        let def = defs.iter().find(|d| d.key == key).unwrap();
        let ParamKind::Slider { min, max, tick, .. } = def.kind else {
            panic!("{id}: {:?}", def.kind);
        };
        let at = |v: f64| applied(id, &picture, &[(key, ParamValue::Number(v))]);
        if id == "exposure" {
            let light = |v: f64| at(v).get_pixel(50, 30)[1] as f64;
            assert!(
                light(tick) < light(0.0) * 1.1,
                "a step of {tick} is too much"
            );
            assert!(
                (light(1.0) / light(0.0) - 2.0).abs() < 0.03,
                "a stop is a stop"
            );
            assert!(min <= -5.0 && max >= 5.0, "{min} {max}");
        } else {
            let part = (max - min) * 0.15;
            assert!(
                at(max) != at(max - part),
                "{id}: the end of {min}..{max} is dead"
            );
            assert!(
                at(min) != at(min + part),
                "{id}: the start of {min}..{max} is dead"
            );
        }
    }
}

/// "Paper brightness" of the "Pencil sketch" goes from 40 to 130, and below 100 nothing
/// happened: the paper stayed white.
#[test]
fn the_paper_of_a_sketch_can_be_darker() {
    let paper = |v: f64| {
        let set = [("paper_brightness", ParamValue::Number(v))];
        applied("pencil_sketch", &plain(), &set).get_pixel(100, 60)[0]
    };
    assert_eq!(paper(100.0), 255);
    assert_eq!(paper(40.0), 102);
    assert!((180..200).contains(&paper(75.0)), "{}", paper(75.0));
}

/// Black and white are the ends of the levels and lie between no two of them. A white page
/// was taken for one single contour line, and dark grey all over.
#[test]
fn a_white_page_is_no_contour_line() {
    let level = |grey: u8, invert: bool| {
        let picture = RgbaImage::from_pixel(24, 16, Rgba([grey, grey, grey, 255]));
        let set = [("invert", ParamValue::Bool(invert))];
        applied("luminance_contour_lines", &picture, &set).get_pixel(12, 8)[0]
    };
    assert_eq!(level(255, false), 255);
    // Of the 12 levels one ends at 85, and 96 is in the middle of the next.
    assert!(level(85, false) < 40, "{}", level(85, false));
    assert!(level(96, false) > 90, "{}", level(96, false));
    // The other way round the lines are left out, and white is none.
    assert!(level(255, true) < 100, "{}", level(255, true));
    assert!(level(85, true) > 80, "{}", level(85, true));
}

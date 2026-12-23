//! What the effects do with what is see-through, where upstream's made holes in a picture
//! that had none, took what is clear for black, or read a see-through layer of light as an
//! opaque one. The goldens hold what upstream drew, so they leave these cases out
//! (`golden.rs`, `skipped`).

use image::{Rgba, RgbaImage};
use modlight_editor::effects::{
    Category, EffectContext, ImageEffect, ParamKind, ParamValue, ParamValues,
};

const PAPER: [u8; 4] = [255; 4];

fn run(id: &str, picture: &RgbaImage, set: &[(&str, ParamValue)]) -> RgbaImage {
    let effect = modlight_effects::find(id).unwrap();
    let mut values = ParamValues::defaults(&effect.parameters());
    for (key, value) in set {
        values.set(key, value.clone());
    }
    let made = effect.apply(picture, &values, &EffectContext::default());
    made.unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn screenshot(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| match (x / 7 + y / 5) % 5 {
        0 => Rgba([30, 60, 200, 255]),
        1 => Rgba([20, 20, 24, 255]),
        _ => Rgba([235, (x * 2) as u8, (y * 3) as u8, 255]),
    })
}

/// A white window with a clear margin of 20 pixels round it.
fn window(w: u32, h: u32) -> RgbaImage {
    RgbaImage::from_fn(w, h, |x, y| {
        let inside = (20..w - 20).contains(&x) && (20..h - 20).contains(&y);
        Rgba(if inside { [255; 4] } else { [0; 4] })
    })
}

/// "Triangle pixelate" left out every second triangle and with them half of the picture,
/// the hexagons of two mosaics stood on a corner in rows for lying ones, with gaps between
/// them, and "Pop art grid" faded the picture itself, to nothing at a strength of 0.
#[test]
fn a_mosaic_leaves_no_holes() {
    let picture = screenshot(150, 110);
    for id in [
        "triangle_pixelate",
        "hexagonal_pixelate",
        "mosaic_polygon",
        "pop_art_grid",
    ] {
        let defs = modlight_effects::find(id).unwrap().parameters();
        let mut sets: Vec<Vec<(&str, ParamValue)>> = vec![vec![]];
        for d in &defs {
            match &d.kind {
                ParamKind::Slider { min, max, .. } => {
                    for k in [0.0, 0.1, 0.37, 0.8, 1.0] {
                        let value = (min + (max - min) * k).round();
                        sets.push(vec![(d.key.as_str(), ParamValue::Number(value))]);
                    }
                }
                ParamKind::Enum { options, .. } => {
                    for (_, value) in options {
                        sets.push(vec![(d.key.as_str(), ParamValue::Choice(value.clone()))]);
                    }
                }
                _ => {}
            }
        }
        for set in sets {
            let made = run(id, &picture, &set);
            let holes = made.pixels().filter(|p| p[3] < 255).count();
            assert_eq!(holes, 0, "{id} {set:?}: see-through pixels");
        }
    }
}

/// No other effect that colours or draws a picture over makes the middle of an opaque one
/// see-through, but for those that are there to.
#[test]
fn an_opaque_picture_stays_opaque() {
    const MEANT: &[&str] = &["alpha", "pointillism"];
    let picture = screenshot(120, 90);
    for e in modlight_effects::effects() {
        let colours = matches!(e.category(), Category::Adjustments | Category::Filters);
        if !colours || MEANT.contains(&e.id()) {
            continue;
        }
        let made = run(e.id(), &picture, &[]);
        let (w, h) = made.dimensions();
        for (x, y, p) in made.enumerate_pixels() {
            if (w / 3..w * 2 / 3).contains(&x) && (h / 3..h * 2 / 3).contains(&y) {
                assert!(p[3] > 250, "{} at {x}, {y}: {:?}", e.id(), p.0);
            }
        }
    }
}

/// The clear margin round a window came out black with "Black & White" and "Tile Shuffle",
/// grey with "Lomo", and as a frame of ink with the effects that print or stitch a picture.
#[test]
fn what_is_clear_is_not_black() {
    let picture = window(120, 100);
    let margin = |x: u32, y: u32| x < 16 || y < 16 || x >= 104 || y >= 84;
    for id in ["black_and_white", "lomo"] {
        let made = run(id, &picture, &[]);
        for (x, y, p) in made.enumerate_pixels() {
            assert!(!margin(x, y) || p[3] == 0, "{id} at {x}, {y}: {:?}", p.0);
        }
        assert_eq!(made.get_pixel(60, 50).0[3], 255, "{id}");
    }
    // The gap's colour, black, lay under the tiles too, with no gap asked for.
    let clear = |picture: &RgbaImage| picture.pixels().filter(|p| p[3] == 0).count();
    let shuffled = run("tile_shuffle", &picture, &[]);
    assert_eq!(clear(&shuffled), clear(&picture), "tile_shuffle");
    for id in ["color_halftone", "dot_matrix", "embroidery", "engraving"] {
        // What it makes of an empty sheet is what it is to make of nothing.
        let sheet = run(id, &RgbaImage::from_pixel(120, 100, Rgba(PAPER)), &[]);
        let made = run(id, &picture, &[]);
        for (x, y, p) in made.enumerate_pixels() {
            assert_eq!(p, sheet.get_pixel(x, y), "{id} at {x}, {y}");
        }
    }
}

/// "RGB split" multiplied by the alpha twice: a see-through blue came out nearly black.
#[test]
fn a_see_through_colour_keeps_its_light_when_split() {
    let blue = RgbaImage::from_pixel(40, 30, Rgba([90, 160, 220, 60]));
    let made = run("rgb_split", &blue, &[]);
    let p = made.get_pixel(20, 15).0;
    let near = |a: u8, b: u8| a.abs_diff(b) <= 4;
    assert!(
        near(p[0], 90) && near(p[1], 160) && near(p[2], 220) && p[3] == 60,
        "{p:?}"
    );
}

/// A glow did not fade: the blurred light was taken without its opacity, as strong at its
/// very end as beside the lamp. It stopped with an edge, and what is written in a dark
/// screenshot drowned in slabs of light.
#[test]
fn a_glow_fades_out() {
    let ground = Rgba([24, 26, 30, 255]);
    let mut picture = RgbaImage::from_pixel(260, 140, ground);
    for y in 50..90 {
        for x in 20..60 {
            picture.put_pixel(x, y, Rgba([255; 4]));
        }
    }
    for id in ["bloom", "halation", "neon_edge_glow"] {
        let lit = run(id, &picture, &[]);
        // Away from the lamp and past its edge, which "Neon edge glow" draws over.
        let light: Vec<i32> = (62..260)
            .map(|x| lit.get_pixel(x, 70).0[..3].iter().map(|c| *c as i32).sum())
            .collect();
        let dark = *light.last().unwrap();
        assert!(light[0] > dark + 60, "{id}: no glow at all, {light:?}");
        for pair in light.windows(2) {
            assert!(
                pair[1] <= pair[0] + 3,
                "{id}: brighter further away, {light:?}"
            );
        }
        let step = light.windows(2).map(|p| p[0] - p[1]).max().unwrap();
        // An edge is one step of all of it.
        assert!(
            step < (light[0] - dark) / 2,
            "{id}: an edge of {step}, {light:?}"
        );
    }
}

/// The corners "Lomo" darkens began as white that is clear, on the way to black: a dark
/// picture got a pale ring of up to 45 levels.
#[test]
fn a_vignette_only_darkens() {
    let dark = RgbaImage::from_pixel(300, 200, Rgba([20, 20, 20, 255]));
    let made = run("lomo", &dark, &[]);
    let middle = made.get_pixel(150, 100).0;
    for (x, y, p) in made.enumerate_pixels() {
        assert!(
            (0..3).all(|c| p[c] <= middle[c]),
            "{x},{y} is {p:?}, the middle {middle:?}"
        );
    }
    let corner = made.get_pixel(0, 0);
    assert!(corner[0] < middle[0], "{corner:?}");
}

//! What the app's own fonts cannot write: Chinese, Japanese, Korean, Arabic, Hebrew, Thai
//! and more, in most skins Vietnamese too. A name or a recognised text in one of them is
//! written with a font of the system.
//!
//! Upstream leaves this to Avalonia, which asks the system character by character; epaint
//! draws a box for what the fonts it was given do not have. The system's files are large
//! (20 MB and more): one is read when a text on the screen needs it, on a thread of its own,
//! and the texts are drawn again with it.

use eframe::egui;
use egui::epaint::Shape;
use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{Context, FontData, FontDefinitions, FontFamily, FontId, FullOutput, Id};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

/// The files to write `c` with, the best one first.
fn files_for(c: char) -> Vec<PathBuf> {
    if !cfg!(windows) {
        // Every script of the first Unicode plane, in one file.
        return vec!["/System/Library/Fonts/Supplemental/Arial Unicode.ttf".into()];
    }
    let names: &[&str] = match c {
        '\u{900}'..='\u{dff}' => &["Nirmala.ttc", "Nirmala.ttf"],
        '\u{e00}'..='\u{eff}' | '\u{1780}'..='\u{17ff}' => &["LeelawUI.ttf"],
        '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7ff}' => {
            &["malgun.ttf"]
        }
        '\u{3040}'..='\u{30ff}' => &["YuGothM.ttc", "msgothic.ttc", "msyh.ttc"],
        '\u{2e80}'.. => &["msyh.ttc", "msjh.ttc", "YuGothM.ttc", "msgothic.ttc"],
        _ => &["segoeui.ttf"],
    };
    let windows = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
    let fonts = PathBuf::from(windows).join("Fonts");
    names.iter().map(|name| fonts.join(name)).collect()
}

/// The faces read so far, by the name of their file.
#[derive(Clone, Default)]
struct Faces(Vec<(String, &'static [u8])>);

fn faces_id() -> Id {
    Id::new("system-fonts")
}

/// The families texts are written in.
fn families() -> [FontFamily; 4] {
    [
        FontFamily::Proportional,
        FontFamily::Monospace,
        crate::theme::medium(),
        crate::theme::semibold(),
    ]
}

/// Behind the app's own fonts, those of the system that were needed: another skin has other
/// fonts, and the texts on the screen are the same.
pub fn keep(ctx: &Context, fonts: &mut FontDefinitions) {
    let faces: Faces = ctx.data(|d| d.get_temp(faces_id())).unwrap_or_default();
    for (name, bytes) in faces.0 {
        for family in families() {
            fonts.families.entry(family).or_default().push(name.clone());
        }
        let data = Arc::new(FontData::from_static(bytes));
        fonts.font_data.insert(name, data);
    }
}

/// Look after every text that `ctx` draws.
pub fn install(ctx: &Context) {
    ctx.add_plugin(Watch::default());
}

/// Looks for letters no font has in what was drawn.
#[derive(Default)]
struct Watch {
    /// The letters looked at, each once.
    seen: HashSet<char>,
    /// The files asked for.
    asked: HashSet<PathBuf>,
}

impl Watch {
    fn look(&mut self, ctx: &Context, shape: &Shape) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| self.look(ctx, shape)),
            Shape::Text(text) if !text.galley.text().is_ascii() => {
                for c in text.galley.text().chars() {
                    // Letters only: a new emoji or an invisible mark is not worth a font.
                    if !c.is_ascii() && c.is_alphabetic() && self.seen.insert(c) {
                        self.letter(ctx, c);
                    }
                }
            }
            _ => {}
        }
    }

    fn letter(&mut self, ctx: &Context, c: char) {
        let font = FontId::proportional(13.0);
        if ctx.fonts_mut(|fonts| fonts.has_glyph(&font, c)) {
            return;
        }
        let Some(file) = files_for(c).into_iter().find(|file| file.is_file()) else {
            return;
        };
        if !self.asked.insert(file.clone()) {
            return;
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || match std::fs::read(&file) {
            Ok(bytes) => add(&ctx, file.to_string_lossy().into_owned(), bytes),
            Err(error) => log::warn!("The font {} cannot be read: {error}", file.display()),
        });
    }
}

fn add(ctx: &Context, name: String, bytes: Vec<u8>) {
    // Kept until the app ends, as its own fonts are.
    let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    ctx.data_mut(|d| {
        let faces: &mut Faces = d.get_temp_mut_or_default(faces_id());
        faces.0.push((name.clone(), bytes));
    });
    let last = |family| InsertFontFamily {
        family,
        priority: FontPriority::Lowest,
    };
    ctx.add_font(FontInsert::new(
        &name,
        FontData::from_static(bytes),
        families().map(last).to_vec(),
    ));
    ctx.request_repaint();
}

impl egui::Plugin for Watch {
    fn debug_name(&self) -> &'static str {
        "system-fonts"
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        for clipped in &output.shapes {
            self.look(ctx, &clipped.shape);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A file named in Japanese, or a text read off a Korean picture, was a row of boxes in
    /// every window.
    #[test]
    fn letters_the_app_has_no_font_for_are_written_with_one_of_the_system() {
        let look = |skin: &str| crate::qa::Look {
            skin: skin.into(),
            ..Default::default()
        };
        let state = crate::qa::state(&look("default"), false);
        let ctx = Context::default();
        crate::theme::apply_style(&ctx, &state.colors);
        install(&ctx);
        let draw = |text: &str| {
            let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label(text);
            });
            frame.drop_without_applying_deltas();
        };
        let has = |c| ctx.fonts_mut(|f| f.has_glyph(&FontId::proportional(13.0), c));
        // What the app's fonts have asks for nothing.
        let own = "Zażółć gęślą jaźń. Щось, Ελλάδα, ©, ✔, 😀";
        draw(own);
        draw(own);
        let faces = || ctx.data(|d| d.get_temp::<Faces>(faces_id()));
        std::thread::sleep(Duration::from_millis(50));
        assert!(faces().is_none());

        let file = &files_for('日')[0];
        if !file.is_file() {
            return;
        }
        let end = Instant::now() + Duration::from_secs(20);
        while !has('日') && Instant::now() < end {
            draw("日本語 한국어 العربية עברית ไทย Tiếng Việt");
            std::thread::sleep(Duration::from_millis(20));
        }
        for c in "日本語한국어العربيةעבריתไทยTiếngViệt".chars() {
            assert!(has(c), "{c}");
        }
        // Another skin, other fonts: these stay.
        let state = crate::qa::state(&look("graphite"), false);
        crate::theme::apply_style(&ctx, &state.colors);
        draw("日本語");
        assert!(has('日'));
    }
}

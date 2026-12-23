//! Emoji: the catalog (`Assets/emoji-catalog.json`, `EmojiCatalogService`) and the sticker
//! bitmaps (`WindowsEmojiBitmapRenderer`).
//!
//! Upstream draws the glyph with Direct2D and "Segoe UI Emoji". On Windows the port
//! draws the same font, a `COLR` colour font, with [`crate::colr`]; a Mac lacks it (its
//! fallback, Skia with the default typeface, draws nothing), so there the port draws
//! Apple Color Emoji's own bitmaps (the `sbix` strikes CoreText uses). Either way the
//! text is shaped with the font's ligatures so sequences (ZWJ, flags, skin tones) become
//! one glyph, then trimmed and fitted into the square exactly as upstream's renderer
//! does.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use image::RgbaImage;
use modlight_core::l10n::Language;
use modlight_core::names::helpers::fold;
use rustybuzz::ttf_parser;
use serde::Deserialize;

use crate::geom::Rect;
use crate::raster::{self, Filter};
use crate::text::FaceRef;

const CATALOG_JSON: &str = include_str!("../../../assets/upstream/editor/emoji-catalog.json");
/// The emoji font: upstream's on Windows, the system's own on a Mac.
pub const EMOJI_FAMILY: &str = if cfg!(windows) {
    "Segoe UI Emoji"
} else {
    "Apple Color Emoji"
};
const PREVIEW_PADDING: u32 = 6;
const STICKER_PADDING: u32 = 14;
const RAW_FONT_SCALE: f32 = 1.32;

/// `EmojiCatalogEntry`.
#[derive(Clone, Debug, Deserialize)]
pub struct EmojiEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub unicode: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(skip)]
    search_index: String,
}

impl EmojiEntry {
    /// `Glyph`.
    pub fn glyph(&self) -> String {
        to_glyph(&self.unicode)
    }

    /// The emoji's name in the language of the app, or the catalogue's where there is none.
    pub fn local_name(&self) -> String {
        let names = local_names();
        let own = names.get(&plain(&self.glyph()));
        own.map_or_else(|| self.name.clone(), |own| own.name.clone())
    }

    /// `GetSearchScore`: 0 exact name, 1 name prefix, 2 keyword prefix, 3 anywhere.
    pub fn search_score(&self, search: &str) -> i32 {
        let search = search.trim().to_lowercase();
        if search.is_empty() {
            return i32::MAX;
        }
        let name = self.name.to_lowercase();
        if name == search {
            return 0;
        }
        if name.starts_with(&search) {
            return 1;
        }
        if self
            .keywords
            .iter()
            .any(|k| k.to_lowercase().starts_with(&search))
        {
            return 2;
        }
        if self.search_index.contains(&search) {
            return 3;
        }
        i32::MAX
    }
}

/// The groups in upstream's fixed order (`OrderedGroups`), then any others sorted.
pub const ORDERED_GROUPS: [&str; 9] = [
    "Smileys & Emotion",
    "People & Body",
    "Animals & Nature",
    "Food & Drink",
    "Travel & Places",
    "Activities",
    "Objects",
    "Symbols",
    "Flags",
];

pub fn catalog() -> &'static [EmojiEntry] {
    static CATALOG: OnceLock<Vec<EmojiEntry>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut entries: Vec<EmojiEntry> = serde_json::from_str(CATALOG_JSON).unwrap_or_default();
        for e in &mut entries {
            let mut index = format!("{} {} {} {}", e.name, e.group, e.name, e.group);
            for k in &e.keywords {
                index.push(' ');
                index.push_str(k);
            }
            e.search_index = index.to_lowercase();
        }
        entries
    })
}

/// What the system calls the emojis in a language ("pl"), by the emoji itself.
pub type NamesProvider = Box<dyn Fn(&str) -> HashMap<String, String> + Send + Sync>;

struct LocalName {
    name: String,
    /// As a search compares it.
    folded: String,
}

#[derive(Default)]
struct Names {
    provider: Option<NamesProvider>,
    read: Option<(Language, Arc<HashMap<String, LocalName>>)>,
}

fn names() -> &'static Mutex<Names> {
    static NAMES: OnceLock<Mutex<Names>> = OnceLock::new();
    NAMES.get_or_init(Default::default)
}

/// Installs the host's names (replacing any earlier provider). Not upstream: its catalogue has
/// English ones only, and whoever looks for "serce" found nothing.
pub fn set_names_provider(provider: NamesProvider) {
    *names().lock().unwrap() = Names {
        provider: Some(provider),
        read: None,
    };
}

/// The names in the language of the app, read when they are first asked for.
fn local_names() -> Arc<HashMap<String, LocalName>> {
    let language = modlight_core::l10n::language();
    let mut names = names().lock().unwrap();
    if let Some((of, read)) = &names.read
        && *of == language
    {
        return read.clone();
    }
    let found = match &names.provider {
        Some(provider) if language != Language::English => provider(language.code()),
        _ => HashMap::new(),
    };
    let named = |(emoji, name): (String, String)| {
        let folded = fold(&name);
        (plain(&emoji), LocalName { name, folded })
    };
    let read = Arc::new(found.into_iter().map(named).collect::<HashMap<_, _>>());
    names.read = Some((language, read.clone()));
    read
}

/// An emoji without the mark that asks for its picture: one list has it, another does not.
fn plain(emoji: &str) -> String {
    emoji.replace('\u{fe0f}', "")
}

/// `search_score` of a name in the language of the app. Both are folded.
fn local_score(name: &str, search: &str) -> i32 {
    if name == search {
        0
    } else if name.starts_with(search) {
        1
    } else if name
        .split([' ', '-', '('])
        .any(|word| word.starts_with(search))
    {
        2
    } else if name.contains(search) {
        3
    } else {
        i32::MAX
    }
}

/// What a search finds, the best first; of two as good, the one in `group`. Not upstream,
/// which looks in the group that is on the screen: no pizza was found among the faces.
pub fn find(search: &str, group: &str) -> Vec<&'static EmojiEntry> {
    let (local, folded) = (local_names(), fold(search.trim()));
    let score = |entry: &EmojiEntry| {
        let own = local.get(&plain(&entry.glyph()));
        let own = own.map_or(i32::MAX, |own| local_score(&own.folded, &folded));
        own.min(entry.search_score(search))
    };
    let mut found: Vec<_> = (catalog().iter())
        .map(|entry| ((score(entry), entry.group != group), entry))
        .filter(|((score, _), _)| *score != i32::MAX)
        .collect();
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, entry)| entry).collect()
}

/// A group's name for the screen (upstream shows the catalogue's own).
pub fn group_label(group: &str) -> &str {
    use modlight_core::l10n::port;
    let key = match group {
        "Smileys & Emotion" => port::EmojiGroupSmileys,
        "People & Body" => port::EmojiGroupPeople,
        "Animals & Nature" => port::EmojiGroupAnimals,
        "Food & Drink" => port::EmojiGroupFood,
        "Travel & Places" => port::EmojiGroupTravel,
        "Activities" => port::EmojiGroupActivities,
        "Objects" => port::EmojiGroupObjects,
        "Symbols" => port::EmojiGroupSymbols,
        "Flags" => port::EmojiGroupFlags,
        _ => return group,
    };
    modlight_core::l10n::t(key)
}

/// `GetGroups`.
pub fn groups() -> Vec<String> {
    let present: std::collections::BTreeSet<&str> =
        catalog().iter().map(|e| e.group.as_str()).collect();
    let mut out: Vec<String> = ORDERED_GROUPS
        .iter()
        .filter(|g| present.contains(*g))
        .map(|g| g.to_string())
        .collect();
    for g in present {
        if !out.iter().any(|o| o == g) {
            out.push(g.to_string());
        }
    }
    out
}

/// `ToGlyph`: hex code points separated by spaces or dashes.
pub fn to_glyph(sequence: &str) -> String {
    sequence
        .split([' ', '-'])
        .filter(|p| !p.trim().is_empty())
        .filter_map(|p| u32::from_str_radix(p.trim(), 16).ok())
        .filter_map(char::from_u32)
        .collect()
}

/// `GetInteractiveStickerSize`: sizes rounded to steps while dragging.
pub fn interactive_sticker_size(size: u32) -> u32 {
    let size = size.max(1);
    if size <= 64 {
        return size;
    }
    let step = if size <= 128 {
        4.0
    } else if size <= 256 {
        8.0
    } else {
        12.0
    };
    ((size as f64 / step).round() * step).max(64.0) as u32
}

type CacheKey = (String, u32, u32);

/// The stickers and picker cells rendered so far, by sequence, size and padding.
#[derive(Default)]
struct RenderCache {
    map: HashMap<CacheKey, Option<Arc<RgbaImage>>>,
    /// What the pictures in `map` take.
    bytes: usize,
}

const CACHE_ENTRIES: usize = 512;
/// Resizing an emoji renders it at each size the drag passes through.
const CACHE_BYTES: usize = 64 * 1024 * 1024;

impl RenderCache {
    fn get(&self, key: &CacheKey) -> Option<Option<Arc<RgbaImage>>> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: CacheKey, value: Option<Arc<RgbaImage>>) {
        let size = value.as_ref().map_or(0, |i| i.as_raw().len());
        if self.map.len() > CACHE_ENTRIES || self.bytes + size > CACHE_BYTES {
            self.map.clear();
            self.bytes = 0;
        }
        if let Some(old) = self.map.insert(key, value) {
            self.bytes -= old.map_or(0, |i| i.as_raw().len());
        }
        self.bytes += size;
    }
}

fn cache() -> &'static Mutex<RenderCache> {
    static CACHE: OnceLock<Mutex<RenderCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(RenderCache::default()))
}

/// `RenderStickerBitmap(sequence, size)`: the square bitmap of an emoji annotation.
pub fn sticker(sequence: &str, size: u32) -> Option<Arc<RgbaImage>> {
    render_cached(sequence, size, STICKER_PADDING)
}

/// `RenderPreviewBitmap(sequence, size)`: the picker's cells.
pub fn preview(sequence: &str, size: u32) -> Option<Arc<RgbaImage>> {
    render_cached(sequence, size, PREVIEW_PADDING)
}

fn render_cached(sequence: &str, size: u32, padding: u32) -> Option<Arc<RgbaImage>> {
    if sequence.trim().is_empty() || size == 0 {
        return None;
    }
    let key = (sequence.to_string(), size, padding);
    if let Some(found) = cache().lock().unwrap().get(&key) {
        return found;
    }
    let rendered = render_square(&to_glyph(sequence), size, padding).map(Arc::new);
    cache().lock().unwrap().insert(key, rendered.clone());
    rendered
}

/// The glyph image(s) of the text in the emoji font ([`EMOJI_FAMILY`]), side by side at
/// `ppem`.
pub fn raw_glyph_image(text: &str, ppem: f32) -> Option<RgbaImage> {
    let face = crate::text::find_face(EMOJI_FAMILY)?;
    face.with_face(|f| {
        let hb = rustybuzz::Face::from_face(f.clone());
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(&hb, &[], buffer);
        let upem = f.units_per_em() as f32;
        let scale = ppem / upem;
        if f.tables().colr.is_some() {
            return colour_glyphs(f, &shaped, scale, ppem);
        }
        let mut pieces = Vec::new();
        let mut pen = 0.0f32;
        for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            let gid = ttf_parser::GlyphId(info.glyph_id as u16);
            if let Some(raster) = f.glyph_raster_image(gid, ppem.round().max(1.0) as u16)
                && raster.format == ttf_parser::RasterImageFormat::PNG
                && let Ok(img) = image::load_from_memory(raster.data)
            {
                let img = img.to_rgba8();
                let strike_scale = ppem / raster.pixels_per_em as f32;
                let w = (img.width() as f32 * strike_scale).round().max(1.0) as u32;
                let h = (img.height() as f32 * strike_scale).round().max(1.0) as u32;
                let img = raster::resize(&img, w, h, Filter::Linear);
                pieces.push((pen + raster.x as f32 * strike_scale, img));
            }
            pen += pos.x_advance as f32 * scale;
        }
        if pieces.is_empty() {
            return None;
        }
        let width = pieces
            .iter()
            .map(|(x, img)| x + img.width() as f32)
            .fold(pen, f32::max)
            .ceil() as u32;
        let height = pieces
            .iter()
            .map(|(_, img)| img.height())
            .max()
            .unwrap_or(1);
        let mut canvas = RgbaImage::new(width.max(1), height.max(1));
        for (x, img) in pieces {
            image::imageops::overlay(&mut canvas, &img, x.round() as i64, 0);
        }
        Some(canvas)
    })
    .flatten()
}

type Pictures = HashMap<(u16, u16), (Arc<RgbaImage>, Rect)>;

/// One glyph of a font of pictures (`sbix`), as the font has it for the size nearest to
/// `ppem`, and the box it fills, in ems from the glyph's place on the baseline (y down).
/// The pictures read are kept: a text is drawn again in every frame of a drag.
pub fn glyph_picture(face: &FaceRef, glyph: u16, ppem: f32) -> Option<(Arc<RgbaImage>, Rect)> {
    /// At most 160 pixels a side, so no more than 25 MB.
    const KEPT: usize = 256;
    static PICTURES: OnceLock<Mutex<Pictures>> = OnceLock::new();
    let cache = PICTURES.get_or_init(Mutex::default);
    face.with_face(|f| {
        let wanted = ppem.ceil().clamp(1.0, u16::MAX as f32) as u16;
        let raster = f.glyph_raster_image(ttf_parser::GlyphId(glyph), wanted)?;
        let key = (glyph, raster.pixels_per_em);
        if let Some(found) = cache.lock().unwrap().get(&key) {
            return Some(found.clone());
        }
        if raster.format != ttf_parser::RasterImageFormat::PNG || raster.pixels_per_em == 0 {
            return None;
        }
        let image = image::load_from_memory(raster.data).ok()?.to_rgba8();
        let em = |v: f32| v / raster.pixels_per_em as f32;
        let (width, height) = (image.width() as f32, image.height() as f32);
        let place = Rect::from_xywh(
            em(raster.x as f32),
            em(-(raster.y as f32) - height),
            em(width),
            em(height),
        );
        let found = (Arc::new(image), place);
        let mut cache = cache.lock().unwrap();
        if cache.len() >= KEPT {
            cache.clear();
        }
        cache.insert(key, found.clone());
        Some(found)
    })
    .flatten()
}

/// A `COLR` font's glyphs side by side on the baseline (glyphs without colour in the
/// foreground colour, black, as Direct2D draws them), with a margin a quarter of the
/// size wide around them for parts that reach past the advance; the caller trims it.
fn colour_glyphs(
    face: &ttf_parser::Face<'_>,
    shaped: &rustybuzz::GlyphBuffer,
    scale: f32,
    ppem: f32,
) -> Option<RgbaImage> {
    let margin = (ppem * 0.25).ceil();
    let advance: f32 = shaped
        .glyph_positions()
        .iter()
        .map(|pos| pos.x_advance as f32 * scale)
        .sum();
    let ascender = face.ascender() as f32 * scale;
    let descender = face.descender() as f32 * scale;
    let width = (advance + margin * 2.0).ceil().max(1.0) as u32;
    let height = (ascender - descender + margin * 2.0).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let mut pen = margin;
    let mut drawn = false;
    for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        let glyph = ttf_parser::GlyphId(info.glyph_id as u16);
        // Font units (y up) to pixels (y down), on this glyph's place on the baseline.
        let base = tiny_skia::Transform::from_row(
            scale,
            0.0,
            0.0,
            -scale,
            pen + pos.x_offset as f32 * scale,
            margin + ascender - pos.y_offset as f32 * scale,
        );
        if crate::colr::paint_glyph(face, glyph, base, &mut pixmap).is_some() {
            drawn = true;
        } else if let Some(path) = crate::colr::outline(face, glyph) {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color_rgba8(0, 0, 0, 255);
            pixmap.fill_path(&path, &paint, tiny_skia::FillRule::Winding, base, None);
            drawn = true;
        }
        pen += pos.x_advance as f32 * scale;
    }
    if !drawn {
        return None;
    }
    let mut image = RgbaImage::new(width, height);
    for (pixel, out) in pixmap.pixels().iter().zip(image.pixels_mut()) {
        let color = pixel.demultiply();
        *out = image::Rgba([color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Some(image)
}

/// `RenderSquareBitmap`: draw big, trim the transparent border, fit into the square.
fn render_square(glyph: &str, size: u32, padding: u32) -> Option<RgbaImage> {
    if glyph.is_empty() {
        return None;
    }
    let raw_font = (size as f32 * RAW_FONT_SCALE).max(24.0);
    let raw = raw_glyph_image(glyph, raw_font)?;
    let trimmed = trim_transparent(&raw)?;
    Some(fit_into_square(&trimmed, size, padding))
}

/// `TrimTransparentBounds`.
pub fn trim_transparent(image: &RgbaImage) -> Option<RgbaImage> {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let mut any = false;
    for (x, y, p) in image.enumerate_pixels() {
        if p.0[3] != 0 {
            any = true;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    any.then(|| {
        image::imageops::crop_imm(image, min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
            .to_image()
    })
}

/// `FitIntoSquare`: uniform scale into `size - 2 * padding`, centred, CatmullRom.
pub fn fit_into_square(source: &RgbaImage, size: u32, padding: u32) -> RgbaImage {
    let available = (size as f32 - padding as f32 * 2.0).max(1.0);
    let scale = (available / source.width() as f32).min(available / source.height() as f32);
    let w = (source.width() as f32 * scale).max(1.0);
    let h = (source.height() as f32 * scale).max(1.0);
    let scaled = raster::resize(
        source,
        w.round().max(1.0) as u32,
        h.round().max(1.0) as u32,
        Filter::CatmullRom,
    );
    let mut out = RgbaImage::new(size, size);
    let left = ((size as f32 - w) / 2.0).round() as i64;
    let top = ((size as f32 - h) / 2.0).round() as i64;
    image::imageops::overlay(&mut out, &scaled, left, top);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_with_upstream_groups() {
        assert!(catalog().len() > 1000);
        let groups = groups();
        assert_eq!(groups[0], "Smileys & Emotion");
        assert!(groups.iter().any(|g| g == "Flags"));
    }

    #[test]
    fn search_scores_rank_like_upstream() {
        let grinning = catalog()
            .iter()
            .find(|e| e.name == "grinning face")
            .unwrap();
        assert_eq!(grinning.search_score("grinning face"), 0);
        assert_eq!(grinning.search_score("grin"), 1);
        assert_eq!(grinning.search_score("face"), 2);
        assert_eq!(grinning.search_score("emotion"), 3);
        assert_eq!(grinning.search_score("zzz"), i32::MAX);
    }

    /// A search goes through all the groups, and in the language of the app too, with or
    /// without its accents. "pizza" found nothing while the faces were on the screen, and
    /// "serce" never.
    #[test]
    fn an_emoji_is_found_in_every_group_and_in_polish() {
        let faces = ORDERED_GROUPS[0];
        let names = |found: Vec<&'static EmojiEntry>| -> Vec<&'static str> {
            found.into_iter().map(|e| e.name.as_str()).collect()
        };
        assert_eq!(names(find("pizza", faces)), ["pizza"]);
        // Of two as good the one of the group on the screen is first.
        let first = |group: &str| find("heart", group)[0].name.as_str();
        assert_eq!(first(faces), "heart with arrow");
        assert_eq!(first("Activities"), "heart suit");
        assert!(find("no such thing", faces).is_empty());

        set_names_provider(Box::new(|language| {
            assert_eq!(language, "pl");
            let names = [
                ("\u{2764}\u{fe0f}", "czerwone serce"),
                ("\u{1f334}", "drzewo palmowe"),
            ];
            names.map(|(e, n)| (e.to_string(), n.to_string())).into()
        }));
        assert!(find("serce", faces).is_empty(), "the app is in English");
        modlight_core::l10n::set_thread_language(Some(Language::Polish));
        let heart = find("SERCE", faces);
        assert_eq!(names(heart.clone()), ["red heart"]);
        assert_eq!(heart[0].local_name(), "czerwone serce");
        assert_eq!(names(find("drzewo", faces)), ["palm tree"]);
        assert_eq!(names(find("pizza", faces)), ["pizza"], "in English too");
        assert_eq!(find("pizza", faces)[0].local_name(), "pizza");
        assert_eq!(group_label(faces), "Buźki i emocje");
        modlight_core::l10n::set_thread_language(None);
        for group in groups() {
            assert_eq!(group_label(&group), group);
        }
    }

    /// Resizing an emoji renders its sticker at every size the drag passes through, and
    /// the cache kept up to 512 of them whatever they took: one drag to 800 pixels left
    /// about 400 MB behind, a drag to 2000 pixels gigabytes, until the app quit.
    #[test]
    fn the_sticker_cache_keeps_under_its_memory_budget() {
        let mut cache = RenderCache::default();
        for size in (160..1200u32).step_by(4) {
            let sticker = Arc::new(RgbaImage::new(size, size));
            cache.insert(("1f600".into(), size, STICKER_PADDING), Some(sticker));
            let held: usize = cache.map.values().flatten().map(|i| i.as_raw().len()).sum();
            assert_eq!(held, cache.bytes);
            assert!(
                held <= CACHE_BYTES.max(size as usize * size as usize * 4),
                "{} MB held at size {size}",
                held >> 20
            );
        }
        // A picture already there is replaced, not counted twice.
        cache.insert(("1f600".into(), 1196, STICKER_PADDING), None);
        let held: usize = cache.map.values().flatten().map(|i| i.as_raw().len()).sum();
        assert_eq!(held, cache.bytes);
    }

    #[test]
    fn glyphs_and_interactive_sizes() {
        assert_eq!(to_glyph("1f600"), "\u{1F600}");
        assert_eq!(to_glyph("1f44d 1f3fb"), "\u{1F44D}\u{1F3FB}");
        assert_eq!(interactive_sticker_size(50), 50);
        assert_eq!(interactive_sticker_size(130), 128);
        assert_eq!(interactive_sticker_size(300), 300);
    }
}

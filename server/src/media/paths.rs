//! Port of `lib/media/paths.ts`: string surgery on public codes, filenames and
//! storage keys. Dependency-free on purpose (the browser side of the
//! conversion menu shares it upstream).

use unicode_normalization::UnicodeNormalization;

/// Strip a trailing extension to recover the bare code (codes never contain
/// dots).
///
/// This is what makes the extension in a public URL DECORATIVE: the lookup key
/// is the code alone, so /{tag}/{code}.mp4, /{tag}/{code}.gif and
/// /{tag}/{code} all address the same row.
///
/// `decodeURIComponent` throws a `URIError` on a malformed escape; that is
/// `None` here.
pub fn code_from_media_code(media_code: &str) -> Option<String> {
    let decoded = crate::http::cookies::decode_uri_component(media_code)?;
    Some(decoded.split('.').next().unwrap_or("").to_string())
}

/// Replace the extension of a storage key, keeping its directory prefix.
///
/// Derived from the STORED key rather than rebuilt with `storageKeyFor`: the
/// prefix is the owner's tag AS IT WAS when the file was uploaded.
pub fn swap_key_ext(key: &str, ext: &str) -> String {
    let (dir, name) = split_key(key);
    let base = strip_ext(name);
    if ext.is_empty() { format!("{dir}{base}") } else { format!("{dir}{base}.{ext}") }
}

/// Replace the extension of a display filename: only the LAST segment is an
/// extension, and a name with no extension at all simply gains one.
pub fn swap_filename_ext(filename: &str, ext: &str) -> String {
    let stripped = strip_ext(filename);
    let base = if stripped.is_empty() { filename } else { stripped };
    // Not upstream: a longer extension may push a full-length name over the column.
    clamp_filename(&if ext.is_empty() { base.to_string() } else { format!("{base}.{ext}") })
}

/// `uploads.filename` is a varchar(512), in characters.
pub const FILENAME_MAX: usize = 512;
/// `uploads.ext` is a varchar(32).
pub const EXT_MAX: usize = 32;

/// The extension a row stores: [`super::sniff::ext_of_name`], or "" when it is
/// longer than the column (a name like `model.<sha256>`: that is no file type,
/// and half of it would be none either). Not upstream, where such a name failed
/// the whole upload with a 500.
pub fn stored_ext(filename: &str) -> String {
    let ext = super::sniff::ext_of_name(Some(filename));
    if ext.chars().count() > EXT_MAX { String::new() } else { ext }
}

/// `filename` as a row holds it. Not upstream, which stores what came: each letter and its
/// accent are one character (NFC; a Mac sends the two apart, and such a name neither looks
/// nor is found right on other systems), and it is cut to the column's length, its
/// extension kept (a longer name failed the whole upload with a 500).
pub fn clamp_filename(filename: &str) -> String {
    let filename: String = filename.nfc().collect();
    if filename.chars().count() <= FILENAME_MAX {
        return filename;
    }
    let filename = filename.as_str();
    let ext = stored_ext(filename);
    if ext.is_empty() {
        return filename.chars().take(FILENAME_MAX).collect();
    }
    // As written, not lower-cased as `ext` is (the two are equally long).
    let tail: Vec<char> = filename.chars().rev().take(ext.len() + 1).collect();
    let stem = filename.chars().take(FILENAME_MAX - tail.len());
    stem.chain(tail.into_iter().rev()).collect()
}

/// Insert a short suffix before the extension: "a/b.png" -> "a/b-x1y2.png".
pub fn suffix_key(key: &str, suffix: &str) -> String {
    let (dir, name) = split_key(key);
    match name.rfind('.') {
        Some(dot) if dot > 0 => format!("{dir}{}-{suffix}{}", &name[..dot], &name[dot..]),
        _ => format!("{dir}{name}-{suffix}"),
    }
}

fn split_key(key: &str) -> (&str, &str) {
    match key.rfind('/') {
        Some(slash) => (&key[..slash + 1], &key[slash + 1..]),
        None => ("", key),
    }
}

/// Drop a trailing ".ext" (never a leading dot, so ".gitignore" survives whole).
fn strip_ext(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_extensions_fit_their_columns() {
        let sha = "0123456789abcdef".repeat(4);
        assert_eq!(stored_ext("shot.PNG"), "png");
        assert_eq!(stored_ext(&format!("model.{}", &sha[..EXT_MAX])), &sha[..EXT_MAX]);
        assert_eq!(stored_ext(&format!("model.{}", &sha[..EXT_MAX + 1])), "");
        assert_eq!(stored_ext(&format!("model.{sha}")), "");
        assert_eq!(clamp_filename("shot.PNG"), "shot.PNG");
        // From a Mac: "Zdjęcie ż.png", its accents apart.
        assert_eq!(clamp_filename("Zdje\u{328}cie z\u{307}.png"), "Zdj\u{119}cie \u{17c}.png");
        assert_eq!(clamp_filename(""), "");
        for name in [
            format!("{}.PNG", "a".repeat(509)),
            format!("{}.tar.gz", "ż".repeat(600)),
            format!("{}.{sha}", "🦀".repeat(600)),
            "a".repeat(513),
            format!(".{}", "a".repeat(600)),
        ] {
            let cut = clamp_filename(&name);
            assert_eq!(cut.chars().count(), FILENAME_MAX, "{name}");
            assert_eq!(stored_ext(&cut), stored_ext(&name), "{name}");
            assert_eq!(clamp_filename(&cut), cut);
        }
        // The extension stays as it was written.
        assert!(clamp_filename(&format!("{}.PNG", "a".repeat(600))).ends_with("aaa.PNG"));
        // A conversion to a longer extension of a full-length name.
        let full = format!("{}.jpg", "a".repeat(508));
        let swapped = swap_filename_ext(&full, "webp");
        assert_eq!(swapped, format!("{}.webp", "a".repeat(507)));
    }

    #[test]
    fn surgery() {
        assert_eq!(code_from_media_code("abc12.png").as_deref(), Some("abc12"));
        assert_eq!(code_from_media_code("abc12").as_deref(), Some("abc12"));
        assert_eq!(code_from_media_code("a%2Eb").as_deref(), Some("a"));
        assert_eq!(code_from_media_code("%E0%A4%A"), None);
        assert_eq!(swap_key_ext("tag/code.mp4", "gif"), "tag/code.gif");
        assert_eq!(swap_key_ext("tag/code", "gif"), "tag/code.gif");
        assert_eq!(swap_key_ext("tag/code.mp4", ""), "tag/code");
        assert_eq!(swap_filename_ext("wakacje.2024.mp4", "gif"), "wakacje.2024.gif");
        assert_eq!(swap_filename_ext("noext", "gif"), "noext.gif");
        assert_eq!(swap_filename_ext(".gitignore", "txt"), ".gitignore.txt");
        assert_eq!(suffix_key("a/b.png", "x1y2"), "a/b-x1y2.png");
        assert_eq!(suffix_key("a/b", "x1y2"), "a/b-x1y2");
        assert_eq!(suffix_key("a/.env", "x"), "a/.env-x");
    }
}

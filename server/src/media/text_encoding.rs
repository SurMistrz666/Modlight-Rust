//! Not upstream, whose viewer reads every text as UTF-8 (`buf.toString("utf8")`) and showed an
//! old Polish one, a CSV from Excel or the subtitles of a film as "Za\u{FFFD}\u{FFFD}\u{FFFD}":
//! what a text file is written in, found out from its bytes, for nothing else says it.
//!
//! UTF-8 is never taken for something else, so a file that was right before reads as it did.
//! Of the rest: UTF-16 by its mark, Windows-1251 by a text that is nearly all high bytes, and
//! Windows-1250, ISO-8859-2 or Windows-1252 by the letters around each of them.

use encoding_rs::{Encoding, ISO_8859_2, UTF_16BE, UTF_16LE, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252};

/// The text in `bytes`: a `whole` file, or the beginning of one, cut anywhere.
pub fn read(bytes: &[u8], whole: bool) -> String {
    match encoding_of(bytes, whole) {
        Some(encoding) => encoding.decode_without_bom_handling(bytes).0.trim_start_matches('\u{FEFF}').to_string(),
        // `Buffer#toString("utf8")`: what is wrong becomes U+FFFD, a mark is kept.
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// What a browser is to read `bytes` as: the `charset` of a `Content-Type`.
pub fn charset(bytes: &[u8], whole: bool) -> String {
    encoding_of(bytes, whole).map_or("utf-8".to_string(), |encoding| encoding.name().to_ascii_lowercase())
}

/// The `Content-Type` of a file that begins with `first`. Not upstream, which called every text
/// UTF-8: a browser reads it as the file's page does.
pub fn content_type(decided: &str, first: &[u8], whole: bool) -> String {
    if decided == "text/plain; charset=utf-8" {
        format!("text/plain; charset={}", charset(first, whole))
    } else {
        decided.to_string()
    }
}

/// `None` is UTF-8, with or without faults in it.
fn encoding_of(bytes: &[u8], whole: bool) -> Option<&'static Encoding> {
    match bytes {
        [0xFF, 0xFE, ..] => return Some(UTF_16LE),
        [0xFE, 0xFF, ..] => return Some(UTF_16BE),
        _ => {}
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => return None,
        // Cut in the middle of a character.
        Err(error) if !whole && error.error_len().is_none() => return None,
        Err(_) => {}
    }
    // A log with some junk in it is still UTF-8. With zeros it is no text at all.
    let (mut good, mut bad) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        good += chunk.valid().chars().filter(|c| !c.is_ascii()).count();
        bad += usize::from(!chunk.invalid().is_empty());
    }
    if good >= bad.max(1) || bytes.contains(&0) {
        return None;
    }

    // Words of high bytes only. "żółć" is none: half of Windows' Polish letters are below 0xC0.
    let high = bytes.iter().filter(|b| **b >= 0xC0).count();
    let words = bytes.split(|b| *b < 0xC0).map(<[u8]>::len).filter(|word| *word >= 3);
    if words.sum::<usize>() * 2 > high {
        return Some(WINDOWS_1251);
    }
    let votes = votes(bytes);
    let polish = votes.either + votes.windows.max(votes.iso);
    Some(match polish > votes.western {
        true if votes.iso > votes.windows => ISO_8859_2,
        true => WINDOWS_1250,
        false => WINDOWS_1252,
    })
}

/// What the high bytes are letters of: Polish ones where both of its encodings have them, in
/// one of the two, or ones of Western Europe.
#[derive(Debug, Default)]
struct Votes {
    either: usize,
    windows: usize,
    iso: usize,
    western: usize,
}

fn votes(bytes: &[u8]) -> Votes {
    let mut votes = Votes::default();
    for (at, &byte) in bytes.iter().enumerate().filter(|(_, b)| !b.is_ascii()) {
        let before = at.checked_sub(1).map_or(b' ', |i| bytes[i]);
        let after = bytes.get(at + 1).copied().unwrap_or(b' ');
        let then = bytes.get(at + 2).copied().unwrap_or(b' ');
        let inside = is_letter(before) || is_letter(after);
        let ends_word = is_letter(before) && !is_letter(after);
        // ś, ź, ć and ń are never before a vowel ("si", "zi"): "œuvre", "señor".
        let soft = !is_vowel(after);
        match byte {
            // ł, not the ³ of "m³"
            0xB3 if is_letter(after) || (is_letter(before) && before != b'm') => votes.either += 1,
            // ż, not the ¿ of "¿Qué?"
            0xBF if is_letter(before) || is_small(after) => votes.either += 1,
            // Ł and Ż, not £ and ¯
            0xA3 | 0xAF if is_letter(after) || before.is_ascii_uppercase() => votes.either += 1,
            0xF1 | 0xD1 if soft && is_letter(before) => votes.either += 1,
            // "być", "się": no "æ" and hardly an "ê" ends a word.
            0xE6 | 0xEA if ends_word => votes.either += 1,
            0xE6 if after == b'w' => votes.either += 1,
            // "pięta", "ręka", "będzie", "więcej", "gęsty"; "être", "même", "pêche", "três".
            0xEA if before == b'i' || b"bdgkpz".contains(&after) => votes.either += 1,
            0xEA if after == b'c' && then != b'h' => votes.either += 1,
            0xEA if after == b's' && is_letter(then) => votes.either += 1,
            // ą ś ź Ą Ś Ź of Windows
            0xB9 | 0xA5 if is_letter(before) => votes.windows += 1,
            0x9C | 0x9F | 0x8C | 0x8F if inside && soft => votes.windows += 1,
            // ą ś ź Ą Ś Ź of ISO, not ± ¶ ¼ ¡ ¦ ¬
            0xB1 | 0xA1 if is_letter(before) => votes.iso += 1,
            0xB6 | 0xBC | 0xA6 | 0xAC if inside && soft => votes.iso += 1,
            0x9C | 0x8C | 0xF1 | 0xD1 if inside && !soft => votes.western += 1,
            // Polish letters that say nothing here: ć ę ó and their capitals, and ń
            0xE6 | 0xEA | 0xF1 | 0xF3 | 0xC6 | 0xCA | 0xD1 | 0xD3 => {}
            0xD7 | 0xF7 => {}
            0xC0.. => votes.western += 1,
            _ => {}
        }
    }
    votes
}

/// In any of the three: the high half is letters, but for × and ÷, and the Polish ones below.
fn is_letter(byte: u8) -> bool {
    let polish = [0xB3, 0xA3, 0xBF, 0xAF, 0xB9, 0xA5, 0x9C, 0x8C, 0x9F, 0x8F, 0xB1, 0xA1, 0xB6, 0xA6, 0xBC, 0xAC];
    byte.is_ascii_alphabetic() || (byte >= 0xC0 && byte != 0xD7 && byte != 0xF7) || polish.contains(&byte)
}

fn is_small(byte: u8) -> bool {
    byte.is_ascii_lowercase() || (byte >= 0xDF && byte != 0xF7)
}

fn is_vowel(byte: u8) -> bool {
    // With accents in all three: á â ä é ë í î ó ô ö ú ü ý.
    let accents = [0xE1, 0xE2, 0xE4, 0xE9, 0xEB, 0xED, 0xEE, 0xF3, 0xF4, 0xF6, 0xFA, 0xFC, 0xFD];
    matches!(byte.to_ascii_lowercase(), b'a' | b'e' | b'i' | b'o' | b'u' | b'y') || accents.contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(text: &str, encoding: &'static Encoding) -> Vec<u8> {
        let (bytes, _, lost) = encoding.encode(text);
        assert!(!lost, "{text}");
        bytes.into_owned()
    }

    /// "Zażółć gęślą jaźń" was "Za���� g�l� ja�".
    #[test]
    fn old_polish_texts_are_read() {
        let texts = [
            "Zażółć gęślą jaźń",
            "ZAŻÓŁĆ GĘŚLĄ JAŹŃ",
            "Dzień dobry",
            "Łódź",
            "są",
            "Data;Kwota;Opis\r\n2009-03-01;12,50;Opłata za przesyłkę\r\n2009-03-02;8,00;Śrubki\r\n",
            "1\r\n00:00:01,000 --> 00:00:03,500\r\n- Skąd wiesz?\r\n- Słyszałem. „Już” był tu…\r\n",
            "Cześć, już idę do domu. Żaden problem!",
            "Razem: 3 zł",
            "Dostępna wersja",
            "usunięty",
            "BAGAŻ",
        ];
        for text in texts {
            for encoding in [WINDOWS_1250, ISO_8859_2] {
                // ISO-8859-2 has no such quotes.
                let text = match encoding == ISO_8859_2 {
                    true => text.replace(['„', '”'], "\"").replace('…', "..."),
                    false => text.to_string(),
                };
                assert_eq!(read(&written(&text, encoding), true), text, "{}", encoding.name());
            }
        }
    }

    #[test]
    fn so_are_those_of_the_west_and_the_east() {
        let west = [
            "L'été, à la mer: où sont les œufs de ma sœur? Là-bas, peut-être même très près.",
            "¿Qué hace el señor mañana? ¡Hola, niño! Cuesta £5 o 10 m³.",
            "Über die Straße, schöne Grüße; 20 °C, 5 µm",
            "Være så god, blåbær på øya",
            "São Paulo, coração",
            "Jetzt im Café",
            "identità",
            "Coup d'œil",
        ];
        for text in west {
            assert_eq!(read(&written(text, WINDOWS_1252), true), text);
        }
        let east = "Привіт, як справи? Хорошо, спасибо. (Windows XP, 2009)";
        assert_eq!(read(&written(east, WINDOWS_1251), true), east);
        for (mark, big) in [([0xFF, 0xFE], false), ([0xFE, 0xFF], true)] {
            let text = "Zażółć\r\ngęślą 😀";
            let units = text.encode_utf16().flat_map(|u| if big { u.to_be_bytes() } else { u.to_le_bytes() });
            let bytes: Vec<u8> = mark.into_iter().chain(units).collect();
            assert_eq!(read(&bytes, true), text);
            // The beginning of a file may end in the middle of a character.
            assert!(read(&bytes[..15], false).starts_with("Zażół"));
        }
    }

    /// What was right before stays as it was, to the letter.
    #[test]
    fn utf_8_stays_utf_8() {
        for text in ["", "plain", "Zażółć gęślą jaźń", "\u{FEFF}mark", "Привіт", "日本語 😀"] {
            assert_eq!(read(text.as_bytes(), true), text);
            assert_eq!(charset(text.as_bytes(), true), "utf-8");
        }
        // Cut in the middle of its first letter that is not ASCII. A whole file that ends in such
        // a byte is not UTF-8.
        assert_eq!(read(&"Dzień".as_bytes()[..5], false), "Dzie\u{FFFD}");
        assert_eq!(read(b"Dzie\xF1", true), "Dzień");
        // A broken byte in a long line.
        assert_eq!(read(b"za\xC5\xBC\xC3\xB3\xC5\x82\xC4\x87 \xFF ok", true), "zażółć \u{FFFD} ok");
        // Not a text: as before.
        assert_eq!(read(b"\x00\x01\xB9a\xFF", true), "\0\u{1}\u{FFFD}a\u{FFFD}");
    }
}

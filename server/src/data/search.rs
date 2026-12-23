//! Not upstream: the words of a search, and what each of them finds.

use std::collections::HashMap;
use std::sync::LazyLock;

use unicode_normalization::UnicodeNormalization;

/// The words of a search, all of which a file has to have. Upstream looks for the text
/// as it was typed, spaces included: "invoice may" did not find `invoice_2026_may.pdf`.
/// What it found is still found.
pub(crate) fn search_words(search: &str) -> impl Iterator<Item = &str> {
    const MAX_WORDS: usize = 12;
    // PostgreSQL has no text with a zero in it.
    search.split(|c: char| c.is_whitespace() || c == '\0').filter(|word| !word.is_empty()).take(MAX_WORDS)
}

/// A letter's accent, written after the letter. The Finder writes them so into the names of
/// files; a keyboard types both as one.
fn is_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

const ANY_MARKS: &str = "[\u{300}-\u{36f}]*";

/// `a` to `z`, each with every form it is written in, in both cases: "zżźž…ZŻŹŽ…".
static FORMS: LazyLock<HashMap<char, String>> = LazyLock::new(|| {
    let mut forms: HashMap<char, String> =
        ('a'..='z').map(|letter| (letter, [letter, letter.to_ascii_uppercase()].iter().collect())).collect();
    // The accented letters of the Latin alphabets.
    for c in ('\u{c0}'..='\u{24f}').chain('\u{1e00}'..='\u{1eff}') {
        if let Some(form) = latin_letter(c).and_then(|letter| forms.get_mut(&letter)) {
            form.push(c);
        }
    }
    forms
});

/// The letter from `a` to `z` that `c` is a form of.
fn latin_letter(c: char) -> Option<char> {
    let plain = match c {
        // To Unicode these are letters of their own, not an "l" with a stroke.
        'ł' | 'Ł' => 'l',
        'đ' | 'Đ' => 'd',
        'ø' | 'Ø' => 'o',
        'ħ' | 'Ħ' => 'h',
        'ŧ' | 'Ŧ' => 't',
        'ı' => 'i',
        _ => {
            let mut parts = std::iter::once(c).nfd();
            let first = parts.next()?;
            if !parts.all(is_mark) {
                return None;
            }
            first
        }
    };
    plain.is_ascii_alphabetic().then(|| plain.to_ascii_lowercase())
}

/// What a name is put in order by: as a person reads it. The case and the accents do not
/// count, and a number is worth what it says, so "Day 2" comes before "Day 10".
pub(crate) fn reading_key(name: &str) -> String {
    let mut key = String::new();
    let mut number = String::new();
    let end = |number: &mut String, key: &mut String| {
        if !number.is_empty() {
            let value = number.trim_start_matches('0');
            // After a sign that puts numbers where digits are: the longer is the greater.
            key.push('0');
            key.push(char::from_u32(value.len() as u32).unwrap_or(char::MAX));
            key.push_str(value);
            number.clear();
        }
    };
    for c in name.chars().filter(|c| !is_mark(*c)) {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        end(&mut number, &mut key);
        match latin_letter(c) {
            Some(letter) => key.push(letter),
            None => key.extend(c.to_lowercase()),
        }
    }
    end(&mut number, &mut key);
    key
}

/// A word as a regular expression (PostgreSQL's `~`) that finds it whatever its letters have
/// on them: "zolwi" and "żółwi" find each other, in any case. On a phone, or in a hurry,
/// the accents are the first thing to go; and a file dragged from a Mac was not found by the
/// "ż" in its name, which is two signs there. `%` and `_` stand for themselves.
pub(crate) fn loosely(word: &str) -> String {
    pattern(word, false)
}

/// The same with the signs of `LIKE`, which upstream passes on as they were typed: `%` is
/// anything, `_` any one sign, and one after `\` is itself.
pub(crate) fn loosely_like(word: &str) -> String {
    pattern(word, true)
}

fn pattern(word: &str, like: bool) -> String {
    // No name is longer.
    const LONGEST: usize = 512;
    let mut pattern = String::new();
    let mut chars = word.nfc().take(LONGEST);
    while let Some(mut c) = chars.next() {
        match c {
            '%' if like => {
                pattern.push_str(".*");
                continue;
            }
            '_' if like => {
                pattern.push('.');
                continue;
            }
            '\\' if like => c = chars.next().unwrap_or('\\'),
            // Of a letter that has none in one piece ("x̌").
            _ if is_mark(c) => continue,
            _ => {}
        }
        push_loosely(&mut pattern, c);
    }
    pattern
}

fn push_loosely(pattern: &mut String, c: char) {
    if let Some(forms) = latin_letter(c).and_then(|letter| FORMS.get(&letter)) {
        pattern.push('[');
        pattern.push_str(forms);
        pattern.push(']');
        pattern.push_str(ANY_MARKS);
        return;
    }
    if !c.is_alphabetic() {
        if c.is_ascii_punctuation() {
            pattern.push('\\');
        }
        pattern.push(c);
        return;
    }
    let parts: String = std::iter::once(c).nfd().collect();
    let mut signs = parts.chars();
    let letter = signs.next().unwrap_or(c);
    if signs.all(is_mark) {
        // Another alphabet's letter: both cases, with and without what is on it.
        let mut forms = String::new();
        for form in [c, letter] {
            let cases = [Some(form), single(form.to_lowercase()), single(form.to_uppercase())];
            for form in cases.into_iter().flatten() {
                if !forms.contains(form) {
                    forms.push(form);
                }
            }
        }
        pattern.push_str(&format!("[{forms}]{ANY_MARKS}"));
    } else {
        // Written in one sign or in several ("한", "が").
        pattern.push_str(&format!("(?:{c}|{parts})"));
    }
}

fn single(mut chars: impl Iterator<Item = char>) -> Option<char> {
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_what_stands_between_spaces() {
        let words = |text| search_words(text).collect::<Vec<_>>();
        assert_eq!(words("  faktura\tmaj\u{a0}2026 "), ["faktura", "maj", "2026"]);
        assert_eq!(words("a\0b \0"), ["a", "b"]);
        assert_eq!(words(&"x ".repeat(40)).len(), 12);
    }

    #[test]
    fn a_letter_is_found_in_every_form_of_it() {
        for (letter, forms) in [('z', "zZżŻźŹžŽ"), ('l', "lLłŁľ"), ('o', "oOóÓöøộ"), ('i', "iIíıİ"), ('d', "dDđĐď")]
        {
            for form in forms.chars() {
                assert!(FORMS[&letter].contains(form), "{letter} {form}");
            }
        }
        assert_eq!(latin_letter('ж'), None);
        assert_eq!(latin_letter('한'), None);
        assert_eq!(latin_letter('5'), None);
        // One sign or two, with or without: the same pattern.
        assert_eq!(loosely("żółw"), loosely("zolw"));
        assert_eq!(loosely("z\u{307}o\u{301}łw"), loosely("ZÓŁW"));
    }

    #[test]
    fn signs_stand_for_themselves() {
        assert_eq!(loosely("(1).*"), r"\(1\)\.\*");
        assert_eq!(loosely("100%_"), r"100\%\_");
        assert_eq!(loosely_like("100%_"), "100.*.");
        assert_eq!(loosely_like(r"100\%\"), r"100\%\\");
        assert_eq!(loosely("жа"), format!("[жЖ]{ANY_MARKS}[аА]{ANY_MARKS}"));
        assert_eq!(loosely("й"), format!("[йЙиИ]{ANY_MARKS}"));
        assert_eq!(loosely("한"), "(?:한|\u{1112}\u{1161}\u{11ab})");
    }
}

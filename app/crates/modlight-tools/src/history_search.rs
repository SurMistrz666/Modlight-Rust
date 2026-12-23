//! Not upstream, whose history windows look for the whole phrase in names and tags: a
//! search that also finds an entry by its words in any order, and a picture by what can be
//! read on it (`modlight_core::picture_texts`).

use std::collections::HashMap;

use modlight_core::history::HistoryItem;
use modlight_core::names::helpers::fold;
use regex::Regex;

use crate::history::{matches_name_or_tags, wildcard};

/// What can be read on the pictures, by the paths of their files.
pub type Texts = HashMap<String, PictureText>;

/// Shorter searches are in every text there is.
const SHORTEST: usize = 2;
/// So many letters before the first word of a line are shown.
const BEFORE: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub struct PictureText {
    text: String,
    /// The same as a search is compared with it: without capitals and accents.
    folded: String,
}

impl PictureText {
    pub fn new(text: String) -> PictureText {
        PictureText {
            folded: fold(&text),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

/// What was typed. `?` is one character, `*` any.
pub struct Search {
    phrase: Regex,
    words: Vec<Regex>,
    in_texts: bool,
}

impl Search {
    /// None when nothing was typed: every entry is found.
    pub fn new(typed: &str) -> Option<Search> {
        let words: Vec<Regex> = typed.split_whitespace().filter_map(wildcard).collect();
        Some(Search {
            phrase: wildcard(typed).filter(|_| !typed.is_empty())?,
            in_texts: typed.chars().filter(|c| !c.is_whitespace()).count() >= SHORTEST,
            words,
        })
    }

    pub fn finds(&self, item: &HistoryItem, texts: &Texts) -> bool {
        self.by_name(item) || self.text(item, texts).is_some()
    }

    fn by_name(&self, item: &HistoryItem) -> bool {
        matches_name_or_tags(&self.phrase, item)
            || !self.words.is_empty()
                && (self.words.iter()).all(|word| matches_name_or_tags(word, item))
    }

    /// The text of the picture that has the words its name and its tags have not.
    fn text<'a>(&self, item: &HistoryItem, texts: &'a Texts) -> Option<&'a PictureText> {
        if !self.in_texts || self.words.is_empty() {
            return None;
        }
        let text = texts.get(&item.file_path)?;
        let found = |word: &Regex| word.is_match(&text.folded) || matches_name_or_tags(word, item);
        self.words.iter().all(found).then_some(text)
    }

    /// The line of the picture an entry was found by, from about the first of the words on;
    /// None for one found by its name.
    pub fn line(&self, item: &HistoryItem, texts: &Texts) -> Option<String> {
        if self.by_name(item) {
            return None;
        }
        let words = |line: &str| {
            let line = fold(line);
            self.words.iter().filter(|w| w.is_match(&line)).count()
        };
        let lines = self.text(item, texts)?.text.lines().map(str::trim);
        // The first one of those with the most words.
        let line = lines.rev().max_by_key(|line| words(line))?;
        let folded = fold(line);
        let word = self
            .words
            .iter()
            .filter_map(|w| w.find(&folded))
            .map(|m| m.start());
        let word = word.min().map_or(0, |at| folded[..at].chars().count());
        if word <= BEFORE {
            return Some(line.to_string());
        }
        let from = line
            .char_indices()
            .nth(word - BEFORE)
            .map_or(0, |(at, _)| at);
        // From the beginning of a word, if one begins there.
        let rest = line[from..].trim_start();
        let whole = rest
            .find(' ')
            .filter(|at| *at < BEFORE)
            .map_or(0, |at| at + 1);
        Some(format!("…{}", rest[whole..].trim_start()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, title: Option<&str>) -> HistoryItem {
        let mut item = HistoryItem {
            file_name: name.into(),
            file_path: format!("/shots/{name}"),
            ..HistoryItem::default()
        };
        if let Some(title) = title {
            item.set_tag(title);
        }
        item
    }

    #[test]
    fn a_picture_is_found_by_what_can_be_read_on_it() {
        let texts = Texts::from([(
            "/shots/a.png".to_string(),
            PictureText::new(
                "Sklep Żółw\nFaktura VAT 12/2026\nDo zapłaty: 1 234,00 zł\nFaktura".into(),
            ),
        )]);
        let line = |typed: &str, item: &HistoryItem| {
            let search = Search::new(typed).unwrap();
            let line = search.line(item, &texts);
            assert_eq!(
                search.finds(item, &texts),
                line.is_some() || search.by_name(item)
            );
            line
        };
        let picture = entry("a.png", Some("Safari"));
        assert_eq!(line("zolw", &picture).as_deref(), Some("Sklep Żółw"));
        // In any order, and from several lines: the first of those with the most words.
        assert_eq!(
            line("vat faktura", &picture).as_deref(),
            Some("Faktura VAT 12/2026")
        );
        assert_eq!(
            line("zapłaty żółw", &picture).as_deref(),
            Some("Sklep Żółw")
        );
        assert_eq!(
            line("12/202?", &picture).as_deref(),
            Some("Faktura VAT 12/2026")
        );
        // One word from a tag, the other from the picture.
        assert_eq!(
            line("safari vat", &picture).as_deref(),
            Some("Faktura VAT 12/2026")
        );
        for nothing in ["faktura kosz", "z", "żółw sklepik"] {
            assert_eq!(line(nothing, &picture), None, "{nothing}");
        }
        assert_eq!(line("faktura", &entry("b.png", None)), None, "not read");
        // The words of a long line are not beyond its end.
        let long = format!(
            "{} zażółć gęślą jaźń i Faktura, a dalej nic",
            "słowo ".repeat(30)
        );
        let long = Texts::from([("/shots/b.png".to_string(), PictureText::new(long))]);
        let found = Search::new("nic faktura")
            .unwrap()
            .line(&entry("b.png", None), &long);
        assert_eq!(
            found.as_deref(),
            Some("…zażółć gęślą jaźń i Faktura, a dalej nic")
        );

        // Found by its name: the line is not what it was found by.
        assert_eq!(line("png", &picture), None);
        assert!(Search::new("a.p").unwrap().finds(&picture, &texts));
        let wedding = entry("Wedding photo 2026.jpg", None);
        for typed in ["photo 2026", "2026 wedding", "WEDD* 2026", " photo "] {
            assert!(
                Search::new(typed).unwrap().finds(&wedding, &texts),
                "{typed}"
            );
        }
        assert!(!Search::new("2025 wedding").unwrap().finds(&wedding, &texts));
        assert!(Search::new("").is_none());
        assert!(Search::new("  ").is_some_and(|s| !s.finds(&entry("a", None), &texts)));
    }
}

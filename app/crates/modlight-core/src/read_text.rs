//! Text read from a picture, with the place of every word: what the text engines (Vision
//! on a Mac, Windows OCR) hand to whoever has to know where something is written.

use std::ops::Range;

/// A rectangle in fractions of the picture's sides, from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Place {
    pub fn union(&self, other: &Place) -> Place {
        Place {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    pub fn height(&self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    /// How much of the lower of the two is beside the other: 1 for two of the same row.
    pub fn beside(&self, other: &Place) -> f32 {
        let common = self.bottom.min(other.bottom) - self.top.max(other.top);
        let lower = self.height().min(other.height());
        if lower > 0.0 {
            (common / lower).max(0.0)
        } else {
            0.0
        }
    }
}

/// A word of a line: its bytes in the line's text and its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub range: Range<usize>,
    pub place: Place,
}

/// What an engine read as one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub place: Place,
    pub words: Vec<Word>,
}

impl Line {
    /// The place of a part of the text: every word it takes, and of a word it takes in
    /// part, that part. How wide a letter is nobody says, so what is left out of a word
    /// counts for less than its share: the part is whole, and may have a bit of its
    /// neighbour.
    pub fn place_of(&self, part: &Range<usize>) -> Option<Place> {
        let mut place: Option<Place> = None;
        for word in &self.words {
            let from = part.start.max(word.range.start);
            let to = part.end.min(word.range.end);
            if from >= to {
                continue;
            }
            let of = |r: Range<usize>| self.text.get(r).unwrap_or("").chars();
            let left_out = |r: Range<usize>| -> f32 {
                let narrow = |c: char| ".,;:!|'\"`()[]".contains(c);
                of(r).map(|c| if narrow(c) { 0.4 } else { 0.8 }).sum()
            };
            let letter =
                (word.place.right - word.place.left) / of(word.range.clone()).count().max(1) as f32;
            let own = Place {
                left: word.place.left + letter * left_out(word.range.start..from),
                right: word.place.right - letter * left_out(to..word.range.end),
                ..word.place
            };
            place = Some(place.map_or(own, |p| p.union(&own)));
        }
        place
    }
}

/// The words of a text and where they stand in it.
pub fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    text.split_whitespace().map(|word| {
        let from = word.as_ptr() as usize - text.as_ptr() as usize;
        from..from + word.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        // Every letter a hundredth wide.
        let at = |i: usize| text[..i].chars().count() as f32 / 100.0;
        let place = |r: &Range<usize>| Place {
            left: at(r.start),
            right: at(r.end),
            top: 0.1,
            bottom: 0.2,
        };
        Line {
            text: text.into(),
            place: place(&(0..text.len())),
            words: words(text)
                .map(|range| Word {
                    place: place(&range),
                    range,
                })
                .collect(),
        }
    }

    #[test]
    fn a_part_of_a_line_has_its_words_place() {
        let read = line("Zażółć: jan@example.com, dziś");
        let from = read.text.find("jan").unwrap();
        let place = read
            .place_of(&(from..from + "jan@example.com".len()))
            .unwrap();
        assert!((place.left - 0.08).abs() < 1e-4, "{place:?}");
        // The comma is left out, all of it when it is a narrow one.
        assert!((place.right - 0.236).abs() < 1e-4, "{place:?}");
        let two = read.place_of(&(0..from + 3)).unwrap();
        assert_eq!(two.left, 0.0);
        assert!(two.right > 0.11 && two.right < 0.15, "{two:?}");
        assert_eq!(read.place_of(&(8..8)), None);
    }
}

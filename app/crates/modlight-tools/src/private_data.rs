//! Not upstream: what a picture's text gives away. E-mail addresses, telephone, card and
//! account numbers, numbers of documents, addresses of computers, passwords and keys, found
//! in the text an engine read from the picture, for the editor to cover.
//!
//! Something covered that did not have to be is one press away from being back; something
//! left readable is sent to people. So what could be either is covered, unless it is plainly
//! something else (an amount with its currency, a version, a type in a program).

use std::net::Ipv6Addr;
use std::ops::Range;
use std::sync::LazyLock;

use modlight_core::read_text::{Line, Place};
use regex::{Captures, Regex};

/// What was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Email,
    Phone,
    Card,
    Account,
    /// PESEL, an identity card, a passport, a social security number.
    Document,
    /// The address of a computer: IP or MAC.
    Address,
    /// A password, a PIN, a key, a token.
    Secret,
}

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("a pattern"));
    };
}

pattern!(
    EMAIL,
    r"[\p{L}\p{N}][\p{L}\p{N}._%+\-]*\s?@\s?(?:[\p{L}\p{N}\-]+\.)+\p{L}{2,}"
);
pattern!(IN_ADDRESS, r"://([^\s/@:]+:[^\s/@]+)@");
pattern!(
    IN_QUERY,
    r"(?i)[?&#](?:access_?token|token|api_?key|key|sig|signature|secret|password|pass|auth|session|sid)=([^&#\s]+)"
);
// The letters of "hasło" as an engine takes them in small print.
pattern!(
    LABEL,
    r"(?i)(?:^|[^\p{L}\p{N}])(?:has[łlit1]o|password|passwd|passphrase|passcode|pwd|pin|token|secret|cvv2?|cvc2?|(?:api|access|secret|private)[ _\-]?key|klucz)(?:[ _\-][^:=]{0,24})?[ ]*[:=]"
);
pattern!(
    IBAN,
    r"[A-Z]{2}\d{2}(?: ?[A-Z0-9]{4}){2,7}(?: ?[A-Z0-9]{1,3})?"
);
pattern!(POLISH_ACCOUNT, r"\d{2}(?: ?\d{4}){6}");
pattern!(CARD, r"\d(?:[ \-]?\d){13,18}");
pattern!(CARD_IN_FOURS, r"\d{4}([ \-])\d{4}[ \-]\d{4}[ \-]\d{4}");
pattern!(ELEVEN_DIGITS, r"\d{11}");
pattern!(DOCUMENT, r"[A-Z]{3} ?\d{6}|[A-Z]{2} ?\d{7}");
pattern!(SOCIAL_SECURITY, r"\d{3}-\d{2}-\d{4}");
pattern!(PHONE_WITH_CODE, r"(?:\+|00)[1-9][\d \-().]{5,18}\d");
pattern!(
    PHONE_IN_GROUPS,
    r"\d{3}[ \-]\d{3}[ \-]\d{3}|\(?\d{2}\)?[ \-]\d{3}[ \-]\d{2}[ \-]\d{2}|\(?\d{3}\)?[ \-.]\d{3}[ \-.]\d{4}"
);
pattern!(
    PHONE_WITH_LABEL,
    r"(?i)(?:^|[^\p{L}])(?:tel|telefonu?|phone|mobile|kom|gsm|fax|faks)[^\p{L}\d+(]{1,8}([+(]?\d[\d \-()./]{5,18}\d)"
);
pattern!(
    MONEY,
    r"(?i)^(?:[.,]\d|\s?(?:zł|pln|eur|usd|gbp|chf|czk|[€$£%]|km|m²|kg|szt))"
);
pattern!(VERSION, r"(?i)(?:wersj\p{L}*|version|ver\.?|build|v)\s*$");
pattern!(IPV4, r"\d{1,3}(?:\.\d{1,3}){3}");
pattern!(IPV6, r"[0-9A-Fa-f:]{6,45}");
pattern!(MAC, r"(?:[0-9A-Fa-f]{2}[:\-]){5}[0-9A-Fa-f]{2}");
pattern!(
    KNOWN_KEY,
    r"^(?:eyJ[^\s]{16,}|(?:sk|pk|rk)[-_][^\s]{16,}|gh[pousr]_[^\s]{16,}|github_pat_[^\s]{16,}|glpat-[^\s]{12,}|xox[abeoprs]-[^\s]{10,}|(?:AKIA|ASIA)[A-Z0-9]{12,}|AIza[^\s]{30,}|ya29\.[^\s]{20,}|npm_[^\s]{30,}|hf_[^\s]{20,}|\d{8,10}:[\w\-]{30,})$"
);
pattern!(
    ABOUT_A_KEY,
    r"(?i)key|token|secret|klucz|has[łlit1]o|passw|auth|bearer|api"
);
pattern!(ABOUT_A_SUM, r"(?i)sha-?\d|commit|digest|checksum|md5|suma");
pattern!(
    NO_VALUE,
    r"(?i)^(?:string|str|&str|bool|boolean|number|int|integer|text|varchar|null|none|nil|undefined|true|false|self|this|required|optional|brak|wymagane|nie|tak|yes|no)\b"
);

/// What a line of text gives away, from its beginning to its end.
pub fn find(text: &str) -> Vec<(Kind, Range<usize>)> {
    let mut found: Vec<(Kind, Range<usize>)> = Vec::new();
    // What was found first keeps its place: an account number is no telephone number.
    let mut add = |kind: Kind, range: Range<usize>| {
        if !range.is_empty() && !found.iter().any(|(_, r)| overlap(r, &range)) {
            found.push((kind, range));
        }
    };
    for pattern in [&IN_ADDRESS, &IN_QUERY] {
        for part in pattern.captures_iter(text).filter_map(first) {
            add(Kind::Secret, part);
        }
    }
    for label in LABEL.find_iter(text) {
        add(Kind::Secret, value_at(text, label.end()));
    }
    for m in EMAIL.find_iter(text) {
        add(Kind::Email, m.range());
    }
    for word in modlight_core::read_text::words(text) {
        for part in values(text, word) {
            if is_key(&text[part.clone()], text) {
                add(Kind::Secret, part);
            }
        }
    }
    let mut alone = |kind: Kind, pattern: &Regex, fits: &dyn Fn(&str) -> bool| {
        for m in pattern.find_iter(text) {
            if stands_alone(text, &m.range()) && fits(m.as_str()) {
                add(kind, m.range());
            }
        }
    };
    let in_fours = |t: &str| t.split([' ', '-']).filter(|p| p.len() == 4).count() >= 3;
    alone(Kind::Account, &IBAN, &|t| in_fours(t) || is_iban(t));
    alone(Kind::Account, &POLISH_ACCOUNT, &|t| {
        in_fours(t) || is_iban(&format!("PL{t}"))
    });
    alone(Kind::Card, &CARD_IN_FOURS, &|_| true);
    alone(Kind::Card, &CARD, &is_card);
    alone(Kind::Document, &ELEVEN_DIGITS, &is_pesel);
    alone(Kind::Document, &DOCUMENT, &is_document);
    alone(Kind::Document, &SOCIAL_SECURITY, &|_| true);
    alone(Kind::Address, &MAC, &|_| true);
    alone(Kind::Address, &IPV6, &|t| {
        t.parse::<Ipv6Addr>()
            .is_ok_and(|a| !a.is_loopback() && !a.is_unspecified())
    });
    for m in IPV4.find_iter(text) {
        if stands_alone(text, &m.range())
            && is_ipv4(m.as_str())
            && !VERSION.is_match(&text[..m.start()])
        {
            add(Kind::Address, m.range());
        }
    }
    let digits = |t: &str| t.chars().filter(char::is_ascii_digit).count();
    for part in PHONE_WITH_LABEL.captures_iter(text).filter_map(first) {
        if (7..=15).contains(&digits(&text[part.clone()])) {
            add(Kind::Phone, part);
        }
    }
    for m in PHONE_WITH_CODE.find_iter(text) {
        if stands_alone(text, &m.range()) && (9..=15).contains(&digits(m.as_str())) {
            add(Kind::Phone, m.range());
        }
    }
    for m in PHONE_IN_GROUPS.find_iter(text) {
        // 123 456 789 is a telephone number, 123 456 789 zł and 1 123 456 789 are not.
        let before = text[..m.start()].trim_end();
        let more = before.len() < m.start() && before.ends_with(|c: char| c.is_ascii_digit());
        if stands_alone(text, &m.range()) && !more && !MONEY.is_match(&text[m.end()..]) {
            add(Kind::Phone, m.range());
        }
    }
    found.sort_by_key(|(_, r)| r.start);
    found
}

/// Where the things given away are, in a picture's lines. The value beside a label counts
/// too when the engine read the two as lines of their own ("Hasło:" and, a tab further, the
/// password).
pub fn places(lines: &[Line]) -> Vec<(Kind, Place)> {
    let mut found = Vec::new();
    for line in lines {
        let parts = find(&line.text);
        for (kind, range) in &parts {
            if let Some(place) = line.place_of(range) {
                found.push((*kind, place));
            }
        }
        let text = line.text.trim_end();
        let labelled = LABEL
            .find_iter(text)
            .last()
            .is_some_and(|l| l.end() == text.len());
        if labelled && let Some(value) = beside(lines, line) {
            found.push((Kind::Secret, value));
        }
    }
    found.dedup();
    found
}

/// The nearest line to the right in the same row, when it can be a password: with the
/// field empty it is the next label.
fn beside(lines: &[Line], label: &Line) -> Option<Place> {
    lines
        .iter()
        .filter(|l| l.place.left >= label.place.right && l.place.beside(&label.place) >= 0.5)
        .min_by(|a, b| a.place.left.total_cmp(&b.place.left))
        .filter(|l| !value_at(&l.text, 0).is_empty() && !l.text.trim_end().ends_with([':', '=']))
        .map(|l| l.place)
}

fn overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn first(c: Captures) -> Option<Range<usize>> {
    c.get(1).map(|m| m.range())
}

/// Nothing goes on before or after it: a number inside a longer one is not that number.
fn stands_alone(text: &str, range: &Range<usize>) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let before = text[..range.start].chars().next_back();
    let mut after = text[range.end..].chars();
    let next = after.next();
    let goes_on = matches!(next, Some('.' | ',' | '-' | ':'))
        && after.next().is_some_and(|c| c.is_ascii_digit())
        && next != Some(':');
    !before.is_some_and(|c| part(c) || c == '.') && !next.is_some_and(part) && !goes_on
}

/// The value after a label: up to the next thing in the line. Empty when it is hidden
/// already, or is a type or a word that says there is none.
fn value_at(text: &str, from: usize) -> Range<usize> {
    let rest = &text[from..];
    let start = from + (rest.len() - rest.trim_start_matches([' ', '"', '\'', '`', '„']).len());
    let rest = &text[start..];
    let mut end = rest.len();
    for stop in [", ", "; ", " | ", " • ", " · ", "  "] {
        end = end.min(rest.find(stop).unwrap_or(end));
    }
    let value = rest[..end].trim_end_matches([' ', '"', '\'', '`', '”', ';', ',']);
    let hidden = |c: char| "•●∙·*.…-–—_ ".contains(c);
    if value.chars().all(hidden) || NO_VALUE.is_match(value) || value.contains("()") {
        return start..start;
    }
    start..start + value.len()
}

/// What in a word can be a key: the word without its quotes, or what follows `NAME=`.
fn values(text: &str, word: Range<usize>) -> Vec<Range<usize>> {
    let around = |c: char| "\"'`„”“,;()[]{}<>.".contains(c);
    let trimmed = |range: Range<usize>| {
        let t = &text[range.clone()];
        let from = range.start + (t.len() - t.trim_start_matches(around).len());
        from..from.max(range.start + t.trim_end_matches(around).len())
    };
    let whole = trimmed(word);
    let mut parts = vec![whole.clone()];
    if let Some(at) = text[whole.clone()].find(['=', ':'])
        && whole.start + at + 1 < whole.end
    {
        parts.insert(0, trimmed(whole.start + at + 1..whole.end));
    }
    parts
}

/// A key by its beginning, or by its looks: letters of both sizes and digits, mixed as
/// nobody writes them.
fn is_key(word: &str, line: &str) -> bool {
    if KNOWN_KEY.is_match(word) {
        return true;
    }
    let length = word.chars().count();
    if length < 24
        || !word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+/=_-Ø".contains(c))
    {
        return false;
    }
    let digits = word.chars().filter(char::is_ascii_digit).count();
    if length >= 32 && digits > 0 && digits < length && word.chars().all(|c| c.is_ascii_hexdigit())
    {
        return ABOUT_A_KEY.is_match(line) && !ABOUT_A_SUM.is_match(line);
    }
    // A path has its words between slashes.
    if word.contains('/') && !word.contains(['+', '=']) {
        return false;
    }
    let class = |c: char| match c {
        'a'..='z' => 1,
        'A'..='Z' => 2,
        '0'..='9' => 3,
        _ => 0,
    };
    let classes: Vec<i32> = word.chars().map(class).collect();
    let longest = word.split(['-', '_']).map(str::len).max().unwrap_or(0);
    [1, 2, 3].iter().all(|c| classes.contains(c))
        && longest >= 12
        && length as f32 / pieces(&classes) as f32 <= 2.45
}

/// Of how many words (`User`, `HTTP`, `42`) a name would be made. In names they have four
/// letters and more, in a random string two.
fn pieces(classes: &[i32]) -> usize {
    let runs: Vec<&[i32]> = classes.chunk_by(|a, b| a == b).collect();
    let capitals = runs.windows(2).filter(|w| *w[0] == [2] && w[1][0] == 1);
    runs.len() - capitals.count()
}

/// ISO 13616: the check digits of an account number.
fn is_iban(text: &str) -> bool {
    let plain: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !(15..=34).contains(&plain.len()) {
        return false;
    }
    let mut rest = 0;
    for c in plain[4..].iter().chain(&plain[..4]) {
        let Some(value) = c.to_digit(36) else {
            return false;
        };
        rest = (rest * if value > 9 { 100 } else { 10 } + value) % 97;
    }
    rest == 1
}

/// A payment card's number: what cards begin with, and Luhn's check digit.
fn is_card(text: &str) -> bool {
    let digits: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
    let sum: u32 = (digits.iter().rev().enumerate())
        .map(|(i, d)| {
            if i % 2 == 0 {
                *d
            } else {
                d * 2 / 10 + d * 2 % 10
            }
        })
        .sum();
    (2..=6).contains(&digits[0]) && sum.is_multiple_of(10)
}

/// A PESEL: a day of birth and a check digit.
fn is_pesel(text: &str) -> bool {
    let d: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
    let weights = [1, 3, 7, 9, 1, 3, 7, 9, 1, 3, 1];
    let sum: u32 = d.iter().zip(weights).map(|(d, w)| d * w).sum();
    let (month, day) = ((d[2] * 10 + d[3]) % 20, d[4] * 10 + d[5]);
    sum.is_multiple_of(10) && (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// A Polish identity card or passport, by its check digit.
fn is_document(text: &str) -> bool {
    let values: Vec<u32> = text.chars().filter_map(|c| c.to_digit(36)).collect();
    let letters = text.chars().filter(char::is_ascii_uppercase).count();
    let mut weights = vec![7, 3, 1, 7, 3, 1, 7, 3];
    weights.insert(letters, 9);
    let sum: u32 = values.iter().zip(weights).map(|(v, w)| v * w).sum();
    sum.is_multiple_of(10)
}

/// The address of some computer, not of this one, of a network or of none.
fn is_ipv4(text: &str) -> bool {
    let parts: Vec<u32> = text.split('.').filter_map(|p| p.parse().ok()).collect();
    parts.iter().all(|p| *p < 256) && !matches!(parts[0], 0 | 127 | 255)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Kind::*;
    use modlight_core::read_text::{self, Word};

    fn seen(text: &str) -> Vec<(Kind, &str)> {
        find(text).into_iter().map(|(k, r)| (k, &text[r])).collect()
    }

    #[test]
    fn what_a_line_gives_away() {
        let cases: &[(&str, &[(Kind, &str)])] = &[
            (
                "Klient: Jan Kowalski, e-mail: jan.kowalski+sklep@example.com, tel. +48 601 234 567",
                &[
                    (Email, "jan.kowalski+sklep@example.com"),
                    (Phone, "+48 601 234 567"),
                ],
            ),
            (
                "biuro @firma-przyklad.pl • 22 123 45 67",
                &[(Email, "biuro @firma-przyklad.pl"), (Phone, "22 123 45 67")],
            ),
            (
                "Zadzwoń: 601-234-567 albo (22) 123 45 67",
                &[(Phone, "601-234-567"), (Phone, "(22) 123 45 67")],
            ),
            ("tel.: 601234567", &[(Phone, "601234567")]),
            ("Call (212) 555-0147", &[(Phone, "(212) 555-0147")]),
            (
                "PL61 1090 1014 0000 0712 1981 2874",
                &[(Account, "PL61 1090 1014 0000 0712 1981 2874")],
            ),
            (
                "Konto: 61109010140000071219812874",
                &[(Account, "61109010140000071219812874")],
            ),
            (
                "IBAN DE89370400440532013000",
                &[(Account, "DE89370400440532013000")],
            ),
            (
                "4111 1111 1111 1111 ważna do 12/28",
                &[(Card, "4111 1111 1111 1111")],
            ),
            ("Amex 378282246310005", &[(Card, "378282246310005")]),
            ("PESEL 44051401359", &[(Document, "44051401359")]),
            ("Dowód ABA300000", &[(Document, "ABA300000")]),
            ("SSN 078-05-1120", &[(Document, "078-05-1120")]),
            (
                "ssh root@203.0.113.42 -p 2222",
                &[(Address, "203.0.113.42")],
            ),
            (
                "inet6 2001:db8::ff00:42:8329 prefixlen 64",
                &[(Address, "2001:db8::ff00:42:8329")],
            ),
            ("ether a4:83:e7:12:9b:0f", &[(Address, "a4:83:e7:12:9b:0f")]),
        ];
        for (text, expected) in cases {
            assert_eq!(seen(text), *expected, "{text}");
        }
    }

    #[test]
    fn passwords_and_keys() {
        let cases: &[(&str, &[(Kind, &str)])] = &[
            ("Hasło: hunter2-Zima!", &[(Secret, "hunter2-Zima!")]),
            // As Vision reads small print.
            (
                "Hasio: moje tajne, Rola: Administrator",
                &[(Secret, "moje tajne")],
            ),
            ("Hasło do WiFi: Kot12345", &[(Secret, "Kot12345")]),
            ("PIN: 1234", &[(Secret, "1234")]),
            ("DB_PASSWORD=\"s3cret\";", &[(Secret, "s3cret")]),
            (
                "postgres://admin:s3cret@db.example.com/x",
                &[(Secret, "admin:s3cret")],
            ),
            (
                "https://example.com/f?id=7&token=abc123&x=1",
                &[(Secret, "abc123")],
            ),
            (
                "curl -H \"Authorization: Bearer eyJhbGci0iJIUzI1NiJ9.eyJzdWIi0iJvbGEifQ.c2lnbmFødXJl\" https://api.example.com",
                &[(
                    Secret,
                    "eyJhbGci0iJIUzI1NiJ9.eyJzdWIi0iJvbGEifQ.c2lnbmFødXJl",
                )],
            ),
            (
                "export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE",
                &[(Secret, "AKIAIOSFODNN7EXAMPLE")],
            ),
            (
                "ghp_abcDEF1234567890abcDEF1234567890abcd",
                &[(Secret, "ghp_abcDEF1234567890abcDEF1234567890abcd")],
            ),
            (
                "aws_secret_access_key = wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
                &[(Secret, "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")],
            ),
            (
                "Login: ola, hasło: kot, PIN: 4321",
                &[(Secret, "kot"), (Secret, "4321")],
            ),
            (
                "x-api: 9aF3kLm2Qz8Rt5Vb1Nc7Yw4E",
                &[(Secret, "9aF3kLm2Qz8Rt5Vb1Nc7Yw4E")],
            ),
            (
                "X-Api-Key 5f4dcc3b5aa765d61d8327deb882cf99",
                &[(Secret, "5f4dcc3b5aa765d61d8327deb882cf99")],
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(seen(text), *expected, "{text}");
        }
    }

    #[test]
    fn what_only_looks_like_it_stays() {
        for text in [
            "Zamówienie 100 245 z 23.12.2026",
            "Kwota 1 234 567,89 zł, rabat 12%, wersja 0.12.0.1, godzina 10:04:33",
            "Budżet: 123 456 789 zł",
            "1 123 456 789 odsłon",
            "wersja 10.15.7.2",
            "listening on 127.0.0.1, 0.0.0.0, maska 255.255.255.0",
            "git log --oneline: 622a412 Server, panel: a log for administrators",
            "commit bdf192126d08231c0872fa0d1663717e7fdaccf74 (key)",
            "/Users/jan/Documents/Project2026/Report-Final2.pdf",
            "getUserAccountByIdAndTwoFactorToken2",
            "FFmpegOptionsWindow_Codec_H264_AMD_hint",
            "Modlight-1-2-macos-arm64 x86_64-pc-windows-msvc",
            "Win32_Graphics_Direct3D11",
            "let token: String = read_token();",
            "password: string | undefined",
            "Hasło: ••••••••",
            "Password: ************",
            "Hasło:",
            "00-950 Warszawa, ul. Długa 5",
            "me @ home. Then",
            "590123412345",
        ] {
            assert_eq!(seen(text), [], "{text}");
        }
    }

    fn line(text: &str, left: f32, top: f32) -> Line {
        let at = |i: usize| left + text[..i].chars().count() as f32 / 100.0;
        let place = |r: &Range<usize>| Place {
            left: at(r.start),
            right: at(r.end),
            top,
            bottom: top + 0.02,
        };
        Line {
            text: text.into(),
            place: place(&(0..text.len())),
            words: read_text::words(text)
                .map(|range| Word {
                    place: place(&range),
                    range,
                })
                .collect(),
        }
    }

    /// A form is read as lines of its own: the label, and further on what it is of.
    #[test]
    fn the_value_beside_a_label_is_found() {
        let lines = [
            line("Hasło:", 0.1, 0.10),
            line("Nazwa", 0.1, 0.14),
            line("kotek", 0.3, 0.101),
            line("Administrator", 0.6, 0.10),
            line("Token:", 0.1, 0.20),
            line("••••••", 0.3, 0.20),
            line("Klucz API:", 0.1, 0.24),
            line("Rola:", 0.3, 0.24),
            line("Gość", 0.5, 0.24),
            line("PIN", 0.1, 0.30),
            line("Utworzono", 0.3, 0.30),
        ];
        let found = places(&lines);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0], (Secret, lines[2].place));
    }
}

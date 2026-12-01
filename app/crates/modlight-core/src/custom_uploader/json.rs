//! JSON as Newtonsoft's `JsonTextReader` reads it, which is more than the standard allows:
//! `//` and `/* */` comments, trailing commas, single-quoted strings, property names
//! without quotes, raw line breaks in strings, `NaN`, `Infinity`, `undefined`, hexadecimal
//! and octal integers. ShareX reads `.sxcu` files and servers' answers with it, so both
//! are read with it here too.
//!
//! Numbers keep what Newtonsoft keeps of them: an integer its digits (it has no largest
//! one), a number with a point or an exponent a double. Read as `JToken.Parse` reads a
//! document ([`parse_token`]), a string in the shape of a date becomes a date, as
//! `DateParseHandling.DateTime` makes it.
//!
//! Nesting stops at [`MAX_DEPTH`], Newtonsoft's own limit, so no document can use up the
//! stack. `new Date(...)` and other constructors are refused.

use chrono::{Local, NaiveDate, NaiveDateTime, TimeDelta, TimeZone, Utc};

/// `JsonReader.MaxDepth`.
pub const MAX_DEPTH: usize = 64;

/// One value. Deliberately without `Debug` outside tests: a `.sxcu` holds secrets.
#[derive(Clone, PartialEq)]
#[cfg_attr(test, derive(Debug))]
pub enum Json {
    Null,
    Undefined,
    Bool(bool),
    /// The digits, with a leading `-` when negative.
    Integer(String),
    Float(f64),
    /// A number with a point or an exponent as it was written, when a document is read for
    /// properties ([`parse`]): `ReadAsString` keeps its spelling (`14.0`, `1.50`).
    Decimal(String),
    String(String),
    /// A string `JToken.Parse` took for a date: the text as written, and the moment as
    /// .NET holds it (its own clock: local for an offset, UTC for `Z`).
    Date(String, NaiveDateTime),
    Array(Vec<Json>),
    /// In the order written; a repeated name keeps its first place and its last value.
    Object(Vec<(String, Json)>),
}

/// Why a text is not JSON (`JsonReaderException`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub message: String,
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl Json {
    /// A member by its exact name.
    pub fn member(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// A member as Newtonsoft matches one to a property: the exact name, else ignoring
    /// case.
    pub fn property(&self, name: &str) -> Option<&Json> {
        self.member(name).or_else(|| match self {
            Json::Object(members) => members
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v),
            _ => None,
        })
    }

    /// The same value for a document this app keeps (`serde_json`).
    pub fn to_value(&self) -> serde_json::Value {
        use serde_json::Value;
        match self {
            Json::Null | Json::Undefined => Value::Null,
            Json::Bool(value) => Value::Bool(*value),
            Json::Integer(digits) => digits
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| digits.parse::<u64>().map(Value::from))
                .unwrap_or_else(|_| Value::String(digits.clone())),
            Json::Float(value) => serde_json::Number::from_f64(*value)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            Json::Decimal(text) => text
                .parse()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            Json::String(text) | Json::Date(text, _) => Value::String(text.clone()),
            Json::Array(items) => Value::Array(items.iter().map(Json::to_value).collect()),
            Json::Object(members) => Value::Object(
                members
                    .iter()
                    .map(|(name, value)| (name.clone(), value.to_value()))
                    .collect(),
            ),
        }
    }

    /// `(string)JToken`: `None` is null; an array or an object cannot be one.
    pub fn to_text(&self) -> Result<Option<String>, String> {
        Ok(match self {
            Json::Null | Json::Undefined => None,
            Json::Bool(true) => Some("True".into()),
            Json::Bool(false) => Some("False".into()),
            Json::Integer(digits) => Some(digits.clone()),
            Json::Float(value) => Some(double_text(*value)),
            Json::Decimal(text) => Some(text.clone()),
            Json::String(text) => Some(text.clone()),
            Json::Date(_, moment) => Some(moment.format("%m/%d/%Y %H:%M:%S").to_string()),
            Json::Array(_) => return Err("Can not convert Array to String.".into()),
            Json::Object(_) => return Err("Can not convert Object to String.".into()),
        })
    }
}

/// A document, with strings left as strings (how a property of type string is read).
pub fn parse(text: &str) -> Result<Json, JsonError> {
    read(text, false)
}

/// The first value of a document, whatever comes after it: `JsonSerializer.Deserialize`
/// with `CheckAdditionalContent` off, as ShareX imports a file. One cut short is refused
/// (ShareX takes what is there).
pub fn parse_first(text: &str) -> Result<Json, JsonError> {
    reader(text, false).first()
}

/// `JToken.Parse`: as [`parse`], with dates.
pub fn parse_token(text: &str) -> Result<Json, JsonError> {
    read(text, true)
}

fn reader(text: &str, dates: bool) -> Reader<'_> {
    Reader {
        text: text.strip_prefix('\u{feff}').unwrap_or(text),
        at: 0,
        dates,
    }
}

fn read(text: &str, dates: bool) -> Result<Json, JsonError> {
    let mut reader = reader(text, dates);
    let value = reader.first()?;
    reader.blanks()?;
    match reader.peek() {
        None => Ok(value),
        Some(c) => Err(reader.error(&format!(
            "Additional text encountered after finished reading JSON content: {c}"
        ))),
    }
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
    dates: bool,
}

impl Reader<'_> {
    fn first(&mut self) -> Result<Json, JsonError> {
        self.blanks()?;
        if self.peek().is_none() {
            return Err(self.error("Error reading JSON: there is nothing to read"));
        }
        self.value(0)
    }

    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn error(&self, what: &str) -> JsonError {
        let before = &self.text[..self.at.min(self.text.len())];
        let line = before.matches('\n').count() + 1;
        let position = before
            .rfind('\n')
            .map_or(before.len(), |newline| before.len() - newline - 1);
        JsonError {
            message: format!("{what}. Line {line}, position {position}."),
        }
    }

    /// White space and comments.
    fn blanks(&mut self) -> Result<(), JsonError> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() || c == '\u{feff}' => {
                    self.bump();
                }
                Some('/') if self.rest().starts_with("//") => {
                    let end = self.rest().find(['\n', '\r']);
                    self.at = end.map_or(self.text.len(), |end| self.at + end);
                }
                Some('/') if self.rest().starts_with("/*") => match self.rest()[2..].find("*/") {
                    Some(end) => self.at += 2 + end + 2,
                    None => return Err(self.error("Unexpected end while parsing comment")),
                },
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json, JsonError> {
        match self.peek() {
            Some('{') => self.object(depth + 1),
            Some('[') => self.array(depth + 1),
            Some(quote @ ('"' | '\'')) => {
                self.bump();
                let text = self.string(quote)?;
                Ok(match self.dates.then(|| date(&text)).flatten() {
                    Some(moment) => Json::Date(text, moment),
                    None => Json::String(text),
                })
            }
            Some(c) if c.is_ascii_digit() || c == '-' || c == '.' => self.number(),
            Some(c) if c.is_ascii_alphabetic() => self.word(),
            Some(c) => Err(self.error(&format!(
                "Unexpected character encountered while parsing value: {c}"
            ))),
            None => Err(self.error("Unexpected end when reading JSON")),
        }
    }

    fn check_depth(&self, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.error(&format!(
                "The reader's MaxDepth of {MAX_DEPTH} has been exceeded"
            )));
        }
        Ok(())
    }

    fn object(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.check_depth(depth)?;
        self.bump();
        let mut members: Vec<(String, Json)> = Vec::new();
        let mut places: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        loop {
            self.blanks()?;
            let name = match self.peek() {
                Some('}') => {
                    self.bump();
                    return Ok(Json::Object(members));
                }
                Some(quote @ ('"' | '\'')) => {
                    self.bump();
                    self.string(quote)?
                }
                Some(c) if is_name(c) => {
                    let mut name = String::new();
                    while let Some(c) = self.peek().filter(|c| is_name(*c)) {
                        name.push(c);
                        self.bump();
                    }
                    name
                }
                Some(c) => {
                    return Err(self.error(&format!("Invalid property identifier character: {c}")));
                }
                None => return Err(self.error("Unexpected end when reading JSON")),
            };
            self.blanks()?;
            if self.peek() != Some(':') {
                return Err(self.error("Invalid character after parsing property name"));
            }
            self.bump();
            self.blanks()?;
            let value = self.value(depth)?;
            match places.get(&name) {
                Some(place) => members[*place].1 = value,
                None => {
                    places.insert(name.clone(), members.len());
                    members.push((name, value));
                }
            }
            self.blanks()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some('}') => {}
                Some(c) => {
                    return Err(self.error(&format!(
                        "After parsing a value an unexpected character was encountered: {c}"
                    )));
                }
                None => return Err(self.error("Unexpected end when reading JSON")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json, JsonError> {
        self.check_depth(depth)?;
        self.bump();
        let mut items = Vec::new();
        loop {
            self.blanks()?;
            match self.peek() {
                Some(']') => {
                    self.bump();
                    return Ok(Json::Array(items));
                }
                // `[1,,2]`: the missing one is undefined.
                Some(',') => {
                    self.bump();
                    items.push(Json::Undefined);
                    continue;
                }
                None => return Err(self.error("Unexpected end when reading JSON")),
                Some(_) => {}
            }
            items.push(self.value(depth)?);
            self.blanks()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => {}
                Some(c) => {
                    return Err(self.error(&format!(
                        "After parsing a value an unexpected character was encountered: {c}"
                    )));
                }
                None => return Err(self.error("Unexpected end when reading JSON")),
            }
        }
    }

    /// The string after its opening quote.
    fn string(&mut self, quote: char) -> Result<String, JsonError> {
        let mut units: Vec<u16> = Vec::new();
        let mut text = String::new();
        // UTF-16 escapes are gathered, so that a pair written as two escapes is one
        // character; a lone half becomes U+FFFD.
        fn flush(units: &mut Vec<u16>, text: &mut String) {
            if !units.is_empty() {
                text.push_str(&String::from_utf16_lossy(units));
                units.clear();
            }
        }
        loop {
            let Some(c) = self.bump() else {
                return Err(self.error("Unterminated string. Expected delimiter"));
            };
            if c == quote {
                flush(&mut units, &mut text);
                return Ok(text);
            }
            if c != '\\' {
                flush(&mut units, &mut text);
                text.push(c);
                continue;
            }
            let Some(escape) = self.bump() else {
                return Err(self.error("Unterminated string. Expected delimiter"));
            };
            if escape == 'u' {
                let digits = self.rest().get(..4).unwrap_or_default();
                match u16::from_str_radix(digits, 16) {
                    Ok(unit) if digits.bytes().all(|b| b.is_ascii_hexdigit()) => {
                        units.push(unit);
                        self.at += 4;
                    }
                    _ => return Err(self.error("Invalid Unicode escape sequence")),
                }
                continue;
            }
            flush(&mut units, &mut text);
            text.push(match escape {
                'b' => '\u{8}',
                't' => '\t',
                'n' => '\n',
                'f' => '\u{c}',
                'r' => '\r',
                '\\' | '"' | '\'' | '/' => escape,
                other => {
                    return Err(self.error(&format!("Bad JSON escape sequence: \\{other}")));
                }
            });
        }
    }

    fn number(&mut self) -> Result<Json, JsonError> {
        if self.rest().starts_with("-Infinity") {
            self.at += "-Infinity".len();
            return Ok(Json::Float(f64::NEG_INFINITY));
        }
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
        {
            self.bump();
        }
        let text = &self.text[start..self.at];
        let bad = || JsonError {
            message: format!("Input string '{text}' is not a valid number."),
        };
        let bytes = text.as_bytes();
        // `0x1F` and `017`: hexadecimal and octal.
        if bytes[0] == b'0' && bytes.len() > 1 && !matches!(bytes[1], b'.' | b'e' | b'E') {
            let parsed = if matches!(bytes[1], b'x' | b'X') {
                i64::from_str_radix(&text[2..], 16)
            } else {
                i64::from_str_radix(text, 8)
            };
            return parsed
                .map(|value| Json::Integer(value.to_string()))
                .map_err(|_| bad());
        }
        let digits = text.strip_prefix('-').unwrap_or(text);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let trimmed = digits.trim_start_matches('0');
            let trimmed = if trimmed.is_empty() { "0" } else { trimmed };
            let sign = if text.starts_with('-') && trimmed != "0" {
                "-"
            } else {
                ""
            };
            return Ok(Json::Integer(format!("{sign}{trimmed}")));
        }
        let shaped = digits
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
        match text.parse::<f64>() {
            Ok(_) if shaped && !self.dates => Ok(Json::Decimal(text.to_string())),
            Ok(value) if shaped => Ok(Json::Float(value)),
            _ => Err(bad()),
        }
    }

    fn word(&mut self) -> Result<Json, JsonError> {
        for (word, value) in [
            ("true", Json::Bool(true)),
            ("false", Json::Bool(false)),
            ("null", Json::Null),
            ("undefined", Json::Undefined),
            ("NaN", Json::Float(f64::NAN)),
            ("Infinity", Json::Float(f64::INFINITY)),
        ] {
            if let Some(after) = self.rest().strip_prefix(word)
                && !after.chars().next().is_some_and(is_name)
            {
                self.at += word.len();
                return Ok(value);
            }
        }
        let c = self.peek().unwrap_or(' ');
        Err(self.error(&format!(
            "Unexpected character encountered while parsing value: {c}"
        )))
    }
}

/// `ValidIdentifierChar`.
fn is_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// `DateTimeUtils.TryParseDateTime`: ISO 8601 as Newtonsoft recognises it, or
/// `/Date(milliseconds)/`, as the local or UTC clock .NET would hold.
fn date(text: &str) -> Option<NaiveDateTime> {
    if text.starts_with('/') {
        return microsoft_date(text);
    }
    if !(19..=40).contains(&text.len()) || !text.is_ascii() {
        return None;
    }
    let bytes = text.as_bytes();
    let two = |at: usize| -> Option<u32> {
        let (a, b) = (*bytes.get(at)?, *bytes.get(at + 1)?);
        (a.is_ascii_digit() && b.is_ascii_digit())
            .then(|| u32::from(a - b'0') * 10 + u32::from(b - b'0'))
    };
    let sign = |at: usize, c: u8| bytes.get(at) == Some(&c);
    if !(sign(4, b'-') && sign(7, b'-') && sign(10, b'T') && sign(13, b':') && sign(16, b':')) {
        return None;
    }
    let year = (two(0)? * 100 + two(2)?) as i32;
    let day = NaiveDate::from_ymd_opt(year, two(5)?, two(8)?)?;
    if year == 0 {
        return None;
    }
    let (hour, minute, second) = (two(11)?, two(14)?, two(17)?);
    if hour > 24 || minute > 59 || second > 59 || (hour == 24 && (minute != 0 || second != 0)) {
        return None;
    }
    let mut at = 19;
    if sign(at, b'.') {
        at += 1;
        let digits = bytes[at..]
            .iter()
            .take(7)
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 || (hour == 24 && bytes[at..at + digits].iter().any(|b| *b != b'0')) {
            return None;
        }
        at += digits;
    }
    let mut moment = day.and_hms_opt(0, 0, 0)?
        + TimeDelta::hours(i64::from(hour))
        + TimeDelta::minutes(i64::from(minute))
        + TimeDelta::seconds(i64::from(second));
    if at == bytes.len() {
        return Some(moment);
    }
    if matches!(bytes[at], b'Z' | b'z') && at + 1 == bytes.len() {
        return Some(moment);
    }
    let west = match bytes[at] {
        b'-' => true,
        b'+' => false,
        _ => return None,
    };
    let hours = i64::from(two(at + 1)?);
    at += 3;
    let mut minutes = 0;
    if at < bytes.len() {
        if sign(at, b':') {
            at += 1;
        }
        minutes = i64::from(two(at)?);
        at += 2;
    }
    if at != bytes.len() {
        return None;
    }
    let offset = TimeDelta::hours(hours) + TimeDelta::minutes(minutes);
    moment = if west {
        moment.checked_add_signed(offset)?
    } else {
        moment.checked_sub_signed(offset)?
    };
    Some(Local.from_utc_datetime(&moment).naive_local())
}

fn microsoft_date(text: &str) -> Option<NaiveDateTime> {
    let inner = text.strip_prefix("/Date(")?.strip_suffix(")/")?;
    // An offset only says "local"; the number is UTC either way.
    let (number, local) = match inner
        .char_indices()
        .skip(1)
        .find(|(_, c)| matches!(c, '+' | '-'))
    {
        Some((at, _)) => (&inner[..at], true),
        None => (inner, false),
    };
    let moment = Utc.timestamp_millis_opt(number.parse().ok()?).single()?;
    Some(if local {
        moment.with_timezone(&Local).naive_local()
    } else {
        moment.naive_utc()
    })
}

/// `double.ToString(CultureInfo.InvariantCulture)`: the shortest text that reads back,
/// with an exponent from `1E+15` up and below `0.0001`.
pub fn double_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-4..15).contains(&exponent) {
        return format!("{value}");
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}E{sign}{:02}", exponent.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(json: &str) -> String {
        parse_token(json)
            .unwrap()
            .to_text()
            .unwrap()
            .unwrap_or_else(|| "(null)".into())
    }

    #[test]
    fn newtonsofts_extras_are_read() {
        let value = parse(
            "\u{feff}// a comment\n{ /* one */ Name: 'x', \"List\": [1, 0x1F, 017, .5, -2, ], \
             \"Nothing\": null, \"Gap\": [1,,2], }",
        )
        .unwrap();
        assert_eq!(value.member("Name"), Some(&Json::String("x".into())));
        assert_eq!(
            value.member("List"),
            Some(&Json::Array(vec![
                Json::Integer("1".into()),
                Json::Integer("31".into()),
                Json::Integer("15".into()),
                Json::Decimal(".5".into()),
                Json::Integer("-2".into()),
            ]))
        );
        assert_eq!(value.member("Nothing"), Some(&Json::Null));
        assert_eq!(
            value.member("Gap"),
            Some(&Json::Array(vec![
                Json::Integer("1".into()),
                Json::Undefined,
                Json::Integer("2".into())
            ]))
        );
        assert_eq!(value.property("name"), Some(&Json::String("x".into())));
        assert_eq!(value.property("missing"), None);
    }

    #[test]
    fn a_repeated_member_keeps_its_place_and_its_last_value() {
        let value = parse(r#"{"a":1,"b":2,"a":3}"#).unwrap();
        assert_eq!(
            value,
            Json::Object(vec![
                ("a".into(), Json::Integer("3".into())),
                ("b".into(), Json::Integer("2".into()))
            ])
        );
    }

    #[test]
    fn strings_escapes_and_surrogates() {
        let value = parse(
            r#"["\u0041\n\t\"\/\\", "\ud83d\ude00", "\ud83d", "a
b"]"#,
        )
        .unwrap();
        assert_eq!(
            value,
            Json::Array(vec![
                Json::String("A\n\t\"/\\".into()),
                Json::String("😀".into()),
                Json::String("\u{fffd}".into()),
                Json::String("a\nb".into())
            ])
        );
    }

    #[test]
    fn what_is_not_json_is_refused() {
        for bad in [
            "",
            "   ",
            "<html></html>",
            "{",
            "[1",
            "{\"a\" 1}",
            "{\"a\":1} extra",
            "\"open",
            "nope",
            "truer",
            "\"\\x\"",
            "\"\\u12\"",
            "1.2.3",
            "0x",
            "09",
            "/* open",
            "new Date(1)",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let error = parse("{\n  \"a\": nope }").unwrap_err();
        assert!(error.message.contains("Line 2"), "{error}");
    }

    #[test]
    fn nesting_stops_at_newtonsofts_depth() {
        let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
        assert!(parse(&deep(64)).is_ok());
        let error = parse(&deep(65)).unwrap_err();
        assert!(error.message.contains("MaxDepth of 64"), "{error}");
        // A hostile depth is an error, not a blown stack.
        assert!(parse(&"[".repeat(2_000_000)).is_err());
        assert!(parse(&"{\"a\":".repeat(1_000_000)).is_err());
    }

    /// `(string)JToken`, the invariant formatting.
    #[test]
    fn values_become_text_as_dotnet_formats_them() {
        assert_eq!(text("\"plain\""), "plain");
        assert_eq!(text("true"), "True");
        assert_eq!(text("false"), "False");
        assert_eq!(text("null"), "(null)");
        assert_eq!(text("42"), "42");
        assert_eq!(text("-0"), "0");
        assert_eq!(text("12345678901234567890123"), "12345678901234567890123");
        assert_eq!(text("1.0"), "1");
        assert_eq!(text("0.1"), "0.1");
        assert_eq!(text("1e2"), "100");
        assert_eq!(text("123456789012345.0"), "123456789012345");
        assert_eq!(text("1e15"), "1E+15");
        assert_eq!(text("1.5e300"), "1.5E+300");
        assert_eq!(text("0.0001"), "0.0001");
        assert_eq!(text("0.00001"), "1E-05");
        assert_eq!(text("NaN"), "NaN");
        assert_eq!(text("-Infinity"), "-Infinity");
        assert!(parse_token("[1]").unwrap().to_text().is_err());
        assert!(parse_token("{}").unwrap().to_text().is_err());
    }

    /// `DateParseHandling.DateTime`, the one of `JToken.Parse`.
    #[test]
    fn a_string_shaped_like_a_date_reads_as_one() {
        assert_eq!(text("\"2026-11-30T12:34:56Z\""), "11/30/2026 12:34:56");
        assert_eq!(
            text("\"2026-11-30T12:34:56.1234567\""),
            "11/30/2026 12:34:56"
        );
        assert_eq!(text("\"2026-12-31T24:00:00\""), "01/01/2027 00:00:00");
        assert_eq!(text("\"/Date(0)/\""), "01/01/1970 00:00:00");
        for plain in [
            "2026-11-30",
            "2026-11-30 12:34:56",
            "2026-13-30T12:34:56Z",
            "2026-02-30T12:34:56Z",
            "2026-11-30T12:34:56X",
            "0000-01-01T00:00:00",
            "https://host/a.png",
            "/Date(x)/",
            "/path",
        ] {
            assert_eq!(text(&format!("\"{plain}\"")), plain);
        }
        // A property of type string keeps the text.
        assert_eq!(
            parse("\"2026-11-30T12:34:56Z\"").unwrap(),
            Json::String("2026-11-30T12:34:56Z".into())
        );
    }

    #[test]
    fn an_offset_is_the_local_clock() {
        let expected = Local
            .from_utc_datetime(
                &NaiveDate::from_ymd_opt(2026, 11, 30)
                    .unwrap()
                    .and_hms_opt(10, 34, 56)
                    .unwrap(),
            )
            .format("%m/%d/%Y %H:%M:%S")
            .to_string();
        assert_eq!(text("\"2026-11-30T12:34:56+02:00\""), expected);
        assert_eq!(text("\"2026-11-30T12:34:56+0200\""), expected);
        assert_eq!(text("\"2026-11-30T08:34:56-02\""), expected);
    }

    #[test]
    fn numbers_for_the_apps_own_documents() {
        let value = parse(r#"{"a":1,"b":1.5,"c":"x","d":[true,null]}"#).unwrap();
        assert_eq!(
            value.to_value(),
            serde_json::json!({"a":1,"b":1.5,"c":"x","d":[true,null]})
        );
    }
}

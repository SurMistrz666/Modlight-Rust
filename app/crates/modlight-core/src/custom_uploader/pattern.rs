//! `{regex:...}`: .NET's regular expressions on top of `fancy-regex`.
//!
//! The two read the same text differently in places, and a pattern that means something
//! else is worse than one that is refused. So a pattern is translated first: `$` is .NET's
//! (the end, or before a final line break), `[` inside a class is a bracket, `-[...]` in a
//! class subtracts, `{` that is no quantifier is a brace, groups are numbered as .NET
//! numbers them (those without a name first), inline options mean what they mean there.
//!
//! Supported: alternation, groups (numbered, named, non-capturing, atomic), lookahead and
//! lookbehind (of variable length too), lazy and greedy quantifiers, backreferences,
//! classes and their subtraction, `\d \w \s` and their negations, `\p{..}` by general
//! category, `\b \B \A \z \Z \G`, escapes by code, comments and the options `i m n s x`.
//!
//! Refused with a sentence: conditionals, balancing groups, groups named by a number,
//! `\p{Is...}` blocks, a backreference to a name used by several groups, and everything
//! .NET itself refuses.
//!
//! A pattern without lookaround, backreferences and the like runs on the `regex` crate,
//! whose time is linear. The others run on `fancy-regex`, one start after another with a
//! look at the clock: a search may take [`PATTERN_TIME`](super::limits::PATTERN_TIME), and
//! a single start may backtrack [`BACKTRACK_LIMIT`] times.

use std::sync::{Condvar, Mutex, mpsc};
use std::time::Instant;

use super::limits::{MAX_PATTERN_CHARS, MAX_PATTERN_INPUT, PATTERN_TIME};
use crate::names::helpers::try_parse_int;

/// How often one start of a search may backtrack.
const BACKTRACK_LIMIT: usize = 250_000;

/// What the size of a program times the length of a text may come to: the work of a search
/// in linear time. A text of [`MAX_PATTERN_INPUT`] gets a program of 128 KiB.
const WORK: usize = 128 * 1024 * MAX_PATTERN_INPUT;

/// The most a program may take however short the text.
const MAX_PROGRAM: usize = 1024 * 1024;

/// How many searches may run at once, in the whole app. A search that ran out of time holds
/// its place until it ends, so hostile patterns never keep more processors busy.
const SEARCHES: usize = 2;

static RUNNING: Mutex<usize> = Mutex::new(0);
static FREE: Condvar = Condvar::new();

/// A place among the searches that run.
struct Place;

impl Place {
    /// Wait for one, as long as a search itself may take.
    fn take() -> Option<Place> {
        let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let (mut running, wait) = FREE
            .wait_timeout_while(running, PATTERN_TIME, |running| *running >= SEARCHES)
            .unwrap_or_else(|e| e.into_inner());
        if wait.timed_out() {
            return None;
        }
        *running += 1;
        Some(Place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        FREE.notify_one();
    }
}

/// How far groups may nest in a pattern.
const MAX_GROUP_DEPTH: usize = 50;

const TOO_LONG: &str = "The regular expression takes too long on this response.";

/// `Regex.Match(input, pattern)`: the whole match, or the group named by `group` (a number
/// or a name; one that does not exist or took no part is an empty text). `None` when the
/// pattern is not found.
pub fn find(input: &str, pattern: &str, group: Option<&str>) -> Result<Option<String>, String> {
    if input.len() > MAX_PATTERN_INPUT {
        return Err("The response is too long for a regular expression.".into());
    }
    let translated = translate(pattern)?;
    let engine = compile(&translated, input.len())?;
    let Some(place) = Place::take() else {
        return Err("Other regular expressions are still running.".into());
    };
    let wanted = group
        .filter(|g| !g.is_empty() && try_parse_int(g) != Some(0))
        .map(|g| translated.occurrences(g));
    let text = input.to_string();
    let until = Instant::now() + PATTERN_TIME;
    let (send, receive) = mpsc::channel();
    // A thread of its own: one start of a hostile pattern can take longer than the clock
    // is looked at, and the upload does not wait for it.
    std::thread::Builder::new()
        .name("custom-uploader-regex".into())
        .spawn(move || {
            let found = engine.find(&text, wanted.as_deref(), until);
            drop(place);
            let _ = send.send(found);
        })
        .map_err(|error| error.to_string())?;
    receive
        .recv_timeout(PATTERN_TIME + PATTERN_TIME / 10)
        .unwrap_or_else(|_| Err(TOO_LONG.into()))
}

/// Where a group of a match is, by its name; the whole match without one.
type Read<'a> = dyn Fn(Option<&str>) -> Option<(usize, usize)> + 'a;

enum Engine {
    Linear(regex::Regex),
    Backtracking(fancy_regex::Regex),
}

impl Engine {
    /// The match, or the one of `wanted` that took part last.
    fn find(
        &self,
        text: &str,
        wanted: Option<&[String]>,
        until: Instant,
    ) -> Result<Option<String>, String> {
        // What a group holds, by its name; the whole match without one.
        let read = |group: &Read<'_>| -> String {
            let found = match wanted {
                None => group(None),
                Some(names) => names.iter().filter_map(|name| group(Some(name))).max(),
            };
            found
                .map(|(start, end)| text[start..end].to_string())
                .unwrap_or_default()
        };
        match self {
            Engine::Linear(regex) => Ok(regex.captures(text).map(|captures| {
                read(&|name| {
                    let found = match name {
                        Some(name) => captures.name(name),
                        None => captures.get(0),
                    };
                    found.map(|m| (m.start(), m.end()))
                })
            })),
            Engine::Backtracking(regex) => {
                let starts = text.char_indices().map(|(at, _)| at).chain([text.len()]);
                for start in starts {
                    if Instant::now() > until {
                        return Err(TOO_LONG.into());
                    }
                    let found = regex
                        .captures_from_pos(text, start)
                        .map_err(|error| run_error(&error))?;
                    if let Some(captures) = found {
                        return Ok(Some(read(&|name| {
                            let found = match name {
                                Some(name) => captures.name(name),
                                None => captures.get(0),
                            };
                            found.map(|m| (m.start(), m.end()))
                        })));
                    }
                }
                Ok(None)
            }
        }
    }
}

/// Whether `pattern` can be used (the import's check).
pub fn check(pattern: &str) -> Result<(), String> {
    compile(&translate(pattern)?, 0).map(|_| ())
}

/// `length`: of the text it will look at.
fn compile(translated: &Translated, length: usize) -> Result<Engine, String> {
    let program = (WORK / length.max(1)).min(MAX_PROGRAM);
    let linear = regex::RegexBuilder::new(&translated.text)
        .size_limit(program)
        .build();
    match linear {
        Ok(regex) => return Ok(Engine::Linear(regex)),
        Err(regex::Error::CompiledTooBig(_)) => {
            return Err("The regular expression cannot be used: it is too large.".into());
        }
        Err(_) => {}
    }
    // `\G`: a match at the start it is given, and nowhere else.
    let mut builder = fancy_regex::RegexBuilder::new(&format!(r"\G(?:{})", translated.text));
    builder
        .backtrack_limit(BACKTRACK_LIMIT)
        .delegate_size_limit(program)
        .delegate_dfa_size_limit(16 * 1024 * 1024)
        .delegate_dfa_skip_cache_capacity_check(false)
        .max_prog_size(20_000)
        // The plain engine: its rewrites and its skipping ahead are young, and an answer
        // is at most a few megabytes.
        .optimize(false)
        .seek(false);
    builder
        .build()
        .map(Engine::Backtracking)
        .map_err(|error| build_error(&error))
}

/// Without the pattern (an error goes into messages and the debug log), so not the
/// engine's own text, which quotes it.
fn build_error(error: &fancy_regex::Error) -> String {
    use fancy_regex::{CompileError, Error};
    let why = match error {
        Error::CompileError(inner) => match **inner {
            CompileError::InnerError(_)
            | CompileError::DfaBuildError(..)
            | CompileError::PatternTooComplex => "it is too large or too complex",
            CompileError::LookBehindNotConst | CompileError::FeatureNotYetSupported(_) => {
                "it uses something that is not supported"
            }
            _ => "it is not valid",
        },
        _ => "it is not valid",
    };
    format!("The regular expression cannot be used: {why}.")
}

fn run_error(error: &fancy_regex::Error) -> String {
    match error {
        fancy_regex::Error::RuntimeError(_) => {
            "The regular expression backtracks too much on this response.".into()
        }
        other => build_error(other),
    }
}

/// A group as the pattern names it.
#[derive(Clone, Debug, PartialEq)]
enum Group {
    /// The nth group without a name, from 1.
    Unnamed(usize),
    Named(String),
}

/// A reference to a group before every group is known.
enum Piece {
    Text(String),
    /// A backreference, and how many groups had been opened by then.
    Reference(Reference, usize),
}

enum Reference {
    Number(usize),
    Name(String),
    /// `\10` and longer: a group when it exists, else an octal code.
    NumberOrOctal(String),
}

struct Translated {
    text: String,
    /// Each capturing group, in the order of the pattern: named `o0`, `o1`, ... in `text`.
    groups: Vec<Group>,
    /// How many have no name.
    unnamed: usize,
}

impl Translated {
    /// The groups of `text` that `Groups[group]` stands for.
    fn occurrences(&self, group: &str) -> Vec<String> {
        let wanted = match try_parse_int(group) {
            Some(number) => self.numbered(number),
            None => Some(Group::Named(group.to_string())),
        };
        match wanted {
            Some(wanted) => self
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| **g == wanted)
                .map(|(i, _)| format!("o{i}"))
                .collect(),
            None => Vec::new(),
        }
    }

    /// Group number `number` as .NET counts: those without a name from the left, then the
    /// names in the order they appear. Group 0, the whole match, is the caller's.
    fn numbered(&self, number: i32) -> Option<Group> {
        let number = usize::try_from(number).ok()?;
        number_of(&self.groups, self.unnamed, number)
    }
}

fn number_of(groups: &[Group], unnamed: usize, number: usize) -> Option<Group> {
    if number == 0 {
        return None;
    }
    if number <= unnamed {
        return Some(Group::Unnamed(number));
    }
    let mut names: Vec<&String> = Vec::new();
    for group in groups {
        if let Group::Named(name) = group
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    names
        .get(number - unnamed - 1)
        .map(|name| Group::Named((*name).clone()))
}

#[derive(Clone, Copy, Default)]
struct Options {
    ignore_case: bool,
    multi_line: bool,
    single_line: bool,
    explicit_capture: bool,
    ignore_white_space: bool,
}

/// The end of the text, or before the line break that ends it: .NET's `$` and `\Z`.
const END: &str = r"(?=\n?\z)";

fn translate(pattern: &str) -> Result<Translated, String> {
    if pattern.chars().count() > MAX_PATTERN_CHARS {
        return Err("The regular expression is too long.".into());
    }
    let mut t = Translator {
        chars: pattern.chars().collect(),
        at: 0,
        pieces: Vec::new(),
        groups: Vec::new(),
        unnamed: 0,
        options: Options::default(),
        stack: Vec::new(),
        assertion: None,
    };
    t.run()?;
    let mut text = String::new();
    for piece in &t.pieces {
        match piece {
            Piece::Text(part) => text.push_str(part),
            Piece::Reference(reference, opened) => {
                text.push_str(&t.resolve(reference, *opened)?);
            }
        }
    }
    Ok(Translated {
        text,
        groups: t.groups,
        unnamed: t.unnamed,
    })
}

struct Translator {
    chars: Vec<char>,
    at: usize,
    pieces: Vec<Piece>,
    groups: Vec<Group>,
    unnamed: usize,
    options: Options,
    stack: Vec<Frame>,
    /// Where the last thing a quantifier can follow begins, when it matches no characters.
    assertion: Option<Spot>,
}

/// A place in the pieces: the piece, and how far into it.
type Spot = (usize, usize);

/// An open group.
struct Frame {
    /// The options outside it.
    options: Options,
    start: Spot,
    /// A lookahead or lookbehind.
    assertion: bool,
    /// Where the contents of a `(?:` begin.
    content: Option<Spot>,
}

impl Translator {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn ahead(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.at + i) == Some(&c))
    }

    fn push(&mut self, text: &str) {
        match self.pieces.last_mut() {
            Some(Piece::Text(last)) => last.push_str(text),
            _ => self.pieces.push(Piece::Text(text.to_string())),
        }
    }

    /// Where the next push goes.
    fn spot(&self) -> Spot {
        match self.pieces.last() {
            Some(Piece::Text(last)) => (self.pieces.len() - 1, last.len()),
            _ => (self.pieces.len(), 0),
        }
    }

    /// A zero-width assertion.
    fn push_assertion(&mut self, text: &str) {
        self.assertion = Some(self.spot());
        self.push(text);
    }

    fn enter(&mut self, assertion: bool) {
        let frame = Frame {
            options: self.options,
            start: self.spot(),
            assertion,
            content: None,
        };
        self.stack.push(frame);
    }

    fn run(&mut self) -> Result<(), String> {
        // Whether something a quantifier can follow came just before.
        let mut repeatable = false;
        while let Some(c) = self.peek() {
            if self.options.ignore_white_space {
                if c.is_whitespace() {
                    self.at += 1;
                    continue;
                }
                if c == '#' {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                    continue;
                }
            }
            let last = self.assertion;
            if !matches!(c, '*' | '+' | '?' | '{') {
                self.assertion = None;
            }
            match c {
                '(' => {
                    if let Some(opened) = self.group()? {
                        repeatable = opened;
                    }
                }
                ')' => {
                    let Some(frame) = self.stack.pop() else {
                        return Err("The regular expression has too many )'s.".into());
                    };
                    self.options = frame.options;
                    self.push(")");
                    // `(?:$)` is as much of an assertion as `$` is.
                    let only = last.is_some() && last == frame.content;
                    self.assertion = (frame.assertion || only).then_some(frame.start);
                    self.at += 1;
                    repeatable = true;
                }
                '|' => {
                    self.push("|");
                    self.at += 1;
                    repeatable = false;
                }
                '[' => {
                    let class = self.class(0)?;
                    self.push(&class);
                    repeatable = true;
                }
                '.' => {
                    self.push(".");
                    self.at += 1;
                    repeatable = true;
                }
                '^' => {
                    let anchor = if self.options.multi_line {
                        "(?m:^)"
                    } else {
                        r"\A"
                    };
                    self.push_assertion(anchor);
                    self.at += 1;
                    repeatable = true;
                }
                '$' => {
                    let anchor = if self.options.multi_line {
                        "(?m:$)"
                    } else {
                        END
                    };
                    self.push_assertion(anchor);
                    self.at += 1;
                    repeatable = true;
                }
                '\\' => {
                    self.escape()?;
                    repeatable = true;
                }
                '*' | '+' | '?' => {
                    self.at += 1;
                    self.quantifier(c.to_string(), repeatable)?;
                    repeatable = false;
                }
                '{' => match self.braces() {
                    Some(text) => {
                        self.quantifier(text, repeatable)?;
                        repeatable = false;
                    }
                    None => {
                        self.assertion = None;
                        self.push(r"\{");
                        self.at += 1;
                        repeatable = true;
                    }
                },
                other => {
                    let literal = literal(other);
                    self.push(&literal);
                    self.at += 1;
                    repeatable = true;
                }
            }
        }
        if !self.stack.is_empty() {
            return Err("The regular expression has not enough )'s.".into());
        }
        Ok(())
    }

    /// A quantifier whose text has been read, with the `?` that makes it lazy.
    fn quantifier(&mut self, text: String, repeatable: bool) -> Result<(), String> {
        if !repeatable {
            return Err(format!(
                "The quantifier '{text}' of the regular expression follows nothing."
            ));
        }
        let lazy = self.peek() == Some('?');
        if lazy {
            self.at += 1;
        }
        match self.assertion.take() {
            // Repeating what matches no characters changes nothing: it has to hold, or it
            // may as well not (the engine takes no quantifier there).
            Some(spot) => {
                if matches!(text.as_str(), "*" | "?") || text.starts_with("{0") {
                    let opening = if lazy { "(?:|" } else { "(?:" };
                    if let Some(Piece::Text(piece)) = self.pieces.get_mut(spot.0) {
                        piece.insert_str(spot.1, opening);
                    }
                    self.push(if lazy { ")" } else { "|)" });
                }
            }
            None => {
                self.push(&text);
                if lazy {
                    self.push("?");
                }
            }
        }
        if matches!(self.peek(), Some('*' | '+' | '?')) || self.braces_ahead() {
            return Err("The regular expression has a nested quantifier.".into());
        }
        Ok(())
    }

    fn braces_ahead(&mut self) -> bool {
        let at = self.at;
        let found = self.peek() == Some('{') && self.braces().is_some();
        self.at = at;
        found
    }

    /// `{n}`, `{n,}`, `{n,m}`; anything else is a brace.
    fn braces(&mut self) -> Option<String> {
        let start = self.at;
        let end = self.chars[start..].iter().position(|c| *c == '}')? + start;
        let inside: String = self.chars[start + 1..end].iter().collect();
        let (low, high) = match inside.split_once(',') {
            Some((low, high)) => (low, Some(high)),
            None => (inside.as_str(), None),
        };
        let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
        if low.is_empty() || !digits(low) || !high.is_none_or(digits) {
            return None;
        }
        self.at = end + 1;
        Some(format!("{{{inside}}}"))
    }

    /// An opening parenthesis: whether something a quantifier can follow came of it, or
    /// `None` when nothing did (options, a comment).
    fn group(&mut self) -> Result<Option<bool>, String> {
        if self.stack.len() >= MAX_GROUP_DEPTH {
            return Err("The regular expression's groups are nested too deeply.".into());
        }
        if !self.ahead("(?") {
            self.at += 1;
            self.enter(false);
            if self.options.explicit_capture {
                self.push("(?:");
            } else {
                self.unnamed += 1;
                let group = Group::Unnamed(self.unnamed);
                self.open(group);
            }
            return Ok(Some(false));
        }
        for plain in ["(?:", "(?=", "(?!", "(?<=", "(?<!", "(?>"] {
            if self.ahead(plain) {
                self.at += plain.len();
                self.enter(plain.contains(['=', '!']));
                self.push(plain);
                let content = (plain == "(?:").then(|| self.spot());
                if let Some(frame) = self.stack.last_mut() {
                    frame.content = content;
                }
                return Ok(Some(false));
            }
        }
        if self.ahead("(?#") {
            while let Some(c) = self.peek() {
                self.at += 1;
                if c == ')' {
                    return Ok(None);
                }
            }
            return Err("The regular expression has an open comment.".into());
        }
        if self.ahead("(?<") || self.ahead("(?'") {
            let close = if self.ahead("(?<") { '>' } else { '\'' };
            self.at += 3;
            let name = self.name(close)?;
            self.enter(false);
            self.open(Group::Named(name));
            return Ok(Some(false));
        }
        if self.ahead("(?(") {
            return Err("The regular expression has a conditional, which is not supported.".into());
        }
        self.options_group()
    }

    fn open(&mut self, group: Group) {
        let opening = format!("(?<o{}>", self.groups.len());
        self.push(&opening);
        self.groups.push(group);
    }

    /// A group's name up to `close`.
    fn name(&mut self, close: char) -> Result<String, String> {
        let mut name = String::new();
        loop {
            match self.peek() {
                Some(c) if c == close => {
                    self.at += 1;
                    break;
                }
                Some('-') => {
                    return Err(
                        "The regular expression has a balancing group, which is not supported."
                            .into(),
                    );
                }
                Some(c) if c.is_alphanumeric() || c == '_' => {
                    name.push(c);
                    self.at += 1;
                }
                _ => return Err("The regular expression has an invalid group name.".into()),
            }
        }
        if name.is_empty() {
            return Err("The regular expression has an invalid group name.".into());
        }
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(
                "The regular expression has a group named by a number, which is not supported."
                    .into(),
            );
        }
        Ok(name)
    }

    /// `(?imnsx-imnsx)` and `(?imnsx-imnsx:`.
    fn options_group(&mut self) -> Result<Option<bool>, String> {
        let before = self.options;
        let mut options = self.options;
        let mut on = true;
        self.at += 2;
        loop {
            let Some(c) = self.peek() else {
                return Err("The regular expression has an unknown group.".into());
            };
            self.at += 1;
            match c.to_ascii_lowercase() {
                '+' => on = true,
                '-' => on = false,
                'i' => options.ignore_case = on,
                'm' => options.multi_line = on,
                'n' => options.explicit_capture = on,
                's' => options.single_line = on,
                'x' => options.ignore_white_space = on,
                ')' => {
                    self.options = options;
                    let flags = flags(options);
                    self.push(&format!("(?{flags})"));
                    return Ok(None);
                }
                ':' => {
                    self.options = before;
                    self.enter(false);
                    self.options = options;
                    let flags = flags(options);
                    self.push(&format!("(?{flags}:"));
                    return Ok(Some(false));
                }
                _ => return Err("The regular expression has an unknown group.".into()),
            }
        }
    }

    /// An escape outside a class.
    fn escape(&mut self) -> Result<(), String> {
        let Some(c) = self.chars.get(self.at + 1).copied() else {
            return Err(r"The regular expression ends with a \.".into());
        };
        match c {
            'b' | 'B' | 'A' | 'z' => {
                self.at += 2;
                self.push_assertion(&format!("\\{c}"));
            }
            'd' | 'D' | 'w' | 'W' | 's' | 'S' => {
                self.at += 2;
                self.push(&format!("\\{c}"));
            }
            'Z' => {
                self.at += 2;
                self.push_assertion(END);
            }
            // The search starts at the beginning of the text.
            'G' => {
                self.at += 2;
                self.push_assertion(r"\A");
            }
            'p' | 'P' => {
                self.at += 2;
                let category = self.category(c)?;
                self.push(&category);
            }
            'k' => {
                self.at += 2;
                let close = match self.peek() {
                    Some('<') => '>',
                    Some('\'') => '\'',
                    _ => return Err("The regular expression has an unknown backreference.".into()),
                };
                self.at += 1;
                let mut name = String::new();
                while let Some(c) = self.peek().filter(|c| *c != close) {
                    name.push(c);
                    self.at += 1;
                }
                if self.peek() != Some(close) || name.is_empty() {
                    return Err("The regular expression has an unknown backreference.".into());
                }
                self.at += 1;
                let reference = match name.parse::<usize>() {
                    Ok(number) => Reference::Number(number),
                    Err(_) => Reference::Name(name),
                };
                self.pieces
                    .push(Piece::Reference(reference, self.groups.len()));
            }
            '1'..='9' => {
                self.at += 1;
                let mut digits = String::new();
                while let Some(d) = self.peek().filter(char::is_ascii_digit) {
                    digits.push(d);
                    self.at += 1;
                }
                let reference = match digits.len() {
                    1 => Reference::Number(digits.parse().unwrap_or(0)),
                    _ => Reference::NumberOrOctal(digits),
                };
                self.pieces
                    .push(Piece::Reference(reference, self.groups.len()));
            }
            _ => {
                let code = self.character_escape()?;
                let literal = literal(code);
                self.push(&literal);
            }
        }
        Ok(())
    }

    /// `ScanCharEscape`: an escape that stands for one character, in and outside classes.
    fn character_escape(&mut self) -> Result<char, String> {
        self.at += 1;
        let Some(c) = self.peek() else {
            return Err(r"The regular expression ends with a \.".into());
        };
        self.at += 1;
        Ok(match c {
            'a' => '\u{7}',
            'b' => '\u{8}',
            'e' => '\u{1b}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            'x' => self.code(2)?,
            'u' => self.code(4)?,
            'c' => {
                let control = self.peek().unwrap_or(' ').to_ascii_uppercase();
                self.at += 1;
                match u32::from(control) {
                    unit @ 0x40..=0x5f => char::from_u32(unit - 0x40).unwrap_or('\0'),
                    _ => {
                        return Err(
                            "The regular expression has an unknown control character.".into()
                        );
                    }
                }
            }
            '0'..='7' => {
                let mut value = c.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    match self.peek().and_then(|d| d.to_digit(8)) {
                        Some(digit) => {
                            value = value * 8 + digit;
                            self.at += 1;
                        }
                        None => break,
                    }
                }
                char::from_u32(value & 0xff).unwrap_or('\0')
            }
            c if c.is_alphanumeric() || c == '_' => {
                return Err(format!(
                    "The regular expression has an unknown escape sequence: \\{c}"
                ));
            }
            c => c,
        })
    }

    fn code(&mut self, digits: usize) -> Result<char, String> {
        let unit = |t: &Translator, at: usize| -> Option<u32> {
            let text: String = t.chars.get(at..at + digits)?.iter().collect();
            text.bytes()
                .all(|b| b.is_ascii_hexdigit())
                .then(|| u32::from_str_radix(&text, 16).ok())
                .flatten()
        };
        let bad = || "The regular expression has an incomplete character code.".to_string();
        let first = unit(self, self.at).ok_or_else(bad)?;
        self.at += digits;
        if let Some(c) = char::from_u32(first) {
            return Ok(c);
        }
        // A pair of surrogates written as two codes.
        if self.ahead("\\u")
            && let Some(second) = unit(self, self.at + 2)
            && let Some(Ok(c)) = char::decode_utf16([first as u16, second as u16]).next()
        {
            self.at += 2 + digits;
            return Ok(c);
        }
        Err(bad())
    }

    /// `\p{..}` and `\P{..}` by general category, after the letter.
    fn category(&mut self, letter: char) -> Result<String, String> {
        const CATEGORIES: &str = " L Lu Ll Lt Lm Lo M Mn Mc Me N Nd Nl No P Pc Pd Ps Pe Pi Pf Po \
                                  S Sm Sc Sk So Z Zs Zl Zp C Cc Cf Co Cn ";
        let mut name = String::new();
        if self.peek() == Some('{') {
            self.at += 1;
            while let Some(c) = self.peek().filter(|c| *c != '}') {
                name.push(c);
                self.at += 1;
            }
            if self.peek() != Some('}') {
                return Err(r"The regular expression has an incomplete \p{}.".into());
            }
            self.at += 1;
        }
        if name.is_empty() || name.contains(' ') || !CATEGORIES.contains(&format!(" {name} ")) {
            return Err(format!(
                "The regular expression names a kind of character that is not supported: \
                 \\{letter}{{{name}}}"
            ));
        }
        Ok(format!("\\{letter}{{{name}}}"))
    }

    /// A character class, with the position on its `[`.
    fn class(&mut self, depth: usize) -> Result<String, String> {
        if depth > 8 {
            return Err("The regular expression's classes are nested too deeply.".into());
        }
        let open = || "The regular expression has an open [ class.".to_string();
        self.at += 1;
        let mut out = String::from("[");
        if self.peek() == Some('^') {
            self.at += 1;
            out.push('^');
        }
        let mut first = true;
        loop {
            let c = self.peek().ok_or_else(open)?;
            if c == ']' && !first {
                self.at += 1;
                out.push(']');
                return Ok(out);
            }
            if c == '-' && !first && self.chars.get(self.at + 1) == Some(&'[') {
                // `[a-z-[aeiou]]`: what is in the class but not in the second one.
                self.at += 1;
                let subtracted = self.class(depth + 1)?;
                if self.peek() != Some(']') {
                    return Err(
                        "A subtraction must be the last element of a class in the regular \
                         expression."
                            .into(),
                    );
                }
                self.at += 1;
                return Ok(format!("[{out}]--{subtracted}]"));
            }
            first = false;
            let Some(low) = self.member(&mut out)? else {
                continue;
            };
            // A range: not when the `-` is the last one or starts a subtraction.
            let range = self.peek() == Some('-')
                && !matches!(self.chars.get(self.at + 1), None | Some(']') | Some('['));
            if !range {
                out.push_str(&class_literal(low));
                continue;
            }
            self.at += 1;
            let mut scratch = String::new();
            match self.member(&mut scratch)? {
                Some(high) if high >= low => {
                    out.push_str(&format!("{}-{}", class_literal(low), class_literal(high)));
                }
                Some(_) => {
                    return Err("The regular expression has a class range in reverse order.".into());
                }
                None => {
                    return Err("The regular expression has a class inside a range.".into());
                }
            }
        }
    }

    /// One member of a class: a character, or a kind of character written straight out.
    fn member(&mut self, out: &mut String) -> Result<Option<char>, String> {
        let Some(c) = self.peek() else {
            return Err("The regular expression has an open [ class.".into());
        };
        if c != '\\' {
            self.at += 1;
            return Ok(Some(c));
        }
        match self.chars.get(self.at + 1).copied() {
            Some(kind @ ('d' | 'D' | 'w' | 'W' | 's' | 'S')) => {
                self.at += 2;
                out.push('\\');
                out.push(kind);
                Ok(None)
            }
            Some(letter @ ('p' | 'P')) => {
                self.at += 2;
                let category = self.category(letter)?;
                out.push_str(&category);
                Ok(None)
            }
            _ => self.character_escape().map(Some),
        }
    }

    /// A backreference, now that every group is known.
    fn resolve(&self, reference: &Reference, opened: usize) -> Result<String, String> {
        let group = match reference {
            Reference::Number(number) => number_of(&self.groups, self.unnamed, *number),
            Reference::Name(name) => Some(Group::Named(name.clone())),
            Reference::NumberOrOctal(digits) => {
                match digits
                    .parse()
                    .ok()
                    .and_then(|n| number_of(&self.groups, self.unnamed, n))
                {
                    Some(group) => Some(group),
                    None => return octal(digits),
                }
            }
        };
        let found: Vec<usize> = match group {
            Some(group) => self
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| **g == group)
                .map(|(i, _)| i)
                .collect(),
            None => Vec::new(),
        };
        match found.as_slice() {
            [] => Err("The regular expression refers to a group that does not exist.".into()),
            // Not opened yet: in .NET it just does not match there.
            [one] if *one >= opened => Ok("(?!)".into()),
            [one] => Ok(format!(r"\k<o{one}>")),
            _ => Err(
                "The regular expression refers to a name several groups have, which is not \
                 supported."
                    .into(),
            ),
        }
    }
}

/// `\012` written after a digit: up to three octal digits, the rest is text.
fn octal(digits: &str) -> Result<String, String> {
    let code: String = digits
        .chars()
        .take(3)
        .take_while(|c| c.is_digit(8))
        .collect();
    let value = u32::from_str_radix(&code, 8)
        .map_err(|_| "The regular expression refers to a group that does not exist.".to_string())?;
    let mut out = literal(char::from_u32(value & 0xff).unwrap_or('\0'));
    out.push_str(&digits[code.len()..]);
    Ok(out)
}

/// The options the engine itself has to know: `m` is written into the anchors, `n` and
/// `x` are gone by now.
fn flags(options: Options) -> String {
    let mut on = String::new();
    let mut off = String::new();
    for (set, flag) in [(options.ignore_case, 'i'), (options.single_line, 's')] {
        if set { &mut on } else { &mut off }.push(flag);
    }
    if off.is_empty() {
        on
    } else {
        format!("{on}-{off}")
    }
}

/// One character that means itself.
fn literal(c: char) -> String {
    if matches!(
        c,
        '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '#'
    ) {
        format!("\\{c}")
    } else {
        code_or_self(c)
    }
}

/// The same inside a class.
fn class_literal(c: char) -> String {
    if matches!(c, '\\' | '[' | ']' | '^' | '-' | '&' | '~') {
        format!("\\{c}")
    } else {
        code_or_self(c)
    }
}

fn code_or_self(c: char) -> String {
    if c.is_control() {
        format!("\\x{{{:X}}}", u32::from(c))
    } else {
        c.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(input: &str, pattern: &str) -> String {
        find(input, pattern, None)
            .unwrap_or_else(|e| panic!("{pattern}: {e}"))
            .unwrap_or_else(|| "(none)".into())
    }

    fn group(input: &str, pattern: &str, group: &str) -> String {
        find(input, pattern, Some(group))
            .unwrap_or_else(|e| panic!("{pattern}: {e}"))
            .unwrap_or_else(|| "(none)".into())
    }

    const HTML: &str = "<p>\n<a href=\"https://h/a.png\" class=\"x\">one</a> \
                        <a href=\"https://h/d\">two</a>\n</p>\n";

    /// The examples in ShareX's own comments.
    #[test]
    fn the_examples_of_the_original() {
        assert_eq!(
            whole("<a href=\"https://h/a\">", r#"(?<=href=").+(?=")"#),
            "https://h/a"
        );
        assert_eq!(group("<a href=\"u\">", r#"href="(.+)""#, "1"), "u");
        assert_eq!(group("<a href=\"u\">", r#"href="(?<url>.+)""#, "url"), "u");
        assert_eq!(group(HTML, r#"href="(.+?)""#, "1"), "https://h/a.png");
    }

    #[test]
    fn groups_by_number_name_and_neither() {
        let pattern = r"(?<name>a)(b)(?'other'c)";
        // Those without a name come first.
        assert_eq!(group("abc", pattern, "1"), "b");
        assert_eq!(group("abc", pattern, "2"), "a");
        assert_eq!(group("abc", pattern, "3"), "c");
        assert_eq!(group("abc", pattern, "name"), "a");
        assert_eq!(group("abc", pattern, "other"), "c");
        // One that does not exist is an empty text, as `Match.Groups` answers.
        assert_eq!(group("abc", pattern, "4"), "");
        assert_eq!(group("abc", pattern, "-1"), "");
        assert_eq!(group("abc", pattern, "nobody"), "");
        assert_eq!(group("abc", pattern, "Name"), "");
        assert_eq!(group("abc", pattern, " 1 "), "b");
        // One that took no part too.
        assert_eq!(group("b", "(a)?b", "1"), "");
        assert_eq!(group("abc", "x(y)", "1"), "(none)");
        // Group 0 is the whole match, and so is an empty group.
        assert_eq!(group("xabcx", "a(b)c", "0"), "abc");
        assert_eq!(group("xabcx", "a(b)c", ""), "abc");
    }

    #[test]
    fn one_name_for_several_groups() {
        let pattern = "(?<x>a)|(?<x>b)";
        assert_eq!(group("b", pattern, "x"), "b");
        assert_eq!(group("a", pattern, "x"), "a");
        assert_eq!(group("b", pattern, "1"), "b");
        assert!(find("aa", r"(?<x>a)(?<x>b)\k<x>", None).is_err());
    }

    /// `$` is also before the line break that ends the text.
    #[test]
    fn the_end_is_dotnets() {
        assert_eq!(whole("https://h/a\n", "^.+$"), "https://h/a");
        assert_eq!(whole("https://h/a", "^.+$"), "https://h/a");
        assert_eq!(whole("a\n\n", "^.+$"), "(none)");
        assert_eq!(whole("a\nb\n", "(?m)^.$"), "a");
        assert_eq!(whole("a\nb\n", "(?m:^b$)"), "b");
        assert_eq!(whole("a\nb", "^b$"), "(none)");
        assert_eq!(whole("a\n", r"a\Z"), "a");
        assert_eq!(whole("a\n", r"a\z"), "(none)");
        assert_eq!(whole("aab", r"\Ga"), "a");
    }

    #[test]
    fn options() {
        assert_eq!(whole("ABC", "(?i)abc"), "ABC");
        assert_eq!(whole("aBC", "a(?i:bc)"), "aBC");
        assert_eq!(whole("ABC", "(?i:a)bc"), "(none)");
        assert_eq!(whole("a\nb", "(?s)a.b"), "a\nb");
        assert_eq!(whole("a\nb", "a.b"), "(none)");
        assert_eq!(whole("ab", "(?x) a  b # comment"), "ab");
        assert_eq!(whole("a b", "(?x) a [ ] b"), "a b");
        assert_eq!(group("ab", "(?n)(a)(?<n>b)", "1"), "b");
        assert_eq!(whole("aB", "(?i)a(?-i)b"), "(none)");
        assert_eq!(whole("ab", "a(?#a comment)b"), "ab");
        assert_eq!(whole("Ab", "((?i)a)b"), "Ab");
        assert_eq!(whole("AB", "((?i)a)b"), "(none)");
    }

    #[test]
    fn classes() {
        assert_eq!(whole("x]y", "[]]"), "]");
        assert_eq!(whole("x]y", "[^]x]"), "y");
        assert_eq!(whole("[a]", r"[\[].[]]"), "[a]");
        // `[`, `&&`, `--` and `~~` are ordinary characters in a .NET class.
        assert_eq!(whole("&&x", "[a&&b]+"), "&&");
        assert_eq!(whole("a[b", "[a[]+"), "a[");
        assert_eq!(whole("~", "[~~]"), "~");
        assert_eq!(whole("a-b", "[a-]+"), "a-");
        assert_eq!(whole("-a", "[-a]+"), "-a");
        // Subtraction.
        assert_eq!(whole("aeioubcd", "[a-z-[aeiou]]+"), "bcd");
        assert_eq!(whole("x5y", "[^a-z-[0-4]]"), "5");
        assert_eq!(whole("a1b", r"[\d-[0]]"), "1");
        assert_eq!(whole("łódź", r"[\p{L}]+"), "łódź");
        assert_eq!(whole("a\u{8}", r"[\b]"), "\u{8}");
        assert_eq!(whole("AB", r"[\x41-B]+"), "AB");
        assert_eq!(whole("a^", "[a^]+"), "a^");
        assert_eq!(whole("a b", r"[\s]"), " ");
    }

    #[test]
    fn braces_that_are_no_quantifier() {
        assert_eq!(
            whole(r#"{"url":"u"}"#, r#"{"url":"(.+?)"}"#),
            r#"{"url":"u"}"#
        );
        assert_eq!(whole("a{x}", "a{x}"), "a{x}");
        assert_eq!(whole("aaa", "a{2}"), "aa");
        assert_eq!(whole("aaa", "a{2,}"), "aaa");
        assert_eq!(whole("aaa", "a{1,2}?"), "a");
        assert_eq!(whole("a{,2}", "a{,2}"), "a{,2}");
        assert_eq!(whole("{", "{"), "{");
    }

    #[test]
    fn escapes_and_backreferences() {
        assert_eq!(whole("a.b", r"a\.b"), "a.b");
        assert_eq!(whole("a/b", r"a\/b"), "a/b");
        assert_eq!(whole("a\tb", r"a\tb"), "a\tb");
        assert_eq!(whole("<b>x</b>", r"<(\w)>x</\1>"), "<b>x</b>");
        assert_eq!(whole("<b>x</b>", r"<(?<t>\w)>x</\k<t>>"), "<b>x</b>");
        assert_eq!(whole("aa", r"(a)\k'1'"), "aa");
        assert_eq!(whole("J", r"\112"), "J");
        assert_eq!(whole("\u{1}", r"\cA"), "\u{1}");
        assert_eq!(whole("\u{0}", r"\0"), "\u{0}");
        assert_eq!(whole("😀", r"😀"), "😀");
        assert_eq!(whole("a\u{b}", r"\v"), "\u{b}");
        // Mixed numbering: `\1` is the first group without a name.
        assert_eq!(whole("abab", r"(?<n>a)(b)\k<n>\1"), "abab");
    }

    #[test]
    fn lookaround_and_atomic_groups() {
        assert_eq!(whole("x=1;y=2", r"(?<=y=)\d"), "2");
        assert_eq!(whole("x=1;y=2", r"\d(?!;)"), "2");
        assert_eq!(whole("key: value", r"(?<=key:\s*)\w+"), "value");
        assert_eq!(whole("aaab", "(?>a+)b"), "aaab");
        assert_eq!(whole("aaa", "(?>a+)a"), "(none)");
        assert_eq!(whole("foobar", "(?<!foo)bar"), "(none)");
    }

    #[test]
    fn assertions_may_be_quantified() {
        let body = "<a href=\"https://h/x.png\">";
        assert_eq!(whole(body, "(?<=\")?https[^\"]+"), "https://h/x.png");
        assert_eq!(whole(body, "https://.*?(?=\")?"), "https://");
        assert_eq!(whole(body, "(?=<a)?<a"), "<a");
        assert_eq!(whole(body, "(?<!x)?href"), "href");
        assert_eq!(whole(body, r"\b(?=h)*https"), "https");
        assert_eq!(whole("ab", "(?:$)?a"), "a");
        assert_eq!(whole("ab", "b$+"), "b");
        assert_eq!(whole("ab", "a$*b"), "ab");
        assert_eq!(whole("ab", "^{2}a"), "a");
        assert_eq!(whole("ab", r"a\b+b"), "(none)");
        assert_eq!(whole("ab", r"a\b??b"), "ab");
        assert_eq!(whole("ab", "(?!b)+a"), "a");
        assert_eq!(whole("aab", r"(?=(a))?\1b"), "ab");
        // A brace is still one, and what follows is quantified as before.
        assert_eq!(whole("{a}", "^{a}"), "{a}");
        assert_eq!(whole("abab", "^(ab)+"), "abab");
        // A reference to a group that comes later does not match.
        assert_eq!(whole("xx", r"\1(x)"), "(none)");
        assert_eq!(whole("xx", r"(?:\1(x)|y)|x"), "x");
        assert!(check(r"\k<n>(?<n>\w)").is_ok());
        assert!(check("(?=a)?+").is_err(), "nested");
    }

    #[test]
    fn what_dotnet_refuses_and_what_is_not_supported() {
        for bad in [
            "(",
            ")",
            "[a",
            "a**",
            "a++",
            "*a",
            "a|*",
            "(?",
            "(?P<x>a)",
            r"\q",
            r"\_",
            r"\1",
            r"(a)\2",
            r"\k<x>",
            r"\k",
            "[z-a]",
            r"[a-\d]",
            r"\p{IsCyrillic}",
            r"\p{Greek}",
            r"\p",
            r"\u12",
            r"\x1",
            "(?<a-b>x)",
            "(?<1>x)",
            "(?<>x)",
            "(?(1)a|b)",
            "(?#open",
            "[a-z-[b]c]",
            "\\",
            r"\ud83d",
            "a{2}{3}",
            "{2}",
        ] {
            assert!(check(bad).is_err(), "{bad}");
        }
        for good in [
            "",
            "a",
            "(?:)",
            "[^\\s\"<>]+",
            r"https?:\/\/\S+",
            "a|",
            "x*?",
        ] {
            assert!(check(good).is_ok(), "{good}");
        }
    }

    /// Neither a pattern nor a text can hang the app or use up the stack.
    #[test]
    fn hostile_patterns_end() {
        let started = std::time::Instant::now();
        let text = "a".repeat(40_000);
        // Catastrophic with backtracking, and kept from the linear engine by the lookahead.
        assert!(find(&text, "(?=a)(a+)+$b", None).is_err());
        assert!(find(&text, r"(a*)*\1b", None).is_err());
        assert!(check(&"(".repeat(100_000)).is_err());
        assert!(check(&format!("{}{}", "(".repeat(5000), ")".repeat(5000))).is_err());
        assert!(check("(?:(?:(?:a{1000}){1000}){1000}){1000}").is_err());
        assert!(check(&"a".repeat(MAX_PATTERN_CHARS + 1)).is_err());
        assert!(check(&"[a-[".repeat(1000)).is_err());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "{:?}",
            started.elapsed()
        );
    }

    /// A large answer is searched to its end, by both engines.
    #[test]
    fn a_large_text_is_searched_whole() {
        let text = format!("{}<a href=\"https://h/end\">", "x y<".repeat(250_000));
        assert_eq!(group(&text, "href=\"(.+?)\"", "1"), "https://h/end");
        assert_eq!(whole(&text, "(?<=href=\").+?(?=\")"), "https://h/end");
    }

    /// A start that costs a look at the whole text: the clock ends it.
    #[test]
    fn a_search_ends_with_the_clock() {
        let text = "x".repeat(1_000_000);
        let translated = translate("(?=.*z)x(?!q)").unwrap();
        let engine = compile(&translated, text.len()).unwrap();
        assert!(matches!(engine, Engine::Backtracking(_)));
        let until = Instant::now() + std::time::Duration::from_millis(200);
        let started = Instant::now();
        assert_eq!(engine.find(&text, None, until), Err(TOO_LONG.to_string()));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    /// Size of the program times length of the text is bounded, so the largest search there
    /// can be ends by itself.
    #[test]
    fn the_work_of_a_search_is_bounded() {
        let long = "ab".repeat(MAX_PATTERN_INPUT / 2);
        let counted = "[ab]*a[ab]{20000}[^ab]";
        assert!(find(&long, counted, None).is_err());
        assert!(
            find(&format!("{long}x"), "x", None).is_err(),
            "too long a text"
        );
        assert_eq!(whole(&"a".repeat(MAX_PATTERN_INPUT), "a{3}"), "aaa");
        // The largest program for the longest text ends by itself.
        let started = Instant::now();
        let _ = find(&long, r"[ab]*a[ab]{1000}[^ab]", None);
        while *RUNNING.lock().unwrap() > 0 && started.elapsed().as_secs() < 60 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
    }

    #[test]
    fn which_engine_runs_what() {
        let linear = |pattern: &str| {
            matches!(
                compile(&translate(pattern).unwrap(), 0).unwrap(),
                Engine::Linear(_)
            )
        };
        assert!(linear("href=\"(?<url>.+?)\""));
        assert!(linear("[a-z-[aeiou]]+"));
        assert!(!linear("(?<=a)b"));
        assert!(!linear("^.+$"), "$ looks ahead");
        assert!(!linear(r"(a)\1"));
    }

    /// Errors do not repeat the pattern: they go into messages and the debug log.
    #[test]
    fn an_error_does_not_show_the_pattern() {
        let error = check("(?=secret-token)*x{99999999}").unwrap_err();
        assert!(!error.contains("secret-token"), "{error}");
    }
}

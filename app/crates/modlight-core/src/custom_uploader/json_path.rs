//! `JToken.SelectToken`: Newtonsoft's JSONPath, parsed and run as its `JPath` does.
//!
//! Supported: `$`, `.name`, `['name']`, `['a','b']`, `[0]`, `[0,2]`, `[start:end:step]`,
//! `.*` and `[*]`, `..name`, `..*`, `..['a','b']`, and filters `[?(@.a == 'x')]` with
//! `==`, `===`, `!=`, `<>`, `!==`, `<`, `<=`, `>`, `>=`, `=~` (a regular expression), a
//! bare path ("exists"), `&&` and `||`, and `$` paths inside a filter.
//!
//! Not supported, and refused with a sentence rather than answered wrongly: ordering
//! comparisons of values that are not two numbers, two strings or two booleans. A filter
//! over an object's members selects nothing, as in Newtonsoft.
//!
//! Every step counts against a [`Budget`], so a path such as `..*..*..*` over a large
//! answer ends in an error instead of running for ever.

use std::borrow::Cow;

use super::json::Json;
use super::limits::Budget;
use super::pattern;

/// How deep filters may nest inside a path.
const MAX_FILTER_DEPTH: usize = 16;

/// The token at `path`: `None` when there is none, an error when the path is not one or
/// finds several.
pub fn select_token<'a>(root: &'a Json, path: &str) -> Result<Option<&'a Json>, String> {
    let filters = parse(path)?;
    let found = evaluate(&filters, root, root, &mut Budget::default())?;
    if found.len() > 1 {
        return Err("Path returned multiple tokens.".into());
    }
    Ok(found.first().copied())
}

/// The path as `{json}` reads it: from the root, whether it says so (`$.a`, `$[0]`) or not
/// (`a`, `[0]`). Not upstream: `$[0]`, which became `$.$[0]` there and found nothing.
pub fn rooted(path: &str) -> Cow<'_, str> {
    if path.starts_with("$.") || path.starts_with("$[") {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(format!("$.{path}"))
    }
}

/// Whether `path` can be parsed (the import's check).
pub fn check(path: &str) -> Result<(), String> {
    parse(path).map(|_| ())
}

#[derive(Debug)]
enum Filter {
    /// `None` is `*`.
    Field(Option<String>),
    Fields(Vec<String>),
    /// `None` is `*`.
    Index(Option<i64>),
    Indexes(Vec<i64>),
    Slice(Option<i64>, Option<i64>, Option<i64>),
    /// `None` is `*`.
    Scan(Option<String>),
    ScanFields(Vec<String>),
    Query(Query),
    ScanQuery(Query),
    Root,
}

#[derive(Debug)]
enum Query {
    Compare(Operator, Side, Option<Side>),
    All(Vec<Query>),
    Any(Vec<Query>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Operator {
    Exists,
    Equals,
    StrictEquals,
    NotEquals,
    StrictNotEquals,
    Greater,
    GreaterOrEquals,
    Less,
    LessOrEquals,
    Regex,
}

#[derive(Debug)]
enum Side {
    Path(Vec<Filter>),
    Value(Literal),
}

#[derive(Clone, Debug, PartialEq)]
enum Literal {
    Null,
    Bool(bool),
    Integer(i64),
    Float(f64),
    Text(String),
}

fn parse(path: &str) -> Result<Vec<Filter>, String> {
    let mut parser = Parser {
        chars: path.chars().collect(),
        at: 0,
        depth: 0,
    };
    let mut filters = Vec::new();
    let mut start = 0;
    parser.blanks();
    if parser.at == parser.chars.len() {
        return Ok(filters);
    }
    if parser.chars[parser.at] == '$' {
        if parser.chars.len() == 1 {
            return Ok(filters);
        }
        // Only before `.` or `[`: otherwise the property's name starts with `$`.
        if matches!(parser.chars.get(parser.at + 1), Some('.' | '[')) {
            parser.at += 1;
            start = parser.at;
        }
    }
    if !parser.path(&mut filters, start, false)? {
        let last = parser.at;
        parser.blanks();
        if parser.at < parser.chars.len() {
            return Err(format!(
                "Unexpected character while parsing path: {}",
                parser.chars[last]
            ));
        }
    }
    Ok(filters)
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    depth: usize,
}

const OPEN_INDEXER: &str = "Path ended with open indexer.";
const OPEN_QUERY: &str = "Path ended with an open query.";

impl Parser {
    fn blanks(&mut self) {
        while self.chars.get(self.at) == Some(&' ') {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn need(&self, message: &str) -> Result<char, String> {
        self.peek().ok_or_else(|| message.to_string())
    }

    fn unexpected(&self) -> String {
        match self.peek() {
            Some(c) => format!("Unexpected character while parsing path query: {c}"),
            None => OPEN_QUERY.into(),
        }
    }

    fn unexpected_in_indexer(&self, c: char) -> String {
        format!("Unexpected character while parsing path indexer: {c}")
    }

    fn part(&self, start: usize, end: usize) -> String {
        self.chars[start..end].iter().collect()
    }

    /// `ParsePath`: whether the path ran to the end of the expression.
    fn path(
        &mut self,
        filters: &mut Vec<Filter>,
        start: usize,
        query: bool,
    ) -> Result<bool, String> {
        let mut start = start;
        let mut scan = false;
        let mut after_indexer = false;
        let mut after_dot = false;
        while let Some(c) = self.peek() {
            match c {
                '[' | '(' => {
                    if self.at > start {
                        filters.push(field(self.part(start, self.at), scan));
                        scan = false;
                    }
                    filters.push(self.indexer(c, scan)?);
                    scan = false;
                    self.at += 1;
                    start = self.at;
                    after_indexer = true;
                    after_dot = false;
                }
                ']' | ')' | ' ' => break,
                '.' => {
                    if self.at > start {
                        filters.push(field(self.part(start, self.at), scan));
                        scan = false;
                    }
                    if self.chars.get(self.at + 1) == Some(&'.') {
                        scan = true;
                        self.at += 1;
                    }
                    self.at += 1;
                    start = self.at;
                    after_indexer = false;
                    after_dot = true;
                }
                '=' | '<' | '!' | '>' | '|' | '&' if query => break,
                _ => {
                    if after_indexer {
                        return Err(format!("Unexpected character following indexer: {c}"));
                    }
                    self.at += 1;
                }
            }
        }
        let at_end = self.at == self.chars.len();
        if self.at > start {
            let member = self.part(start, self.at).trim_end().to_string();
            filters.push(field(member, scan));
        } else if after_dot && (at_end || query) {
            return Err("Unexpected end while parsing path.".into());
        }
        Ok(at_end)
    }

    fn indexer(&mut self, open: char, scan: bool) -> Result<Filter, String> {
        self.at += 1;
        let close = if open == '[' { ']' } else { ')' };
        self.need(OPEN_INDEXER)?;
        self.blanks();
        match self.need(OPEN_INDEXER)? {
            '\'' => self.quoted_field(close, scan),
            '?' => self.query(close, scan),
            _ => self.array_indexer(close),
        }
    }

    fn array_indexer(&mut self, close: char) -> Result<Filter, String> {
        let number = |parser: &Parser, start: usize, end: usize| -> Result<i64, String> {
            let text = parser.part(start, end);
            text.parse::<i32>()
                .map(i64::from)
                .map_err(|_| format!("Not an array index: {text}"))
        };
        let mut start = self.at;
        let mut end: Option<usize> = None;
        let mut indexes: Option<Vec<i64>> = None;
        let mut colons = 0;
        let mut slice = [None, None, None];
        while let Some(c) = self.peek() {
            let length = end.unwrap_or(self.at) - start;
            let stop = start + length;
            if c == ' ' {
                end = Some(self.at);
                self.blanks();
            } else if c == close {
                if let Some(mut indexes) = indexes {
                    if length == 0 {
                        return Err("Array index expected.".into());
                    }
                    indexes.push(number(self, start, stop)?);
                    return Ok(Filter::Indexes(indexes));
                }
                if colons > 0 {
                    if length > 0 {
                        slice[colons.min(2)] = Some(number(self, start, stop)?);
                    }
                    return Ok(Filter::Slice(slice[0], slice[1], slice[2]));
                }
                if length == 0 {
                    return Err("Array index expected.".into());
                }
                return Ok(Filter::Index(Some(number(self, start, stop)?)));
            } else if c == ',' {
                if length == 0 {
                    return Err("Array index expected.".into());
                }
                let value = number(self, start, stop)?;
                indexes.get_or_insert_default().push(value);
                self.at += 1;
                self.blanks();
                start = self.at;
                end = None;
            } else if c == '*' {
                self.at += 1;
                self.need(OPEN_INDEXER)?;
                self.blanks();
                if self.need(OPEN_INDEXER)? != close {
                    return Err(self.unexpected_in_indexer(c));
                }
                return Ok(Filter::Index(None));
            } else if c == ':' {
                if length > 0 {
                    slice[colons.min(2)] = Some(number(self, start, stop)?);
                }
                colons += 1;
                self.at += 1;
                self.blanks();
                start = self.at;
                end = None;
            } else if !(c.is_ascii_digit() || c == '-') || end.is_some() {
                return Err(self.unexpected_in_indexer(c));
            } else {
                self.at += 1;
            }
        }
        Err(OPEN_INDEXER.into())
    }

    fn quoted_field(&mut self, close: char, scan: bool) -> Result<Filter, String> {
        let mut fields: Option<Vec<String>> = None;
        while self.at < self.chars.len() {
            let name = self.quoted()?;
            self.blanks();
            let c = self.need(OPEN_INDEXER)?;
            if c == close {
                return Ok(match fields {
                    Some(mut names) => {
                        names.push(name);
                        if scan {
                            Filter::ScanFields(names)
                        } else {
                            Filter::Fields(names)
                        }
                    }
                    None if scan => Filter::Scan(Some(name)),
                    None => Filter::Field(Some(name)),
                });
            }
            if c != ',' {
                return Err(self.unexpected_in_indexer(c));
            }
            self.at += 1;
            self.blanks();
            fields.get_or_insert_default().push(name);
        }
        Err(OPEN_INDEXER.into())
    }

    /// `ReadQuotedString`, with the position on the opening quote.
    fn quoted(&mut self) -> Result<String, String> {
        let mut out = String::new();
        self.at += 1;
        while let Some(c) = self.peek() {
            if c == '\\' && self.at + 1 < self.chars.len() {
                self.at += 1;
                out.push(match self.chars[self.at] {
                    'b' => '\u{8}',
                    't' => '\t',
                    'n' => '\n',
                    'f' => '\u{c}',
                    'r' => '\r',
                    c @ ('\\' | '"' | '\'' | '/') => c,
                    other => return Err(format!("Unknown escape character: \\{other}")),
                });
                self.at += 1;
            } else if c == '\'' {
                self.at += 1;
                return Ok(out);
            } else {
                self.at += 1;
                out.push(c);
            }
        }
        Err("Path ended with an open string.".into())
    }

    fn query(&mut self, close: char, scan: bool) -> Result<Filter, String> {
        self.at += 1;
        let c = self.need(OPEN_INDEXER)?;
        if c != '(' {
            return Err(self.unexpected_in_indexer(c));
        }
        self.at += 1;
        self.depth += 1;
        if self.depth > MAX_FILTER_DEPTH {
            return Err("The path's filters are nested too deeply.".into());
        }
        let expression = self.expression()?;
        self.depth -= 1;
        self.at += 1;
        self.need(OPEN_INDEXER)?;
        self.blanks();
        let c = self.need(OPEN_INDEXER)?;
        if c != close {
            return Err(self.unexpected_in_indexer(c));
        }
        Ok(if scan {
            Filter::ScanQuery(expression)
        } else {
            Filter::Query(expression)
        })
    }

    /// `ParseExpression`. The chain is built as Newtonsoft builds it: a change of operator
    /// nests the rest inside the group it follows, without precedence.
    fn expression(&mut self) -> Result<Query, String> {
        // Each group so far: whether it is `&&`, and what it holds.
        let mut groups: Vec<(bool, Vec<Query>)> = Vec::new();
        while self.at < self.chars.len() {
            let left = self.side()?;
            let (operator, right) = match self.need(OPEN_QUERY)? {
                ')' | '|' | '&' => (Operator::Exists, None),
                _ => {
                    let operator = self.operator()?;
                    (operator, Some(self.side()?))
                }
            };
            let comparison = Query::Compare(operator, left, right);
            match self.need(OPEN_QUERY)? {
                ')' => {
                    let Some((_, last)) = groups.last_mut() else {
                        return Ok(comparison);
                    };
                    last.push(comparison);
                    let mut whole: Option<Query> = None;
                    while let Some((and, mut items)) = groups.pop() {
                        items.extend(whole.take());
                        whole = Some(if and {
                            Query::All(items)
                        } else {
                            Query::Any(items)
                        });
                    }
                    return whole.ok_or_else(|| OPEN_QUERY.to_string());
                }
                c @ ('&' | '|') => {
                    if !self.matches(if c == '&' { "&&" } else { "||" }) {
                        return Err(self.unexpected());
                    }
                    let and = c == '&';
                    if groups.last().is_none_or(|(last, _)| *last != and) {
                        groups.push((and, Vec::new()));
                    }
                    if groups.len() > MAX_FILTER_DEPTH {
                        return Err("The path's filters are nested too deeply.".into());
                    }
                    if let Some((_, items)) = groups.last_mut() {
                        items.push(comparison);
                    }
                }
                _ => return Err(self.unexpected()),
            }
        }
        Err(OPEN_QUERY.into())
    }

    fn side(&mut self) -> Result<Side, String> {
        self.blanks();
        let c = self.need(OPEN_QUERY)?;
        if c == '$' || c == '@' {
            let mut filters = Vec::new();
            if c == '$' {
                filters.push(Filter::Root);
            }
            self.at += 1;
            let start = self.at;
            if self.path(&mut filters, start, true)? {
                return Err(OPEN_QUERY.into());
            }
            self.blanks();
            self.need(OPEN_QUERY)?;
            return Ok(Side::Path(filters));
        }
        let value = self.literal()?;
        self.blanks();
        self.need(OPEN_QUERY)?;
        Ok(Side::Value(value))
    }

    fn literal(&mut self) -> Result<Literal, String> {
        match self.peek() {
            Some('\'') => Ok(Literal::Text(self.quoted()?)),
            Some(c) if c.is_ascii_digit() || c == '-' => {
                let start = self.at;
                while self.peek().is_some_and(|c| c != ' ' && c != ')') {
                    self.at += 1;
                }
                let text = self.part(start, self.at);
                let parsed = if text.contains(['.', 'e', 'E']) {
                    text.parse().ok().map(Literal::Float)
                } else {
                    text.parse().ok().map(Literal::Integer)
                };
                parsed.ok_or_else(|| format!("Not a number in a path query: {text}"))
            }
            Some('t') if self.matches("true") => Ok(Literal::Bool(true)),
            Some('f') if self.matches("false") => Ok(Literal::Bool(false)),
            Some('n') if self.matches("null") => Ok(Literal::Null),
            // `/pattern/options`, kept whole.
            Some('/') => {
                let start = self.at;
                self.at += 1;
                while let Some(c) = self.peek() {
                    self.at += 1;
                    if c == '\\' && self.at < self.chars.len() {
                        self.at += 1;
                    } else if c == '/' {
                        while self.peek().is_some_and(char::is_alphabetic) {
                            self.at += 1;
                        }
                        return Ok(Literal::Text(self.part(start, self.at)));
                    }
                }
                Err("Path ended with an open regex.".into())
            }
            _ => Err(self.unexpected()),
        }
    }

    fn matches(&mut self, word: &str) -> bool {
        let found = word
            .chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.at + i) == Some(&c));
        if found {
            self.at += word.chars().count();
        }
        found
    }

    fn operator(&mut self) -> Result<Operator, String> {
        if self.at + 1 >= self.chars.len() {
            return Err(OPEN_QUERY.into());
        }
        for (text, operator) in [
            ("===", Operator::StrictEquals),
            ("==", Operator::Equals),
            ("=~", Operator::Regex),
            ("!==", Operator::StrictNotEquals),
            ("!=", Operator::NotEquals),
            ("<>", Operator::NotEquals),
            ("<=", Operator::LessOrEquals),
            ("<", Operator::Less),
            (">=", Operator::GreaterOrEquals),
            (">", Operator::Greater),
        ] {
            if self.matches(text) {
                return Ok(operator);
            }
        }
        Err("Could not read query operator.".into())
    }
}

/// `CreatePathFilter`.
fn field(name: String, scan: bool) -> Filter {
    let name = (name != "*").then_some(name);
    if scan {
        Filter::Scan(name)
    } else {
        Filter::Field(name)
    }
}

fn evaluate<'a>(
    filters: &[Filter],
    root: &'a Json,
    start: &'a Json,
    budget: &mut Budget,
) -> Result<Vec<&'a Json>, String> {
    let mut current = vec![start];
    for filter in filters {
        let mut next: Vec<&'a Json> = Vec::new();
        if let Filter::Root = filter {
            current = vec![root];
            continue;
        }
        for token in current {
            budget.step()?;
            apply(filter, root, token, &mut next, budget)?;
        }
        current = next;
    }
    Ok(current)
}

fn apply<'a>(
    filter: &Filter,
    root: &'a Json,
    token: &'a Json,
    out: &mut Vec<&'a Json>,
    budget: &mut Budget,
) -> Result<(), String> {
    match filter {
        Filter::Root => out.push(root),
        Filter::Field(Some(name)) => out.extend(token.member(name)),
        Filter::Field(None) => {
            if let Json::Object(members) = token {
                for (_, value) in members {
                    budget.step()?;
                    out.push(value);
                }
            }
        }
        Filter::Fields(names) => {
            for name in names {
                budget.step()?;
                out.extend(token.member(name));
            }
        }
        Filter::Index(Some(index)) => out.extend(item(token, *index)?),
        Filter::Index(None) => {
            if let Json::Array(items) = token {
                for value in items {
                    budget.step()?;
                    out.push(value);
                }
            }
        }
        Filter::Indexes(indexes) => {
            for index in indexes {
                budget.step()?;
                out.extend(item(token, *index)?);
            }
        }
        Filter::Slice(start, end, by) => slice(token, *start, *end, *by, out, budget)?,
        Filter::Scan(name) => scan(
            token,
            &mut |member, value, out| match name {
                None => out.push(value),
                Some(name) if member == Some(name) => out.push(value),
                Some(_) => {}
            },
            out,
            budget,
        )?,
        Filter::ScanFields(names) => scan(
            token,
            &mut |member, value, out| {
                for name in names {
                    if member == Some(name) {
                        out.push(value);
                    }
                }
            },
            out,
            budget,
        )?,
        // Over an object's members a filter selects nothing, as in Newtonsoft (it sees
        // properties, which no path leads into).
        Filter::Query(query) => {
            if let Json::Array(items) = token {
                for value in items {
                    budget.step()?;
                    if matches(query, root, value, budget)? {
                        out.push(value);
                    }
                }
            }
        }
        Filter::ScanQuery(query) => {
            let mut all = Vec::new();
            scan(
                token,
                &mut |_, value, out: &mut Vec<&'a Json>| out.push(value),
                &mut all,
                budget,
            )?;
            for value in all {
                budget.step()?;
                if matches(query, root, value, budget)? {
                    out.push(value);
                }
            }
        }
    }
    Ok(())
}

fn item(token: &Json, index: i64) -> Result<Option<&Json>, String> {
    let Json::Array(items) = token else {
        return Ok(None);
    };
    if index < 0 {
        // `JArray[-1]` throws.
        return Err(format!("The array index {index} is out of range."));
    }
    Ok(items.get(index as usize))
}

fn slice<'a>(
    token: &'a Json,
    start: Option<i64>,
    end: Option<i64>,
    by: Option<i64>,
    out: &mut Vec<&'a Json>,
    budget: &mut Budget,
) -> Result<(), String> {
    if by == Some(0) {
        return Err("Step cannot be zero.".into());
    }
    let Json::Array(items) = token else {
        return Ok(());
    };
    let count = items.len() as i64;
    let by = by.unwrap_or(1);
    let forward = by > 0;
    let mut from = start.unwrap_or(if forward { 0 } else { count - 1 });
    let mut to = end.unwrap_or(if forward { count } else { -1 });
    if start.is_some_and(|s| s < 0) {
        from += count;
    }
    if end.is_some_and(|e| e < 0) {
        to += count;
    }
    if forward {
        from = from.max(0);
    }
    from = from.min(if forward { count } else { count - 1 });
    to = to.max(-1).min(count);
    let mut index = from;
    while if forward { index < to } else { index > to } {
        budget.step()?;
        if let Some(value) = usize::try_from(index).ok().and_then(|i| items.get(i)) {
            out.push(value);
        }
        index += by;
    }
    Ok(())
}

/// What looks at a token of a scan: the name of the member it is the value of, the token,
/// and where the ones found go.
type Look<'a, 'f> = dyn FnMut(Option<&String>, &'a Json, &mut Vec<&'a Json>) + 'f;

/// The token and everything under it, parents first, each with the name of the member
/// it is the value of. Not recursive.
fn scan<'a>(
    token: &'a Json,
    found: &mut Look<'a, '_>,
    out: &mut Vec<&'a Json>,
    budget: &mut Budget,
) -> Result<(), String> {
    let mut left: Vec<(Option<&'a String>, &'a Json)> = vec![(None, token)];
    while let Some((member, value)) = left.pop() {
        budget.step()?;
        found(member, value, out);
        match value {
            Json::Array(items) => left.extend(items.iter().rev().map(|v| (None, v))),
            Json::Object(members) => {
                left.extend(members.iter().rev().map(|(name, v)| (Some(name), v)))
            }
            _ => {}
        }
    }
    Ok(())
}

fn matches(query: &Query, root: &Json, token: &Json, budget: &mut Budget) -> Result<bool, String> {
    budget.step()?;
    match query {
        Query::All(items) => {
            for item in items {
                if !matches(item, root, token, budget)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Query::Any(items) => {
            for item in items {
                if matches(item, root, token, budget)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Query::Compare(operator, left, right) => {
            let left = values(left, root, token, budget)?;
            if *operator == Operator::Exists {
                return Ok(!left.is_empty());
            }
            let right = match right {
                Some(side) if !left.is_empty() => values(side, root, token, budget)?,
                _ => return Ok(false),
            };
            for a in &left {
                for b in &right {
                    // A regular expression costs more than a comparison.
                    let cost = if *operator == Operator::Regex {
                        20_000
                    } else {
                        1
                    };
                    budget.spend(cost)?;
                    if compare(*operator, a, b)? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        }
    }
}

fn values<'a>(
    side: &Side,
    root: &'a Json,
    token: &'a Json,
    budget: &mut Budget,
) -> Result<Vec<Cow<'a, Json>>, String> {
    Ok(match side {
        Side::Path(filters) => evaluate(filters, root, token, budget)?
            .into_iter()
            .map(Cow::Borrowed)
            .collect(),
        Side::Value(value) => vec![Cow::Owned(match value {
            Literal::Null => Json::Null,
            Literal::Bool(value) => Json::Bool(*value),
            Literal::Integer(value) => Json::Integer(value.to_string()),
            Literal::Float(value) => Json::Float(*value),
            Literal::Text(value) => Json::String(value.clone()),
        })],
    })
}

fn number(value: &Json) -> Option<f64> {
    match value {
        Json::Integer(digits) => digits.parse().ok(),
        Json::Float(value) => Some(*value),
        _ => None,
    }
}

/// `JValue.Equals`, with the integer and float comparison both equalities add.
fn same(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Integer(a), Json::Integer(b)) => a == b,
        (Json::Integer(_) | Json::Float(_), Json::Integer(_) | Json::Float(_)) => {
            number(a) == number(b)
        }
        (Json::Null, Json::Null) | (Json::Undefined, Json::Undefined) => true,
        (Json::Bool(a), Json::Bool(b)) => a == b,
        (Json::String(a), Json::String(b)) => a == b,
        (Json::Date(_, a), Json::Date(_, b)) => a == b,
        _ => false,
    }
}

fn compare(operator: Operator, a: &Json, b: &Json) -> Result<bool, String> {
    let container = |v: &Json| matches!(v, Json::Array(_) | Json::Object(_));
    if container(a) || container(b) {
        return Ok(operator == Operator::NotEquals);
    }
    // A date against text is its own text (`EqualsWithStringCoercion`).
    let coerced = match (a, b) {
        (Json::Date(text, _), Json::String(other)) => text == other,
        _ => same(a, b),
    };
    let order = |a: &Json, b: &Json| -> Result<std::cmp::Ordering, String> {
        match (a, b) {
            (Json::String(a), Json::String(b)) => Ok(a.cmp(b)),
            (Json::Bool(a), Json::Bool(b)) => Ok(a.cmp(b)),
            (Json::Null, Json::Null) => Ok(std::cmp::Ordering::Equal),
            (Json::Null, _) => Ok(std::cmp::Ordering::Less),
            (_, Json::Null) => Ok(std::cmp::Ordering::Greater),
            _ => match (number(a), number(b)) {
                (Some(x), Some(y)) => Ok(x.total_cmp(&y)),
                _ => Err("The path compares values that cannot be compared.".into()),
            },
        }
    };
    Ok(match operator {
        Operator::Exists => true,
        Operator::Equals => coerced,
        Operator::NotEquals => !coerced,
        Operator::StrictEquals => same(a, b),
        Operator::StrictNotEquals => !same(a, b),
        Operator::Greater => order(a, b)?.is_gt(),
        Operator::GreaterOrEquals => order(a, b)?.is_ge(),
        Operator::Less => order(a, b)?.is_lt(),
        Operator::LessOrEquals => order(a, b)?.is_le(),
        Operator::Regex => match (a, b) {
            (Json::String(input), Json::String(expression)) => {
                let end = expression.rfind('/').filter(|end| *end > 0).unwrap_or(0);
                let body = expression.get(1..end).unwrap_or_default();
                let options: String = expression[end + 1..]
                    .chars()
                    .filter(|c| matches!(c, 'i' | 'm' | 's' | 'x'))
                    .collect();
                let body = if options.is_empty() {
                    body.to_string()
                } else {
                    format!("(?{options}){body}")
                };
                pattern::find(input, &body, None)?.is_some()
            }
            _ => false,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::super::json::parse_token;
    use super::*;

    /// The value the way `{json:...}` hands it on.
    fn select(json: &str, path: &str) -> Result<Option<String>, String> {
        let root = parse_token(json).unwrap();
        match select_token(&root, path)? {
            Some(token) => token.to_text(),
            None => Ok(None),
        }
    }

    fn found(json: &str, path: &str) -> String {
        select(json, path)
            .unwrap()
            .unwrap_or_else(|| "(none)".into())
    }

    const FILES: &str = r#"{"success":true,"files":[{"name":"a.png","url":"https://h/a","size":10,
        "tags":["x","y"]},{"name":"b.png","url":"https://h/b","size":20,"tags":[]}],
        "data":{"link":"https://h/l","odd name":"o","a.b":"dotted","nothing":null}}"#;

    #[test]
    fn members_indexes_and_quoted_names() {
        assert_eq!(found(FILES, "$.data.link"), "https://h/l");
        assert_eq!(found(FILES, "data.link"), "https://h/l");
        assert_eq!(found(FILES, "$.files[0].url"), "https://h/a");
        assert_eq!(found(FILES, "$.files[ 1 ].url"), "https://h/b");
        assert_eq!(found(FILES, "$.data['odd name']"), "o");
        assert_eq!(found(FILES, "$.data['a.b']"), "dotted");
        assert_eq!(found(FILES, "$.success"), "True");
        assert_eq!(found(FILES, "$.files[0].size"), "10");
        // A name is matched exactly.
        assert_eq!(found(FILES, "$.Data.link"), "(none)");
    }

    #[test]
    fn what_is_not_there_is_null() {
        assert_eq!(found(FILES, "$.missing"), "(none)");
        assert_eq!(found(FILES, "$.missing.deeper[3].x"), "(none)");
        assert_eq!(found(FILES, "$.files[9].url"), "(none)");
        assert_eq!(found(FILES, "$.data.nothing"), "(none)");
        assert_eq!(found(FILES, "$.data[0]"), "(none)");
    }

    #[test]
    fn several_tokens_are_an_error() {
        let error = select(FILES, "$.files[*].url").unwrap_err();
        assert_eq!(error, "Path returned multiple tokens.");
        assert!(select(FILES, "$..url").is_err());
        assert!(select(FILES, "$.files[0,1].url").is_err());
        // One match through the same operators is fine.
        assert_eq!(found(r#"{"f":[{"u":"1"}]}"#, "$.f[*].u"), "1");
        assert_eq!(found(FILES, "$..link"), "https://h/l");
        assert_eq!(found(FILES, "$.files[0,9].url"), "https://h/a");
    }

    #[test]
    fn slices() {
        let json = "[0,1,2,3,4]";
        assert_eq!(found(json, "$[1:2]"), "1");
        assert_eq!(found(json, "$[-1:]"), "4");
        assert_eq!(found(json, "$[:1]"), "0");
        assert_eq!(found(json, "$[4:3:-1]"), "4");
        assert_eq!(found(json, "$[::5]"), "0");
        assert!(select(json, "$[::0]").is_err());
        assert!(select(json, "$[0:2]").is_err(), "two tokens");
        assert_eq!(found(json, "$[9:12]"), "(none)");
    }

    /// `{json:[0].url}`: the function writes `$.` in front of whatever it is given.
    #[test]
    fn a_path_that_starts_with_an_index() {
        assert_eq!(found(r#"[{"url":"u"}]"#, "$.[0].url"), "u");
        assert_eq!(found(r#"[{"url":"u"}]"#, "$[0].url"), "u");
        // `$.$[0]` is a member called `$`, as Newtonsoft reads it.
        assert_eq!(found(r#"[{"url":"u"}]"#, "$.$[0].url"), "(none)");
        assert_eq!(found(r#"{"$id":"x"}"#, "$id"), "x");
    }

    #[test]
    fn filters() {
        assert_eq!(
            found(FILES, "$.files[?(@.name == 'b.png')].url"),
            "https://h/b"
        );
        assert_eq!(found(FILES, "$.files[?(@.size > 15)].url"), "https://h/b");
        assert_eq!(found(FILES, "$.files[?(@.size >= 20)].name"), "b.png");
        assert_eq!(found(FILES, "$.files[?(@.size < 20)].name"), "a.png");
        assert_eq!(found(FILES, "$.files[?(@.size != 10)].name"), "b.png");
        assert_eq!(found(FILES, "$.files[?(@.tags[0])].name"), "a.png");
        assert_eq!(found(FILES, "$.files[?(@.name =~ /^B/i)].name"), "b.png");
        assert_eq!(
            found(FILES, "$.files[?(@.size > 5 && @.name == 'a.png')].url"),
            "https://h/a"
        );
        assert_eq!(
            found(FILES, "$.files[?(@.size > 15 || @.name == 'zzz')].url"),
            "https://h/b"
        );
        assert_eq!(
            found(FILES, "$.files[?(@.missing || @.size == 20 && @.name)].url"),
            "https://h/b"
        );
        assert_eq!(found(FILES, "$..[?(@.name == 'a.png')].url"), "https://h/a");
        assert_eq!(
            found(
                r#"{"want":"b","l":[{"k":"a","v":1},{"k":"b","v":2}]}"#,
                "$.l[?(@.k == $.want)].v"
            ),
            "2"
        );
        assert_eq!(found(r#"{"l":["x","y"]}"#, "$.l[?(@ == 'y')]"), "y");
        assert_eq!(found(r#"{"l":[1,2.0]}"#, "$.l[?(@ == 2)]"), "2");
        assert_eq!(
            found(
                r#"{"l":[{"a":null,"b":1},{"a":1,"b":2},{"b":3}]}"#,
                "$.l[?(@.a === null)].b"
            ),
            "1"
        );
    }

    #[test]
    fn what_is_not_supported_says_so() {
        assert!(select(r#"[{"a":"x"}]"#, "$[?(@.a > 1)]").is_err());
        assert_eq!(found(FILES, "$.data[?(@.link)]"), "(none)");
        assert_eq!(
            found(r#"{"m":{"a":{"url":"z"}}}"#, "$.m[?(@.url)].url"),
            "(none)"
        );
        for bad in [
            "$.files[",
            "$.files[]",
            "$.files[a]",
            "$.files['a",
            "$.files['a'b]",
            "$.files[0]x",
            "$.",
            "$..",
            "$.a b",
            "$.files[?@.a]",
            "$.files[?(@.a == )]",
            "$.files[?(@.a ~ 1)]",
            "$.files[?(@.a == 'x'",
            "$.files[?(@.a & @.b)]",
            "$.files[99999999999]",
            "$.files[-1]",
            "$.files['\\q']",
        ] {
            assert!(select(FILES, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_hostile_path_ends_in_an_error() {
        let mut json = String::from("[");
        for _ in 0..400 {
            json.push_str("[[1,2],[3,4]],");
        }
        json.push(']');
        let path = format!("${}", "..*".repeat(40));
        let root = parse_token(&json).unwrap();
        assert!(select_token(&root, &path).is_err());
        let nested = format!("$.a{}", "[?(@.b".repeat(5000));
        assert!(select_token(&root, &nested).is_err());
    }
}

//! The `{...}` syntax of ShareX's custom uploaders (`ShareXSyntaxParser`,
//! `ShareXCustomUploaderSyntaxParser`, `Functions/*`).
//!
//! `{name}` or `{name:parameter|parameter}` calls a function, parameters may hold more of
//! the same, `\` takes the next character as it is. The functions: `filename`, `input`,
//! `response`, `responseurl`, `header`, `json`, `xml`, `regex`, `base64`, `random`,
//! `select`, `inputbox` (or `prompt`) and `outputbox`. One without a result is an empty
//! text.
//!
//! `input` and `filename` are URL-encoded where [`Evaluator::url_encode`] says so (the
//! request's address, and the fields read from a response), nothing else is.
//!
//! Beyond the original: nesting, the size of the result and the length a name parser code
//! may ask for are bounded ([`super::limits`]), and a function that has no response to
//! look at says so (the original fails with a null reference).

use super::json;
use super::json_path;
use super::limits::{
    EVALUATION_TIME, MAX_NAME_CODE_LENGTH, MAX_OUTPUT_BYTES, MAX_REQUEST_BYTES, MAX_SYNTAX_DEPTH,
};
use super::pattern;
use super::text;
use super::xml_path;
use crate::l10n::{Arg, format, port, t};
use crate::names::name_parser::{NameParser, NameParserType};
use crate::tasks::info::ResponseInfo;

/// Why a field could not be evaluated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalError {
    /// The sentence to show. Never holds a secret.
    Message(String),
    /// What was read as JSON is not (`JsonReaderException`).
    InvalidJson(String),
    /// The person closed a question the field asked.
    Cancelled,
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EvalError::Message(text) | EvalError::InvalidJson(text) => f.write_str(text),
            EvalError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl From<String> for EvalError {
    fn from(text: String) -> Self {
        EvalError::Message(text)
    }
}

/// Why a question has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptError {
    /// The person closed it.
    Cancelled,
    /// Nobody can be asked (an unattended task, no window).
    Unavailable,
    /// This run has asked enough.
    TooMany,
}

/// Who answers `{inputbox}` and `{select}` and shows `{outputbox}`. The calls may wait for
/// a person; they are made from a thread that may block.
pub trait Prompter: Send {
    fn input(&mut self, title: &str, default: &str) -> Result<String, PromptError>;
    fn select(&mut self, values: &[String]) -> Result<String, PromptError>;
    fn output(&mut self, title: &str, text: &str);

    /// Whether the run was stopped: what is still being evaluated ends.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Nobody to ask: every question is [`PromptError::Unavailable`].
pub struct NoPrompter;

impl Prompter for NoPrompter {
    fn input(&mut self, _title: &str, _default: &str) -> Result<String, PromptError> {
        Err(PromptError::Unavailable)
    }

    fn select(&mut self, _values: &[String]) -> Result<String, PromptError> {
        Err(PromptError::Unavailable)
    }

    fn output(&mut self, _title: &str, _text: &str) {}
}

/// Every function, with the fewest parameters it takes.
pub const FUNCTIONS: &[(&str, usize)] = &[
    ("base64", 1),
    ("filename", 0),
    ("header", 1),
    ("input", 0),
    ("inputbox", 0),
    ("json", 1),
    ("outputbox", 1),
    ("random", 2),
    ("regex", 1),
    ("response", 0),
    ("responseurl", 0),
    ("select", 1),
    ("xml", 1),
];

/// The function called `name`, ignoring case, by its own name (`prompt` is `inputbox`).
pub fn function_named(name: &str) -> Option<(&'static str, usize)> {
    let name = name.to_ascii_lowercase();
    let name = if name == "prompt" { "inputbox" } else { &name };
    FUNCTIONS.iter().copied().find(|(known, _)| *known == name)
}

/// What answers a function call: its name, and its parameters when it has any.
pub type Call<'a> = dyn FnMut(&str, Option<Vec<String>>) -> Result<String, EvalError> + 'a;

/// `ShareXSyntaxParser.Parse`: `text` with every `{...}` replaced by what `call` answers
/// for its name and its parameters.
pub fn parse(text: &str, call: &mut Call<'_>) -> Result<String, EvalError> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let chars: Vec<char> = text.chars().collect();
    let mut parser = Parser {
        chars: &chars,
        at: 0,
        produced: 0,
        call,
    };
    parser.parse(false, 0)
}

struct Parser<'a, 'c> {
    chars: &'a [char],
    at: usize,
    /// What every level has produced so far.
    produced: usize,
    call: &'a mut Call<'c>,
}

impl Parser<'_, '_> {
    /// One level: up to its `}` or `|` (which is left at `at`), or the end. At the top
    /// either of them ends the whole text, as in the original.
    fn parse(&mut self, function: bool, depth: usize) -> Result<String, EvalError> {
        if depth > MAX_SYNTAX_DEPTH {
            return Err(message(port::CustomUploaderTooDeep));
        }
        let mut out = String::new();
        let mut escape = false;
        while let Some(c) = self.chars.get(self.at).copied() {
            if !escape {
                match c {
                    '{' => {
                        self.at += 1;
                        let parsed = self.parse(true, depth + 1)?;
                        self.produced(parsed.len())?;
                        out.push_str(&parsed);
                        self.at += 1;
                        continue;
                    }
                    '}' | '|' => break,
                    '\\' => {
                        escape = true;
                        self.at += 1;
                        continue;
                    }
                    ':' if function => {
                        let mut parameters = Vec::new();
                        loop {
                            self.at += 1;
                            parameters.push(self.parse(false, depth + 1)?);
                            if self.chars.get(self.at) != Some(&'|') {
                                break;
                            }
                        }
                        return (self.call)(&out, Some(parameters));
                    }
                    _ => {}
                }
            }
            escape = false;
            out.push(c);
            self.at += 1;
        }
        if function {
            return (self.call)(&out, None);
        }
        Ok(out)
    }

    fn produced(&mut self, bytes: usize) -> Result<(), EvalError> {
        self.produced += bytes;
        if self.produced > MAX_OUTPUT_BYTES {
            return Err(message(port::CustomUploaderTooLong));
        }
        Ok(())
    }
}

fn message(key: crate::l10n::Key) -> EvalError {
    EvalError::Message(t(key).to_string())
}

/// What a field is evaluated with (`ShareXCustomUploaderSyntaxParser`).
pub struct Evaluator<'a> {
    pub file_name: &'a str,
    /// The text of `{input}`; `None` reads as empty.
    pub input: Option<&'a str>,
    pub response: Option<&'a ResponseInfo>,
    /// `URLEncode`: only the file name and the input are.
    pub url_encode: bool,
    /// `UseNameParser`: `%` codes first, without reading files.
    pub use_name_parser: bool,
    pub prompter: &'a mut dyn Prompter,
    /// Whether a question has been put to the person.
    pub asked: bool,
    /// What they typed or chose: not to be seen in an error.
    pub answers: Vec<String>,
    /// Until when fields may be evaluated (moved on by the time a question waits).
    until: std::time::Instant,
    /// What the fields may still come to, all together.
    left: usize,
    /// The response read as JSON, for the next field that asks.
    document: Option<Result<json::Json, String>>,
}

impl<'a> Evaluator<'a> {
    pub fn new(file_name: &'a str, prompter: &'a mut dyn Prompter) -> Evaluator<'a> {
        Evaluator {
            file_name,
            input: None,
            response: None,
            url_encode: false,
            use_name_parser: false,
            prompter,
            asked: false,
            answers: Vec::new(),
            until: std::time::Instant::now() + EVALUATION_TIME,
            left: MAX_REQUEST_BYTES,
            document: None,
        }
    }

    /// Take `bytes` of what all fields together may come to.
    pub fn spend(&mut self, bytes: usize) -> Result<(), EvalError> {
        self.left = self
            .left
            .checked_sub(bytes)
            .ok_or_else(|| message(port::CustomUploaderTooLong))?;
        Ok(())
    }

    /// Between two steps of the evaluation: whether it may go on.
    fn tick(&self) -> Result<(), EvalError> {
        if self.prompter.cancelled() {
            return Err(EvalError::Cancelled);
        }
        if std::time::Instant::now() > self.until {
            return Err(message(port::CustomUploaderTookTooLong));
        }
        Ok(())
    }

    /// `Parse`.
    pub fn parse(&mut self, text: &str) -> Result<String, EvalError> {
        if text.is_empty() {
            return Ok(String::new());
        }
        let parsed;
        let text = if self.use_name_parser {
            parsed = text::escape_parse(text, parse_names)?;
            &parsed
        } else {
            text
        };
        self.tick()?;
        let parsed = parse(text, &mut |name, parameters| self.call(name, parameters))?;
        self.spend(parsed.len())?;
        Ok(parsed)
    }

    fn call(&mut self, name: &str, parameters: Option<Vec<String>>) -> Result<String, EvalError> {
        if name.is_empty() {
            return Err(message(port::CustomUploaderFunctionNameEmpty));
        }
        let Some((name, least)) = function_named(name) else {
            return Err(EvalError::Message(format(
                t(port::CustomUploaderInvalidFunction),
                &[Arg::from(name)],
            )));
        };
        let parameters = parameters.unwrap_or_default();
        if parameters.len() < least {
            return Err(EvalError::Message(format(
                t(port::CustomUploaderMinimumParameters),
                &[Arg::from(name), Arg::from(least as i64)],
            )));
        }
        self.tick()?;
        let asked = std::time::Instant::now();
        let result = self.function(name, parameters)?.unwrap_or_default();
        if matches!(name, "inputbox" | "select") {
            self.until += asked.elapsed();
        }
        // Every copy that is made counts, not only what is left of it in the end.
        self.spend(result.len())?;
        Ok(result)
    }

    /// One function; `None` is the original's null.
    fn function(
        &mut self,
        name: &'static str,
        parameters: Vec<String>,
    ) -> Result<Option<String>, EvalError> {
        let first = || parameters.first().cloned().unwrap_or_default();
        Ok(match name {
            "filename" => Some(self.encoded(self.file_name)),
            "input" => Some(self.encoded(self.input.unwrap_or_default())),
            "response" => Some(self.response(name)?.body.clone()),
            "responseurl" => Some(self.response(name)?.url.clone()),
            "header" => header(&self.response(name)?.headers, &first()),
            "json" => {
                let (input, path) = self.subject(name, &parameters, 1)?;
                if input.is_empty() || path.is_empty() {
                    return Ok(None);
                }
                let path = json_path::rooted(&path);
                if parameters.len() > 1 {
                    let root =
                        json::parse_token(&input).map_err(|e| EvalError::InvalidJson(e.message))?;
                    return Ok(match json_path::select_token(&root, &path)? {
                        Some(token) => token.to_text()?,
                        None => None,
                    });
                }
                let document = self
                    .document
                    .get_or_insert_with(|| json::parse_token(&input).map_err(|e| e.message));
                let root = document
                    .as_ref()
                    .map_err(|e| EvalError::InvalidJson(e.clone()))?;
                match json_path::select_token(root, &path)? {
                    Some(token) => token.to_text()?,
                    None => None,
                }
            }
            "xml" => {
                let (input, path) = self.subject(name, &parameters, 1)?;
                if input.is_empty() || path.is_empty() {
                    return Ok(None);
                }
                xml_path::select_single_node(&input, &path)?
            }
            "regex" => {
                let (input, pattern) = self.subject(name, &parameters, 2)?;
                let group = match parameters.len() {
                    0 | 1 => None,
                    2 => parameters.get(1),
                    _ => parameters.get(2),
                };
                if input.is_empty() || pattern.is_empty() {
                    return Ok(None);
                }
                pattern::find(&input, &pattern, group.map(String::as_str))?
            }
            "base64" => {
                let text = first();
                (!text.is_empty()).then(|| text::text_to_base64(&text))
            }
            "random" => crate::names::helpers::pick(&parameters).cloned(),
            "select" => {
                let values: Vec<String> =
                    parameters.into_iter().filter(|v| !v.is_empty()).collect();
                if values.is_empty() {
                    return Ok(None);
                }
                self.asked = true;
                let answer = self.prompter.select(&values).map_err(prompt_error)?;
                self.answers.push(answer.clone());
                Some(answer)
            }
            "inputbox" => {
                let title = match parameters.first() {
                    Some(title) => title.clone(),
                    None => t(port::CustomUploaderInputTitle).to_string(),
                };
                let default = parameters.get(1).map(String::as_str).unwrap_or_default();
                self.asked = true;
                let answer = self.prompter.input(&title, default).map_err(prompt_error)?;
                self.answers.push(answer.clone());
                Some(answer)
            }
            "outputbox" => {
                let (title, text) = match parameters.as_slice() {
                    [text] => (String::new(), text.clone()),
                    [title, text, ..] => (title.clone(), text.clone()),
                    [] => return Ok(None),
                };
                if !text.is_empty() {
                    let title = if title.is_empty() {
                        t(port::CustomUploaderOutputTitle).to_string()
                    } else {
                        title
                    };
                    self.prompter.output(&title, &text);
                }
                None
            }
            _ => None,
        })
    }

    fn encoded(&self, text: &str) -> String {
        if self.url_encode {
            text::url_encode(text)
        } else {
            text.to_string()
        }
    }

    fn response(&self, function: &str) -> Result<&'a ResponseInfo, EvalError> {
        self.response.ok_or_else(|| {
            EvalError::Message(format(
                t(port::CustomUploaderNoResponseYet),
                &[Arg::from(function)],
            ))
        })
    }

    /// `{json:path}` and `{json:input|path}` (and `xml`, `regex`): what is looked at and
    /// what for. With more than `alone` parameters the first is the input.
    fn subject(
        &self,
        function: &str,
        parameters: &[String],
        alone: usize,
    ) -> Result<(String, String), EvalError> {
        let get = |index: usize| parameters.get(index).cloned().unwrap_or_default();
        if parameters.len() > alone {
            Ok((get(0), get(1)))
        } else {
            Ok((self.response(function)?.body.clone(), get(0)))
        }
    }
}

fn prompt_error(error: PromptError) -> EvalError {
    match error {
        PromptError::Cancelled => EvalError::Cancelled,
        PromptError::Unavailable => message(port::CustomUploaderCannotAsk),
        PromptError::TooMany => message(port::CustomUploaderTooManyQuestions),
    }
}

/// `WebHeaderCollection[name]`: any case, several values joined.
pub fn header(headers: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// The name parser as an uploader's fields use it: text, and no files (`%rf` is nothing).
pub fn parse_names(text: &str) -> Result<String, EvalError> {
    if asks_for_too_much(text) {
        return Err(message(port::CustomUploaderTooLong));
    }
    let mut parser = NameParser::new(NameParserType::Text);
    parser.allow_file_read = false;
    parser
        .parse(text)
        .map_err(|error| EvalError::Message(error.to_string()))
}

/// Whether a code such as `%rn{2000000000}` asks for more than anybody needs. The numbers
/// of the `%i` family are padded to theirs too.
fn asks_for_too_much(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut total: u64 = 0;
    for (at, _) in text.match_indices('%') {
        let mut open = at + 1;
        while bytes.get(open).is_some_and(u8::is_ascii_alphabetic) {
            open += 1;
        }
        if bytes.get(open) != Some(&b'{') {
            continue;
        }
        let inside = &text[open + 1..];
        let inside = &inside[..inside.find('}').unwrap_or(inside.len())];
        for number in inside.split(',') {
            let value = number.trim().parse::<u64>().unwrap_or(0);
            total = total.saturating_add(value);
            if value > MAX_NAME_CODE_LENGTH || total > 16 * MAX_NAME_CODE_LENGTH {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers from a list, and remembers what it was asked.
    #[derive(Default)]
    struct Scripted {
        answers: Vec<Result<String, PromptError>>,
        asked: Vec<String>,
        shown: Vec<(String, String)>,
    }

    impl Prompter for Scripted {
        fn input(&mut self, title: &str, default: &str) -> Result<String, PromptError> {
            self.asked.push(format!("input {title}|{default}"));
            self.answers.remove(0)
        }

        fn select(&mut self, values: &[String]) -> Result<String, PromptError> {
            self.asked.push(format!("select {}", values.join("|")));
            self.answers.remove(0)
        }

        fn output(&mut self, title: &str, text: &str) {
            self.shown.push((title.into(), text.into()));
        }
    }

    fn response(body: &str) -> ResponseInfo {
        ResponseInfo {
            status: 200,
            status_text: "OK".into(),
            url: "https://h/final?x=1".into(),
            headers: vec![
                ("location".into(), "https://h/l".into()),
                ("x-a".into(), "1".into()),
                ("X-A".into(), "2".into()),
            ],
            body: body.into(),
        }
    }

    fn try_with(text: &str, body: &str) -> Result<String, EvalError> {
        let info = response(body);
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new("a b.png", &mut prompter);
        evaluator.input = Some("x y");
        evaluator.response = Some(&info);
        evaluator.parse(text)
    }

    fn with(text: &str, body: &str) -> String {
        try_with(text, body).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    /// The parse itself, with functions that answer their name and parameters.
    fn shape(text: &str) -> String {
        parse(text, &mut |name, parameters| {
            Ok(match parameters {
                None => format!("<{name}>"),
                Some(list) => format!("<{name}:{}>", list.join(",")),
            })
        })
        .unwrap()
    }

    #[test]
    fn functions_parameters_and_nesting() {
        assert_eq!(shape(""), "");
        assert_eq!(shape("plain"), "plain");
        assert_eq!(shape("a{f}b"), "a<f>b");
        assert_eq!(shape("{f:x}"), "<f:x>");
        assert_eq!(shape("{f:x|y|}"), "<f:x,y,>");
        assert_eq!(shape("{f:{g:a|b}|c}"), "<f:<g:a,b>,c>");
        assert_eq!(shape("{f:a{g}b}"), "<f:a<g>b>");
        assert_eq!(shape("{f:a:b}"), "<f:a:b>", "a later : is text");
        assert_eq!(shape("a:b"), "a:b");
        assert_eq!(shape("{{f}}"), "<<f>>", "a name can be evaluated too");
        assert_eq!(shape("{f}{g}"), "<f><g>");
    }

    #[test]
    fn a_backslash_takes_the_next_character_as_it_is() {
        assert_eq!(shape(r"\{f\}"), "{f}");
        assert_eq!(shape(r"a\\b"), r"a\b");
        assert_eq!(shape(r"{f:a\|b}"), "<f:a|b>");
        assert_eq!(shape(r"{f:a\}b}"), "<f:a}b>");
        assert_eq!(
            shape(r"{f\:x}"),
            "<f:x>",
            "an escaped : is part of the name"
        );
        assert_eq!(shape(r"a\"), "a");
        assert_eq!(shape(r"\n"), "n");
    }

    /// A lone `}` or `|` at the top ends the text there.
    #[test]
    fn a_lone_brace_or_bar_ends_the_text() {
        assert_eq!(shape("a}b"), "a");
        assert_eq!(shape("a|b"), "a");
        assert_eq!(shape("{f}|{g}"), "<f>");
        assert_eq!(shape("}{f}"), "");
    }

    #[test]
    fn what_is_not_closed_is_closed_by_the_end() {
        assert_eq!(shape("a{f"), "a<f>");
        assert_eq!(shape("a{f:x"), "a<f:x>");
        assert_eq!(shape("a{f:x|"), "a<f:x,>");
        assert_eq!(shape("a{f:{g:x"), "a<f:<g:x>>");
        // `|` right after a name ends it and is eaten with it.
        assert_eq!(shape("{f|x}"), "<f>x");
    }

    #[test]
    fn unknown_and_empty_names_are_errors() {
        assert!(matches!(try_with("{}", "x"), Err(EvalError::Message(_))));
        assert!(matches!(try_with("{:x}", "x"), Err(EvalError::Message(_))));
        let error = try_with("{nope}", "x").unwrap_err().to_string();
        assert!(error.contains("nope"), "{error}");
        assert!(
            try_with("{ response}", "x").is_err(),
            "names are not trimmed"
        );
        assert_eq!(with("{RESPONSE}", "x"), "x", "case is ignored");
    }

    #[test]
    fn too_few_parameters_are_an_error() {
        for text in [
            "{json}",
            "{xml}",
            "{regex}",
            "{header}",
            "{base64}",
            "{random:a}",
            "{select}",
            "{outputbox}",
        ] {
            let error = try_with(text, "x").unwrap_err().to_string();
            assert!(
                error.contains(text.trim_matches(['{', '}']).split(':').next().unwrap()),
                "{text}: {error}"
            );
        }
    }

    #[test]
    fn filename_and_input_are_encoded_only_where_asked() {
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new("a b&ż.png", &mut prompter);
        evaluator.input = Some("x/y z");
        assert_eq!(
            evaluator.parse("{filename} {input}").unwrap(),
            "a b&ż.png x/y z"
        );
        evaluator.url_encode = true;
        assert_eq!(
            evaluator.parse("{filename} {input} {base64:é /}").unwrap(),
            "a%20b%26%C5%BC.png x%2Fy%20z w6kgLw==",
            "nothing else is encoded"
        );
        evaluator.input = None;
        assert_eq!(evaluator.parse("[{input}]").unwrap(), "[]");
    }

    #[test]
    fn response_fields() {
        assert_eq!(with("{response}", "body"), "body");
        assert_eq!(with("{responseurl}", ""), "https://h/final?x=1");
        assert_eq!(with("{header:Location}", ""), "https://h/l");
        assert_eq!(with("{header:X-a}", ""), "1, 2");
        assert_eq!(
            with("[{header:missing}]", ""),
            "[]",
            "null is an empty text"
        );
    }

    #[test]
    fn json_function() {
        let body = r#"{"files":[{"url":"https://h/a"}],"ok":true,"n":1.50,"none":null}"#;
        assert_eq!(with("{json:files[0].url}", body), "https://h/a");
        assert_eq!(with("{json:$.files[0].url}", body), "https://h/a");
        assert_eq!(with("{json:ok}/{json:n}", body), "True/1.5");
        assert_eq!(with("[{json:none}][{json:missing}]", body), "[][]");
        assert_eq!(with("{json:{response}|files[0].url}", body), "https://h/a");
        assert_eq!(with(r#"{json:\{"a":"b"\}|a}"#, ""), "b");
        assert_eq!(
            with("[{json:a}]", ""),
            "[]",
            "an empty response is not read"
        );
        assert_eq!(with("[{json:}]", body), "[]");
        assert!(matches!(
            try_with("{json:a}", "<html>"),
            Err(EvalError::InvalidJson(_))
        ));
        // Not a reader's error: the path, several tokens, an object.
        for text in ["{json:files[}", "{json:files[*].url|x}", "{json:files[0]}"] {
            assert!(try_with(text, body).is_err(), "{text}");
        }
        assert!(matches!(
            try_with("{json:files[0]}", body),
            Err(EvalError::Message(_))
        ));
        assert!(matches!(
            try_with("{json:files[}", body),
            Err(EvalError::Message(_))
        ));
        // A filter holds characters of the syntax: they are escaped.
        assert_eq!(
            with(r"{json:files[?(@.url == 'https://h/a')].url}", body),
            "https://h/a"
        );
    }

    /// The usual way to write the first entry of an answer that is a list. It was read as
    /// `$.$[0].src`, so the link came out empty and nothing said why.
    #[test]
    fn a_json_path_may_begin_at_a_list() {
        let body = r#"[{"src":"/file/1.png"}]"#;
        assert_eq!(with("{json:[0].src}", body), "/file/1.png");
        assert_eq!(with("{json:$[0].src}", body), "/file/1.png");
        assert_eq!(with("{json:$['a']}", r#"{"a":"b"}"#), "b");
    }

    #[test]
    fn xml_function() {
        let body = "<files><file><url>https://h/a</url></file></files>";
        assert_eq!(with("{xml:/files/file[1]/url}", body), "https://h/a");
        assert_eq!(with("{xml:{response}|//url}", body), "https://h/a");
        assert_eq!(with("[{xml://missing}]", body), "[]");
        assert!(matches!(
            try_with("{xml://url}", "not xml"),
            Err(EvalError::Message(_))
        ));
    }

    #[test]
    fn regex_function() {
        let body = "<a href=\"https://h/a\">x</a>";
        assert_eq!(with(r#"{regex:(?<=href=").+(?=")}"#, body), "https://h/a");
        assert_eq!(with(r#"{regex:href="(.+)"|1}"#, body), "https://h/a");
        assert_eq!(
            with(r#"{regex:href="(?<url>.+)"|url}"#, body),
            "https://h/a"
        );
        assert_eq!(
            with(r#"{regex:{response}|href="(.+)"|1}"#, body),
            "https://h/a"
        );
        assert_eq!(with("{regex:ab12|\\\\d+|0}", body), "12");
        assert_eq!(with("[{regex:nothing}]", body), "[]");
        assert_eq!(with("[{regex:a}]", ""), "[]");
        // A backslash of the pattern is written twice, as in the original.
        assert_eq!(with(r"{regex:https?://\\w+}", body), "https://h");
        assert!(try_with("{regex:(}", body).is_err());
    }

    #[test]
    fn base64_and_random() {
        assert_eq!(
            with("Basic {base64:user:password}", ""),
            "Basic dXNlcjpwYXNzd29yZA=="
        );
        assert_eq!(with("[{base64:}]", ""), "[]");
        for _ in 0..20 {
            assert!(["a", "b"].contains(&with("{random:a|b}", "").as_str()));
        }
    }

    #[test]
    fn questions_and_their_answers() {
        let mut prompter = Scripted {
            answers: vec![
                Ok("one".into()),
                Ok("two".into()),
                Ok("three".into()),
                Ok("four".into()),
                Ok("b".into()),
            ],
            ..Scripted::default()
        };
        let mut evaluator = Evaluator::new("f", &mut prompter);
        assert_eq!(
            evaluator
                .parse(
                    "{inputbox}-{inputbox:Title}-{prompt:Title|default}-{InputBox:}-{select:a||b}"
                )
                .unwrap(),
            "one-two-three-four-b"
        );
        assert!(evaluator.asked);
        let title = t(port::CustomUploaderInputTitle);
        assert_eq!(
            prompter.asked,
            [
                format!("input {title}|"),
                "input Title|".into(),
                "input Title|default".into(),
                "input |".into(),
                "select a|b".into()
            ]
        );
    }

    #[test]
    fn a_question_closed_cancels_and_nobody_to_ask_is_an_error() {
        let mut prompter = Scripted {
            answers: vec![Err(PromptError::Cancelled)],
            ..Scripted::default()
        };
        let mut evaluator = Evaluator::new("f", &mut prompter);
        assert_eq!(evaluator.parse("a{inputbox}"), Err(EvalError::Cancelled));
        assert!(matches!(
            try_with("{inputbox}", ""),
            Err(EvalError::Message(_))
        ));
        assert!(matches!(
            try_with("{select:a|b}", ""),
            Err(EvalError::Message(_))
        ));
        assert_eq!(with("[{select:|}]", ""), "[]", "nothing to choose from");
    }

    #[test]
    fn outputbox_shows_and_is_empty() {
        let mut prompter = Scripted::default();
        let mut evaluator = Evaluator::new("f", &mut prompter);
        assert_eq!(
            evaluator
                .parse("[{outputbox:text}{outputbox:Title|text 2}{outputbox:}{outputbox:|x}]")
                .unwrap(),
            "[]"
        );
        let title = t(port::CustomUploaderOutputTitle).to_string();
        assert_eq!(
            prompter.shown,
            [
                (title.clone(), "text".to_string()),
                ("Title".into(), "text 2".into()),
                (title, "x".into())
            ]
        );
    }

    #[test]
    fn a_response_function_in_a_request_says_so() {
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new("f", &mut prompter);
        for text in [
            "{response}",
            "{responseurl}",
            "{header:x}",
            "{json:a}",
            "{xml:a}",
            "{regex:a}",
        ] {
            let error = evaluator.parse(text).unwrap_err().to_string();
            assert!(error.contains(text.trim_matches(['{', '}']).split(':').next().unwrap()));
        }
        // With an input of their own they need none.
        assert_eq!(evaluator.parse(r#"{json:\{"a":1\}|a}"#).unwrap(), "1");
        assert_eq!(evaluator.parse("{regex:abc|b|0}").unwrap(), "b");
    }

    #[test]
    fn the_name_parser_runs_first_and_reads_no_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "a secret line").unwrap();
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new("f.png", &mut prompter);
        evaluator.use_name_parser = true;
        let year = chrono::Local::now().format("%Y").to_string();
        assert_eq!(
            evaluator
                .parse(&format!("%y|{}", file.path().display()))
                .unwrap(),
            year
        );
        let direct = parse_names(&format!("[%rf{{{}}}]", file.path().display())).unwrap();
        assert_eq!(direct, "[]");
        // An escaped % is text, and its backslash is the syntax's.
        assert_eq!(evaluator.parse(r"\%y").unwrap(), "%y");
        assert_eq!(
            evaluator.parse(r"{filename} \\%y").unwrap(),
            format!(r"f.png \{year}")
        );
        evaluator.use_name_parser = false;
        assert_eq!(evaluator.parse("%y").unwrap(), "%y");
    }

    #[test]
    fn hostile_texts_end() {
        // Nesting.
        let deep = format!("{}x", "{base64:".repeat(100_000));
        assert!(try_with(&deep, "").is_err());
        // Growth.
        let body = "x".repeat(1024 * 1024);
        assert!(try_with(&"{response}".repeat(2000), &body).is_err());
        // Codes that ask for gigabytes.
        for code in [
            "%rn{2000000000}",
            "%ra{99999}",
            "%ix{2000000000}",
            "%ib{16,4000000}",
        ] {
            assert!(parse_names(code).is_err(), "{code}");
        }
        assert!(parse_names(&"%ra{4000}".repeat(100)).is_err());
        assert_eq!(parse_names("%ra{10}").unwrap().len(), 10);
    }
}

//! One custom uploader (`CustomUploaderItem`): what a `.sxcu` file holds, read as tolerantly
//! as ShareX reads it and written as ShareX writes it, and the parts of a request it makes.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::address;
use super::json::Json;
use super::syntax::{EvalError, Evaluator, parse_names};
use super::text;
use crate::l10n::{Arg, format, port, t};
use crate::tasks::settings::named_enum;

/// The ShareX version whose format this is: what a new or migrated uploader is marked
/// with, so that ShareX reads an exported one too.
pub const SHAREX_VERSION: &str = "21.0.0";

named_enum! {
    /// `HttpMethod`.
    RequestMethod { GET, POST, PUT, PATCH, DELETE } default POST
}

named_enum! {
    /// `CustomUploaderBody`.
    Body { None, MultipartFormData, FormURLEncoded, JSON, XML, Binary } default None
}

impl Body {
    /// `GetContentType`.
    pub fn content_type(self) -> Option<&'static str> {
        Some(match self {
            Body::None => return None,
            Body::MultipartFormData => "multipart/form-data",
            Body::FormURLEncoded => "application/x-www-form-urlencoded",
            Body::JSON => "application/json",
            Body::XML => "application/xml",
            Body::Binary => "application/octet-stream",
        })
    }
}

/// What an uploader is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UploaderKind {
    Image,
    Text,
    File,
    UrlShortener,
}

impl UploaderKind {
    pub const ALL: [UploaderKind; 4] = [
        UploaderKind::Image,
        UploaderKind::Text,
        UploaderKind::File,
        UploaderKind::UrlShortener,
    ];

    /// The flag of [`DestinationTypes`].
    pub fn flag(self) -> u32 {
        match self {
            UploaderKind::Image => 1,
            UploaderKind::Text => 1 << 1,
            UploaderKind::File => 1 << 2,
            UploaderKind::UrlShortener => 1 << 3,
        }
    }

    /// Whether `body` can carry this kind (`CustomImageUploader` and the others).
    pub fn takes(self, body: Body) -> bool {
        match self {
            UploaderKind::Image | UploaderKind::File => {
                matches!(body, Body::MultipartFormData | Body::Binary)
            }
            UploaderKind::Text => true,
            UploaderKind::UrlShortener => body != Body::Binary,
        }
    }
}

/// `CustomUploaderDestinationType`: flags, written as ShareX writes them. The URL sharing
/// service is kept and otherwise ignored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DestinationTypes(pub u32);

/// The flag of an URL sharing service (kept, not used here).
pub const URL_SHARING_SERVICE: u32 = 1 << 4;

const DESTINATIONS: [(&str, u32); 5] = [
    ("ImageUploader", 1),
    ("TextUploader", 1 << 1),
    ("FileUploader", 1 << 2),
    ("URLShortener", 1 << 3),
    ("URLSharingService", URL_SHARING_SERVICE),
];

impl DestinationTypes {
    pub fn has(self, kind: UploaderKind) -> bool {
        self.0 & kind.flag() != 0
    }

    pub fn set(&mut self, kind: UploaderKind, on: bool) {
        if on {
            self.0 |= kind.flag();
        } else {
            self.0 &= !kind.flag();
        }
    }

    /// `Enum.ToString()` of the flags: the names, or the number when a bit has none.
    pub fn name(self) -> String {
        if self.0 == 0 {
            return "None".into();
        }
        let known = DESTINATIONS.iter().fold(0, |all, (_, flag)| all | flag);
        if self.0 & !known != 0 {
            return self.0.to_string();
        }
        let names: Vec<&str> = DESTINATIONS
            .iter()
            .filter(|(_, flag)| self.0 & flag != 0)
            .map(|(name, _)| *name)
            .collect();
        names.join(", ")
    }

    /// `Enum.Parse`, ignoring case; one name it does not know spoils the whole.
    pub fn parse(text: &str) -> Option<DestinationTypes> {
        if let Ok(number) = text.trim().parse::<u32>() {
            return Some(DestinationTypes(number));
        }
        let mut flags = 0;
        for part in text.split(',') {
            let part = part.trim();
            if part.eq_ignore_ascii_case("None") {
                continue;
            }
            flags |= DESTINATIONS
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(part))?
                .1;
        }
        Some(DestinationTypes(flags))
    }
}

/// What a request is made for (`CustomUploaderInput`).
#[derive(Clone)]
pub struct UploaderInput {
    pub file_name: String,
    /// The text, or the address to shorten; empty for an image and a file.
    pub input: String,
}

/// `CustomUploaderItem`. `Debug` names it and hides everything that may be a secret.
#[derive(Clone, PartialEq)]
pub struct CustomUploaderItem {
    pub version: String,
    pub name: String,
    pub destination_type: DestinationTypes,
    pub request_method: RequestMethod,
    pub request_url: String,
    pub parameters: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Body,
    pub arguments: Vec<(String, String)>,
    pub file_form_name: String,
    pub data: String,
    pub url: String,
    pub thumbnail_url: String,
    pub deletion_url: String,
    pub error_message: String,
    /// Members of the app's own file this version does not know, written back as they
    /// were. Never part of an exported `.sxcu`.
    pub extra: Map<String, Value>,
}

impl std::fmt::Debug for CustomUploaderItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomUploaderItem")
            .field("name", &self.display_name())
            .field("destination_type", &self.destination_type.name())
            .field("request_method", &self.request_method)
            .field("host", &self.host())
            .field("body", &self.body)
            .field("parameters", &self.parameters.len())
            .field("headers", &self.headers.len())
            .field("arguments", &self.arguments.len())
            .finish_non_exhaustive()
    }
}

impl Default for CustomUploaderItem {
    /// What a document without any member reads as.
    fn default() -> Self {
        CustomUploaderItem {
            version: String::new(),
            name: String::new(),
            destination_type: DestinationTypes::default(),
            request_method: RequestMethod::POST,
            request_url: String::new(),
            parameters: Vec::new(),
            headers: Vec::new(),
            body: Body::None,
            arguments: Vec::new(),
            file_form_name: String::new(),
            data: String::new(),
            url: String::new(),
            thumbnail_url: String::new(),
            deletion_url: String::new(),
            error_message: String::new(),
            extra: Map::new(),
        }
    }
}

/// The members, in the order ShareX declares and writes them.
const MEMBERS: [&str; 15] = [
    "Version",
    "Name",
    "DestinationType",
    "RequestMethod",
    "RequestURL",
    "Parameters",
    "Headers",
    "Body",
    "Arguments",
    "FileFormName",
    "Data",
    "URL",
    "ThumbnailURL",
    "DeletionURL",
    "ErrorMessage",
];

impl CustomUploaderItem {
    /// `Init`: a new one.
    pub fn new() -> CustomUploaderItem {
        CustomUploaderItem {
            version: SHAREX_VERSION.into(),
            body: Body::MultipartFormData,
            ..CustomUploaderItem::default()
        }
    }

    // ------------------------------------------------------------------ reading, writing

    /// Read as Newtonsoft reads it: names in any case, a missing or unreadable member at
    /// its default, unknown ones passed over (kept in `extra` when `keep_unknown`).
    pub fn from_json(value: &Json, keep_unknown: bool) -> Option<CustomUploaderItem> {
        let Json::Object(members) = value else {
            return None;
        };
        let mut item = CustomUploaderItem::default();
        for (name, value) in members {
            let Some(member) = MEMBERS.iter().find(|m| m.eq_ignore_ascii_case(name)) else {
                if keep_unknown {
                    item.extra.insert(name.clone(), value.to_value());
                }
                continue;
            };
            // `serializer.Error` handled: what cannot be read stays at its default.
            match *member {
                "Version" => set(&mut item.version, text_of(value)),
                "Name" => set(&mut item.name, text_of(value)),
                "DestinationType" => {
                    if let Some(read) = match value {
                        Json::String(text) => DestinationTypes::parse(text),
                        Json::Integer(number) => number.parse().ok().map(DestinationTypes),
                        _ => None,
                    } {
                        item.destination_type = read;
                    }
                }
                "RequestMethod" => {
                    if let Some(read) = named(value, RequestMethod::parse, RequestMethod::ALL) {
                        item.request_method = read;
                    }
                }
                "RequestURL" => set(&mut item.request_url, text_of(value)),
                "Parameters" => set(&mut item.parameters, pairs_of(value)),
                "Headers" => set(&mut item.headers, pairs_of(value)),
                "Body" => {
                    if let Some(read) = named(value, Body::parse, Body::ALL) {
                        item.body = read;
                    }
                }
                "Arguments" => set(&mut item.arguments, pairs_of(value)),
                "FileFormName" => set(&mut item.file_form_name, text_of(value)),
                "Data" => set(&mut item.data, text_of(value)),
                "URL" => set(&mut item.url, text_of(value)),
                "ThumbnailURL" => set(&mut item.thumbnail_url, text_of(value)),
                "DeletionURL" => set(&mut item.deletion_url, text_of(value)),
                _ => set(&mut item.error_message, text_of(value)),
            }
        }
        Some(item)
    }

    /// Written with ShareX's `ShouldSerialize` rules, defaults left out. `for_store` adds
    /// the members this version does not know.
    pub fn to_value(&self, for_store: bool) -> Value {
        let mut out = Map::new();
        let text = |out: &mut Map<String, Value>, name: &str, value: &str| {
            if !value.is_empty() {
                out.insert(name.to_string(), Value::String(value.to_string()));
            }
        };
        let pairs = |list: &[(String, String)]| {
            Value::Object(
                list.iter()
                    .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                    .collect(),
            )
        };
        text(&mut out, "Version", &self.version);
        // `ShouldSerializeName`: not when it only repeats the host.
        if self.name != text::get_host_name(&self.request_url) {
            text(&mut out, "Name", &self.name);
        }
        if self.destination_type.0 != 0 {
            out.insert(
                "DestinationType".into(),
                Value::String(self.destination_type.name()),
            );
        }
        // Always written.
        out.insert(
            "RequestMethod".into(),
            Value::String(self.request_method.name().to_string()),
        );
        text(&mut out, "RequestURL", &self.request_url);
        if !self.parameters.is_empty() {
            out.insert("Parameters".into(), pairs(&self.parameters));
        }
        if !self.headers.is_empty() {
            out.insert("Headers".into(), pairs(&self.headers));
        }
        if self.body != Body::None {
            out.insert("Body".into(), Value::String(self.body.name().to_string()));
        }
        if matches!(self.body, Body::MultipartFormData | Body::FormURLEncoded)
            && !self.arguments.is_empty()
        {
            out.insert("Arguments".into(), pairs(&self.arguments));
        }
        if self.body == Body::MultipartFormData {
            text(&mut out, "FileFormName", &self.file_form_name);
        }
        if matches!(self.body, Body::JSON | Body::XML) {
            text(&mut out, "Data", &self.data);
        }
        text(&mut out, "URL", &self.url);
        text(&mut out, "ThumbnailURL", &self.thumbnail_url);
        text(&mut out, "DeletionURL", &self.deletion_url);
        text(&mut out, "ErrorMessage", &self.error_message);
        if for_store {
            for (name, value) in &self.extra {
                out.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
        Value::Object(out)
    }

    /// The bytes of a `.sxcu` file.
    pub fn to_sxcu(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(&self.to_value(false)).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }

    /// `CheckBackwardCompatibility`: an old uploader is refused or brought up to date.
    /// Whether anything was changed.
    pub fn check_backward_compatibility(&mut self) -> Result<bool, String> {
        let unsupported = || {
            format!(
                "{}: {}",
                t(port::CustomUploaderUnsupported),
                self.display_name()
            )
        };
        if self.version.is_empty() {
            return Err(unsupported());
        }
        let Some(version) = text::parse_version(&self.version) else {
            return Err(unsupported());
        };
        if version <= [12, 3, 1, 0] {
            return Err(unsupported());
        }
        let mut changed = self.move_query_to_parameters();
        if version <= [13, 7, 1, 0] {
            changed = true;
            self.request_url = migrate_old_syntax(&self.request_url);
            for list in [&mut self.parameters, &mut self.headers, &mut self.arguments] {
                for (_, value) in list.iter_mut() {
                    *value = migrate_old_syntax(value);
                }
            }
            self.data = text::batch_replace(
                &self.data,
                &[("$input$", "{input}"), ("$filename$", "{filename}")],
            );
            self.url = migrate_old_syntax(&self.url);
            self.thumbnail_url = migrate_old_syntax(&self.thumbnail_url);
            self.deletion_url = migrate_old_syntax(&self.deletion_url);
            self.error_message = migrate_old_syntax(&self.error_message);
            self.version = SHAREX_VERSION.into();
        }
        Ok(changed)
    }

    /// `CheckRequestURL`: the query of the address becomes parameters (one that is
    /// already there is kept).
    fn move_query_to_parameters(&mut self) -> bool {
        let query = text::parse_query(&self.request_url);
        if query.is_empty() {
            return false;
        }
        for (name, values) in query {
            match name {
                None => {
                    for value in values {
                        add_if_new(&mut self.parameters, value, String::new());
                    }
                }
                Some(name) => add_if_new(&mut self.parameters, name, values.join(",")),
            }
        }
        self.request_url = text::remove_query(&self.request_url).to_string();
        true
    }

    // ------------------------------------------------------------------ names

    /// `ToString`: the name, else the host (without `www.` and its port), else "Name". A
    /// part of the address behind the host is never in it: it may be a secret. Cleaned, one
    /// line that ends after [`SHOWN_NAME`], and never the account's own name (the history
    /// and the notices tell them apart by it).
    pub fn display_name(&self) -> String {
        let name = shorten_name(clean_name(&self.name));
        let host = self.host();
        let name = match (name.is_empty(), host.is_empty()) {
            (false, _) => name,
            (true, true) => return t(port::CustomUploaderUnnamed).to_string(),
            (true, false) => text::get_host_name(&format!("https://{host}")),
        };
        if !is_reserved(&name) {
            return name;
        }
        if host.is_empty() || is_reserved(&host) {
            format!("{name} (.sxcu)")
        } else {
            format!("{name} ({host})")
        }
    }

    /// The host the request goes to ([`address::look`]); empty when the address does not say
    /// (or a function makes it up).
    pub fn host(&self) -> String {
        address::look(self).host
    }

    /// `GetFileName`, as a name any system can take.
    pub fn sxcu_file_name(&self) -> String {
        format!(
            "{}.sxcu",
            crate::names::file_helpers::sanitize_file_name(&self.display_name())
        )
    }

    // ------------------------------------------------------------------ the request

    /// `GetRequestURL`, parameters included.
    pub fn build_request_url(&self, evaluator: &mut Evaluator<'_>) -> Result<String, EvalError> {
        if self.request_url.is_empty() {
            return Err(EvalError::Message(
                t(port::CustomUploaderRequestUrlMissing).to_string(),
            ));
        }
        evaluator.url_encode = true;
        evaluator.use_name_parser = false;
        let url = evaluator.parse(&self.request_url)?;
        let url = crate::names::url_helpers::fix_prefix(&url);
        let parameters = self.build_pairs(&self.parameters, evaluator)?;
        Ok(text::add_query(&url, &parameters))
    }

    /// `GetParameters`, `GetArguments`, `GetHeaders`: each value evaluated, with the name
    /// parser.
    pub fn build_pairs(
        &self,
        list: &[(String, String)],
        evaluator: &mut Evaluator<'_>,
    ) -> Result<Vec<(String, String)>, EvalError> {
        evaluator.url_encode = false;
        evaluator.use_name_parser = true;
        list.iter()
            .map(|(name, value)| Ok((name.clone(), evaluator.parse(value)?)))
            .collect()
    }

    /// `GetData`.
    pub fn build_data(&self, input: &UploaderInput) -> Result<String, EvalError> {
        let data = parse_names(&self.data)?;
        Ok(text::batch_replace(
            &data,
            &[
                ("{input}", &self.encode_body_data(&input.input)),
                ("{filename}", &self.encode_body_data(&input.file_name)),
            ],
        ))
    }

    /// `EncodeBodyData`.
    fn encode_body_data(&self, text: &str) -> String {
        match self.body {
            Body::JSON => text::json_encode(text),
            Body::XML => text::xml_encode(text),
            _ => text.to_string(),
        }
    }

    /// How long `text` is once it is encoded for the body, without encoding it.
    pub fn encoded_length(&self, text: &str) -> usize {
        match self.body {
            Body::JSON => text
                .chars()
                .map(|c| match c {
                    '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
                    c if u32::from(c) < 0x20 || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}') => {
                        6
                    }
                    c => c.len_utf8(),
                })
                .sum(),
            Body::XML => text
                .chars()
                .map(|c| match c {
                    '<' | '>' => 4,
                    '"' | '\'' => 6,
                    '&' => 5,
                    c => c.len_utf8(),
                })
                .sum(),
            _ => text.len(),
        }
    }

    /// `GetFileFormName`.
    pub fn required_file_form_name(&self) -> Result<&str, EvalError> {
        if self.file_form_name.is_empty() {
            return Err(EvalError::Message(
                t(port::CustomUploaderFormNameMissing).to_string(),
            ));
        }
        Ok(&self.file_form_name)
    }

    /// `CustomUploader_Unsupported_request_format`.
    pub fn unsupported_body(&self) -> String {
        format(
            t(port::CustomUploaderUnsupportedFormat),
            &[Arg::from(self.body.name())],
        )
    }

    /// Every field with the syntax, with the name it is shown under.
    pub fn fields(&self) -> Vec<(&'static str, &str)> {
        let mut out = vec![("RequestURL", self.request_url.as_str())];
        for (name, list) in [
            ("Parameters", &self.parameters),
            ("Headers", &self.headers),
            ("Arguments", &self.arguments),
        ] {
            out.extend(list.iter().map(|(_, value)| (name, value.as_str())));
        }
        out.extend([
            ("URL", self.url.as_str()),
            ("ThumbnailURL", self.thumbnail_url.as_str()),
            ("DeletionURL", self.deletion_url.as_str()),
            ("ErrorMessage", self.error_message.as_str()),
        ]);
        out
    }

    /// Whether a field of the request mentions `{input}`, so the text has to be in memory.
    pub fn request_uses_input(&self) -> bool {
        let mentions = |text: &str| {
            let text = text.to_ascii_lowercase();
            // `{{base64:...}}` and the like may make a name up: anything that could is
            // taken for one that does.
            text.contains("{input") || text.contains("{{") || text.contains("\\i")
        };
        mentions(&self.request_url)
            || self
                .parameters
                .iter()
                .chain(&self.headers)
                .chain(&self.arguments)
                .any(|(_, value)| mentions(value))
    }
}

fn set<T>(slot: &mut T, read: Option<T>) {
    if let Some(read) = read {
        *slot = read;
    }
}

/// A member of type string: numbers and booleans read as their text, null as nothing.
fn text_of(value: &Json) -> Option<String> {
    match value {
        Json::Null => Some(String::new()),
        Json::String(text) | Json::Date(text, _) => Some(text.clone()),
        Json::Integer(number) => Some(number.clone()),
        Json::Float(_) | Json::Decimal(_) => value.to_text().ok().flatten(),
        Json::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// A `Dictionary<string, string>`.
fn pairs_of(value: &Json) -> Option<Vec<(String, String)>> {
    match value {
        Json::Null => Some(Vec::new()),
        Json::Object(members) => Some(
            members
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), text_of(value)?)))
                .collect(),
        ),
        _ => None,
    }
}

/// An enum by name (any case) or number.
fn named<T: Copy>(value: &Json, parse: fn(&str) -> Option<T>, all: &[T]) -> Option<T> {
    match value {
        Json::String(text) => parse(text).or_else(|| {
            text.trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| all.get(i).copied())
        }),
        Json::Integer(number) => number
            .parse::<usize>()
            .ok()
            .and_then(|i| all.get(i).copied()),
        _ => None,
    }
}

fn add_if_new(list: &mut Vec<(String, String)>, name: String, value: String) {
    if !list.iter().any(|(known, _)| *known == name) {
        list.push((name, value));
    }
}

/// `MigrateOldSyntax`: `$...$` becomes `{...}` and braces are escaped. Not upstream, which
/// leaves both out: a backslash and the character after it stay, as they mean the same in
/// the new syntax. A regular expression (`\\d+`) could not find anything without them.
pub fn migrate_old_syntax(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut start = true;
    let mut chars = input.chars();
    while let Some(c) = chars.next() {
        match c {
            '$' => {
                out.push(if start { '{' } else { '}' });
                start = !start;
            }
            '\\' => {
                out.push(c);
                out.extend(chars.next());
            }
            '{' | '}' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// The characters of a name that are shown.
pub const SHOWN_NAME: usize = 80;

/// A name as it is shown: cut after [`SHOWN_NAME`] characters, with an ellipsis.
fn shorten_name(name: String) -> String {
    if name.chars().count() <= SHOWN_NAME {
        return name;
    }
    let mut out: String = name.chars().take(SHOWN_NAME).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// The longest name that is kept.
const MAX_NAME_CHARS: usize = 100;

/// A name without what does not belong in one line of a window: control characters, marks
/// that turn the direction of writing, characters without a width.
pub fn clean_name(name: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(
                c,
                '\u{ad}'
                    | '\u{61c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{fe00}'..='\u{fe0f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
                    | '\u{e0000}'..='\u{e007f}'
            )
    };
    // A line break separates words.
    let spaced: String = name
        .chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !hidden(*c))
        .collect();
    let words: Vec<&str> = spaced.split_whitespace().collect();
    let mut out: String = words.join(" ").chars().take(MAX_NAME_CHARS).collect();
    out.truncate(out.trim_end().len());
    out
}

/// The account's own name, however it is written.
fn is_reserved(name: &str) -> bool {
    let plain: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    plain == crate::APP_NAME.to_lowercase()
}

/// A list of names and values as an editor may leave it: names trimmed, those without one
/// dropped, the last of several alike kept in the place of the first (a dictionary).
pub fn tidy_pairs(list: &[(String, String)]) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, value) in list {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if seen.insert(name.to_string()) {
            out.push((name.to_string(), value.clone()));
        } else if let Some(slot) = out.iter_mut().find(|(known, _)| known == name) {
            slot.1 = value.clone();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::json;
    use super::super::syntax::NoPrompter;
    use super::*;

    fn read(text: &str) -> CustomUploaderItem {
        CustomUploaderItem::from_json(&json::parse(text).unwrap(), false).unwrap()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    const FULL: &str = r#"{
  "Version": "14.1.0",
  "Name": "Example host",
  "DestinationType": "ImageUploader, TextUploader, FileUploader",
  "RequestMethod": "PUT",
  "RequestURL": "https://example.com/upload",
  "Parameters": {
    "a": "1",
    "b": "{filename}"
  },
  "Headers": {
    "Authorization": "Bearer {base64:x}"
  },
  "Body": "MultipartFormData",
  "Arguments": {
    "key": "value"
  },
  "FileFormName": "file",
  "URL": "{json:url}",
  "ThumbnailURL": "{json:thumb}",
  "DeletionURL": "{json:del}",
  "ErrorMessage": "{json:error}"
}
"#;

    #[test]
    fn a_sxcu_reads_and_writes_as_sharex_does() {
        let item = read(FULL);
        assert_eq!(item.version, "14.1.0");
        assert_eq!(item.destination_type, DestinationTypes(7));
        assert_eq!(item.request_method, RequestMethod::PUT);
        assert_eq!(item.parameters, pairs(&[("a", "1"), ("b", "{filename}")]));
        assert_eq!(item.body, Body::MultipartFormData);
        assert_eq!(item.file_form_name, "file");
        assert_eq!(String::from_utf8(item.to_sxcu()).unwrap(), FULL);
    }

    #[test]
    fn defaults_are_left_out_and_the_method_never_is() {
        let item = CustomUploaderItem::default();
        assert_eq!(
            item.to_value(false),
            serde_json::json!({"RequestMethod": "POST"})
        );
        let item = CustomUploaderItem::new();
        assert_eq!(
            item.to_value(false),
            serde_json::json!({"Version": SHAREX_VERSION, "RequestMethod": "POST", "Body": "MultipartFormData"})
        );
    }

    /// `ShouldSerialize*`: what the body does not use is not written.
    #[test]
    fn should_serialize_rules() {
        let mut item = read(FULL);
        item.data = "{}".into();
        let keys = |item: &CustomUploaderItem| -> Vec<String> {
            item.to_value(false)
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect()
        };
        let has = |item: &CustomUploaderItem, key: &str| keys(item).iter().any(|k| k == key);
        assert!(has(&item, "Arguments") && has(&item, "FileFormName") && !has(&item, "Data"));
        item.body = Body::FormURLEncoded;
        assert!(has(&item, "Arguments") && !has(&item, "FileFormName") && !has(&item, "Data"));
        for body in [Body::JSON, Body::XML] {
            item.body = body;
            assert!(!has(&item, "Arguments") && !has(&item, "FileFormName") && has(&item, "Data"));
        }
        for body in [Body::None, Body::Binary] {
            item.body = body;
            assert!(!has(&item, "Arguments") && !has(&item, "FileFormName") && !has(&item, "Data"));
        }
        item.headers.clear();
        item.parameters.clear();
        assert!(!has(&item, "Headers") && !has(&item, "Parameters"));
        // A name that only repeats the host.
        item.name = "example.com".into();
        assert!(!has(&item, "Name"));
        item.request_url = "example.com/upload".into();
        assert!(
            has(&item, "Name"),
            "not an address with a host to GetHostName"
        );
    }

    #[test]
    fn reading_is_as_tolerant_as_newtonsoft() {
        let item = read(
            r#"// my uploader
            { "version": "15.0.0", 'NAME': "x", requesturl: "https://h/u", "Unknown": {"a": [1]},
              "destinationtype": "imageuploader, FILEUPLOADER", "requestmethod": 2, "body": "json",
              "HEADERS": {"a": 1, "b": true, "c": null, "d": {"x": 1}, "e": 1.5},
              "Arguments": "not a dictionary", "Data": null, "FileFormName": 5, }"#,
        );
        assert_eq!(item.version, "15.0.0");
        assert_eq!(item.name, "x");
        assert_eq!(item.request_url, "https://h/u");
        assert_eq!(item.destination_type, DestinationTypes(5));
        assert_eq!(item.request_method, RequestMethod::PUT);
        assert_eq!(item.body, Body::JSON);
        assert_eq!(
            item.headers,
            pairs(&[("a", "1"), ("b", "true"), ("c", ""), ("e", "1.5")])
        );
        assert!(item.arguments.is_empty());
        assert_eq!(item.data, "");
        assert_eq!(item.file_form_name, "5");
        assert!(item.extra.is_empty());
        // An enum that cannot be read is at its default.
        let item = read(
            r#"{"DestinationType":"ImageUploader, Nope","RequestMethod":"HEAD","Body":"Nope"}"#,
        );
        assert_eq!(item.destination_type, DestinationTypes(0));
        assert_eq!(item.request_method, RequestMethod::POST);
        assert_eq!(item.body, Body::None);
        assert!(CustomUploaderItem::from_json(&json::parse("[]").unwrap(), false).is_none());
    }

    /// `ReadAsString`: an unquoted version or amount is sent as it was written.
    #[test]
    fn a_decimal_number_keeps_its_spelling() {
        let mut item = read(
            r#"{"Version":14.0,"RequestURL":"https://h/u",
                "Parameters":{"v":2.0,"w":1.50,"x":1e+20,"y":-0.0}}"#,
        );
        assert_eq!(item.version, "14.0");
        assert_eq!(
            item.parameters,
            pairs(&[("v", "2.0"), ("w", "1.50"), ("x", "1e+20"), ("y", "-0.0")])
        );
        assert!(item.check_backward_compatibility().is_ok());
    }

    #[test]
    fn destination_types_as_sharex_writes_them() {
        assert_eq!(DestinationTypes(0).name(), "None");
        assert_eq!(
            DestinationTypes(31).name(),
            "ImageUploader, TextUploader, FileUploader, URLShortener, URLSharingService"
        );
        assert_eq!(DestinationTypes(32).name(), "32");
        for text in ["URLShortener", "urlshortener", "8", " URLShortener "] {
            assert_eq!(
                DestinationTypes::parse(text),
                Some(DestinationTypes(8)),
                "{text}"
            );
        }
        assert_eq!(DestinationTypes::parse("None"), Some(DestinationTypes(0)));
        assert_eq!(DestinationTypes::parse("x"), None);
        let mut types = DestinationTypes::parse("URLSharingService").unwrap();
        types.set(UploaderKind::Image, true);
        assert!(types.has(UploaderKind::Image) && !types.has(UploaderKind::Text));
        assert_eq!(types.name(), "ImageUploader, URLSharingService", "kept");
    }

    #[test]
    fn old_versions_are_refused_with_the_original_text() {
        for version in ["", "12.3.1", "11.0.0", "1.2.3.4", "not a version", "13"] {
            let mut item = read(FULL);
            item.version = version.into();
            let error = item.check_backward_compatibility().unwrap_err();
            assert!(error.contains("Example host"), "{version}: {error}");
        }
        for version in ["12.3.2", "13.7.1", "13.7.2", "99.0"] {
            let mut item = read(FULL);
            item.version = version.into();
            assert!(item.check_backward_compatibility().is_ok(), "{version}");
        }
    }

    #[test]
    fn the_old_syntax_is_migrated_up_to_13_7_1() {
        let old = r#"{"Version":"13.7.1","RequestURL":"https://h/$select:a|b$?x=$input$",
            "Headers":{"a":"$filename$ {x}"},"Arguments":{"k":"$prompt:T$"},
            "Parameters":{"p":"\\$$input$"},
            "Data":"{\"a\":\"$INPUT$\",\"b\":\"$filename$ $other$\"}",
            "URL":"https://h/$json:id$","ThumbnailURL":"$json:t$","DeletionURL":"$json:d$",
            "ErrorMessage":"$json:e$"}"#;
        let mut item = read(old);
        assert_eq!(item.check_backward_compatibility(), Ok(true));
        assert_eq!(item.version, SHAREX_VERSION);
        assert_eq!(item.request_url, "https://h/{select:a|b}");
        assert_eq!(
            item.parameters,
            // The escaped `$` stays one (the original leaves it out).
            pairs(&[("p", r"\${input}"), ("x", "{input}")])
        );
        assert_eq!(item.headers, pairs(&[("a", r"{filename} \{x\}")]));
        assert_eq!(item.arguments, pairs(&[("k", "{prompt:T}")]));
        assert_eq!(item.data, r#"{"a":"{input}","b":"{filename} $other$"}"#);
        assert_eq!(item.url, "https://h/{json:id}");
        assert_eq!(item.thumbnail_url, "{json:t}");
        assert_eq!(item.deletion_url, "{json:d}");
        assert_eq!(item.error_message, "{json:e}");
        // A newer one is left alone.
        let mut item = read(&old.replace("13.7.1", "13.7.2"));
        item.check_backward_compatibility().unwrap();
        assert_eq!(item.url, "https://h/$json:id$");
        assert_eq!(item.version, "13.7.2");
    }

    /// The backslash means the same in both syntaxes: the next character as it is. A
    /// regular expression of an old file lost it together with that character.
    #[test]
    fn a_regular_expression_of_the_old_syntax_still_finds() {
        use crate::custom_uploader::syntax::{Evaluator, NoPrompter};

        let mut item = read(
            r#"{"Version":"13.7.1","RequestURL":"https://h/u",
                "URL":"https://h/$regex:id=(\\\\d+)\\\\.|1$","ErrorMessage":"5 \\$"}"#,
        );
        assert_eq!(item.check_backward_compatibility(), Ok(true));
        let response = crate::tasks::info::ResponseInfo {
            body: "id=42.".into(),
            ..Default::default()
        };
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new("a.png", &mut prompter);
        evaluator.response = Some(&response);
        assert_eq!(evaluator.parse(&item.url).unwrap(), "https://h/42");
        assert_eq!(evaluator.parse(&item.error_message).unwrap(), "5 $");
    }

    #[test]
    fn the_query_of_the_address_becomes_parameters() {
        let mut item = read(
            r#"{"Version":"15.0.0","RequestURL":"https://h/u?a=1+2&flag&b=%C5%BC&a=3&c=",
                "Parameters":{"b":"kept"}}"#,
        );
        assert_eq!(item.check_backward_compatibility(), Ok(true));
        assert_eq!(item.request_url, "https://h/u");
        assert_eq!(
            item.parameters,
            pairs(&[("b", "kept"), ("a", "1 2,3"), ("flag", ""), ("c", "")])
        );
        assert_eq!(item.check_backward_compatibility(), Ok(false));
        // An empty query stays where it is.
        let mut item = read(r#"{"Version":"15.0.0","RequestURL":"https://h/u?"}"#);
        assert_eq!(item.check_backward_compatibility(), Ok(false));
        assert_eq!(item.request_url, "https://h/u?");
    }

    #[test]
    fn names_and_hosts_never_show_the_rest_of_the_address() {
        let host = |url: &str| {
            CustomUploaderItem {
                request_url: url.into(),
                ..CustomUploaderItem::default()
            }
            .host()
        };
        assert_eq!(
            host("https://www.example.com/a?key=secret"),
            "www.example.com"
        );
        assert_eq!(host("https://example.com:8443/a"), "example.com:8443");
        assert_eq!(host("example.com/a/secret"), "example.com");
        assert_eq!(host("https://user:secret@example.com/"), "example.com");
        assert_eq!(host("https://{random:a|b}/x"), "");
        assert_eq!(host("{select:https://a/|https://b/}x"), "");
        assert_eq!(host(""), "");
        let mut item = CustomUploaderItem {
            request_url: "example.com/secret".into(),
            ..CustomUploaderItem::default()
        };
        assert_eq!(item.display_name(), "example.com");
        assert_eq!(item.sxcu_file_name(), "example.com.sxcu");
        item.name = "a/b: c".into();
        assert_eq!(item.display_name(), "a/b: c");
        assert!(!item.sxcu_file_name().contains('/'));
    }

    /// A name is one line of plain text, and never the account's own.
    #[test]
    fn names_are_cleaned_and_modlight_is_reserved() {
        assert_eq!(clean_name(" a\n\tb\0 \u{202e}c\u{200b}d\u{7} "), "a b cd");
        assert_eq!(clean_name("Zażółć gęślą 😀"), "Zażółć gęślą 😀");
        assert_eq!(clean_name(&"x".repeat(500_000)).len(), 100);
        assert_eq!(clean_name("\u{202e}\0"), "");
        let named = |name: &str, url: &str| {
            CustomUploaderItem {
                name: name.into(),
                request_url: url.into(),
                ..CustomUploaderItem::default()
            }
            .display_name()
        };
        for name in [
            "Modlight",
            " modlight ",
            "MOD\u{200b}LIGHT",
            "Mod light",
            "\u{202e}Modlight",
            "Modlight.",
        ] {
            let shown = named(name, "https://h.example/up");
            assert!(shown.ends_with("(h.example)"), "{shown}");
            assert_ne!(named(name, ""), "Modlight");
        }
        assert_eq!(named("", "https://modlight/up"), "modlight (.sxcu)");
        assert_eq!(
            named("My Modlight server", "https://h/"),
            "My Modlight server"
        );
        assert_eq!(named("", "https://www.h.example:8443/"), "h.example");
        let file = CustomUploaderItem {
            name: "a\u{202e}\nb".into(),
            ..CustomUploaderItem::default()
        }
        .sxcu_file_name();
        assert_eq!(file, "a b.sxcu");
    }

    #[test]
    fn debug_hides_what_may_be_a_secret() {
        let mut item = read(FULL);
        item.request_url = "https://example.com/hook/secret-path?k=secret-query".into();
        item.headers = pairs(&[("X", "secret-header")]);
        item.arguments = pairs(&[("X", "secret-argument")]);
        item.data = "secret-data".into();
        let text = format!("{item:?}");
        assert!(text.contains("Example host") && text.contains("example.com"));
        assert!(!text.contains("secret"), "{text}");
    }

    fn evaluate<T>(
        item: &CustomUploaderItem,
        file_name: &str,
        input: &str,
        build: impl FnOnce(&CustomUploaderItem, &UploaderInput, &mut Evaluator<'_>) -> T,
    ) -> T {
        let input = UploaderInput {
            file_name: file_name.into(),
            input: input.into(),
        };
        let mut prompter = NoPrompter;
        let mut evaluator = Evaluator::new(&input.file_name, &mut prompter);
        evaluator.input = Some(&input.input);
        build(item, &input, &mut evaluator)
    }

    /// `GetRequestURL`: encoded values, no name parser; parameters the other way round.
    #[test]
    fn the_request_address() {
        let mut item = CustomUploaderItem::new();
        item.request_url = "example.com/%y/{filename}?u={input}".into();
        item.parameters = pairs(&[
            ("n", "{filename}"),
            ("y", "%y"),
            ("i", "{input}"),
            ("e", ""),
        ]);
        let year = chrono::Local::now().format("%Y").to_string();
        let url = evaluate(&item, "a b.png", "x&y", |item, _, e| {
            item.build_request_url(e)
        });
        assert_eq!(
            url.unwrap(),
            format!("https://example.com/%y/a%20b.png?u=x%26y&n=a+b.png&y={year}&i=x%26y&e")
        );
        item.request_url = "http://h/x".into();
        item.parameters.clear();
        let url = evaluate(&item, "a", "", |item, _, e| item.build_request_url(e));
        assert_eq!(url.unwrap(), "http://h/x");
        item.request_url.clear();
        let error = evaluate(&item, "a", "", |item, _, e| item.build_request_url(e)).unwrap_err();
        assert_eq!(error.to_string(), t(port::CustomUploaderRequestUrlMissing));
    }

    /// `GetData`: `%` codes, then `{input}` and `{filename}` in any case, encoded for the
    /// body; nothing else of the syntax.
    #[test]
    fn the_data_of_a_json_and_an_xml_body() {
        let mut item = CustomUploaderItem::new();
        item.body = Body::JSON;
        item.data = r#"{"t":"{INPUT}","n":"{filename}","o":"{json:x}","y":"%y"}"#.into();
        let year = chrono::Local::now().format("%Y").to_string();
        let data = evaluate(
            &item,
            "a\"b",
            "line\n\"two\" {filename} %y",
            |item, input, _| item.build_data(input),
        );
        assert_eq!(
            data.unwrap(),
            format!(
                r#"{{"t":"line\n\"two\" {{filename}} %y","n":"a\"b","o":"{{json:x}}","y":"{year}"}}"#
            )
        );
        item.body = Body::XML;
        item.data = "<t>{input}</t>".into();
        let data = evaluate(&item, "a", "<&>", |item, input, _| item.build_data(input));
        assert_eq!(data.unwrap(), "<t>&lt;&amp;&gt;</t>");
        item.data = "%rf{/etc/hosts}".into();
        let data = evaluate(&item, "a", "", |item, input, _| item.build_data(input));
        assert_eq!(data.unwrap(), "");
    }

    #[test]
    fn the_form_name_is_required_for_a_file() {
        let mut item = CustomUploaderItem::new();
        let error = item.required_file_form_name().unwrap_err();
        assert_eq!(error.to_string(), t(port::CustomUploaderFormNameMissing));
        item.file_form_name = "file".into();
        assert_eq!(item.required_file_form_name().unwrap(), "file");
    }

    #[test]
    fn which_bodies_carry_which_kind() {
        for body in Body::ALL {
            let file = matches!(body, Body::MultipartFormData | Body::Binary);
            assert_eq!(UploaderKind::Image.takes(*body), file);
            assert_eq!(UploaderKind::File.takes(*body), file);
            assert!(UploaderKind::Text.takes(*body));
            assert_eq!(
                UploaderKind::UrlShortener.takes(*body),
                *body != Body::Binary
            );
        }
    }

    #[test]
    fn the_editors_lists_are_dictionaries() {
        assert_eq!(
            tidy_pairs(&pairs(&[
                (" a ", "1"),
                ("", "x"),
                ("b", "2"),
                ("a", "3"),
                ("A", "4")
            ])),
            pairs(&[("a", "3"), ("b", "2"), ("A", "4")])
        );
    }

    #[test]
    fn unknown_members_are_kept_for_the_store_only() {
        let value = json::parse(r#"{"Name":"x","Future":{"a":1}}"#).unwrap();
        let item = CustomUploaderItem::from_json(&value, true).unwrap();
        assert_eq!(item.to_value(true)["Future"], serde_json::json!({"a":1}));
        assert!(item.to_value(false).get("Future").is_none());
    }

    #[test]
    fn whether_the_text_is_needed_in_memory() {
        let mut item = CustomUploaderItem::new();
        item.request_url = "https://h/u".into();
        assert!(!item.request_uses_input());
        for url in [
            "https://h/{input}",
            "https://h/{INPUT}",
            "https://h/{{base64:x}}",
        ] {
            item.request_url = url.into();
            assert!(item.request_uses_input(), "{url}");
        }
        item.request_url = "https://h/u".into();
        item.arguments = pairs(&[("a", "{input}")]);
        assert!(item.request_uses_input());
    }
}

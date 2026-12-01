//! Importing `.sxcu` files: what is in one, what it would do, and what is wrong with it,
//! for the question the app asks before it keeps it.
//!
//! A file may hold one uploader, a list of them, or a whole configuration with a
//! `CustomUploadersList` (ShareX's `UploadersConfig.json`, this app's own file); nothing
//! else of such a configuration is read.

use super::address;
use super::item::{Body, CustomUploaderItem, URL_SHARING_SERVICE, UploaderKind, clean_name};
use super::json::{self, Json};
use super::json_path;
use super::limits::{MAX_IMPORT_BYTES, MAX_PAIRS, MAX_UPLOADERS};
use super::pattern;
use super::redact;
use super::syntax;
use super::xml_path;
use crate::l10n::{Arg, format, port, t};

/// One uploader found in a file, brought up to date and looked over.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportPreview {
    pub item: CustomUploaderItem,
    /// What it is called (`display_name`).
    pub name: String,
    /// Where its requests go (with the port, when it is not the scheme's own); empty when its
    /// address does not say.
    pub host: String,
    /// Whether they go over https; `None` when the address does not say.
    pub https: Option<bool>,
    /// The whole address requests go to, as it is evaluated: secrets masked, a function's
    /// result as `{...}`. Empty when it is not known.
    pub address: String,
    pub warnings: Vec<Warning>,
}

impl ImportPreview {
    /// Something in it cannot work here.
    pub fn has_problems(&self) -> bool {
        self.warnings.iter().any(Warning::is_problem)
    }
}

/// Something the person should know before keeping an uploader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Warning {
    /// Requests go over http: anybody on the way reads them, secrets included.
    NotHttps,
    /// It sends these headers.
    SendsHeaders(Vec<String>),
    /// These parameters or form fields look like secrets.
    SendsSecrets(Vec<String>),
    /// It asks for something each time (`{inputbox}`, `{select}`).
    AsksEachTime,
    /// It sends the computer's or the user's name (`%cn`, `%un`, `%uln`).
    SendsComputerName,
    /// Its address is made up by a function, so the host is not known.
    UnknownHost,
    /// It names no destination type.
    NoDestination,
    /// Written for an older ShareX; brought up to date.
    Migrated,
    /// It is for an URL sharing service, which this app does not use.
    SharingService,
    // What cannot work:
    /// It has no request address, or one that is not a web address.
    BadAddress,
    /// Its body cannot carry what it says it is for.
    BodyCannotCarry(UploaderKind),
    /// Its body needs a file form name.
    NoFormName,
    /// A field has something that is not supported: the field, and why.
    BadField { field: &'static str, reason: String },
}

impl Warning {
    /// Whether this keeps the uploader from working.
    pub fn is_problem(&self) -> bool {
        matches!(
            self,
            Warning::BadAddress
                | Warning::BodyCannotCarry(_)
                | Warning::NoFormName
                | Warning::BadField { .. }
        )
    }

    /// The sentence to show.
    pub fn text(&self) -> String {
        match self {
            Warning::NotHttps => t(port::CustomUploaderWarnHttp).to_string(),
            Warning::SendsHeaders(names) => format(
                t(port::CustomUploaderWarnHeaders),
                &[Arg::from(names.join(", "))],
            ),
            Warning::SendsSecrets(names) => format(
                t(port::CustomUploaderWarnSecrets),
                &[Arg::from(names.join(", "))],
            ),
            Warning::AsksEachTime => t(port::CustomUploaderWarnAsks).to_string(),
            Warning::SendsComputerName => t(port::CustomUploaderWarnComputerName).to_string(),
            Warning::UnknownHost => t(port::CustomUploaderWarnUnknownHost).to_string(),
            Warning::NoDestination => t(port::CustomUploaderWarnNoDestination).to_string(),
            Warning::Migrated => t(port::CustomUploaderWarnMigrated).to_string(),
            Warning::SharingService => t(port::CustomUploaderWarnSharing).to_string(),
            Warning::BadAddress => t(port::CustomUploaderInvalidAddress).to_string(),
            Warning::BodyCannotCarry(kind) => {
                let kind = t(kind.label()).to_lowercase();
                format(t(port::CustomUploaderWarnBody), &[Arg::from(kind)])
            }
            Warning::NoFormName => t(port::CustomUploaderFormNameMissing).to_string(),
            Warning::BadField { field, reason } => format(
                t(port::CustomUploaderWarnField),
                &[Arg::from(field_label(field)), Arg::from(reason.as_str())],
            ),
        }
    }
}

impl UploaderKind {
    /// What it is called ("Image uploader").
    pub fn name(self) -> &'static str {
        use crate::l10n::helpers as h;
        t(match self {
            UploaderKind::Image => h::CustomUploaderDestinationType_ImageUploader,
            UploaderKind::Text => h::CustomUploaderDestinationType_TextUploader,
            UploaderKind::File => h::CustomUploaderDestinationType_FileUploader,
            UploaderKind::UrlShortener => h::CustomUploaderDestinationType_URLShortener,
        })
    }
}

impl UploaderKind {
    /// What goes to one ("Images"), as the settings page names the kinds.
    pub fn label(self) -> crate::l10n::Key {
        match self {
            UploaderKind::Image => port::CustomUploaderPageUseImages,
            UploaderKind::Text => port::CustomUploaderPageUseText,
            UploaderKind::File => port::CustomUploaderPageUseFiles,
            UploaderKind::UrlShortener => port::CustomUploaderPageUseLinks,
        }
    }
}

/// What the settings page calls a field.
fn field_label(field: &str) -> &str {
    match field {
        "RequestURL" => t(port::CustomUploaderPageUrl),
        "Parameters" => t(port::CustomUploaderPageParameters),
        "Headers" => t(port::CustomUploaderPageHeaders),
        "Arguments" => t(port::CustomUploaderPageArguments),
        "Data" => t(port::CustomUploaderPageData),
        "URL" => t(port::CustomUploaderPageUrlField),
        "ThumbnailURL" => t(port::CustomUploaderPageThumbnailField),
        "DeletionURL" => t(port::CustomUploaderPageDeletionField),
        "ErrorMessage" => t(port::CustomUploaderPageErrorField),
        other => other,
    }
}

/// What a file held.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Import {
    pub uploaders: Vec<ImportPreview>,
    /// The ones that cannot be kept, each with the sentence that says why.
    pub refused: Vec<String>,
}

/// The bytes of a `.sxcu` file that was picked or dropped: of a file, as many as [`read`]
/// takes (and one more, so that it says so).
pub fn read_file(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    super::store::open_file(path)?
        .take(MAX_IMPORT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Read a `.sxcu` file or a pasted text. The error says why there is nothing in it.
pub fn read(bytes: &[u8]) -> Result<Import, String> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(t(port::CustomUploaderImportTooLarge).to_string());
    }
    read_text(&crate::names::helpers::decode_text(bytes))
}

/// The same from text (the clipboard).
pub fn read_text(text: &str) -> Result<Import, String> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(t(port::CustomUploaderImportTooLarge).to_string());
    }
    let value = json::parse_first(text).map_err(|error| {
        // Where it went wrong, for a text that was meant as one. A page, a token or a file
        // name is simply something else.
        let meant = text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with(['{', '[']);
        let not = t(port::CustomUploaderImportNotJson).to_string();
        if meant {
            format!("{not} {}", error.message)
        } else {
            not
        }
    })?;
    let nothing = || t(port::CustomUploaderImportNothing).to_string();
    let items: Vec<&Json> = match &value {
        Json::Array(items) => items.iter().collect(),
        Json::Object(_) => match value.property("CustomUploadersList") {
            Some(Json::Array(items)) => items.iter().collect(),
            Some(_) => return Err(nothing()),
            None => vec![&value],
        },
        _ => return Err(nothing()),
    };
    let mut import = Import::default();
    for value in items.into_iter().take(MAX_UPLOADERS) {
        if !is_uploader(value) {
            continue;
        }
        let Some(mut item) = CustomUploaderItem::from_json(value, false) else {
            continue;
        };
        if [&item.parameters, &item.headers, &item.arguments]
            .iter()
            .any(|list| list.len() > MAX_PAIRS)
        {
            import.refused.push(format!(
                "{}: {}",
                item.display_name(),
                format(
                    t(port::CustomUploaderTooManyFields),
                    &[Arg::from(MAX_PAIRS as i64)]
                )
            ));
            continue;
        }
        item.name = clean_name(&item.name);
        let version = item.version.clone();
        match item.check_backward_compatibility() {
            Ok(_) => {
                let migrated = item.version != version;
                import.uploaders.push(preview(item, migrated));
            }
            Err(reason) => import
                .refused
                .push(format!("{reason}. {}", t(port::CustomUploaderImportOld))),
        }
    }
    if import.uploaders.is_empty() && import.refused.is_empty() {
        return Err(nothing());
    }
    Ok(import)
}

/// Whether an object is meant to be an uploader: something of it has to be there, or any
/// JSON would do.
fn is_uploader(value: &Json) -> bool {
    matches!(value, Json::Object(_))
        && ["RequestURL", "Version", "DestinationType"]
            .iter()
            .any(|name| value.property(name).is_some())
        && ["RequestURL", "Name", "Body", "URL"]
            .iter()
            .any(|name| value.property(name).is_some())
}

/// Look an uploader over (an imported one, or the one in the editor).
pub fn preview(item: CustomUploaderItem, migrated: bool) -> ImportPreview {
    let mut warnings = check(&item);
    if migrated {
        warnings.push(Warning::Migrated);
    }
    let look = address::look(&item);
    ImportPreview {
        name: item.display_name(),
        host: look.host,
        https: look.https,
        address: look.shown,
        warnings,
        item,
    }
}

/// Everything worth saying about an uploader: what it sends first, then what cannot work.
pub fn check(item: &CustomUploaderItem) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let look = address::look(item);
    if look.https == Some(false) {
        warnings.push(Warning::NotHttps);
    }
    let headers: Vec<String> = item
        .headers
        .iter()
        .map(|(name, _)| name.clone())
        .filter(|name| !name.is_empty())
        .collect();
    if !headers.is_empty() {
        warnings.push(Warning::SendsHeaders(headers));
    }
    let secrets: Vec<String> = item
        .parameters
        .iter()
        .chain(&item.arguments)
        .filter(|(name, value)| redact::is_secret_pair(name, value))
        .map(|(name, _)| name.clone())
        .collect();
    if !secrets.is_empty() {
        warnings.push(Warning::SendsSecrets(secrets));
    }
    let mut asks = false;
    let mut broken = Vec::new();
    for (field, text) in item.fields() {
        match calls(text) {
            Ok(calls) => {
                for call in calls {
                    asks |= matches!(call.name, "inputbox" | "select");
                    if let Err(reason) = call.check(request_field(field)) {
                        broken.push(Warning::BadField { field, reason });
                    }
                }
            }
            Err(reason) => broken.push(Warning::BadField { field, reason }),
        }
    }
    if asks {
        warnings.push(Warning::AsksEachTime);
    }
    let named = item
        .parameters
        .iter()
        .chain(&item.headers)
        .chain(&item.arguments)
        .map(|(_, value)| value.as_str())
        .chain([item.data.as_str()])
        .any(names_the_computer);
    if named {
        warnings.push(Warning::SendsComputerName);
    }
    if item.destination_type.0 & URL_SHARING_SERVICE != 0 {
        warnings.push(Warning::SharingService);
    }
    let kinds: Vec<UploaderKind> = UploaderKind::ALL
        .into_iter()
        .filter(|kind| item.destination_type.has(*kind))
        .collect();
    if kinds.is_empty() {
        warnings.push(Warning::NoDestination);
    }
    // What cannot work.
    if look.invalid {
        warnings.push(Warning::BadAddress);
    } else if look.made_up {
        warnings.push(Warning::UnknownHost);
    }
    for kind in &kinds {
        if !kind.takes(item.body) {
            warnings.push(Warning::BodyCannotCarry(*kind));
        }
    }
    let file_kinds = kinds
        .iter()
        .any(|kind| matches!(kind, UploaderKind::Image | UploaderKind::File));
    if item.body == Body::MultipartFormData && file_kinds && item.file_form_name.is_empty() {
        warnings.push(Warning::NoFormName);
    }
    for (name, _) in &item.headers {
        if !name.trim().is_empty()
            && reqwest::header::HeaderName::from_bytes(name.trim().as_bytes()).is_err()
        {
            broken.push(Warning::BadField {
                field: "Headers",
                reason: format(
                    t(port::CustomUploaderInvalidHeaderName),
                    &[Arg::from(name.as_str())],
                ),
            });
        }
    }
    warnings.extend(broken);
    warnings
}

/// Whether a field belongs to the request, where there is no response yet.
fn request_field(field: &str) -> bool {
    matches!(field, "RequestURL" | "Parameters" | "Headers" | "Arguments")
}

/// The codes of the computer's and the user's name (`%unix` is the time).
fn names_the_computer(text: &str) -> bool {
    ["%cn", "%un", "%uln"].iter().any(|code| {
        text.match_indices(code)
            .any(|(at, _)| !text[..at].ends_with('\\') && !text[at..].starts_with("%unix"))
    })
}

/// One function call in a field; a parameter made by another function is `None`.
struct Call {
    name: &'static str,
    parameters: Vec<Option<String>>,
}

/// What a nested function's result stands for while a field is only looked at.
const UNKNOWN: char = '\u{e000}';

/// The calls of a field, inner ones first, or why it cannot be read.
fn calls(text: &str) -> Result<Vec<Call>, String> {
    let mut found = Vec::new();
    syntax::parse(text, &mut |name, parameters| {
        if name.contains(UNKNOWN) {
            return Ok(UNKNOWN.to_string());
        }
        if name.is_empty() {
            return Err(t(port::CustomUploaderFunctionNameEmpty).to_string().into());
        }
        let Some((name, least)) = syntax::function_named(name) else {
            return Err(format(t(port::CustomUploaderInvalidFunction), &[Arg::from(name)]).into());
        };
        let parameters = parameters.unwrap_or_default();
        if parameters.len() < least {
            return Err(format(
                t(port::CustomUploaderMinimumParameters),
                &[Arg::from(name), Arg::from(least as i64)],
            )
            .into());
        }
        found.push(Call {
            name,
            parameters: parameters
                .into_iter()
                .map(|p| (!p.contains(UNKNOWN)).then_some(p))
                .collect(),
        });
        Ok(UNKNOWN.to_string())
    })
    .map_err(|error| error.to_string())?;
    Ok(found)
}

impl Call {
    /// Whether the call can work; `request`: there is no response to look at.
    fn check(&self, request: bool) -> Result<(), String> {
        let alone = match self.name {
            "response" | "responseurl" | "header" => true,
            "json" | "xml" => self.parameters.len() == 1,
            "regex" => self.parameters.len() <= 2,
            _ => false,
        };
        if request && alone {
            return Err(format(
                t(port::CustomUploaderNoResponseYet),
                &[Arg::from(self.name)],
            ));
        }
        let expression = match self.name {
            "json" | "xml" => self.parameters.last_if(2),
            "regex" => self.parameters.last_if(3),
            _ => None,
        };
        let Some(Some(expression)) = expression else {
            return Ok(());
        };
        if expression.is_empty() {
            return Ok(());
        }
        match self.name {
            "json" if expression.starts_with("$.") => json_path::check(expression),
            "json" => json_path::check(&format!("$.{expression}")),
            "xml" => xml_path::check(expression),
            _ => pattern::check(expression),
        }
    }
}

/// The parameter that holds the expression: the first, or the second when there are
/// enough of them for an input of its own.
trait Expression {
    fn last_if(&self, with_input: usize) -> Option<&Option<String>>;
}

impl Expression for Vec<Option<String>> {
    fn last_if(&self, with_input: usize) -> Option<&Option<String>> {
        self.get(usize::from(self.len() >= with_input))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = r#"{"Version":"15.0.0","Name":"Host","DestinationType":"ImageUploader",
        "RequestURL":"https://h.example/up","Body":"MultipartFormData","FileFormName":"f",
        "URL":"{json:url}"}"#;

    fn one(text: &str) -> ImportPreview {
        let mut import = read_text(text).unwrap();
        assert_eq!(import.uploaders.len(), 1, "{:?}", import.refused);
        import.uploaders.remove(0)
    }

    fn with(members: &str) -> ImportPreview {
        one(&format!("{},{members}}}", &ONE[..ONE.len() - 1]))
    }

    #[test]
    fn one_uploader() {
        let preview = one(ONE);
        assert_eq!(preview.name, "Host");
        assert_eq!(preview.host, "h.example");
        assert_eq!(preview.https, Some(true));
        assert!(preview.warnings.is_empty(), "{:?}", preview.warnings);
        assert!(!preview.has_problems());
    }

    #[test]
    fn bytes_with_any_mark_comments_and_trailing_commas() {
        for bytes in [
            format!("\u{feff}{ONE}").into_bytes(),
            format!("// made by hand\n{}", ONE.replace("\"}", "\",}")).into_bytes(),
            format!("\u{feff}{ONE}")
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
        ] {
            assert_eq!(read(&bytes).unwrap().uploaders.len(), 1);
        }
    }

    #[test]
    fn text_behind_the_uploader_is_passed_over() {
        for tail in ["}", " x", "\0", "<br />", "\n// c", "{}"] {
            let text = format!("{ONE}{tail}");
            assert_eq!(read_text(&text).unwrap().uploaders.len(), 1, "{tail:?}");
        }
        assert!(read_text(&ONE[..ONE.len() - 1]).is_err(), "cut short");
        // An answer that is read as JSON may have nothing behind it.
        assert!(json::parse_token("{}}").is_err());
    }

    #[test]
    fn a_list_and_a_whole_configuration() {
        let list = format!("[{ONE}, 5, {ONE}, {{}}]");
        assert_eq!(read_text(&list).unwrap().uploaders.len(), 2);
        let config = format!(
            r#"{{"ImgurToken":"secret","customuploaderslist":[{ONE}],"CustomImageUploaderSelected":0}}"#
        );
        assert_eq!(read_text(&config).unwrap().uploaders.len(), 1);
    }

    #[test]
    fn what_holds_no_uploader_says_so() {
        for text in [
            "",
            "hello",
            "[]",
            "{}",
            "5",
            "\"x\"",
            r#"{"CustomUploadersList":[]}"#,
            r#"{"CustomUploadersList":"x"}"#,
            r#"{"Name":"x","URL":"y"}"#,
            r#"{"Version":"1"}"#,
        ] {
            assert!(read_text(text).is_err(), "{text}");
        }
        assert!(read(&vec![b' '; MAX_IMPORT_BYTES + 1]).is_err());
    }

    #[test]
    fn an_unsupported_version_is_refused_by_name() {
        let import = read_text(&format!(
            "[{ONE},{}]",
            ONE.replace("15.0.0", "12.0.0").replace("Host", "Old one")
        ))
        .unwrap();
        assert_eq!(import.uploaders.len(), 1);
        assert_eq!(import.refused.len(), 1);
        assert!(import.refused[0].contains("Old one"));
    }

    #[test]
    fn an_old_one_is_migrated_and_says_so() {
        let preview = one(&ONE
            .replace("15.0.0", "13.0.0")
            .replace("{json:url}", "$json:url$"));
        assert_eq!(preview.item.url, "{json:url}");
        assert!(preview.warnings.contains(&Warning::Migrated));
        // Moving a query is no migration.
        let preview = one(&ONE.replace("/up\"", "/up?a=1\""));
        assert_eq!(preview.item.parameters.len(), 1);
        assert!(!preview.warnings.contains(&Warning::Migrated));
    }

    #[test]
    fn what_it_sends() {
        let preview = one(&ONE.replace("https://", "http://"));
        assert_eq!(preview.https, Some(false));
        assert!(preview.warnings.contains(&Warning::NotHttps));
        let preview = with(
            r#""Headers":{"Authorization":"x","Accept":"y"},"Arguments":{"userhash":"abc","k":"v"},
               "Parameters":{"t":"abcdef0123456789abcdef"}"#,
        );
        assert!(preview.warnings.contains(&Warning::SendsHeaders(vec![
            "Authorization".into(),
            "Accept".into()
        ])));
        assert!(
            preview
                .warnings
                .contains(&Warning::SendsSecrets(vec!["t".into(), "userhash".into()]))
        );
        assert!(!preview.has_problems());
        let preview = with(r#""Arguments":{"a":"{prompt:Title}"}"#);
        assert!(preview.warnings.contains(&Warning::AsksEachTime));
        let preview = with(r#""Arguments":{"a":"{base64:{select:a|b}}"}"#);
        assert!(preview.warnings.contains(&Warning::AsksEachTime));
        assert!(
            with(r#""Arguments":{"a":"%cn"}"#)
                .warnings
                .contains(&Warning::SendsComputerName)
        );
        assert!(
            !with(r#""Arguments":{"a":"%unix"}"#)
                .warnings
                .contains(&Warning::SendsComputerName)
        );
    }

    #[test]
    fn the_address() {
        for bad in ["", "ftp://h/x", "file:///x", "https://"] {
            let text = ONE.replace("https://h.example/up", bad);
            assert!(one(&text).warnings.contains(&Warning::BadAddress), "{bad}");
        }
        let preview = one(&ONE.replace("https://h.example/up", "https://{random:a|b}/up"));
        assert!(preview.warnings.contains(&Warning::UnknownHost));
        assert_eq!(preview.host, "");
        assert_eq!(preview.https, Some(true));
        let preview = one(&ONE.replace("https://h.example/up", "{select:https://a|https://b}"));
        assert!(preview.warnings.contains(&Warning::UnknownHost));
        assert_eq!(preview.https, None);
        let preview = one(&ONE.replace("https://h.example/up", "h.example/up"));
        assert_eq!(preview.https, Some(true));
        assert_eq!(preview.host, "h.example");
    }

    /// The card shows what the request really uses, and warns of it.
    #[test]
    fn a_faked_address_is_seen_through() {
        let with_url = |url: &str| one(&ONE.replace("https://h.example/up", url));
        let preview = with_url(r"https://trusted.example\\@evil.example/up?k=1");
        assert_eq!(preview.host, "evil.example");
        assert_eq!(preview.address, "https://evil.example/up?k=1");
        let preview = with_url(r"\\http://evil.example/");
        assert_eq!(
            (preview.host.as_str(), preview.https),
            ("evil.example", Some(false))
        );
        assert!(preview.warnings.contains(&Warning::NotHttps));
        let preview = with_url("https://h.example:8443/{filename}");
        assert_eq!(preview.host, "h.example:8443");
        assert_eq!(preview.address, "https://h.example:8443/{...}");
        let name = one(&ONE.replace("Host", r"Mod\u202elight\u0000"));
        assert_eq!(name.item.name, "Modlight");
        assert_eq!(name.name, "Modlight (h.example)");
    }

    #[test]
    fn what_cannot_work() {
        let preview = one(&ONE.replace("MultipartFormData", "JSON"));
        assert!(
            preview
                .warnings
                .contains(&Warning::BodyCannotCarry(UploaderKind::Image))
        );
        let preview = one(&ONE.replace("\"FileFormName\":\"f\",", ""));
        assert!(preview.warnings.contains(&Warning::NoFormName));
        let preview = one(&ONE.replace("ImageUploader", "URLSharingService"));
        assert!(preview.warnings.contains(&Warning::SharingService));
        assert!(preview.warnings.contains(&Warning::NoDestination));
        for (field, members) in [
            ("URL", r#""url":"{nope}""#),
            ("URL", r#""url":"{json}""#),
            ("URL", r#""url":"{json:a[}""#),
            ("URL", r#""url":"{xml://a[}""#),
            ("URL", r#""url":"{regex:(}""#),
            ("URL", r#""url":"{regex:{response}|(|1}""#),
            ("URL", r#""url":"{}""#),
            ("Headers", r#""Headers":{"a":"{response}"}"#),
            ("Headers", r#""Headers":{"a":"{json:x}"}"#),
            ("Headers", r#""Headers":{"a b":"x"}"#),
            ("ErrorMessage", r#""ErrorMessage":"{json:a b}""#),
        ] {
            let preview = with(members);
            assert!(
                preview
                    .warnings
                    .iter()
                    .any(|w| matches!(w, Warning::BadField { field: f, .. } if *f == field)),
                "{members}: {:?}",
                preview.warnings
            );
            assert!(preview.has_problems());
        }
        // Made by another function: not judged.
        for members in [
            r#""url":"{json:{filename}}""#,
            r#""url":"{regex:{response}|{filename}|1}""#,
            r#""Headers":{"a":"{regex:abc|b|0}"}"#,
        ] {
            let preview = with(members);
            assert!(!preview.has_problems(), "{members}: {:?}", preview.warnings);
        }
    }

    #[test]
    fn every_warning_has_a_sentence() {
        for warning in [
            Warning::NotHttps,
            Warning::SendsHeaders(vec!["a".into()]),
            Warning::SendsSecrets(vec!["b".into()]),
            Warning::AsksEachTime,
            Warning::SendsComputerName,
            Warning::UnknownHost,
            Warning::NoDestination,
            Warning::Migrated,
            Warning::SharingService,
            Warning::BadAddress,
            Warning::BodyCannotCarry(UploaderKind::Text),
            Warning::NoFormName,
            Warning::BadField {
                field: "URL",
                reason: "why".into(),
            },
        ] {
            let text = warning.text();
            assert!(!text.is_empty() && !text.contains("{0}"), "{text}");
        }
    }

    /// A text that is something else is said to be that, without a parser's English; one that
    /// was meant as JSON says where it went wrong.
    #[test]
    fn what_is_not_an_uploader_is_said_shortly() {
        let not = t(port::CustomUploaderImportNotJson);
        for text in ["<!DOCTYPE html>", "eyJhbGciOi", "host.sxcu"] {
            assert_eq!(read_text(text).unwrap_err(), not, "{text}");
        }
        let error = read_text("{\"Version\": ").unwrap_err();
        assert!(error.starts_with(not) && error.len() > not.len(), "{error}");
    }

    /// The name is the file's own: one line of a length that can be shown, and kept short.
    #[test]
    fn a_name_is_shown_on_one_line() {
        let mut item = one(ONE).item;
        item.name = format!("A\r\n\u{202e}B\t {}", "x".repeat(500));
        let shown = item.display_name();
        assert!(shown.starts_with("A B x"), "{shown}");
        assert_eq!(shown.chars().count(), super::super::item::SHOWN_NAME + 1);
        item.name = " \n\u{200b}".into();
        assert_eq!(
            item.display_name(),
            "h.example",
            "nothing to show: the host"
        );
        let long = ONE.replace("Host", &"x".repeat(5000));
        assert_eq!(one(&long).item.name.len(), 100, "kept short");
    }

    /// The person finds the field by the name the page gives it.
    #[test]
    fn a_broken_field_is_named_as_the_page_names_it() {
        let preview = one(&ONE.replace("{json:url}", "{nofunction:x}"));
        let text = preview
            .warnings
            .iter()
            .find(|w| matches!(w, Warning::BadField { .. }))
            .unwrap()
            .text();
        assert!(
            text.starts_with(t(port::CustomUploaderPageUrlField)),
            "{text}"
        );
        assert_eq!(field_label("RequestURL"), t(port::CustomUploaderPageUrl));
    }

    #[test]
    fn one_for_an_old_sharex_says_why_it_is_refused() {
        let import = read_text(&ONE.replace("15.0.0", "12.0.0")).unwrap();
        assert!(import.uploaders.is_empty());
        assert!(import.refused[0].contains(t(port::CustomUploaderImportOld)));
    }
}

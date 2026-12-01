//! Where an uploader's requests go, as it is shown: one answer for the import, the list, the
//! questions and the errors, taken from the address the request really uses.
//!
//! The request URL is evaluated as it is for a request (a backslash takes the next
//! character as it is, a lone `}` ends the text, ...) with every function call replaced by
//! a character no host can hold; then the same prefix, query and checks are applied. A
//! call in front of the path (it could make up the scheme or the host) leaves the host
//! unknown; one behind it cannot change it.

use super::item::CustomUploaderItem;
use super::redact;
use super::syntax;
use super::text;
use crate::names::url_helpers;

/// What a function call stands for: a private-use character, which no host may hold.
const CALL: char = '\u{e000}';

/// How a call is shown in an address.
const SHOWN_CALL: &str = "{...}";

/// Where an uploader's requests go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    /// The host, with its port when it is not the scheme's own; empty when it is not known.
    /// An international name is in its ASCII form (`xn--...`).
    pub host: String,
    /// Whether it is https; `None` when that is not known.
    pub https: Option<bool>,
    /// The whole address, values that look like secrets masked; empty when it is none.
    pub shown: String,
    /// A function makes the scheme or the host up.
    pub made_up: bool,
    /// The request URL is no web address at all.
    pub invalid: bool,
}

/// Look at an uploader's request URL (and parameters).
pub fn look(item: &CustomUploaderItem) -> Address {
    let unknown = |invalid| Address {
        invalid,
        ..Address::default()
    };
    if item.request_url.is_empty() {
        return unknown(true);
    }
    let evaluate = |template: &str| {
        syntax::parse(template, &mut |_, _| Ok(CALL.to_string())).unwrap_or_default()
    };
    let parsed = evaluate(&item.request_url);
    // The character itself in the file is not a call: no address has it.
    if item.request_url.contains(CALL) {
        return unknown(true);
    }
    let address = url_helpers::fix_prefix(&parsed);
    if let Some(call) = address.find(CALL)
        && call < end_of_authority(&address)
    {
        let https = if parsed.trim_start().starts_with(CALL) {
            None
        } else {
            scheme(&address)
        };
        return Address {
            https,
            made_up: true,
            ..Address::default()
        };
    }
    let parameters: Vec<(String, String)> = item
        .parameters
        .iter()
        .map(|(name, value)| (name.clone(), evaluate(value)))
        .collect();
    match checked(&text::add_query(&address, &parameters)) {
        Some(url) => Address {
            host: label(&url),
            https: Some(url.scheme() == "https"),
            shown: shown(&url),
            made_up: false,
            invalid: false,
        },
        None => unknown(true),
    }
}

/// An address a request may go to: http or https, with a host, nobody named in it.
pub fn checked(address: &str) -> Option<url::Url> {
    if address.chars().any(char::is_control) {
        return None;
    }
    let mut url = url::Url::parse(address.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    Some(url)
}

/// A host as it is named everywhere: with its port when it is not the scheme's own.
pub fn label(url: &url::Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// The whole address as it may be shown.
fn shown(url: &url::Url) -> String {
    let mut out = redact::masked_url(url.as_str());
    for encoded in ["%EE%80%80", "%ee%80%80"] {
        out = out.replace(encoded, SHOWN_CALL);
    }
    out
}

/// Where the part with the host ends: at the first `/`, `\\`, `?` or `#` behind the scheme.
fn end_of_authority(address: &str) -> usize {
    let start = address.find("://").map_or(0, |at| at + 3);
    // Slashes too many are skipped by the reader of addresses, in front of the host.
    let rest = &address[start..];
    let skipped = rest.len() - rest.trim_start_matches(['/', '\\']).len();
    rest[skipped..]
        .find(['/', '\\', '?', '#'])
        .map_or(address.len(), |end| start + skipped + end)
}

fn scheme(address: &str) -> Option<bool> {
    let lower = address.trim_start().to_ascii_lowercase();
    if lower.starts_with("https://") {
        Some(true)
    } else if lower.starts_with("http://") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::item::{Body, UploaderKind};
    use super::super::request::{self, Payload};
    use super::super::syntax::NoPrompter;
    use super::*;
    use crate::tasks::worker::TaskData;

    fn item(url: &str) -> CustomUploaderItem {
        CustomUploaderItem {
            request_url: url.into(),
            body: Body::Binary,
            ..CustomUploaderItem::default()
        }
    }

    /// What is shown is what the request is made for, whatever the address is written like.
    #[test]
    fn the_host_shown_is_the_host_of_the_request() {
        let payload = Payload::Data {
            file_name: "a.png".into(),
            data: TaskData::Bytes(std::sync::Arc::new(b"x".to_vec())),
        };
        for address in [
            "https://h.example/up",
            "h.example/up",
            "HTTPS://H.Example/up",
            "http://h.example:80/up",
            "https://h.example:8443/up",
            "https://www.h.example/",
            r"https://trusted.example\@evil.example/up",
            r"https://trusted.example\.evil.example/up",
            r"\http://evil.example/",
            r"https\://evil.example/up",
            r"https:\/\/evil.example/up",
            r"https://trusted.example\\@evil.example/up",
            r"https://trusted.example\\.evil.example/",
            r"HTTP:\\evil.example",
            "https://user:pw@evil.example/",
            "https://trusted.example@evil.example/",
            "https://trusted.example%2f@evil.example/",
            "https://h%2eexample/",
            "https://h\u{3002}example/",
            "https://\u{ff48}.example/",
            "https://żółw.example/",
            "https://xn--w-uga1v8h.example/",
            "https://аррӏе.example/",
            "https:///h.example/up",
            "https:h.example/up",
            "https:http://h.example/",
            "//h.example/up",
            "ftp://h.example/up",
            " https://h.example/up ",
            "https://h.example /up",
            "https://h.exa\tmple/up",
            "https://h.example}.evil.example/",
            "https://h.example|.evil.example/",
            "https://2130706433/",
            "https://0x7f.1/",
            "https://[::1]:8080/",
            "https://h.example#@evil.example/",
            "https://h.example?@evil.example/",
            "https://h.example/{filename}",
            "https://h.example/{base64:@evil.example}",
            "",
            "https://",
            "http://[",
        ] {
            let item = item(address);
            let look = look(&item);
            match request::build(&item, UploaderKind::File, &payload, &mut NoPrompter) {
                Ok(built) => {
                    assert_eq!(look.host, label(&built.url), "{address}");
                    assert_eq!(look.https, Some(built.url.scheme() == "https"), "{address}");
                    assert!(!look.invalid && !look.made_up, "{address}");
                    assert!(look.shown.contains(&look.host), "{address}: {}", look.shown);
                }
                Err(_) => assert!(look.invalid && look.host.is_empty(), "{address}: {look:?}"),
            }
        }
        assert_eq!(
            look(&item(r"https://trusted.example\@evil.example/up")).host,
            "evil.example"
        );
        let plain = look(&item(r"\http://evil.example/"));
        assert_eq!(
            (plain.host.as_str(), plain.https),
            ("evil.example", Some(false))
        );
    }

    /// A call in front of the path may be anything: the host is not known.
    #[test]
    fn a_call_in_front_of_the_path_leaves_the_host_unknown() {
        for (address, https) in [
            ("https://{random:a|b}/up", Some(true)),
            ("http://{filename}.example/", Some(false)),
            ("https://{base64:x}@evil.example/", Some(true)),
            ("https://h.example{filename}/", Some(true)),
            ("https://h.example:{random:1|2}/", Some(true)),
            ("https:///{filename}/x", Some(true)),
            ("{select:https://a/|http://b/}x", None),
            ("{filename}://h.example/", None),
            ("h.example{filename}", Some(true)),
        ] {
            let look = look(&item(address));
            assert!(look.made_up && look.host.is_empty(), "{address}: {look:?}");
            assert_eq!(look.https, https, "{address}");
            assert!(!look.invalid, "{address}");
        }
        assert!(look(&item("https://h\u{e000}/")).invalid);
    }

    #[test]
    fn the_whole_address_is_shown_masked() {
        let mut uploader = item(r"h.example:8443/a\/b/{filename}/abcdef0123456789abcdef?x=1");
        uploader.parameters = vec![
            ("api_key".into(), "secret-key".into()),
            ("n".into(), "{filename}".into()),
            ("flag".into(), String::new()),
        ];
        let look = look(&uploader);
        assert_eq!(
            look.shown,
            format!(
                "https://h.example:8443/a/b/{{...}}/{m}?x=1&api_key={m}&n={{...}}&flag",
                m = redact::MASK
            )
        );
    }
}

//! The helpers ShareX's custom uploaders lean on (`URLHelpers`, `EscapeHelper`,
//! `TranslatorHelper`, `StringExtensions`, `Helpers`), where the port had none yet.

use base64::Engine as _;

use crate::names::url_helpers;

/// `URLHelpers.URLEncode`.
pub fn url_encode(text: &str) -> String {
    crate::tasks::naming::url_encode(text)
}

/// `HttpUtility.UrlEncode`: what parameters and form fields are written with. Letters,
/// digits and `-_.!*()` stay, a space is `+`, the rest `%xx` in lower case.
pub fn form_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'-' | b'_' | b'.' | b'!' | b'*' | b'(' | b')' => out.push(byte as char),
            b if b.is_ascii_alphanumeric() => out.push(b as char),
            b' ' => out.push('+'),
            b => out.push_str(&format!("%{b:02x}")),
        }
    }
    out
}

/// `URLHelpers.CreateQueryString(args)`: a name without a value stands alone, and names
/// are written as they are.
pub fn create_query(arguments: &[(String, String)]) -> String {
    let pairs: Vec<String> = arguments
        .iter()
        .map(|(name, value)| {
            if value.is_empty() {
                name.clone()
            } else {
                format!("{name}={}", form_encode(value))
            }
        })
        .collect();
    pairs.join("&")
}

/// `URLHelpers.CreateQueryString(url, args)`.
pub fn add_query(url: &str, arguments: &[(String, String)]) -> String {
    let query = create_query(arguments);
    if query.is_empty() {
        return url.to_string();
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{query}")
}

/// `URLHelpers.ParseQueryString`: the query's names (`None`: a value on its own) and
/// values, decoded, with the values of one name (case ignored) joined by commas as
/// `NameValueCollection` joins them.
pub fn parse_query(url: &str) -> Vec<(Option<String>, Vec<String>)> {
    let mut out: Vec<(Option<String>, Vec<String>)> = Vec::new();
    let Some((_, query)) = url.split_once('?') else {
        return out;
    };
    if query.is_empty() {
        return out;
    }
    for pair in query.split('&') {
        let (name, value) = match pair.split_once('=') {
            Some((name, value)) => (Some(url_helpers::http_url_decode(name)), value),
            None => (None, pair),
        };
        let value = url_helpers::http_url_decode(value);
        let same = |known: &Option<String>| match (known, &name) {
            (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
            (None, None) => true,
            _ => false,
        };
        match out.iter_mut().find(|(known, _)| same(known)) {
            Some((_, values)) => values.push(value),
            None => out.push((name, vec![value])),
        }
    }
    out
}

/// `URLHelpers.RemoveQueryString`.
pub fn remove_query(url: &str) -> &str {
    url.split_once('?').map_or(url, |(before, _)| before)
}

/// `URLHelpers.GetHostName`: the host without `www.`, or the text itself when it is not
/// an address.
pub fn get_host_name(url: &str) -> String {
    match url::Url::parse(url)
        .ok()
        .as_ref()
        .and_then(url::Url::host_str)
    {
        Some(host) if !host.is_empty() => match host.get(..4) {
            Some(www) if www.eq_ignore_ascii_case("www.") => host[4..].to_string(),
            _ => host.to_string(),
        },
        _ => url.to_string(),
    }
}

/// `URLHelpers.JSONEncode` (`JsonConvert.ToString` without its quotes).
pub fn json_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if u32::from(c) < 0x20 || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

/// `URLHelpers.XMLEncode` (`SecurityElement.Escape`).
pub fn xml_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '&' => out.push_str("&amp;"),
            c => out.push(c),
        }
    }
    out
}

/// `TranslatorHelper.TextToBase64`.
pub fn text_to_base64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

/// `EscapeHelper.Parse` with `KeepEscapeCharacter`: `\\` and `\%` are kept from `action`.
pub fn escape_parse<E>(
    text: &str,
    action: impl FnOnce(&str) -> Result<String, E>,
) -> Result<String, E> {
    let reserve = || {
        crate::names::helpers::get_random_string(
            "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
            32,
        )
    };
    let escape = reserve();
    let escapeable = reserve();
    let text = text.replace("\\\\", &escape).replace("\\%", &escapeable);
    let text = action(&text)?;
    Ok(text.replace(&escapeable, "\\%").replace(&escape, "\\\\"))
}

/// `StringExtensions.BatchReplace` ignoring case: every `(what, by)` in one pass, so what
/// was put in is not looked at again.
pub fn batch_replace(text: &str, replace: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let found = replace.iter().find(|(what, _)| {
            rest.get(..what.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(what))
        });
        match found {
            Some((what, by)) => {
                out.push_str(by);
                rest = &rest[what.len()..];
            }
            None => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// `Version.Parse`: two to four numbers with dots between them; the missing ones are 0
/// (`NormalizeVersion`).
pub fn parse_version(text: &str) -> Option<[u32; 4]> {
    let parts: Vec<&str> = text.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let mut version = [0; 4];
    for (slot, part) in version.iter_mut().zip(parts) {
        let part = part.trim();
        *slot = part
            .strip_prefix('+')
            .unwrap_or(part)
            .parse::<i32>()
            .ok()
            .and_then(|n| u32::try_from(n).ok())?;
    }
    Some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn create_query_string() {
        assert_eq!(create_query(&[]), "");
        assert_eq!(
            create_query(&pairs(&[("a", "1 2"), ("b", ""), ("c d", "ż&=+/(x)!*'~")])),
            "a=1+2&b&c d=%c5%bc%26%3d%2b%2f(x)!*%27%7e"
        );
        assert_eq!(add_query("https://h/p", &[]), "https://h/p");
        assert_eq!(
            add_query("https://h/p", &pairs(&[("a", "1")])),
            "https://h/p?a=1"
        );
        assert_eq!(
            add_query("https://h/p?x=1", &pairs(&[("a", "1")])),
            "https://h/p?x=1&a=1"
        );
    }

    #[test]
    fn parse_query_string() {
        assert!(parse_query("https://h/p").is_empty());
        assert!(parse_query("https://h/p?").is_empty());
        assert_eq!(
            parse_query("https://h/p?a=1+2&flag&A=%C5%BC&b=&second"),
            [
                (Some("a".to_string()), vec!["1 2".to_string(), "ż".into()]),
                (None, vec!["flag".into(), "second".into()]),
                (Some("b".into()), vec!["".into()]),
            ]
        );
        assert_eq!(remove_query("https://h/p?a=1#x"), "https://h/p");
        assert_eq!(remove_query("https://h/p"), "https://h/p");
    }

    #[test]
    fn host_name() {
        assert_eq!(
            get_host_name("https://www.Example.com:8443/x"),
            "example.com"
        );
        assert_eq!(get_host_name("http://user:pw@h.example/x"), "h.example");
        assert_eq!(get_host_name("example.com/x"), "example.com/x");
        assert_eq!(get_host_name(""), "");
        assert_eq!(get_host_name("https://www."), "");
    }

    #[test]
    fn encodings() {
        assert_eq!(url_encode("a b/ż~"), "a%20b%2F%C5%BC~");
        assert_eq!(
            json_encode("a\"b\\c\n\t\u{1}/'ż\u{2028}"),
            "a\\\"b\\\\c\\n\\t\\u0001/'ż\\u2028"
        );
        assert_eq!(
            xml_encode("<a b='c' d=\"e\">&"),
            "&lt;a b=&apos;c&apos; d=&quot;e&quot;&gt;&amp;"
        );
        assert_eq!(text_to_base64("user:pässword"), "dXNlcjpww6Rzc3dvcmQ=");
    }

    /// `EscapeHelper`: `\%` and `\\` reach the syntax parser as they were written.
    #[test]
    fn escaped_percent_signs_are_kept_from_the_name_parser() {
        let seen = escape_parse::<()>(r"%y \%y \\%y", |text| {
            assert_eq!(text.matches("%y").count(), 2);
            Ok(text.replace("%y", "2026"))
        })
        .unwrap();
        assert_eq!(seen, r"2026 \%y \\2026");
    }

    #[test]
    fn batch_replace_ignores_case_and_looks_once() {
        assert_eq!(
            batch_replace(
                "{INPUT} {filename} {other}",
                &[("{input}", "{filename}"), ("{filename}", "n")]
            ),
            "{filename} n {other}"
        );
        assert_eq!(batch_replace("ż{input}ż", &[("{input}", "")]), "żż");
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("13.7.1"), Some([13, 7, 1, 0]));
        assert_eq!(parse_version("13.7"), Some([13, 7, 0, 0]));
        assert_eq!(parse_version("1.2.3.4"), Some([1, 2, 3, 4]));
        assert!(parse_version("13.10.0") > parse_version("13.7.1"));
        for bad in ["", "13", "1.2.3.4.5", "a.b", "1.-2", "1..2"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }
}

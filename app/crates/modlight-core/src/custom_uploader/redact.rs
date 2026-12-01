//! What must not be seen: the values of an uploader that are, or may be, secrets. They are
//! masked where a request is shown and taken out of every text that goes into an error
//! message or the debug log, a host's answer included (some echo what they were sent).

use base64::Engine as _;

use super::json::Json;

/// What stands for a hidden value.
pub const MASK: &str = "•••";

/// Headers whose value says nothing about the person.
const PLAIN_HEADERS: [&str; 12] = [
    "accept",
    "accept-charset",
    "accept-encoding",
    "accept-language",
    "cache-control",
    "content-language",
    "content-type",
    "origin",
    "pragma",
    "referer",
    "user-agent",
    "x-requested-with",
];

/// Parts of a name that make its value a secret.
const SECRET_PARTS: [&str; 18] = [
    "auth", "bearer", "cookie", "cred", "hash", "jwt", "key", "login", "nonce", "pass", "pin",
    "private", "pwd", "secret", "session", "sid", "sig", "token",
];

/// A value shorter than this is not searched for in other texts: it would be found
/// everywhere.
const SHORTEST: usize = 4;

/// A value longer than this is no secret anybody shows.
const LONGEST: usize = 8 * 1024;

/// Whether a header's value is hidden: all but the plainly harmless ones.
pub fn is_secret_header(name: &str) -> bool {
    !PLAIN_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str())
}

/// Whether the value of a parameter, an argument or a member called `name` is hidden.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SECRET_PARTS.iter().any(|part| name.contains(part))
}

/// Whether a value looks like a token whatever it is called: long, without blanks, with
/// letters and digits.
pub fn looks_like_token(value: &str) -> bool {
    let value = value.trim();
    !is_uuid(value)
        && value.len() >= 20
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'=' | b'+'))
        && value.bytes().any(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b.is_ascii_alphabetic())
}

/// A UUID names something (a folder, a file); under a secret's name it is masked all the same.
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Whether a value is so ordinary that taking it out would spoil every text: a short word
/// (`file`, `image`) or a small number.
fn is_plain(value: &str) -> bool {
    let letters = value.chars().all(char::is_alphabetic) && value.chars().count() < 12;
    let digits = value.bytes().all(|b| b.is_ascii_digit()) && value.len() < 6;
    letters || digits || is_uuid(value)
}

/// Whether a parameter or an argument is shown masked.
pub fn is_secret_pair(name: &str, value: &str) -> bool {
    !value.is_empty() && (is_secret_name(name) || looks_like_token(value))
}

/// An address as it may be shown: its origin, and that there is more.
pub fn redacted_url(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(parsed) if parsed.has_host() => {
            let more = parsed.path().len() > 1 || parsed.query().is_some();
            let origin = format!(
                "{}://{}{}",
                parsed.scheme(),
                parsed.host_str().unwrap_or_default(),
                parsed
                    .port()
                    .map(|port| format!(":{port}"))
                    .unwrap_or_default()
            );
            if more {
                format!("{origin}/...")
            } else {
                origin
            }
        }
        _ => MASK.to_string(),
    }
}

/// The address with the values of its query masked, and the parts of its path that look
/// like tokens: for the test panel, which the person reads.
pub fn masked_url(url: &str) -> String {
    let Ok(parsed) = url::Url::parse(url) else {
        return MASK.to_string();
    };
    let origin = redacted_url(&format!(
        "{}://{}{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default(),
        parsed
            .port()
            .map(|port| format!(":{port}"))
            .unwrap_or_default()
    ));
    let path: Vec<String> = parsed
        .path()
        .split('/')
        .map(|part| {
            if part.split([':', '~']).any(looks_like_token) {
                MASK.to_string()
            } else {
                part.to_string()
            }
        })
        .collect();
    let mut out = format!("{origin}{}", path.join("/"));
    if let Some(query) = parsed.query() {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, value)) if is_secret_pair(name, value) => format!("{name}={MASK}"),
                None if looks_like_token(pair) => MASK.to_string(),
                _ => pair.to_string(),
            })
            .collect();
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    out
}

/// The values of one request that must not be shown.
#[derive(Clone, Default)]
pub struct Secrets {
    /// Longest first. `false`: only something the uploader writes, no secret by its look; not
    /// echoed in an error, and shown in the test panel, which the person reads.
    values: Vec<(String, bool)>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secrets({})", self.values.len())
    }
}

impl Secrets {
    fn add(&mut self, value: &str) {
        self.keep(value, true);
    }

    fn keep(&mut self, value: &str, secret: bool) {
        let value = value.trim();
        // A long one is a text, not a key, and searching for it costs.
        if value.len() > LONGEST || value.chars().count() < SHORTEST {
            return;
        }
        for value in spellings(value) {
            match self.values.iter_mut().find(|(known, _)| *known == value) {
                Some((_, known)) => *known |= secret,
                None => self.values.push((value, secret)),
            }
        }
        self.values.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
    }

    /// What an uploader writes into its request, whatever it is called: an echo of it in an
    /// answer is not shown, unless it is too ordinary to be told apart.
    fn add_written(&mut self, value: &str) {
        let value = value.trim();
        if !is_plain(value) {
            self.keep(value, false);
        }
        // The query of an address among the values.
        if let Ok(url) = url::Url::parse(value) {
            self.add_url(&url);
        }
    }

    /// A header's value: the whole, what follows the scheme, and what a Basic one holds.
    pub fn add_header(&mut self, name: &str, value: &str) {
        if !is_secret_header(name) {
            let name = name.trim().to_ascii_lowercase();
            // Kinds of content say nothing; a client's name or an address can be a key.
            if !name.starts_with("accept") && !name.starts_with("content-") {
                self.add_written(value);
            }
            return;
        }
        self.add(value);
        let Some((scheme, credential)) = value.trim().split_once(' ') else {
            return;
        };
        self.add(credential);
        if scheme.eq_ignore_ascii_case("basic")
            && let Ok(bytes) =
                base64::engine::general_purpose::STANDARD.decode(credential.trim().as_bytes())
            && let Ok(text) = String::from_utf8(bytes)
        {
            self.add(&text);
            if let Some((_, password)) = text.split_once(':') {
                self.add(password);
            }
        }
    }

    /// What the person typed for an uploader.
    pub fn add_answer(&mut self, value: &str) {
        self.add(value);
    }

    /// A parameter or an argument.
    pub fn add_pair(&mut self, name: &str, value: &str) {
        if is_secret_pair(name, value) {
            self.add(value);
        }
    }

    /// A parameter or an argument of a request.
    pub fn add_field(&mut self, name: &str, value: &str) {
        self.add_pair(name, value);
        self.add_written(value);
    }

    /// The address: who it names, the parts of its path that look like tokens, its query.
    pub fn add_url(&mut self, url: &url::Url) {
        if let Some(password) = url.password() {
            self.add(password);
        }
        for part in url.path().split(['/', ':', '~']) {
            if looks_like_token(part) {
                self.add(part);
            }
        }
        for (name, value) in url.query_pairs() {
            self.add_pair(&name, &value);
        }
    }

    /// A body written by hand, or an answer: the members of JSON by their names (a secret's
    /// members are secret too), the fields of a form, the texts and attributes of XML, and
    /// whatever looks like a token. `own`: the uploader's body, of which no value is shown.
    fn walk(&mut self, value: &Json, secret: bool, own: bool) {
        match value {
            Json::Object(members) => {
                for (name, value) in members {
                    self.walk(value, secret || is_secret_name(name), own);
                }
            }
            Json::Array(items) => items.iter().for_each(|item| self.walk(item, secret, own)),
            Json::String(_) | Json::Integer(_) | Json::Float(_) | Json::Decimal(_) => {
                if let Ok(Some(text)) = value.to_text() {
                    if secret || looks_like_token(&text) {
                        self.add(&text);
                    }
                    if own {
                        self.add_written(&text);
                    }
                }
            }
            _ => {}
        }
    }

    fn add_text(&mut self, data: &str, own: bool) {
        if let Ok(value) = super::json::parse(data) {
            return self.walk(&value, false, own);
        }
        // `password=x` of a form, `password="x"` of a tag.
        for pair in data
            .split(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | ',' | '<' | '>'))
            .take(1000)
        {
            if let Some((name, value)) = pair.split_once(['=', ':']) {
                let value = value.trim_matches(['"', '\'', '/']);
                self.add_pair(name, value);
                if own {
                    self.add_written(value);
                }
            }
        }
        // `<password attr="1">x</password>`, and what is inside a secret's element.
        let mut secrets: Vec<String> = Vec::new();
        for part in data.split('<').skip(1).take(1000) {
            let (tag, text) = part.split_once('>').unwrap_or((part, ""));
            if let Some(name) = tag.strip_prefix('/') {
                if secrets.last().is_some_and(|open| open == name.trim()) {
                    secrets.pop();
                }
                continue;
            }
            let name: String = tag
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '/')
                .collect();
            if is_secret_name(&name) && !tag.ends_with('/') {
                secrets.push(name);
            }
            let text = text.trim();
            if !text.is_empty() && !secrets.is_empty() {
                self.add(text);
            }
            if own && !text.is_empty() {
                self.add_written(text);
            }
        }
        data.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .filter(|word| looks_like_token(word))
            .take(100)
            .for_each(|word| self.add(word));
    }

    /// The body an uploader writes.
    pub fn add_data(&mut self, data: &str) {
        self.add_text(data, true);
    }

    /// What an answer hands out.
    pub fn add_answer_data(&mut self, data: &str) {
        self.add_text(data, false);
    }

    /// Not a secret after all: the name of the file and the text that were sent.
    pub fn remove(&mut self, value: &str) {
        let spellings = spellings(value.trim());
        self.values
            .retain(|(known, _)| known != value && !spellings.contains(known));
    }

    /// `text` with every value of the request replaced: for errors and the debug log.
    pub fn scrub(&self, text: &str) -> String {
        self.replaced(text, false)
    }

    /// `text` with the secrets replaced: for the test panel.
    pub fn scrub_secrets(&self, text: &str) -> String {
        self.replaced(text, true)
    }

    fn replaced(&self, text: &str, secrets_only: bool) -> String {
        let mut out = text.to_string();
        for (value, secret) in &self.values {
            if (*secret || !secrets_only) && out.contains(value.as_str()) {
                out = out.replace(value.as_str(), MASK);
            }
        }
        out
    }
}

/// A value as it may appear in a text, an address or JSON.
fn spellings(value: &str) -> Vec<String> {
    let mut out = vec![value.to_string()];
    if value.len() > LONGEST {
        return out;
    }
    for other in [
        super::text::url_encode(value),
        super::text::form_encode(value),
        super::text::json_encode(value),
    ] {
        if !out.contains(&other) {
            out.push(other);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_hidden_by_its_name() {
        for header in ["Authorization", "x-api-key", "X-Anything", "Cookie"] {
            assert!(is_secret_header(header), "{header}");
        }
        for header in ["Accept", "user-agent", "Content-Type"] {
            assert!(!is_secret_header(header), "{header}");
        }
        for name in [
            "api_key",
            "userhash",
            "TOKEN",
            "password",
            "sessionid",
            "sig",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["reqtype", "title", "expires", "format"] {
            assert!(!is_secret_name(name), "{name}");
        }
        assert!(looks_like_token("abcdef0123456789abcdef"));
        assert!(!looks_like_token("a long sentence with 1 digit"));
        assert!(!looks_like_token("short1"));
        assert!(is_secret_pair("k", "abcdef0123456789abcdef"));
        assert!(!is_secret_pair("key", ""));
    }

    #[test]
    fn addresses() {
        assert_eq!(
            redacted_url("https://user:pw@h.example:8443/bot/secret?k=secret"),
            "https://h.example:8443/..."
        );
        assert_eq!(redacted_url("https://h.example/"), "https://h.example");
        assert_eq!(redacted_url("not an address"), MASK);
        assert_eq!(
            masked_url("https://h.example/hooks/abcdef0123456789abcdef/x?a=1&key=s&flag"),
            format!("https://h.example/hooks/{MASK}/x?a=1&key={MASK}&flag")
        );
    }

    #[test]
    fn secrets_are_taken_out_of_texts() {
        let mut secrets = Secrets::default();
        secrets.add_header("Authorization", "Basic dXNlcjpwYXNzd29yZA==");
        secrets.add_header("x-api-key", "k-123456");
        secrets.add_header("Accept", "text/html");
        secrets.add_pair("userhash", "h4sh");
        secrets.add_pair("title", "plain");
        secrets
            .add_url(&url::Url::parse("https://h/bot/abcdef0123456789abcdef?sig=s%20ig").unwrap());
        secrets.add_data(r#"{"a":{"api_token":"tok\"en"},"b":["x"]}"#);
        let text = secrets.scrub(
            "Basic dXNlcjpwYXNzd29yZA== dXNlcjpwYXNzd29yZA== user:password password k-123456 \
             text/html h4sh plain abcdef0123456789abcdef s ig s%20ig s+ig tok\"en tok\\\"en",
        );
        for secret in [
            "dXNlcjpwYXNzd29yZA",
            "password",
            "k-123456",
            "h4sh",
            "abcdef0123456789abcdef",
            "s ig",
            "s%20ig",
            "s+ig",
            "tok\"en",
            "tok\\\"en",
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        assert!(text.contains("text/html") && text.contains("plain"));
        assert!(!format!("{secrets:?}").contains("123456"));
    }

    #[test]
    fn short_values_do_not_scramble_a_text() {
        let mut secrets = Secrets::default();
        secrets.add_pair("key", "a");
        assert_eq!(secrets.scrub("a banana"), "a banana");
    }

    #[test]
    fn numbers_and_form_fields_are_secrets_too() {
        let mut secrets = Secrets::default();
        secrets.add_answer_data(r#"{"pin": 123456, "count": 987654}"#);
        secrets.add_answer_data("user=me&password=hunter2&x=<a key=\"k-value\">");
        assert_eq!(
            secrets.scrub("123456 987654 hunter2 k-value me"),
            format!("{MASK} 987654 {MASK} {MASK} me")
        );
        secrets.add_answer("chosen value");
        assert_eq!(secrets.scrub("a chosen value"), format!("a {MASK}"));
        // A text is no key.
        secrets.add_answer(&"long ".repeat(4000));
        assert!(secrets.scrub(&"long ".repeat(4000)).contains("long"));
    }

    /// Whatever its name, a value an uploader writes is not shown when a host echoes it.
    #[test]
    fn what_is_written_is_not_echoed() {
        let mut secrets = Secrets::default();
        secrets.add_data(
            "<r><apikey>xmlk3y77</apikey><password attr=\"1\">xmlpw88</password>\
                          <auth><inner>deep99</inner></auth><t>x</t></r>",
        );
        secrets.add_data(r#"{"auth":{"value":"nested88","list":["listed77"]},"code":"c0de11"}"#);
        secrets.add_header("Referer", "https://x/?token=reftok99&a=1");
        secrets.add_header("User-Agent", "agent-key-5");
        secrets.add_header("Accept", "application/json");
        for (name, value) in [("code", "co-55"), ("k", "kv42"), ("user", "al1ce")] {
            secrets.add_field(name, value);
        }
        let text = "xmlk3y77 xmlpw88 deep99 nested88 listed77 c0de11 reftok99 agent-key-5 co-55 \
                    kv42 al1ce application/json";
        let scrubbed = secrets.scrub(text);
        assert_eq!(
            scrubbed,
            format!("{}application/json", format!("{MASK} ").repeat(11))
        );
        // Ordinary words and small numbers stay: the sentences of hosts are made of them.
        let mut secrets = Secrets::default();
        for (name, value) in [
            ("type", "file"),
            ("expires", "300"),
            ("reqtype", "fileupload"),
            ("max", "1024"),
        ] {
            secrets.add_field(name, value);
        }
        secrets.add_field("title", "my title 1");
        assert_eq!(
            secrets.scrub_secrets("my title 1"),
            "my title 1",
            "the test panel"
        );
        assert_eq!(
            secrets.scrub("my title 1 my+title+1"),
            format!("{MASK} {MASK}")
        );
        secrets.remove("my title 1");
        assert_eq!(
            secrets.scrub("my title 1 my+title+1"),
            "my title 1 my+title+1"
        );
        let sentence = "The file is too large, 1024 at most, fileupload 300";
        assert_eq!(secrets.scrub(sentence), sentence);
    }

    /// A UUID names a thing; only under a secret's name it is one.
    #[test]
    fn a_uuid_is_no_token() {
        let uuid = "0195d2a1-7c3e-7f00-9a1b-1234567890ab";
        assert!(!looks_like_token(uuid) && !is_secret_pair("folderId", uuid));
        assert!(is_secret_pair("api_key", uuid) && is_secret_pair("token", uuid));
        assert!(
            looks_like_token("0195d2a17c3e7f009a1b1234567890ab"),
            "a key without dashes"
        );
        assert!(looks_like_token("0195d2a1-7c3e-7f00-9a1b-1234567890abc"));
        let mut secrets = Secrets::default();
        secrets.add_field("folderId", uuid);
        assert_eq!(secrets.scrub(uuid), uuid);
        secrets.add_field("api_key", uuid);
        assert_eq!(secrets.scrub(uuid), MASK);
    }

    #[test]
    fn a_body_that_is_not_json() {
        let mut secrets = Secrets::default();
        secrets.add_data("<k>abcdef0123456789abcdef</k><t>hello</t>");
        assert_eq!(
            secrets.scrub("abcdef0123456789abcdef hello"),
            format!("{MASK} hello")
        );
    }
}

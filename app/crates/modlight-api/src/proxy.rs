//! Which proxy the app's requests go through (`ProxyInfo`, `HelpersOptions.CurrentProxy`):
//! one choice for the whole process, followed by every client the app makes.
//!
//! Upstream hands `ProxyInfo.GetWebProxy()` to each of its clients, and a client given none
//! uses the system's. The same here, with one difference:
//!
//! Not upstream: "None" connects directly. There it is the same as not choosing anything
//! (.NET falls back to the system's proxy), so nobody could turn the system's proxy off.
//!
//! * [`client_builder`] is where every client starts. The proxy is asked for each
//!   connection, not once when the client is made: a laptop that joins another network
//!   follows its system's settings at once.
//! * [`SharedClient`] is a client that stays for as long as the app runs. It is made again
//!   after the choice changes, so that no connection kept open through the old proxy
//!   carries the next request; what is under way finishes on the old one.
//! * This machine and names of the local network (no dot, `.local`) are never asked of a
//!   proxy (`BypassProxyOnLocal`).
//! * A program the app starts (yt-dlp) is told through its environment
//!   ([`child_environment`]): a password on a command line can be read by every user of
//!   the machine.

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};

use url::{Host, Url};

/// `ProxyInfo`, reduced to what a request needs to know.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// `Automatic`, nothing chosen, or a manual one without an address: what the
    /// environment (`HTTPS_PROXY`...) or the system says, with the credentials given here
    /// when it names none.
    System(Credentials),
    /// `None`: straight to the server.
    Direct,
    /// `Manual`.
    Manual {
        host: String,
        port: u16,
        credentials: Credentials,
    },
}

impl Default for Choice {
    fn default() -> Choice {
        Choice::System(Credentials::default())
    }
}

/// `NetworkCredential`: sent to the proxy only.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

impl Choice {
    /// What the settings file's `ProxySettings` mean. `method` is the member's name.
    pub fn from_settings(
        method: &str,
        host: &str,
        port: i64,
        username: &str,
        password: &str,
    ) -> Choice {
        let credentials = Credentials {
            username: username.trim().to_string(),
            password: password.to_string(),
        };
        let host = host.trim();
        match method {
            "None" => Choice::Direct,
            // `IsValidProxy`: a host and a port, or it is no proxy at all.
            "Manual" => match u16::try_from(port) {
                Ok(port) if port > 0 && !host.is_empty() => Choice::Manual {
                    host: host.to_string(),
                    port,
                    credentials,
                },
                _ => Choice::System(Credentials::default()),
            },
            _ => Choice::System(credentials),
        }
    }

    /// The proxy for a request to `url`, or none for a direct connection.
    fn proxy_for(
        &self,
        url: &Url,
        environment: &Environment,
        system: Option<SystemProxy>,
    ) -> Option<Url> {
        if is_local(url) {
            return None;
        }
        match self {
            Choice::Direct => None,
            Choice::Manual {
                host,
                port,
                credentials,
            } => credentials.on(parse_address(&with_port(host, *port))?),
            Choice::System(credentials) => {
                let found = if environment.is_set() {
                    environment.proxy_for(url)
                } else {
                    system.and_then(|ask| ask(url.as_str()))
                }?;
                let address = parse_address(&found)?;
                // The environment's own user name and password stay.
                if address.username().is_empty() {
                    credentials.on(address)
                } else {
                    Some(address)
                }
            }
        }
    }
}

impl Credentials {
    /// The proxy's address with this user name and password in it, which is how the
    /// clients take them. They are sent as `Proxy-Authorization` (or in the SOCKS
    /// handshake), never as part of an address.
    fn on(&self, mut address: Url) -> Option<Url> {
        if !self.username.is_empty() {
            address.set_username(&self.username).ok()?;
            address.set_password(Some(&self.password)).ok()?;
        }
        Some(address)
    }
}

/// `"{Host}:{Port}"`. The host may carry a scheme (`socks5://10.0.0.1`), as .NET takes it.
fn with_port(host: &str, port: u16) -> String {
    let (scheme, name) = match host.split_once("://") {
        Some((scheme, name)) => (Some(scheme), name),
        None => (None, host),
    };
    let name = name.trim_end_matches('/');
    let name = match name.parse::<std::net::Ipv6Addr>() {
        Ok(v6) => format!("[{v6}]"),
        Err(_) => name.to_string(),
    };
    match scheme {
        Some(scheme) => format!("{scheme}://{name}:{port}"),
        None => format!("{name}:{port}"),
    }
}

/// A proxy's address: `http` when nothing says otherwise. A SOCKS proxy is given the
/// server's name and looks it up itself (`socks5h`): the point of a tunnel into another
/// network is that only its far end knows the names there.
fn parse_address(text: &str) -> Option<Url> {
    let text = text.trim();
    let full = match text.split_once("://") {
        None => format!("http://{text}"),
        Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
            "socks" | "socks5" => format!("socks5h://{rest}"),
            "socks4" => format!("socks4a://{rest}"),
            other => format!("{other}://{rest}"),
        },
    };
    let url = Url::parse(&full).ok()?;
    let known = matches!(url.scheme(), "http" | "https" | "socks4a" | "socks5h");
    (known && url.has_host()).then_some(url)
}

/// `WebProxy.IsLocal`: this machine, or a name of the local network. A name in `.local` is
/// answered by the machines around (Bonjour), which no proxy could ask.
fn is_local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(v4)) => v4.is_loopback(),
        Some(Host::Ipv6(v6)) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !name.contains('.') || name.ends_with(".local") || name.ends_with(".localhost")
        }
        None => true,
    }
}

/// The variables curl and .NET (`HttpEnvironmentProxy`) read. An app started from the
/// Finder or the Start menu has none of them; one started from a terminal may.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Environment {
    http: Option<String>,
    https: Option<String>,
    all: Option<String>,
    no: String,
}

impl Environment {
    fn read() -> &'static Environment {
        static READ: OnceLock<Environment> = OnceLock::new();
        READ.get_or_init(|| Environment::from(|name| std::env::var(name).ok()))
    }

    fn from(variable: impl Fn(&str) -> Option<String>) -> Environment {
        let read = |name: &str| {
            variable(name)
                .or_else(|| variable(&name.to_ascii_uppercase()))
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Environment {
            http: read("http_proxy"),
            https: read("https_proxy"),
            all: read("all_proxy"),
            no: read("no_proxy").unwrap_or_default(),
        }
    }

    /// Whether it says anything about a proxy; it is then the only one asked.
    fn is_set(&self) -> bool {
        self.http.is_some() || self.https.is_some() || self.all.is_some() || !self.no.is_empty()
    }

    fn proxy_for(&self, url: &Url) -> Option<String> {
        let host = url.host_str()?;
        if self
            .no
            .split([',', ' '])
            .any(|pattern| is_excepted(host, pattern, true))
        {
            return None;
        }
        let own = match url.scheme() {
            "https" => &self.https,
            _ => &self.http,
        };
        own.clone().or_else(|| self.all.clone())
    }
}

/// Whether `host` is what an entry of a list of exceptions means: a name, an address, a
/// network (`10.0.0.0/8`), `*` anywhere in it, or `<local>` (Windows: a name without a
/// dot). With `subdomains` a name stands for everything under it as well, as in `NO_PROXY`.
fn is_excepted(host: &str, pattern: &str, subdomains: bool) -> bool {
    let bare = |text: &str| {
        text.trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase()
    };
    let host = bare(host);
    let address: Option<IpAddr> = host.parse().ok();
    let pattern = pattern.trim();
    let pattern = pattern.split_once("://").map_or(pattern, |(_, rest)| rest);
    if pattern.is_empty() {
        return false;
    }
    if pattern.eq_ignore_ascii_case("<local>") {
        return address.is_none() && !host.contains('.');
    }
    if let Some((network, bits)) = pattern.split_once('/') {
        return match (bare(network).parse(), bits.parse(), address) {
            (Ok(network), Ok(bits), Some(address)) => in_network(address, network, bits),
            _ => false,
        };
    }
    // A port in an exception narrows it for some programs; here the whole host counts.
    let pattern = match pattern.rsplit_once(':') {
        Some((name, port))
            if port.parse::<u16>().is_ok() && (!name.contains(':') || name.ends_with(']')) =>
        {
            bare(name)
        }
        _ => bare(pattern),
    };
    if pattern.contains('*') {
        return matches_stars(&pattern, &host);
    }
    let name = pattern.trim_start_matches('.');
    host == name
        || (subdomains
            && address.is_none()
            && host
                .strip_suffix(name)
                .is_some_and(|rest| rest.ends_with('.')))
}

fn in_network(address: IpAddr, network: IpAddr, bits: u32) -> bool {
    match (address, network) {
        (IpAddr::V4(a), IpAddr::V4(n)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - bits).unwrap_or(0);
            a.to_bits() & mask == n.to_bits() & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - bits).unwrap_or(0);
            a.to_bits() & mask == n.to_bits() & mask
        }
        _ => false,
    }
}

/// `*` for any run of characters, everything else as it stands.
fn matches_stars(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

/// The proxy for `url` in Windows' own words: the "proxy server" (`host:port`, or one for
/// each kind of request: `http=...;https=...;socks=...`) and the list of exceptions.
pub fn from_windows_settings(server: &str, exceptions: &str, url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let host = url.host_str()?;
    if exceptions
        .split([';', ',', ' '])
        .any(|pattern| is_excepted(host, pattern, false))
    {
        return None;
    }
    let mut socks = None;
    for entry in server.split([';', ' ']).map(str::trim) {
        match entry.split_once('=') {
            None if !entry.is_empty() => return Some(entry.to_string()),
            Some((kind, address)) if !address.trim().is_empty() => {
                if kind.eq_ignore_ascii_case(url.scheme()) {
                    return Some(address.trim().to_string());
                }
                if kind.eq_ignore_ascii_case("socks") {
                    // Windows means SOCKS 4 by it; every such proxy of today speaks 5.
                    socks = Some(format!("socks5://{}", address.trim()));
                }
            }
            _ => {}
        }
    }
    socks
}

/// Asks the system which proxy it has for an address (`HttpClient.DefaultProxy`).
pub type SystemProxy = fn(url: &str) -> Option<String>;

static SYSTEM: OnceLock<SystemProxy> = OnceLock::new();
static CHOICE: RwLock<Option<Arc<Choice>>> = RwLock::new(None);
/// Counts the changes of the choice.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// How the system is asked, given once as the app starts. Without it (tests, a system
/// this app does not know) only the environment is read.
pub fn ask_the_system_with(ask: SystemProxy) {
    let _ = SYSTEM.set(ask);
}

/// Follow this choice from the next connection on. True when it is another one.
pub fn choose(choice: Choice) -> bool {
    let mut current = CHOICE.write().unwrap_or_else(PoisonError::into_inner);
    if current.as_deref().unwrap_or(&Choice::default()) == &choice {
        return false;
    }
    *current = Some(Arc::new(choice));
    CHANGES.fetch_add(1, Ordering::Release);
    true
}

fn current() -> Arc<Choice> {
    CHOICE
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// Where every HTTP client of the app starts (`HttpClientHandler { Proxy = ... }`).
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().proxy(reqwest::Proxy::custom(|url| {
        current().proxy_for(url, Environment::read(), SYSTEM.get().copied())
    }))
}

type Make = dyn Fn() -> reqwest::Result<reqwest::Client> + Send + Sync;

/// A client for as long as the app runs, made again when the choice of a proxy changes.
/// Cheap to clone; the clones share the client.
#[derive(Clone)]
pub struct SharedClient {
    make: Arc<Make>,
    /// The client, and [`CHANGES`] as it was when it was made.
    made: Arc<RwLock<(u64, reqwest::Client)>>,
}

impl SharedClient {
    pub fn new(
        make: impl Fn() -> reqwest::Result<reqwest::Client> + Send + Sync + 'static,
    ) -> reqwest::Result<SharedClient> {
        let changes = CHANGES.load(Ordering::Acquire);
        let client = make()?;
        Ok(SharedClient {
            make: Arc::new(make),
            made: Arc::new(RwLock::new((changes, client))),
        })
    }

    /// The client to send the next request with.
    pub fn current(&self) -> reqwest::Client {
        let changes = CHANGES.load(Ordering::Acquire);
        {
            let made = self.made.read().unwrap_or_else(PoisonError::into_inner);
            if made.0 == changes {
                return made.1.clone();
            }
        }
        let mut made = self.made.write().unwrap_or_else(PoisonError::into_inner);
        if made.0 != changes {
            match (self.make)() {
                Ok(client) => made.1 = client,
                // The old one asks for the proxy of each new connection as well; only
                // the connections it keeps open are out of date.
                Err(error) => log::warn!("Modlight: HTTP client after a proxy change: {error}"),
            }
            made.0 = changes;
        }
        made.1.clone()
    }
}

/// What a program the app starts reads its proxy from. Nothing for the system's proxy:
/// such a program asks the system itself.
pub fn child_environment() -> Vec<(&'static str, String)> {
    environment_of(&current())
}

fn environment_of(choice: &Choice) -> Vec<(&'static str, String)> {
    let mut set = Vec::new();
    let mut both = |lower: &'static str, upper: &'static str, value: &str| {
        set.push((lower, value.to_string()));
        set.push((upper, value.to_string()));
    };
    match choice {
        // The credentials cannot be given to a program without naming its proxy.
        Choice::System(_) => {}
        Choice::Direct => {
            both("http_proxy", "HTTP_PROXY", "");
            both("https_proxy", "HTTPS_PROXY", "");
            both("all_proxy", "ALL_PROXY", "");
            both("no_proxy", "NO_PROXY", "*");
        }
        Choice::Manual {
            host,
            port,
            credentials,
        } => {
            let address = parse_address(&with_port(host, *port)).and_then(|a| credentials.on(a));
            if let Some(address) = address {
                let address = address.as_str().trim_end_matches('/');
                both("http_proxy", "HTTP_PROXY", address);
                both("https_proxy", "HTTPS_PROXY", address);
                both("all_proxy", "ALL_PROXY", address);
                both("no_proxy", "NO_PROXY", "localhost,127.0.0.1,::1,.local");
            }
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn asked(choice: &Choice, to: &str) -> Option<String> {
        choice
            .proxy_for(&url(to), &Environment::default(), None)
            .map(String::from)
    }

    fn manual(host: &str, port: i64) -> Choice {
        Choice::from_settings("Manual", host, port, "", "")
    }

    /// The page stored a proxy and nothing ever used it.
    #[test]
    fn a_manual_proxy_carries_every_request_but_the_local_ones() {
        let choice = manual("proxy.example.com", 3128);
        let through = Some("http://proxy.example.com:3128/".to_string());
        for to in [
            "https://files.example.com/api/uploads",
            "http://files.example.com/",
            "https://192.168.1.20/",
            "https://10.8.0.1:8443/",
        ] {
            assert_eq!(asked(&choice, to), through, "{to}");
        }
        for to in [
            "http://127.0.0.1:8430/",
            "http://[::1]:8430/",
            "http://localhost:3000/",
            "http://nas/",
            "http://nas.local/",
            "http://app.localhost:3000/",
        ] {
            assert_eq!(asked(&choice, to), None, "{to}");
        }
    }

    /// `new WebProxy("socks5://...")` works in .NET, so it does here.
    #[test]
    fn the_host_may_name_the_kind_of_the_proxy() {
        let to = "https://example.com/";
        for (host, expected) in [
            ("10.0.0.1", "http://10.0.0.1:1080/"),
            ("http://10.0.0.1/", "http://10.0.0.1:1080/"),
            (
                "https://proxy.example.com",
                "https://proxy.example.com:1080/",
            ),
            ("socks5://10.0.0.1", "socks5h://10.0.0.1:1080"),
            ("SOCKS5h://10.0.0.1", "socks5h://10.0.0.1:1080"),
            ("socks4://10.0.0.1", "socks4a://10.0.0.1:1080"),
            ("::1", "http://[::1]:1080/"),
        ] {
            assert_eq!(
                asked(&manual(host, 1080), to).as_deref(),
                Some(expected),
                "{host}"
            );
        }
        // What is no address is no proxy, not a request sent somewhere else.
        assert_eq!(asked(&manual("ftp://10.0.0.1", 1080), to), None);
        assert_eq!(asked(&manual("a b", 1080), to), None);
    }

    /// `IsValidProxy`: "Manual" is upstream's default, with nothing filled in.
    #[test]
    fn a_manual_proxy_without_an_address_is_the_systems() {
        for (host, port) in [
            ("", 0),
            ("", 3128),
            ("proxy", 0),
            ("proxy", 70_000),
            (" ", 80),
        ] {
            assert_eq!(manual(host, port), Choice::default(), "{host}:{port}");
        }
        assert_eq!(
            Choice::from_settings("None", "proxy", 3128, "a", "b"),
            Choice::Direct
        );
    }

    #[test]
    fn a_user_name_and_a_password_survive_any_character() {
        let choice =
            Choice::from_settings("Manual", "proxy.example.com", 3128, "ąlice@x", "p:/@ %");
        let proxy = choice
            .proxy_for(&url("https://example.com/"), &Environment::default(), None)
            .unwrap();
        let read = |text: &str| {
            percent_encoding::percent_decode_str(text)
                .decode_utf8()
                .unwrap()
                .into_owned()
        };
        assert_eq!(read(proxy.username()), "ąlice@x");
        assert_eq!(read(proxy.password().unwrap()), "p:/@ %");
        assert_eq!(proxy.host_str(), Some("proxy.example.com"));
        assert!(!format!("{choice:?}").contains("p:/@"));
    }

    fn system(to: &str) -> Option<String> {
        to.starts_with("https://")
            .then(|| "http://10.0.0.9:8080".to_string())
    }

    #[test]
    fn the_systems_proxy_is_used_unless_nobody_wants_one() {
        let none = Environment::default();
        let to = url("https://example.com/");
        assert_eq!(
            Choice::default()
                .proxy_for(&to, &none, Some(system))
                .unwrap()
                .as_str(),
            "http://10.0.0.9:8080/"
        );
        assert_eq!(
            Choice::default().proxy_for(&url("http://example.com/"), &none, Some(system)),
            None
        );
        assert_eq!(Choice::Direct.proxy_for(&to, &none, Some(system)), None);
        let named = Choice::from_settings("Automatic", "", 0, "alice", "secret");
        assert_eq!(
            named.proxy_for(&to, &none, Some(system)).unwrap().as_str(),
            "http://alice:secret@10.0.0.9:8080/"
        );
    }

    #[test]
    fn the_environment_comes_before_the_system() {
        let environment = Environment::from(|name| match name {
            "https_proxy" => Some("http://bob:pw@env.example.com:1".to_string()),
            "ALL_PROXY" => Some("socks5://env.example.com:2".to_string()),
            "NO_PROXY" => {
                Some("example.org, .corp.example, 10.0.0.0/8, *.wild.example".to_string())
            }
            _ => None,
        });
        let choice = Choice::from_settings("Automatic", "", 0, "alice", "secret");
        let ask = |to: &str| {
            choice
                .proxy_for(&url(to), &environment, Some(system))
                .map(String::from)
        };
        // Its own user name stays.
        assert_eq!(
            ask("https://example.com/").as_deref(),
            Some("http://bob:pw@env.example.com:1/")
        );
        assert_eq!(
            ask("http://example.com/").as_deref(),
            Some("socks5h://alice:secret@env.example.com:2")
        );
        for direct in [
            "https://example.org/",
            "https://www.example.org/",
            "https://a.corp.example/",
            "https://corp.example/",
            "https://10.20.30.40/",
            "https://a.wild.example/",
        ] {
            assert_eq!(ask(direct), None, "{direct}");
        }
        for through in [
            "https://notexample.org/",
            "https://11.0.0.1/",
            "https://wild.example/",
        ] {
            assert!(ask(through).is_some(), "{through}");
        }
    }

    #[test]
    fn windows_settings_are_read_as_windows_means_them() {
        let ask = |server: &str, exceptions: &str, to: &str| {
            from_windows_settings(server, exceptions, to)
        };
        let to = "https://files.example.com/a";
        assert_eq!(ask("proxy:3128", "", to).as_deref(), Some("proxy:3128"));
        assert_eq!(ask("", "", to), None);
        let each = "http=one:1;https=two:2;socks=three:3";
        assert_eq!(ask(each, "", to).as_deref(), Some("two:2"));
        assert_eq!(ask(each, "", "http://a.b/").as_deref(), Some("one:1"));
        assert_eq!(
            ask("http=one:1;socks=three:3", "", to).as_deref(),
            Some("socks5://three:3")
        );
        assert_eq!(ask("http=one:1", "", to), None);
        for exceptions in ["*.example.com", "<local>;files.example.com", "files.*"] {
            assert_eq!(ask("proxy:3128", exceptions, to), None, "{exceptions}");
        }
        // A name stands for itself only: "*." has to be written for what is under it.
        assert!(ask("proxy:3128", "example.com;<local>", to).is_some());
        assert_eq!(ask("proxy:3128", "<local>", "http://nas/"), None);
        assert_eq!(ask("proxy:3128", "192.168.*", "http://192.168.1.2/"), None);
    }

    #[test]
    fn stars_and_networks() {
        assert!(matches_stars("*", "anything"));
        assert!(matches_stars("a*c*e", "abcde"));
        assert!(!matches_stars("a*c*e", "abcd"));
        assert!(!matches_stars("ab*ba", "aba"));
        assert!(is_excepted("fd00::12", "fd00::/8", true));
        assert!(!is_excepted("fe00::12", "fd00::/8", true));
        assert!(is_excepted("8.8.8.8", "0.0.0.0/0", true));
        assert!(!is_excepted("8.8.8.8", "8.8.8.8/33", true));
        assert!(is_excepted("[fd00::12]", "[fd00::12]:443", true));
        assert!(is_excepted("example.com", "example.com:443", true));
        assert!(!is_excepted("example.com", "", true));
    }

    /// A password on a command line is there for everybody to read (`ps`).
    #[test]
    fn a_program_is_told_through_its_environment() {
        let value = |set: &[(&str, String)], name: &str| {
            set.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        };
        assert!(environment_of(&Choice::default()).is_empty());
        let direct = environment_of(&Choice::Direct);
        assert_eq!(value(&direct, "no_proxy").as_deref(), Some("*"));
        assert_eq!(value(&direct, "HTTPS_PROXY").as_deref(), Some(""));
        let set = environment_of(&Choice::from_settings(
            "Manual",
            "socks5://10.0.0.1",
            1080,
            "alice",
            "a b",
        ));
        for name in ["http_proxy", "https_proxy", "HTTPS_PROXY", "all_proxy"] {
            assert_eq!(
                value(&set, name).as_deref(),
                Some("socks5h://alice:a%20b@10.0.0.1:1080"),
                "{name}"
            );
        }
        assert!(value(&set, "no_proxy").unwrap().contains("localhost"));
    }
}

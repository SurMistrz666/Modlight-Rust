//! Which server the tests against a running one use: the reference server on
//! 127.0.0.1:8420 (`docs/PORT.md` section 4), or the one `MODLIGHT_QA_SERVER` names, say
//! `http://127.0.0.1:8436` for this repository's own, with accounts in the file
//! `MODLIGHT_QA_ENV` names. On this computer only: the tests upload, change settings and
//! delete what they made.

#![allow(dead_code)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::LazyLock;

static SERVER: LazyLock<(String, u16)> = LazyLock::new(|| {
    let server =
        std::env::var("MODLIGHT_QA_SERVER").unwrap_or_else(|_| "http://127.0.0.1:8420".to_string());
    let port = server
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse().ok())
        .expect("MODLIGHT_QA_SERVER is http://127.0.0.1:<port>");
    (server, port)
});

pub fn server() -> &'static str {
    &SERVER.0
}

pub fn port() -> u16 {
    SERVER.1
}

pub fn address() -> SocketAddr {
    (Ipv4Addr::LOCALHOST, port()).into()
}

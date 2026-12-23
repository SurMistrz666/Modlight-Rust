//! The app's clients and a proxy: the choice is one for the whole process, so everything
//! that changes it is in this file, in one test at a time.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use modlight_api::proxy::{Choice, SharedClient, choose, client_builder};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A server on this machine that answers every request on a connection with `answer` and
/// keeps the connection. Returns its port and the heads of the requests it got, the number
/// of the connection in front of each.
async fn server(answer: &'static str) -> (u16, Arc<Mutex<Vec<(usize, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    tokio::spawn(async move {
        let mut connection = 0;
        while let Ok((mut stream, _)) = listener.accept().await {
            connection += 1;
            let (seen, number) = (seen.clone(), connection);
            tokio::spawn(async move {
                let mut head = Vec::new();
                while let Ok(byte) = stream.read_u8().await {
                    head.push(byte);
                    if head.ends_with(b"\r\n\r\n") {
                        let text = String::from_utf8_lossy(&head).into_owned();
                        head.clear();
                        seen.lock().unwrap().push((number, text));
                        if stream.write_all(answer.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });
    (port, heads)
}

const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";

fn manual(port: u16, username: &str) -> Choice {
    Choice::from_settings("Manual", "127.0.0.1", i64::from(port), username, "p:w")
}

/// The proxy the person set was stored and never used. Now every client follows it, from
/// the next request on: the connection kept from before the change is not used again.
#[tokio::test]
async fn the_next_request_goes_where_the_new_choice_says() {
    let (first, first_heads) = server(OK).await;
    let (second, second_heads) = server(OK).await;
    let (refusing, refused) = server(
        "HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )
    .await;
    let client = SharedClient::new(|| client_builder().build()).unwrap();
    let copy = client.clone();
    let get = |url: String| {
        let client = copy.current();
        async move {
            client
                .get(url)
                .send()
                .await?
                .error_for_status()?
                .text()
                .await
        }
    };

    assert!(choose(manual(first, "alice")));
    assert!(!choose(manual(first, "alice")), "nothing changed");
    // A name nobody can look up: only the proxy could have answered.
    for _ in 0..2 {
        assert_eq!(
            get("http://files.example.test/a".into()).await.unwrap(),
            "ok"
        );
    }
    let heads = first_heads.lock().unwrap().clone();
    assert_eq!(heads.len(), 2);
    assert!(
        heads[0]
            .1
            .starts_with("GET http://files.example.test/a HTTP/1.1\r\n")
    );
    let sent = heads[0].1.to_ascii_lowercase();
    // base64("alice:p:w")
    assert!(
        sent.contains("proxy-authorization: basic ywxpy2u6cdp3"),
        "{sent}"
    );
    assert_eq!(heads[1].0, 1, "the connection to the proxy is kept");

    assert!(choose(manual(second, "")));
    assert_eq!(
        get("http://files.example.test/b".into()).await.unwrap(),
        "ok"
    );
    assert_eq!(
        first_heads.lock().unwrap().len(),
        2,
        "through the old proxy"
    );
    let heads = second_heads.lock().unwrap().clone();
    assert!(heads[0].1.starts_with("GET http://files.example.test/b "));
    assert!(
        !heads[0]
            .1
            .to_ascii_lowercase()
            .contains("proxy-authorization")
    );

    // https: a tunnel is asked for, with the name the request is for.
    choose(manual(refusing, "alice"));
    assert!(get("https://files.example.test/c".into()).await.is_err());
    let heads = refused.lock().unwrap().clone();
    assert!(
        heads[0]
            .1
            .starts_with("CONNECT files.example.test:443 HTTP/1.1\r\n")
    );
    assert!(
        heads[0]
            .1
            .to_ascii_lowercase()
            .contains("proxy-authorization: basic ")
    );

    // This machine is never asked of a proxy.
    let (own, own_heads) = server(OK).await;
    assert_eq!(
        get(format!("http://127.0.0.1:{own}/d")).await.unwrap(),
        "ok"
    );
    assert!(
        own_heads.lock().unwrap()[0]
            .1
            .starts_with("GET /d HTTP/1.1\r\n")
    );

    // "None" is a direct connection.
    choose(Choice::Direct);
    assert!(get("http://files.example.test/e".into()).await.is_err());
    assert_eq!(second_heads.lock().unwrap().len(), 1);
    assert_eq!(refused.lock().unwrap().len(), 1);
}

fn rust_files(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// A client made in any other way would pass the proxy by.
#[test]
fn every_client_of_the_app_starts_in_one_place() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let source = entry.unwrap().path().join("src");
        if source.is_dir() {
            rust_files(&source, &mut files);
        }
    }
    assert!(files.len() > 100, "{}", files.len());
    let others: Vec<_> = files
        .iter()
        .filter(|path| !path.ends_with("modlight-api/src/proxy.rs"))
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            [
                "Client::builder()",
                "Client::new()",
                "ClientBuilder::new()",
                "reqwest::get(",
            ]
            .iter()
            .any(|way| text.contains(way))
        })
        .collect();
    assert!(others.is_empty(), "{others:?}");
}

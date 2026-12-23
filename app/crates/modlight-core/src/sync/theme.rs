//! The account's skin, kept in step with the website (`ModlightTheme.SyncAsync`,
//! `PushAsync`).
//!
//! Which side wins is settled by `SkinConfirmed`: if this installation holds a skin the
//! server never confirmed (picked offline), it is pushed; otherwise the server's skin is
//! adopted. Failures are quiet and remembered, so an unreachable server becomes a push
//! on the next start rather than a choice that evaporates.

use modlight_api::{Api, Credential};

use crate::theme::{ThemeOptions, is_known_skin};

/// What a sync changed, to be written back on the thread that owns the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeChange {
    pub skin: Option<String>,
    pub skin_confirmed: Option<String>,
}

impl ThemeChange {
    pub fn is_empty(&self) -> bool {
        self.skin.is_none() && self.skin_confirmed.is_none()
    }

    pub fn apply(&self, options: &mut ThemeOptions) {
        if let Some(skin) = &self.skin {
            options.set_skin(skin);
        }
        if let Some(confirmed) = &self.skin_confirmed {
            options.skin_confirmed = confirmed.clone();
        }
    }
}

/// Bring this installation's skin and the account's into agreement, once (at sign-in
/// and when the app starts already signed in; never on a timer).
pub async fn sync_skin(api: &Api, credential: &Credential, options: &ThemeOptions) -> ThemeChange {
    let mut change = ThemeChange {
        skin: None,
        skin_confirmed: None,
    };

    if !options.skin.eq_ignore_ascii_case(&options.skin_confirmed) {
        if let Ok(Some(saved)) = api.set_theme(credential, &options.skin).await {
            change.skin_confirmed = Some(saved);
        }
        return change;
    }

    let Ok(Some(remote)) = api.get_theme(credential).await else {
        return change;
    };

    // Not upstream: nothing is recorded for a skin this build cannot paint. An older
    // client's inability to draw it is no reason to push the old value back over a choice
    // made online, and that is what recording it did: the skin on screen was another one
    // than the confirmed one, as if it had been picked here, and the next start sent it.
    if is_known_skin(&remote) {
        change.skin_confirmed = Some(remote.clone());
        change.skin = Some(remote);
    }
    change
}

/// Push the skin just picked here. Only `skin_confirmed` can change.
pub async fn push_skin(api: &Api, credential: &Credential, options: &ThemeOptions) -> ThemeChange {
    let mut change = ThemeChange {
        skin: None,
        skin_confirmed: None,
    };
    if options.skin.eq_ignore_ascii_case(&options.skin_confirmed) {
        return change;
    }
    if let Ok(Some(saved)) = api.set_theme(credential, &options.skin).await {
        change.skin_confirmed = Some(saved);
    }
    change
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// A stand-in for `/api/theme` on 127.0.0.1 that holds one account's skin, and the
    /// requests it got.
    async fn stand_in(skin: &str) -> (Credential, Arc<Mutex<(String, Vec<String>)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let held = Arc::new(Mutex::new((skin.to_string(), Vec::new())));
        let served = held.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = String::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buffer).await.unwrap_or(0);
                    request.push_str(&String::from_utf8_lossy(&buffer[..n]));
                    if n == 0 || request.ends_with("\r\n\r\n") || request.ends_with('}') {
                        break;
                    }
                }
                let answer = {
                    let mut held = served.lock().unwrap();
                    held.1.push(request.split(' ').next().unwrap().to_string());
                    if let Some((_, body)) = request.split_once("{\"theme\":\"") {
                        held.0 = body.trim_end_matches("\"}").to_string();
                    }
                    format!("{{\"theme\":\"{}\"}}", held.0)
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        (Credential::new(origin, "token-0123456789"), held)
    }

    /// A skin the website has and this build does not know yet (the server is updated
    /// first) stays the account's. It was noted as confirmed, so the skin on screen read as
    /// one picked here, and the next start sent it over the choice made on the website.
    #[tokio::test]
    async fn a_skin_this_build_cannot_paint_is_left_alone() {
        let api = Api::new("0.7.7").unwrap();
        let (credential, held) = stand_in("aurora").await;
        let mut options = ThemeOptions {
            skin: "paper".into(),
            skin_confirmed: "paper".into(),
            ..ThemeOptions::default()
        };
        for start in 1..=3 {
            sync_skin(&api, &credential, &options)
                .await
                .apply(&mut options);
            assert_eq!(held.lock().unwrap().0, "aurora", "start {start}");
            assert_eq!(options.skin, "paper");
        }
        // One picked here still goes to the account.
        options.set_skin("deco");
        push_skin(&api, &credential, &options)
            .await
            .apply(&mut options);
        assert_eq!(held.lock().unwrap().0, "deco");
        assert_eq!(options.skin_confirmed, "deco");
        let requests = held.lock().unwrap().1.clone();
        assert_eq!(requests, ["GET", "GET", "GET", "PUT"]);
    }
}

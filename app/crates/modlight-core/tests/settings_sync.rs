//! Settings sync rounds (`modlight_core::sync::run_round`) against a stand-in for
//! `/api/client-settings` that stores the document the way the real server does: in a
//! Postgres `jsonb` column, printed back through JavaScript's `JSON.parse` and
//! `JSON.stringify`. So what comes back is the same content as what was sent, but with
//! every object's members in jsonb's order (shorter names first, then by bytes) and every
//! number as JavaScript prints it (`3.0` comes back as `3`). The reference server on
//! 127.0.0.1:8420 answers `{"app":...,"schema":1}` for a document PUT as
//! `{"schema":1,"app":...}`.
//!
//! Hermetic: the stand-in runs on 127.0.0.1 inside the test.

use std::sync::{Arc, Mutex};

use modlight_api::{Api, Credential, SettingsAnswer};
use modlight_core::config::AppConfig;
use modlight_core::sync::document;
use modlight_core::sync::{SyncAction, SyncEnd, SyncState, apply_report, run_round};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[path = "../../modlight-api/tests/common/mod.rs"]
mod common;

const TOKEN: &str = "settings-sync-token-0123456789";
const TAG: &str = "SyncTag";

/// What the stand-in holds: the row of one account.
#[derive(Default)]
struct Row {
    version: i64,
    settings: Map<String, Value>,
    puts: u32,
}

/// jsonb's member order (`lengthCompareJsonbString`: length first, then bytes) and
/// JavaScript's numbers, all the way down.
fn as_stored(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.len().cmp(&b.len()).then(a.as_bytes().cmp(b.as_bytes())));
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), as_stored(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(as_stored).collect()),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 => {
                json!(f as i64)
            }
            _ => value.clone(),
        },
        other => other.clone(),
    }
}

fn shape(row: &Row) -> String {
    json!({
        "client": "desktop",
        "version": row.version,
        "settings": as_stored(&Value::Object(row.settings.clone())),
        "updatedAt": null,
        "limitBytes": 262144,
    })
    .to_string()
}

async fn serve(listener: TcpListener, row: Arc<Mutex<Row>>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let row = row.clone();
        tokio::spawn(async move {
            let mut data = Vec::new();
            let mut buf = [0u8; 8192];
            let head_end = loop {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                data.extend_from_slice(&buf[..n]);
                if let Some(p) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p;
                }
            };
            let head = String::from_utf8_lossy(&data[..head_end]).to_string();
            let header = |name: &str| {
                head.lines().find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                })
            };
            let length: usize = header("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            while data.len() < head_end + 4 + length {
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
            }
            let body = data[head_end + 4..].to_vec();
            let line = head.lines().next().unwrap_or_default().to_string();

            let (status, text) = if header("x-api-key").as_deref() != Some(TOKEN) {
                (401, r#"{"message":"Unauthorized"}"#.to_string())
            } else if line.starts_with("GET /api/client-settings?client=desktop ") {
                (200, shape(&row.lock().unwrap()))
            } else if line.starts_with("PUT /api/client-settings?client=desktop ") {
                let envelope: Value = serde_json::from_slice(&body).unwrap();
                let expected = envelope["version"]
                    .as_i64()
                    .expect("a write states its version");
                let settings = envelope["settings"].as_object().unwrap().clone();
                let mut row = row.lock().unwrap();
                if expected != row.version {
                    (409, shape(&row))
                } else {
                    row.version += 1;
                    row.puts += 1;
                    // What the column keeps is the parsed document, printed back later.
                    row.settings = match as_stored(&Value::Object(settings)) {
                        Value::Object(map) => map,
                        _ => unreachable!(),
                    };
                    (200, shape(&row))
                }
            } else {
                (404, "{}".to_string())
            };
            let reason = match status {
                200 => "OK",
                401 => "Unauthorized",
                409 => "Conflict",
                _ => "Not Found",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
    }
}

/// One installation: its settings and what survives between its rounds.
struct Machine {
    config: AppConfig,
    state: SyncState,
    /// What the last round came to.
    end: Option<SyncEnd>,
}

impl Machine {
    fn new(values: Value) -> Machine {
        let mut config = AppConfig::in_memory();
        if let Value::Object(map) = values {
            for (k, v) in map {
                config.set(&k, v);
            }
        }
        Machine {
            config,
            state: SyncState::default(),
            end: None,
        }
    }

    /// One round as the app runs it: build, ask, apply (no settings window open).
    async fn round(&mut self, api: &Api, credential: &Credential) -> Option<SyncAction> {
        let local = document::build(&self.config);
        let marker = document::marker(&self.config);
        self.config.set_cloud_marker(&marker);
        let report = run_round(
            api,
            credential,
            TAG,
            &local,
            &marker,
            &mut self.state,
            None,
            "test",
        )
        .await;
        assert!(
            apply_report(&mut self.config, &report.apply, false),
            "nothing blocks an apply here"
        );
        self.end = Some(report.end);
        report.plan.map(|plan| plan.action)
    }
}

async fn stand_in() -> (Api, Credential, Arc<Mutex<Row>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let row = Arc::new(Mutex::new(Row::default()));
    tokio::spawn(serve(listener, row.clone()));
    (
        Api::new("0.7.7").unwrap(),
        Credential::new(origin, TOKEN),
        row,
    )
}

fn settings() -> Value {
    json!({
        "Language": "English",
        "ShowTray": true,
        "ModlightLibraryPanel": true,
        "DefaultTaskSettings": {
            "UseDefaultGeneralSettings": false,
            "GeneralSettings": {
                "PlaySoundAfterCapture": true,
                // What the Mac's number boxes write for a value with decimals.
                "ToastWindowDuration": 3.0
            },
            "AfterCaptureJob": "CopyImageToClipboard, SaveImageToFile, UploadImageToHost"
        }
    })
}

/// After a machine's settings reached the server, nothing more should move: the server
/// holds what the machine holds. A digest of the document's bytes never matches the
/// copy the server hands back (other member order, `3` for `3.0`), so every round used
/// to look like "the server moved" (adopt) and the next like "a local change" (push),
/// forever: a write to the account every other round.
#[tokio::test]
async fn a_machine_in_step_with_the_server_sends_nothing_more() {
    let (api, credential, row) = stand_in().await;
    let mut machine = Machine::new(settings());

    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Seed)
    );
    assert_eq!(row.lock().unwrap().version, 1);

    for round in 2..=6 {
        let action = machine.round(&api, &credential).await;
        assert!(
            matches!(action, Some(SyncAction::Nothing | SyncAction::Confirm)),
            "round {round}: {action:?}; the server holds this machine's own document"
        );
    }
    assert_eq!(row.lock().unwrap().puts, 1, "only the seed was written");
    assert_eq!(row.lock().unwrap().version, 1);
}

/// What a round came to is told on the account page; it was in the debug log alone, so a
/// sync that had stopped looked like one that works.
#[tokio::test]
async fn a_round_says_what_it_came_to() {
    let (api, credential, row) = stand_in().await;
    let mut machine = Machine::new(settings());
    machine.round(&api, &credential).await;
    assert_eq!(machine.end, Some(SyncEnd::InStep));

    // Written by a build that knows more than this one.
    let mine = row.lock().unwrap().settings.clone();
    row.lock()
        .unwrap()
        .settings
        .insert("schema".into(), json!(99));
    machine.round(&api, &credential).await;
    assert_eq!(machine.end, Some(SyncEnd::Newer));
    row.lock().unwrap().settings = mine;

    let stranger = Credential::new(credential.host.clone(), "another-token");
    machine.round(&api, &stranger).await;
    assert_eq!(machine.end, Some(SyncEnd::Refused));
    // Not asked again, and still refused.
    machine.round(&api, &credential).await;
    assert_eq!(machine.end, Some(SyncEnd::Refused));
    machine.state.refused = false;
    machine.round(&api, &credential).await;
    assert_eq!(machine.end, Some(SyncEnd::InStep));

    let nobody = Credential::new("http://127.0.0.1:9", TOKEN);
    machine.round(&api, &nobody).await;
    assert_eq!(machine.end, Some(SyncEnd::Unreachable));
}

/// A change made on one machine must reach the other, not be pushed over by it. The
/// second machine adopts the first one's document; when the first then changes
/// something, the second must take the change at its next round. With a digest of the
/// bytes, the machine that had just adopted saw its own (unchanged) settings as an
/// unsent change and pushed them over the other machine's.
#[tokio::test]
async fn a_change_made_elsewhere_is_taken_not_overwritten() {
    let (api, credential, row) = stand_in().await;
    let mut first = Machine::new(settings());
    let mut second = Machine::new(json!({ "Language": "English" }));

    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Seed));
    // A fresh installation takes the account's settings (the fresh-install guard).
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(second.config.get("ShowTray"), Some(&json!(true)));

    // The first machine changes its language and sends it.
    first.config.set("Language", json!("Polish"));
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Push));
    assert_eq!(
        row.lock().unwrap().settings["app"]["Language"],
        json!("Polish")
    );

    // The second machine has changed nothing since it adopted: it takes the change.
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(
        row.lock().unwrap().settings["app"]["Language"],
        json!("Polish"),
        "the change made on the first machine is still the account's"
    );
    assert_eq!(second.config.get("Language"), Some(&json!("Polish")));

    // And from then on both are quiet.
    for _ in 0..3 {
        let a = first.round(&api, &credential).await;
        let b = second.round(&api, &credential).await;
        assert!(
            matches!(a, Some(SyncAction::Nothing | SyncAction::Confirm)),
            "{a:?}"
        );
        assert!(
            matches!(b, Some(SyncAction::Nothing | SyncAction::Confirm)),
            "{b:?}"
        );
    }
    assert_eq!(
        row.lock().unwrap().settings["app"]["Language"],
        json!("Polish")
    );
}

/// An installation updated from a build that wrote markers as digests of bytes: it had
/// adopted the account's settings (its marker is the digest of the server's copy as it
/// came back) and changed nothing since, while another machine sent a change. Its first
/// round after the update must take that change, not read its own unchanged settings as
/// a change and push them over it.
#[tokio::test]
async fn a_marker_from_an_earlier_build_does_not_push_over_a_newer_document() {
    use sha2::Digest as _;

    let (api, credential, row) = stand_in().await;
    let mut first = Machine::new(settings());
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Seed));

    // The earlier build's state after adopting version 1: the content, and the digest
    // of the server's answer as it came back.
    let answer = as_stored(&Value::Object(row.lock().unwrap().settings.clone()));
    let mut second = Machine::new(Value::Object(answer["app"].as_object().unwrap().clone()));
    second
        .config
        .set_cloud_marker(&modlight_core::config::CloudMarker {
            account: modlight_core::sync::account_key(&credential.host, TAG),
            version: 1,
            digest: hex::encode(sha2::Sha256::digest(serde_json::to_vec(&answer).unwrap())),
        });

    first.config.set("Language", json!("Polish"));
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Push));

    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(
        row.lock().unwrap().settings["app"]["Language"],
        json!("Polish")
    );
    assert_eq!(second.config.get("Language"), Some(&json!("Polish")));
}

/// A profile the C# app wrote, or one that took a document of its: every member is there,
/// and the default task settings carry switches that mean nothing in them.
fn settings_of_the_csharp_app() -> Value {
    let mut all = Map::new();
    for member in document::APP_MEMBERS {
        all.insert((*member).to_string(), json!(1));
    }
    all.insert("Language".into(), json!("English"));
    all.insert(
        "DefaultTaskSettings".into(),
        json!({
            "UseDefaultGeneralSettings": true,
            "GeneralSettings": {"PlaySoundAfterCapture": true},
            "UseDefaultImageSettings": true,
            "ImageSettings": {"ImageJPEGQuality": 90},
            "UseDefaultCaptureSettings": true,
            "CaptureSettings": {"FFmpegOptions": {"CLIPath": "/ffmpeg"}, "ShowCursor": true}
        }),
    );
    Value::Object(all)
}

/// Both machines ask in turn, and nobody has anything left to send.
async fn both_are_quiet(first: &mut Machine, second: &mut Machine, api: &Api, to: &Credential) {
    for _ in 0..3 {
        for machine in [&mut *first, &mut *second] {
            let action = machine.round(api, to).await;
            assert!(
                matches!(action, Some(SyncAction::Nothing | SyncAction::Confirm)),
                "{action:?}"
            );
        }
    }
}

/// The settings are reset on one computer while a second one is in step with it. The
/// reset's document holds hardly a member, and the second computer kept every setting the
/// document did not name, took them for a change of its own and sent them back: a quarter
/// of an hour later the reset was undone on both.
#[tokio::test]
async fn a_reset_on_one_machine_is_not_undone_by_the_other() {
    let (api, credential, row) = stand_in().await;
    let mut chosen = settings();
    chosen["UploadLimit"] = json!(2);
    let mut first = Machine::new(chosen);
    let mut second = Machine::new(json!({
        "DefaultTaskSettings": {
            "OverrideScreenshotsFolder": true,
            "ScreenshotsFolder": "/Users/x/Work",
            "GeneralSettings": {"UseCustomCaptureSound": true, "CustomCaptureSoundPath": "/a.wav"}
        },
        "ScreenRecordRegion": "1, 2, 3, 4"
    }));
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Seed));
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(second.config.get("UploadLimit"), Some(&json!(2)));
    both_are_quiet(&mut first, &mut second, &api, &credential).await;

    // `reload_settings_files`: the defaults, and the note of what was in common.
    let in_common = first.config.cloud_marker();
    first.config = AppConfig::in_memory();
    first.config.set("Language", json!("Polish"));
    first.config.set_cloud_marker(&in_common);
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Push));
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(second.config.get("Language"), Some(&json!("Polish")));
    assert_eq!(second.config.get("UploadLimit"), None, "the default again");
    assert_eq!(
        second.config.get("DefaultTaskSettings"),
        Some(&json!({
            "OverrideScreenshotsFolder": true,
            "ScreenshotsFolder": "/Users/x/Work",
            "GeneralSettings": {"UseCustomCaptureSound": true, "CustomCaptureSoundPath": "/a.wav"}
        })),
        "what never travels stays"
    );
    assert_eq!(
        second.config.get("ScreenRecordRegion"),
        Some(&json!("1, 2, 3, 4"))
    );
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
    assert_eq!(
        row.lock().unwrap().settings["app"],
        json!({"Language": "Polish"}),
        "the account holds the reset settings"
    );
}

/// The first time an installation meets the account, what it holds and the account's
/// document does not name stays, and becomes the account's.
#[tokio::test]
async fn a_machine_that_joins_keeps_what_the_account_does_not_name() {
    let (api, credential, row) = stand_in().await;
    let mut first = Machine::new(json!({"Language": "Polish"}));
    let mut second = Machine::new(json!({"Language": "English", "UploadLimit": 2}));
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Seed));
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(second.config.get("Language"), Some(&json!("Polish")));
    assert_eq!(second.config.get("UploadLimit"), Some(&json!(2)));
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Push)
    );
    assert_eq!(
        first.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
    assert_eq!(
        row.lock().unwrap().settings["app"],
        json!({"Language": "Polish", "UploadLimit": 2})
    );
}

/// The General, Image, Capture, Upload, Actions, Tools and Advanced pages of the default
/// task settings, on an installation that has the C# app's settings: its default task
/// settings say "use the default settings" of themselves, so their pages were left out of
/// every document, and a change made on them never reached the other computer.
#[tokio::test]
async fn the_pages_of_the_default_task_travel_after_the_csharp_app() {
    let (api, credential, row) = stand_in().await;
    let mut first = Machine::new(settings_of_the_csharp_app());
    let mut second = Machine::new(json!({}));
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Seed));
    second.round(&api, &credential).await;
    both_are_quiet(&mut first, &mut second, &api, &credential).await;

    first.config.values_mut()["DefaultTaskSettings"]["ImageSettings"]["ImageJPEGQuality"] =
        json!(55);
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Push));
    let sent = row.lock().unwrap().settings["app"]["DefaultTaskSettings"].clone();
    assert_eq!(sent["ImageSettings"], json!({"ImageJPEGQuality": 55}));
    assert_eq!(
        sent["CaptureSettings"],
        json!({"ShowCursor": true, "FFmpegOptions": {}}),
        "without this machine's ffmpeg"
    );
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(
        second.config.get("DefaultTaskSettings").unwrap()["ImageSettings"],
        json!({"ImageJPEGQuality": 55})
    );
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
}

/// With those pages would go the microphone, the camera, an area of the screen and a window
/// of one computer, and the programs of its actions by their paths: on the other one a
/// recording that does not start, and its own actions gone. They stay where they are.
#[tokio::test]
async fn devices_and_programs_stay_on_their_machine() {
    let (api, credential, row) = stand_in().await;
    let of = |microphone: &str, program: &str| {
        let mut all = settings_of_the_csharp_app();
        let defaults = all["DefaultTaskSettings"].as_object_mut().unwrap();
        defaults["CaptureSettings"] = json!({
            "ShowCursor": true,
            "CaptureCustomRegion": microphone,
            "CaptureCustomWindow": program,
            "FFmpegOptions": {
                "CLIPath": program, "VideoSource": microphone, "AudioSource": microphone,
                "UseCustomCommands": true, "CustomCommands": program, "x264_CRF": 28
            }
        });
        defaults.insert("UseDefaultActions".into(), json!(true));
        defaults.insert("ExternalPrograms".into(), json!([{"Path": program}]));
        all
    };
    let (mac, pc) = (
        of("MacBook Microphone", "/Applications/A.app"),
        of("Realtek", "C:\\b.exe"),
    );
    let mut first = Machine::new(mac.clone());
    let mut second = Machine::new(pc.clone());
    first.round(&api, &credential).await;
    second.round(&api, &credential).await;
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
    first.config.values_mut()["DefaultTaskSettings"]["CaptureSettings"]["FFmpegOptions"]["x264_CRF"] =
        json!(20);
    assert_eq!(first.round(&api, &credential).await, Some(SyncAction::Push));
    assert_eq!(
        second.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
    for (machine, before) in [(&first, mac), (&second, pc)] {
        let mut expected = before["DefaultTaskSettings"].clone();
        expected["CaptureSettings"]["FFmpegOptions"]["x264_CRF"] = json!(20);
        assert_eq!(
            machine.config.get("DefaultTaskSettings"),
            Some(&expected),
            "only the quality came over"
        );
    }
    let sent = Value::Object(row.lock().unwrap().settings.clone()).to_string();
    for own in ["Microphone", "Realtek", "A.app", "b.exe", "VideoSource"] {
        assert!(!sent.contains(own), "{own} was sent");
    }

    // A build up to 0.12 still sends its devices: they are not taken, and not answered.
    {
        let mut row = row.lock().unwrap();
        let mut theirs = Value::Object(row.settings.clone());
        theirs["app"]["Language"] = json!("Polish");
        theirs["app"]["DefaultTaskSettings"]["CaptureSettings"]["FFmpegOptions"]["AudioSource"] =
            json!("Headset");
        row.settings = theirs.as_object().unwrap().clone();
        row.version += 1;
    }
    let puts = row.lock().unwrap().puts;
    for machine in [&mut first, &mut second] {
        let action = machine.round(&api, &credential).await;
        assert_eq!(action, Some(SyncAction::Adopt));
    }
    both_are_quiet(&mut first, &mut second, &api, &credential).await;
    assert_eq!(first.config.get("Language"), Some(&json!("Polish")));
    let capture = &first.config.get("DefaultTaskSettings").unwrap()["CaptureSettings"];
    assert_eq!(
        capture["FFmpegOptions"]["AudioSource"],
        json!("MacBook Microphone")
    );
    assert_eq!(row.lock().unwrap().puts, puts);
}

/// The first round after an update from a build that sent the devices of the default task:
/// its marker names the document with them. No change of this machine either.
#[tokio::test]
async fn an_update_does_not_take_the_devices_for_a_change() {
    let (api, credential, row) = stand_in().await;
    let values = json!({
        "Language": "English",
        "DefaultTaskSettings": {
            "CaptureSettings": {"ShowCursor": false, "FFmpegOptions": {"AudioSource": "Headset"}}
        }
    });
    let mut machine = Machine::new(values.clone());
    machine.round(&api, &credential).await;
    let before = json!({"schema": document::SCHEMA, "app": values});
    let today = machine.config.cloud_marker();
    let mut marker = today.clone();
    marker.digest = document::digest(before.as_object());
    assert_ne!(marker, today);
    machine.config.set_cloud_marker(&marker);
    assert_eq!(document::marker(&machine.config), today);
    // Another machine sent a change before this one was updated.
    {
        let mut row = row.lock().unwrap();
        row.settings["app"]["Language"] = json!("Polish");
        row.version += 1;
    }
    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(machine.config.get("Language"), Some(&json!("Polish")));
    assert_eq!(row.lock().unwrap().puts, 1, "only the seed was written");

    // A real change made before the update is one still.
    machine.config.set_cloud_marker(&marker);
    machine.config.set("UploadLimit", json!(3));
    assert_eq!(document::marker(&machine.config), marker);
}

/// The C# app and this one up to 0.12 leave those pages out of what they send. Their
/// document changes nothing on the pages here, and is not answered with another push:
/// the two would send in turn for ever.
#[tokio::test]
async fn a_document_without_the_default_pages_is_taken_and_left_alone() {
    let (api, credential, row) = stand_in().await;
    let mut machine = Machine::new(settings_of_the_csharp_app());
    machine.round(&api, &credential).await;

    let mut theirs = Value::Object(row.lock().unwrap().settings.clone());
    theirs["app"]["Language"] = json!("Polish");
    for page in ["GeneralSettings", "ImageSettings", "CaptureSettings"] {
        let defaults = theirs["app"]["DefaultTaskSettings"].as_object_mut();
        defaults.unwrap().remove(page);
    }
    {
        let mut row = row.lock().unwrap();
        row.settings = theirs.as_object().unwrap().clone();
        row.version += 1;
    }
    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(machine.config.get("Language"), Some(&json!("Polish")));
    let defaults = machine.config.get("DefaultTaskSettings").unwrap().clone();
    assert_eq!(defaults["ImageSettings"], json!({"ImageJPEGQuality": 90}));
    for round in 0..3 {
        let action = machine.round(&api, &credential).await;
        assert_eq!(action, Some(SyncAction::Nothing), "round {round}");
    }

    // A page changed here is a change to send all the same.
    machine.config.values_mut()["DefaultTaskSettings"]["ImageSettings"]["ImageJPEGQuality"] =
        json!(55);
    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Push)
    );
}

/// The first round after an update from a build that left those pages out: its marker names
/// the document without them. It is no change of this machine, which would be pushed over
/// whatever another one sent meanwhile.
#[tokio::test]
async fn an_update_does_not_take_the_default_pages_for_a_change() {
    let (api, credential, row) = stand_in().await;
    let mut machine = Machine::new(settings_of_the_csharp_app());
    machine.round(&api, &credential).await;
    let mut before = Value::Object(row.lock().unwrap().settings.clone());
    for page in ["GeneralSettings", "ImageSettings", "CaptureSettings"] {
        let defaults = before["app"]["DefaultTaskSettings"].as_object_mut();
        defaults.unwrap().remove(page);
    }
    let before = before.as_object().unwrap().clone();
    let mut marker = machine.config.cloud_marker();
    marker.digest = document::digest(Some(&before));
    machine.config.set_cloud_marker(&marker);
    row.lock().unwrap().settings = before.clone();

    // Nothing moved: nothing is sent, and the marker is today's from now on.
    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Nothing)
    );
    assert_eq!(
        machine.config.cloud_marker().digest,
        document::digest(Some(&document::build(&machine.config)))
    );

    // Another machine sent a change before this one was updated.
    machine.config.set_cloud_marker(&marker);
    {
        let mut row = row.lock().unwrap();
        row.settings["app"]["Language"] = json!("Polish");
        row.version += 1;
    }
    assert_eq!(
        machine.round(&api, &credential).await,
        Some(SyncAction::Adopt)
    );
    assert_eq!(machine.config.get("Language"), Some(&json!("Polish")));
    assert_eq!(row.lock().unwrap().puts, 1, "only the seed was written");
}

/// The reference server on 127.0.0.1:8420 (`docs/PORT.md` section 4), with the QA
/// account of `_wzorzec/qa-accounts.env` (or the file `MODLIGHT_QA_ENV` names); skipped
/// without it. Writes nothing: a machine that takes the account's settings and changes
/// nothing must never push them back. With a digest of the bytes it pushed on its third
/// round, because the server's copy never matched its own.
#[tokio::test]
async fn against_the_reference_server_a_quiet_machine_writes_nothing() {
    let Some(token) = qa_token("QA_APP1_TOKEN_WRITE") else {
        eprintln!("reference server test skipped: no qa-accounts.env");
        return;
    };
    let api = Api::new("0.7.7").unwrap();
    let credential = Credential::new(common::server(), token);
    // An account without settings yet takes the first machine's, once.
    let empty = match api.client_settings(&credential, None).await.unwrap() {
        SettingsAnswer::Document(document) => document.version == 0,
        other => panic!("{other:?}"),
    };
    let mut machine = Machine::new(json!({}));
    for round in 1..=4 {
        let action = machine.round(&api, &credential).await;
        if round == 1 && empty && action == Some(SyncAction::Seed) {
            continue;
        }
        assert!(
            !matches!(action, Some(SyncAction::Push | SyncAction::Seed)),
            "round {round}: {action:?}; nothing changed on this machine"
        );
    }
}

fn qa_token(key: &str) -> Option<String> {
    let path = std::env::var_os("MODLIGHT_QA_ENV")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let mut dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            loop {
                let candidate = dir.join("_wzorzec").join("qa-accounts.env");
                if candidate.is_file() {
                    return Some(candidate);
                }
                if !dir.pop() {
                    return None;
                }
            }
        })?;
    std::fs::read_to_string(path)
        .ok()?
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once('=')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
}

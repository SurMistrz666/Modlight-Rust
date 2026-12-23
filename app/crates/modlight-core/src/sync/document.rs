//! What travels to the account's cloud settings, and what does not
//! (`ModlightSettingsDocument.cs`).
//!
//! An ALLOWLIST of `ApplicationConfig` members: anything not named here stays on the
//! machine. No credential is in it (the token is not even in this file), no path, no
//! window position, no proxy password, no AI keys, and not the skin, which has its own
//! endpoint. The document is `{"schema":1,"app":{...},"hotkeys":{...}}`, the same shape
//! the Windows client sends, so both share one row per account.

use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::config::{AppConfig, CloudMarker};

/// The shape of the document. A client meeting a newer schema does nothing at all.
pub const SCHEMA: i64 = 1;

/// `ApplicationConfig` members that travel with the account, in upstream's order.
pub const APP_MEMBERS: &[&str] = &[
    "DefaultTaskSettings",
    "QuickTaskPresets",
    "Language",
    "ShowTray",
    "SilentRun",
    "TrayIconProgressEnabled",
    "TaskbarProgressEnabled",
    "TrayLeftClickAction",
    "TrayLeftDoubleClickAction",
    "TrayMiddleClickAction",
    "AutoCheckUpdate",
    "SaveImageSubFolderPattern",
    "SaveImageSubFolderPatternWindow",
    "AutoCleanupBackupFiles",
    "AutoCleanupLogFiles",
    "CleanupKeepFileCount",
    "ShowThumbnailTitle",
    "ThumbnailTitleLocation",
    "ThumbnailSize",
    "ThumbnailClickAction",
    "ModlightLibraryPanel",
    "ModlightFoldersSection",
    "ModlightFilesSection",
    "ClipboardContentFormats",
    "UploadLimit",
    "BufferSizePower",
    "MaxUploadFailRetry",
    "HistorySaveTasks",
    "HistoryCheckURL",
    "RecentTasksSave",
    "RecentTasksMaxCount",
    "RecentTasksShowInMainWindow",
    "RecentTasksShowInTrayMenu",
    "RecentTasksTrayMenuMostRecentFirst",
    "HistorySettings",
    "ImageHistorySettings",
    "DontShowPrintSettingsDialog",
    "AutoCaptureRepeatTime",
    "AutoCaptureMinimizeToTray",
    "AutoCaptureWaitUpload",
    "RecentColors",
    "DownloadDestination",
    "DownloadMediaKind",
    "DownloadVideoQuality",
    "DownloadAudioFormat",
    "BinaryUnits",
    "ShowMostRecentTaskFirst",
    "WorkflowsOnlyShowEdited",
    "TrayAutoExpandCaptureMenu",
    "SaveSettingsAfterTaskCompleted",
    "DevMode",
    "DisableHotkeys",
    "DisableHotkeysOnFullscreen",
    "HotkeyRepeatLimit",
    "ShowClipboardContentViewer",
    "DefaultClipboardCopyImageFillBackground",
    "UseAlternativeClipboardCopyImage",
    "UseAlternativeClipboardGetImage",
    "RotateImageByExifOrientationData",
    "PNGStripColorSpaceInformation",
    "URLEncodeIgnoreEmoji",
    "ShowMultiUploadWarning",
    "ShowLargeFileSizeWarning",
    "DropSize",
    "DropOffset",
    "DropAlignment",
    "DropOpacity",
    "DropHoverOpacity",
];

/// Nodes of `TaskSettings.ToolsSettings` that travel (AIOptions carries API keys).
const TOOLS_MEMBERS: &[&str] = &[
    "ScreenColorPickerOptions",
    "PinToScreenOptions",
    "ImageCombinerOptions",
    "BorderlessWindowSettings",
    "BackgroundRemoverOptions",
    "UseLegacyImageEditor",
    "ShowImageEditorSelector",
];

/// Members of a TaskSettings node that name a place on one machine.
const TASK_SETTINGS_PATHS: &[&str] = &["OverrideScreenshotsFolder", "ScreenshotsFolder"];

/// Sound file paths, with the switches that turn them on (they go together).
const GENERAL_SOUND_PATHS: &[&str] = &[
    "UseCustomCaptureSound",
    "CustomCaptureSoundPath",
    "UseCustomTaskCompletedSound",
    "CustomTaskCompletedSoundPath",
    "UseCustomActionCompletedSound",
    "CustomActionCompletedSoundPath",
    "UseCustomErrorSound",
    "CustomErrorSoundPath",
];

/// Where ffmpeg is on one machine.
const FFMPEG_PATHS: &[&str] = &["OverrideCLIPath", "CLIPath"];

/// Not upstream: members of the default task's `CaptureSettings` that name an area of one
/// machine's screens or one of its windows, and of its `FFmpegOptions` that name its devices
/// or are a command written for them. A microphone that is not there is a recording that does
/// not start. (Upstream never sends these: see [`build`]. A hotkey's travel, as upstream's.)
const CAPTURE_PLACES: &[&str] = &["CaptureCustomRegion", "CaptureCustomWindow"];
const FFMPEG_DEVICES: &[&str] = &[
    "VideoSource",
    "AudioSource",
    "UseCustomCommands",
    "CustomCommands",
];

/// Sections that do not travel while their switch says "use the defaults".
const DEFAULTED_SECTIONS: &[(&str, &str)] = &[
    ("UseDefaultGeneralSettings", "GeneralSettings"),
    ("UseDefaultImageSettings", "ImageSettings"),
    ("UseDefaultCaptureSettings", "CaptureSettings"),
    ("UseDefaultUploadSettings", "UploadSettings"),
    ("UseDefaultActions", "ExternalPrograms"),
    ("UseDefaultToolsSettings", "ToolsSettings"),
    ("UseDefaultAdvancedSettings", "AdvancedSettings"),
];

/// Everything this machine would send.
pub fn build(config: &AppConfig) -> Map<String, Value> {
    let mut document = with_places(config);
    if let Some(app) = document.get_mut("app").and_then(Value::as_object_mut) {
        strip_places(app);
    }
    document
}

/// The note of what this machine and the account last had in common, in today's words.
///
/// Builds up to 0.12 sent the devices of the default task too ([`strip_places`]). When the
/// note names what this machine holds with them, nothing has changed here since: read as a
/// change, the first round after the update would push over whatever another machine sent.
pub fn marker(config: &AppConfig) -> CloudMarker {
    let mut marker = config.cloud_marker();
    let then = with_places(config);
    if confirmed_digest(&marker.digest, &then, &Map::new(), false) == digest(Some(&then)) {
        marker.digest = digest(Some(&build(config)));
    }
    marker
}

/// [`build`], still with what [`strip_places`] takes out of it.
fn with_places(config: &AppConfig) -> Map<String, Value> {
    let mut app = Map::new();
    for member in APP_MEMBERS {
        if let Some(value) = config.get(member) {
            app.insert((*member).to_string(), value.clone());
        }
    }
    if let Some(Value::Object(defaults)) = app.get_mut("DefaultTaskSettings") {
        // Not upstream: with their sections. The C# app writes its switches here too, and
        // they are on: "use the defaults" of the defaults, which means nothing. Read as a
        // hotkey's, they left out every page of the default task but its lists of tasks, on
        // any installation that has the C# app's settings or took a document of its.
        //
        // The actions stay out where they always did: they are programs by their paths, and
        // a list takes the place of a list, so a Mac's would wipe those of a PC.
        if uses_defaults(defaults, "UseDefaultActions") {
            defaults.remove("ExternalPrograms");
        }
        strip_machine_members(defaults);
    }

    let mut document = Map::new();
    document.insert("schema".into(), json!(SCHEMA));
    document.insert("app".into(), Value::Object(app));

    // Absent rather than empty when there is no hotkeys document: an empty list is a real
    // configuration (somebody deleted every hotkey) and must never be sent by accident.
    if let Some(hotkeys) = config.hotkeys() {
        let mut hotkeys = hotkeys.clone();
        if let Some(Value::Array(list)) = hotkeys.get_mut("Hotkeys") {
            for entry in list.iter_mut() {
                if let Some(Value::Object(task)) = entry.get_mut("TaskSettings") {
                    normalize_task_settings(task);
                }
            }
        }
        document.insert("hotkeys".into(), Value::Object(hotkeys));
    }
    document
}

/// Strip a TaskSettings node to what may travel, and to one canonical form.
pub fn normalize_task_settings(task: &mut Map<String, Value>) {
    for (flag, member) in DEFAULTED_SECTIONS {
        if uses_defaults(task, flag) {
            task.remove(*member);
        }
    }
    strip_machine_members(task);
}

fn uses_defaults(task: &Map<String, Value>, flag: &str) -> bool {
    task.get(flag) == Some(&Value::Bool(true))
}

/// What of a TaskSettings node belongs to one machine, or is secret.
fn strip_machine_members(task: &mut Map<String, Value>) {
    for member in TASK_SETTINGS_PATHS {
        task.remove(*member);
    }

    if let Some(Value::Object(general)) = task.get_mut("GeneralSettings") {
        for member in GENERAL_SOUND_PATHS {
            general.remove(*member);
        }
    }

    if let Some(Value::Object(capture)) = task.get_mut("CaptureSettings")
        && let Some(Value::Object(ffmpeg)) = capture.get_mut("FFmpegOptions")
    {
        for member in FFMPEG_PATHS {
            ffmpeg.remove(*member);
        }
    }

    if let Some(Value::Object(tools)) = task.get_mut("ToolsSettings") {
        tools.retain(|name, _| TOOLS_MEMBERS.contains(&name.as_str()));
    }
}

/// Take out of an `app` document what of its default task belongs to one machine besides
/// ([`CAPTURE_PLACES`], [`FFMPEG_DEVICES`]).
fn strip_places(app: &mut Map<String, Value>) {
    let Some(Value::Object(capture)) = app
        .get_mut("DefaultTaskSettings")
        .and_then(|task| task.get_mut("CaptureSettings"))
    else {
        return;
    };
    for member in CAPTURE_PLACES {
        capture.remove(*member);
    }
    if let Some(Value::Object(ffmpeg)) = capture.get_mut("FFmpegOptions") {
        for member in FFMPEG_DEVICES {
            ffmpeg.remove(*member);
        }
    }
}

/// A short, stable name for the CONTENT of a document: lower-case hex SHA-256 of its
/// canonical form, every object's members sorted by name and every number written as
/// JavaScript writes it (see [`canonical`]).
///
/// Upstream hashes the document's bytes as built. The server keeps the document in a
/// Postgres `jsonb` column and hands it back through JavaScript, so its copy comes back
/// with every object's members in jsonb's own order and `3.0` as `3`: the digest of the
/// server's copy never equals the digest of the same settings built here. Every round
/// then read as "the server moved" (adopt), the next as "an unsent local change" (push),
/// for ever, and a machine that had just adopted pushed its settings over a change
/// another machine had made in between (`MACOS.md`, "Behaviour that differs on purpose").
pub fn digest(document: Option<&Map<String, Value>>) -> String {
    let Some(document) = document else {
        return String::new();
    };
    let bytes =
        serde_json::to_vec(&canonical(&Value::Object(document.clone()))).unwrap_or_default();
    hex::encode(Sha256::digest(&bytes))
}

/// The digest an earlier build wrote into the marker: the document's bytes as they are.
fn legacy_digest(document: &Map<String, Value>) -> String {
    let bytes = serde_json::to_vec(&Value::Object(document.clone())).unwrap_or_default();
    hex::encode(Sha256::digest(&bytes))
}

/// The form [`digest`] hashes: members sorted by name at every level (arrays keep their
/// order, which means something), and a number with nothing after the point written
/// without it, as JavaScript prints it and so as the server hands it back.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), canonical(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        Value::Number(number) => match number.as_f64() {
            Some(float)
                if number.is_f64()
                    && float.fract() == 0.0
                    && float.abs() < 9_223_372_036_854_775_808.0 =>
            {
                json!(float as i64)
            }
            _ => value.clone(),
        },
        other => other.clone(),
    }
}

/// The document as the server's `jsonb` column prints it: members ordered shorter name
/// first, then by bytes, at every level. Only for recognising a marker an earlier build
/// wrote after adopting (it hashed the server's copy as it came back).
fn jsonb_order(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.len().cmp(&b.len()).then(a.as_bytes().cmp(b.as_bytes())));
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), jsonb_order(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(jsonb_order).collect()),
        other => canonical(other),
    }
}

/// The marker's digest in today's form.
///
/// A marker an earlier build wrote holds the digest of a document's BYTES: of this
/// machine's document (after a push or a confirm) or of the server's copy (after an
/// adopt, when this machine took exactly that content). When it names the bytes of what
/// this machine holds now, in either order, or of the server's copy at the confirmed
/// version, it is the same fact as today's digest of that content, and is read as such:
/// otherwise the first round after an update would take an unchanged machine for one
/// holding a change, and push it over whatever another machine sent meanwhile.
pub fn confirmed_digest(
    marker_digest: &str,
    local: &Map<String, Value>,
    remote: &Map<String, Value>,
    remote_is_the_confirmed_version: bool,
) -> String {
    if marker_digest.is_empty() || marker_digest == digest(Some(local)) {
        return marker_digest.to_string();
    }
    // Up to 0.12 the default task settings were built without their sections.
    let without_sections = without_default_sections(local, None);
    for local_then in [local, &without_sections] {
        let as_stored = match jsonb_order(&Value::Object(local_then.clone())) {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        if marker_digest == digest(Some(local_then))
            || marker_digest == legacy_digest(local_then)
            || marker_digest == legacy_digest(&as_stored)
        {
            return digest(Some(local));
        }
    }
    if remote_is_the_confirmed_version && marker_digest == legacy_digest(remote) {
        return digest(Some(remote));
    }
    marker_digest.to_string()
}

/// `document` without the sections of the default task settings whose switch says "use the
/// defaults": the C# app and this one up to 0.12 do not send them. With `sent`, a document
/// of theirs, only those it leaves out.
fn without_default_sections(
    document: &Map<String, Value>,
    sent: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    fn defaults(document: &Map<String, Value>) -> Option<&Map<String, Value>> {
        document.get("app")?.get("DefaultTaskSettings")?.as_object()
    }
    let sent = sent.and_then(defaults);
    let mut document = document.clone();
    if let Some(Value::Object(task)) = document
        .get_mut("app")
        .and_then(|app| app.get_mut("DefaultTaskSettings"))
    {
        for (flag, member) in DEFAULTED_SECTIONS {
            if uses_defaults(task, flag) && !sent.is_some_and(|sent| sent.contains_key(*member)) {
                task.remove(*member);
            }
        }
    }
    document
}

/// Whether `local` says no more than `remote`: the same settings, but for the sections the
/// writer of `remote` leaves out ([`without_default_sections`]), the devices of its machine
/// ([`strip_places`]) and objects with nothing in them (what is left of a node whose other
/// members stay on this machine).
pub fn says_no_more(local: &Map<String, Value>, remote: &Map<String, Value>) -> bool {
    fn without_empty(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(name, value)| (name.clone(), without_empty(value)))
                    .filter(|(_, value)| value.as_object().is_none_or(|map| !map.is_empty()))
                    .collect(),
            ),
            other => canonical(other),
        }
    }
    let local = without_default_sections(local, Some(remote));
    let mut remote = remote.clone();
    if let Some(app) = remote.get_mut("app").and_then(Value::as_object_mut) {
        strip_places(app);
    }
    // Objects are equal whatever the order of their members.
    without_empty(&Value::Object(local)) == without_empty(&Value::Object(remote))
}

/// How many bytes the document would occupy on the server.
pub fn canonical_length(document: &Map<String, Value>) -> usize {
    serde_json::to_vec(&Value::Object(document.clone()))
        .map(|bytes| bytes.len())
        .unwrap_or(0)
}

/// `JObject.Merge` with arrays replaced wholesale and explicit nulls merged as values.
fn merge(target: &mut Map<String, Value>, content: &Map<String, Value>) {
    for (key, value) in content {
        match (target.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => merge(existing, incoming),
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Put an adopted `app` document onto this machine's configuration.
///
/// Merged onto THIS machine's values, member by member: a member the remote document
/// does not mention keeps its local value, and an object member is merged deeply, so a
/// field that never travels (a path, a key) survives. Returns whether anything applied.
pub fn apply_app(config: &mut AppConfig, remote_app: Option<&Map<String, Value>>) -> bool {
    let Some(remote_app) = remote_app else {
        return false;
    };
    // The devices of a machine whose build still sends them.
    let mut remote_app = remote_app.clone();
    strip_places(&mut remote_app);
    for member in APP_MEMBERS {
        let Some(remote) = remote_app.get(*member) else {
            continue;
        };
        let merged = match (config.get(member), remote) {
            (Some(Value::Object(local)), Value::Object(incoming)) => {
                let mut combined = local.clone();
                merge(&mut combined, incoming);
                Value::Object(combined)
            }
            _ => remote.clone(),
        };
        config.set(member, merged);
    }
    true
}

/// Not upstream: put back to its default what this machine holds and the adopted `app`
/// document does not. Only for a machine in step with the account until now: what it holds
/// was the account's, so another machine took it out.
///
/// The C# app writes every member it has, so there a setting put back to its default travels
/// as a value. This app's settings hold what was set and nothing else: after a reset, or a
/// backup from before a setting was touched, the member is not there at all. The merge kept
/// the old value here, which then read as a change of this machine and was sent back: the
/// reset was undone on every computer.
pub fn forget_what_is_gone(config: &mut AppConfig, remote_app: Option<&Map<String, Value>>) {
    let Some(remote_app) = remote_app else {
        return;
    };
    // A document with every member may be the C# app's, which drops what it does not know
    // inside of them (the settings only this app has).
    let whole = APP_MEMBERS
        .iter()
        .all(|member| remote_app.contains_key(*member));
    if whole {
        return;
    }
    let mut document = build(config);
    let Some(Value::Object(travels)) = document.remove("app") else {
        return;
    };
    for (member, value) in &travels {
        forget(config.values_mut(), member, value, remote_app.get(member));
    }
}

/// Take `member` out of `ours` when `theirs` has it no more; `travels` is what of it goes
/// into a document. An object loses only that, and keeps what stays on this machine.
fn forget(ours: &mut Map<String, Value>, member: &str, travels: &Value, theirs: Option<&Value>) {
    if let (Some(Value::Object(own)), Value::Object(travels)) = (ours.get_mut(member), travels) {
        let theirs = match theirs {
            None => None,
            Some(Value::Object(theirs)) => Some(theirs),
            // Another kind of value: the merge replaces it.
            Some(_) => return,
        };
        for (name, value) in travels {
            // A section left out is not one that is gone ([`without_default_sections`]).
            let left_out = theirs.is_some_and(|theirs| {
                let mut sections = DEFAULTED_SECTIONS.iter();
                !theirs.contains_key(name)
                    && sections
                        .any(|(flag, section)| section == name && uses_defaults(theirs, flag))
            });
            if !left_out {
                forget(own, name, value, theirs.and_then(|theirs| theirs.get(name)));
            }
        }
        if theirs.is_some() || !own.is_empty() {
            return;
        }
    }
    if theirs.is_none() {
        ours.remove(member);
    }
}

/// The hotkeys document of an adopted settings document, when it carries a list.
pub fn read_hotkeys(remote_hotkeys: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let hotkeys = remote_hotkeys?;
    match hotkeys.get("Hotkeys")? {
        Value::Array(_) => Some(hotkeys.clone()),
        _ => None,
    }
}

/// Put an adopted hotkeys document in place of this machine's.
///
/// What never travels (a folder, a sound file, an ffmpeg path, the AI keys, a section
/// that is switched to the defaults) is missing from what arrives, so each hotkey takes
/// it from the one it was here. `build` strips it again, so the digest is the same.
///
/// The whole object, not only the list: the Mac has no hotkey settings of its own yet,
/// and taking every member keeps the document it builds next time byte-identical to the
/// one it adopted, so it is not mistaken for a machine holding an unsent change.
pub fn apply_hotkeys(config: &mut AppConfig, mut hotkeys: Map<String, Value>) {
    if let Some(Value::Array(local)) = config.hotkeys().and_then(|h| h.get("Hotkeys"))
        && let Some(Value::Array(incoming)) = hotkeys.get_mut("Hotkeys")
    {
        keep_local_members(local, incoming);
    }
    config.set_hotkeys(hotkeys);
}

/// Give every incoming hotkey the members that stayed on this machine, from the local
/// hotkey it corresponds to. Hotkeys carry no identity, so the surest sign goes first:
/// the same key and settings, the same key, the same settings, the same place and job.
fn keep_local_members(local: &[Value], incoming: &mut [Value]) {
    struct Sign {
        key: Option<Value>,
        task: Value,
        job: Option<Value>,
    }
    let sign = |entry: &Value| {
        let mut task = entry.get("TaskSettings").cloned().unwrap_or_default();
        if let Value::Object(task) = &mut task {
            normalize_task_settings(task);
        }
        let info = entry.get("HotkeyInfo");
        Sign {
            key: info
                .filter(|info| info.get("Hotkey").is_some_and(|key| key != "None"))
                .map(|info| json!([info.get("Hotkey"), info.get("Win")])),
            job: task.get("Job").cloned(),
            task: canonical(&task),
        }
    };
    let here: Vec<Sign> = local.iter().map(sign).collect();
    let there: Vec<Sign> = incoming.iter().map(sign).collect();
    let rules: [fn(&Sign, &Sign, bool) -> bool; 4] = [
        |a, b, _| a.key == b.key && a.task == b.task,
        |a, b, _| a.key.is_some() && a.key == b.key,
        |a, b, _| a.task == b.task,
        |a, b, same_place| same_place && a.job == b.job,
    ];
    let mut source: Vec<Option<usize>> = vec![None; there.len()];
    let mut used = vec![false; here.len()];
    for rule in rules {
        for (i, theirs) in there.iter().enumerate() {
            if source[i].is_some() {
                continue;
            }
            let found = (0..here.len()).find(|&j| !used[j] && rule(&here[j], theirs, i == j));
            if let Some(j) = found {
                used[j] = true;
                source[i] = Some(j);
            }
        }
    }
    for (entry, source) in incoming.iter_mut().zip(source) {
        if let Some(Value::Object(ours)) = source.and_then(|j| local[j].get("TaskSettings"))
            && let Some(Value::Object(task)) = entry.get_mut("TaskSettings")
        {
            restore_stripped(task, ours);
        }
    }
}

/// Undo [`normalize_task_settings`] on `task` with this machine's values.
fn restore_stripped(task: &mut Map<String, Value>, ours: &Map<String, Value>) {
    fn copy(to: &mut Map<String, Value>, from: &Map<String, Value>, members: &[&str]) {
        for member in members {
            if !to.contains_key(*member)
                && let Some(value) = from.get(*member)
            {
                to.insert((*member).to_string(), value.clone());
            }
        }
    }
    for (flag, member) in DEFAULTED_SECTIONS {
        if uses_defaults(task, flag) {
            copy(task, ours, &[*member]);
        }
    }
    copy(task, ours, TASK_SETTINGS_PATHS);
    if let (Some(Value::Object(to)), Some(Value::Object(from))) =
        (task.get_mut("GeneralSettings"), ours.get("GeneralSettings"))
    {
        copy(to, from, GENERAL_SOUND_PATHS);
    }
    let ffmpeg = ours
        .get("CaptureSettings")
        .and_then(|capture| capture.get("FFmpegOptions"));
    if let (Some(Value::Object(to)), Some(Value::Object(from))) = (
        task.get_mut("CaptureSettings")
            .and_then(|capture| capture.get_mut("FFmpegOptions")),
        ffmpeg,
    ) {
        copy(to, from, FFMPEG_PATHS);
    }
    if let (Some(Value::Object(to)), Some(Value::Object(from))) =
        (task.get_mut("ToolsSettings"), ours.get("ToolsSettings"))
    {
        for (member, value) in from {
            if !TOOLS_MEMBERS.contains(&member.as_str()) && !to.contains_key(member) {
                to.insert(member.clone(), value.clone());
            }
        }
    }
}

/// What the server holds, as far as this build can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaVerdict {
    /// Nothing is stored for this account at all (version 0).
    Missing,
    /// A document this build can read.
    Known,
    /// A row exists and holds no document.
    Empty,
    /// Written by something else, or by a later build: do nothing.
    Unknown,
}

pub fn read_schema(version: i64, settings: &Map<String, Value>) -> SchemaVerdict {
    if version == 0 {
        return SchemaVerdict::Missing;
    }
    if settings.is_empty() {
        return SchemaVerdict::Empty;
    }
    match settings.get("schema") {
        Some(Value::Number(n)) if n.is_i64() => {
            if n.as_i64().unwrap_or(i64::MAX) <= SCHEMA {
                SchemaVerdict::Known
            } else {
                SchemaVerdict::Unknown
            }
        }
        _ => SchemaVerdict::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with(values: Value) -> AppConfig {
        let mut config = AppConfig::in_memory();
        if let Value::Object(map) = values {
            for (k, v) in map {
                config.set(&k, v);
            }
        }
        config
    }

    #[test]
    fn only_the_allowlist_travels() {
        let config = config_with(json!({
            "Language": "Polish",
            "ThemeOptions": {"Skin": "terminal"},
            "ModlightLastFolderId": "abc",
            "ProxySettings": {"Password": "secret"},
            "CustomScreenshotsPath": "/Users/x",
            "ModlightLibraryPanel": true,
            "DefaultTaskSettings": {
                "UseDefaultGeneralSettings": false,
                "ScreenshotsFolder": "/Users/x/Pictures",
                "GeneralSettings": {"PlaySoundAfterCapture": true, "CustomCaptureSoundPath": "/a.wav", "UseCustomCaptureSound": true},
                "CaptureSettings": {"FFmpegOptions": {"CLIPath": "/ffmpeg", "OverrideCLIPath": true, "VideoCodec": "x264"}},
                "UseDefaultToolsSettings": false,
                "ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "sk-x"}, "PinToScreenOptions": {"Opacity": 1}},
                "UseDefaultImageSettings": true,
                "ImageSettings": {"ImageFormat": "PNG"}
            }
        }));
        let mut config = config;
        let hotkey = json!({"Hotkeys": [{"TaskSettings": {
            "UseDefaultImageSettings": true,
            "ImageSettings": {"ImageFormat": "JPEG"},
            "ScreenshotsFolder": "/Users/x/Work"
        }}]});
        config.set_hotkeys(hotkey.as_object().unwrap().clone());
        let mut document = build(&config);
        let text = serde_json::to_string(&document).unwrap();
        for secret in [
            "secret", "sk-x", "/Users/x", "/a.wav", "/ffmpeg", "terminal", "\"abc\"",
        ] {
            assert!(!text.contains(secret), "{secret} must not travel: {text}");
        }
        assert!(text.starts_with(r#"{"schema":1,"app":{"DefaultTaskSettings":"#));
        let app = document["app"].as_object().unwrap();
        assert_eq!(app["Language"], json!("Polish"));
        assert_eq!(app["ModlightLibraryPanel"], json!(true));
        let task = app["DefaultTaskSettings"].as_object().unwrap();
        assert_eq!(
            task["ImageSettings"],
            json!({"ImageFormat": "PNG"}),
            "the defaults have no other defaults to use"
        );
        assert_eq!(
            task["GeneralSettings"],
            json!({"PlaySoundAfterCapture": true})
        );
        assert_eq!(
            task["CaptureSettings"],
            json!({"FFmpegOptions": {"VideoCodec": "x264"}})
        );
        assert_eq!(
            task["ToolsSettings"],
            json!({"PinToScreenOptions": {"Opacity": 1}})
        );
        assert_eq!(
            document.remove("hotkeys"),
            Some(json!({"Hotkeys": [{"TaskSettings": {"UseDefaultImageSettings": true}}]})),
            "a hotkey's section that uses the defaults is dropped"
        );
        assert!(
            !build(&AppConfig::in_memory()).contains_key("hotkeys"),
            "no hotkeys document, no hotkeys member"
        );
    }

    /// What another machine took out is taken out here, and nothing else: not what never
    /// travels, not a page its writer leaves out, and nothing inside of a document that has
    /// every member (the C# app's, which drops the settings only this app has).
    #[test]
    fn what_is_gone_from_the_account_is_forgotten() {
        let here = json!({
            "UploadLimit": 2,
            "ShowTray": false,
            "RecentColors": ["Red"],
            "ScreenRecordRegion": "1, 2, 3, 4",
            "DefaultTaskSettings": {
                "AfterCaptureJob": "SaveImageToFile",
                "ScreenshotsFolder": "/Users/x/Work",
                "UseDefaultImageSettings": true,
                "ImageSettings": {"ImageFormat": "PNG"},
                "GeneralSettings": {"PlaySoundAfterCapture": true, "ToastWindowDuration": 5},
                "CaptureSettings": {"FFmpegOptions": {"CLIPath": "/ffmpeg", "VideoCodec": "x264"}, "ShowCursor": false},
                "ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "sk-x"}, "PinToScreenOptions": {"Opacity": 1}}
            }
        });
        let forget = |remote: Value| {
            let mut config = config_with(here.clone());
            forget_what_is_gone(&mut config, remote.as_object());
            Value::Object(config.values().clone())
        };
        assert_eq!(
            forget(json!({"UploadLimit": 5})),
            json!({
                "UploadLimit": 2,
                "ScreenRecordRegion": "1, 2, 3, 4",
                "DefaultTaskSettings": {
                    "ScreenshotsFolder": "/Users/x/Work",
                    "CaptureSettings": {"FFmpegOptions": {"CLIPath": "/ffmpeg"}},
                    "ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "sk-x"}}
                }
            })
        );
        let mut expected = here.clone();
        expected.as_object_mut().unwrap().remove("RecentColors");
        let defaults = expected["DefaultTaskSettings"].as_object_mut().unwrap();
        defaults.remove("AfterCaptureJob");
        defaults["GeneralSettings"] = json!({"PlaySoundAfterCapture": true});
        let theirs = json!({
            "UploadLimit": 2,
            "ShowTray": null,
            "DefaultTaskSettings": {
                "UseDefaultImageSettings": true,
                "GeneralSettings": {"PlaySoundAfterCapture": false},
                "CaptureSettings": 3,
                "ToolsSettings": {"PinToScreenOptions": {"Opacity": 1}}
            }
        });
        assert_eq!(forget(theirs), expected);

        let mut whole = Map::new();
        for member in APP_MEMBERS {
            whole.insert((*member).to_string(), json!({}));
        }
        assert_eq!(forget(Value::Object(whole)), here);
        let mut config = config_with(here.clone());
        forget_what_is_gone(&mut config, None);
        assert_eq!(Value::Object(config.values().clone()), here);
    }

    #[test]
    fn digests_are_stable_and_sensitive() {
        let a = build(&config_with(
            json!({"Language": "English", "ShowTray": true}),
        ));
        let b = build(&config_with(
            json!({"ShowTray": true, "Language": "English"}),
        ));
        assert_eq!(
            digest(Some(&a)),
            digest(Some(&b)),
            "member order is the allowlist's, not the file's"
        );
        let c = build(&config_with(
            json!({"Language": "Polish", "ShowTray": true}),
        ));
        assert_ne!(digest(Some(&a)), digest(Some(&c)));
        assert_eq!(digest(None), "");
        assert_eq!(digest(Some(&a)).len(), 64);
        assert!(canonical_length(&a) > 10);
    }

    #[test]
    fn digests_name_the_content_not_the_bytes() {
        let built = json!({
            "schema": 1,
            "app": {"Language": "Polish", "DefaultTaskSettings": {"GeneralSettings": {"ToastWindowDuration": 3.0, "PlaySoundAfterCapture": true}}}
        });
        // The same settings as the server hands them back: jsonb's member order and
        // JavaScript's numbers.
        let stored = json!({
            "app": {"Language": "Polish", "DefaultTaskSettings": {"GeneralSettings": {"ToastWindowDuration": 3, "PlaySoundAfterCapture": true}}},
            "schema": 1
        });
        assert_eq!(digest(built.as_object()), digest(stored.as_object()));

        let changed = json!({
            "app": {"Language": "English", "DefaultTaskSettings": {"GeneralSettings": {"ToastWindowDuration": 3, "PlaySoundAfterCapture": true}}},
            "schema": 1
        });
        assert_ne!(digest(built.as_object()), digest(changed.as_object()));
        // A list's order is part of what it says; a fraction is another number.
        assert_ne!(
            digest(json!({"a": [1, 2]}).as_object()),
            digest(json!({"a": [2, 1]}).as_object())
        );
        assert_ne!(
            digest(json!({"a": 3.5}).as_object()),
            digest(json!({"a": 3}).as_object())
        );
        assert_eq!(
            digest(json!({"a": -0.0}).as_object()),
            digest(json!({"a": 0}).as_object())
        );
    }

    #[test]
    fn a_marker_an_earlier_build_wrote_still_counts() {
        let local = build(&config_with(json!({
            "Language": "Polish",
            "ShowTray": true,
            "DefaultTaskSettings": {"GeneralSettings": {"ToastWindowDuration": 3}}
        })));
        let as_stored = match jsonb_order(&Value::Object(local.clone())) {
            Value::Object(map) => map,
            _ => unreachable!(),
        };
        let elsewhere = json!({"schema": 1, "app": {"Language": "English"}});
        let elsewhere = elsewhere.as_object().unwrap();
        let today = digest(Some(&local));

        // Written after a push: the bytes of this machine's document.
        assert_eq!(
            confirmed_digest(&legacy_digest(&local), &local, elsewhere, false),
            today
        );
        // Written after an adopt: the bytes of the server's copy, the content held here.
        assert_eq!(
            confirmed_digest(&legacy_digest(&as_stored), &local, elsewhere, false),
            today
        );
        // The server's copy at the confirmed version.
        assert_eq!(
            confirmed_digest(&legacy_digest(elsewhere), &local, elsewhere, true),
            digest(Some(elsewhere))
        );
        assert_eq!(
            confirmed_digest(&legacy_digest(elsewhere), &local, elsewhere, false),
            legacy_digest(elsewhere),
            "not when the server has moved since"
        );
        // Today's form, no marker, or a document that is not here: as written.
        assert_eq!(confirmed_digest(&today, &local, elsewhere, true), today);
        assert_eq!(confirmed_digest("", &local, elsewhere, true), "");
        assert_eq!(confirmed_digest("abcd", &local, elsewhere, true), "abcd");
    }

    #[test]
    fn adopting_merges_onto_what_is_here() {
        let mut config = config_with(json!({
            "Language": "English",
            "DefaultTaskSettings": {"ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "local"}}, "GeneralSettings": {"A": 1, "B": [1, 2]}},
            "SomethingLocal": 5
        }));
        let remote = json!({
            "Language": "Polish",
            "DefaultTaskSettings": {"GeneralSettings": {"B": [3], "C": null}},
            "NotAnAppMember": true
        });
        assert!(apply_app(&mut config, remote.as_object()));
        assert_eq!(config.get("Language"), Some(&json!("Polish")));
        assert_eq!(
            config.get("DefaultTaskSettings"),
            Some(
                &json!({"ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "local"}}, "GeneralSettings": {"A": 1, "B": [3], "C": null}})
            )
        );
        assert_eq!(
            config.get("NotAnAppMember"),
            None,
            "only allowlisted members are applied"
        );
        assert_eq!(config.get("SomethingLocal"), Some(&json!(5)));
        assert!(!apply_app(&mut config, None));
    }

    #[test]
    fn a_document_adopted_whole_reads_back_identically() {
        // What Windows sent, applied to a fresh Mac, must build back to the same bytes:
        // otherwise the next run would mistake the Mac for one holding a change.
        let remote = json!({
            "schema": 1,
            "app": {"DefaultTaskSettings": {"GeneralSettings": {"X": 1.5}}, "Language": "Polish", "ShowTray": false},
            "hotkeys": {"Hotkeys": [{"HotkeyInfo": {"Hotkey": "PrintScreen"}, "TaskSettings": {"Job": "RectangleRegion"}}], "ApplicationVersion": "0.7.7"}
        });
        let remote = remote.as_object().unwrap();
        let mut config = AppConfig::in_memory();
        apply_app(&mut config, remote.get("app").and_then(Value::as_object));
        apply_hotkeys(
            &mut config,
            read_hotkeys(remote.get("hotkeys").and_then(Value::as_object)).unwrap(),
        );
        let rebuilt = build(&config);
        assert_eq!(
            Value::Object(rebuilt.clone()),
            Value::Object(remote.clone())
        );
        assert_eq!(digest(Some(&rebuilt)), digest(Some(remote)));
    }

    /// Settings adopted from another machine leave a hotkey its own folder, sounds,
    /// ffmpeg, keys and switched-off sections. They were wiped at every adopt.
    #[test]
    fn adopted_hotkeys_keep_what_never_travels() {
        let mine = json!({
            "Job": "RectangleRegion",
            "OverrideScreenshotsFolder": true,
            "ScreenshotsFolder": "/Users/x/Work",
            "UseDefaultImageSettings": true,
            "ImageSettings": {"ImageFormat": "PNG"},
            "GeneralSettings": {"PlaySoundAfterCapture": true, "UseCustomCaptureSound": true, "CustomCaptureSoundPath": "/a.wav"},
            "CaptureSettings": {"FFmpegOptions": {"VideoCodec": "x264", "OverrideCLIPath": true, "CLIPath": "/ffmpeg"}},
            "ToolsSettings": {"AIOptions": {"OpenAIAPIKey": "sk-x"}, "UseLegacyImageEditor": false}
        });
        let other = json!({"Job": "PrintScreen", "ScreenshotsFolder": "/Users/x/Other"});
        let mut config = AppConfig::in_memory();
        config.set_hotkeys(
            json!({"Hotkeys": [
                {"HotkeyInfo": {"Hotkey": "PrintScreen"}, "TaskSettings": mine},
                {"HotkeyInfo": {"Hotkey": "None"}, "TaskSettings": other}
            ]})
            .as_object()
            .unwrap()
            .clone(),
        );
        // The other machine changed a setting of the first, moved it down, added one and
        // deleted the second.
        let mut remote = build(&config);
        let list = remote["hotkeys"]["Hotkeys"].as_array_mut().unwrap();
        list.remove(1);
        list[0]["TaskSettings"]["GeneralSettings"]["PlaySoundAfterCapture"] = json!(false);
        list.insert(
            0,
            json!({"HotkeyInfo": {"Hotkey": "F5"}, "TaskSettings": {"Job": "ScreenRecorder"}}),
        );
        let hotkeys = read_hotkeys(remote["hotkeys"].as_object()).unwrap();
        apply_hotkeys(&mut config, hotkeys);

        let kept = config.hotkeys().unwrap()["Hotkeys"].as_array().unwrap();
        let mut expected = mine.clone();
        expected["GeneralSettings"]["PlaySoundAfterCapture"] = json!(false);
        assert_eq!(kept[1]["TaskSettings"], expected);
        assert_eq!(
            kept[0]["TaskSettings"],
            json!({"Job": "ScreenRecorder"}),
            "a new hotkey takes nobody's folder"
        );
        assert_eq!(digest(Some(&build(&config))), digest(Some(&remote)));
    }

    #[test]
    fn schemas_are_read_conservatively() {
        let known = json!({"schema": 1, "app": {}});
        let newer = json!({"schema": 2});
        let odd = json!({"schema": "1"});
        assert_eq!(read_schema(0, &Map::new()), SchemaVerdict::Missing);
        assert_eq!(read_schema(3, &Map::new()), SchemaVerdict::Empty);
        assert_eq!(
            read_schema(3, known.as_object().unwrap()),
            SchemaVerdict::Known
        );
        assert_eq!(
            read_schema(3, newer.as_object().unwrap()),
            SchemaVerdict::Unknown
        );
        assert_eq!(
            read_schema(3, odd.as_object().unwrap()),
            SchemaVerdict::Unknown
        );
    }
}

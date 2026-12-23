//! What the system says, and the few things the app asks it to do.

pub use crate::windows::{
    active_window_fullscreen, show_app_windows, visible_frame, visible_frames,
};

use modlight_core::theme::Rgba;
use std::path::Path;
use std::process::{Command, Stdio};

/// Open an http(s) link in the default browser (`URLHelpers.OpenURL`). Anything that is
/// not an absolute http(s) URL is refused rather than handed to `open`.
pub fn open_url(url: &str) -> bool {
    let Some(url) = web_link(url) else {
        return false;
    };
    Command::new("/usr/bin/open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn web_link(url: &str) -> Option<&str> {
    let url = url.trim();
    (url.starts_with("https://") || url.starts_with("http://")).then_some(url)
}

/// [`open_url`] in the browser the settings name (`HelpersOptions.BrowserPath`): an app by
/// its name or its path, or a plain program. In the default one when they name none.
pub fn open_url_in(url: &str, browser: &str) -> bool {
    let Some(mut command) = browser_command(url, browser) else {
        return open_url(url);
    };
    let url = url.to_string();
    // Not upstream: a browser that is not there (any more) is no reason not to open the
    // link. `open` tells by its exit code, so somebody has to wait for it.
    std::thread::spawn(move || {
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !status.is_ok_and(|status| status.success()) {
            log::warn!("Modlight: the browser from the settings could not be started");
            open_url(&url);
        }
    });
    true
}

/// What starts the chosen browser; none without one, or for something that is no link.
fn browser_command(url: &str, browser: &str) -> Option<Command> {
    let url = web_link(url)?;
    let browser = browser.trim().trim_matches('"').trim();
    if browser.is_empty() {
        return None;
    }
    if Path::new(browser).is_file() {
        let mut command = Command::new(browser);
        command.arg(url);
        return Some(command);
    }
    let mut command = Command::new("/usr/bin/open");
    command.args(["-a", browser, url]);
    Some(command)
}

/// Show a file in Finder (`OpenFolderWithFile`).
pub fn reveal_in_finder(path: &Path) -> bool {
    Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Open a file or folder with its app (`FileHelpers.OpenFile`, `OpenFolder`). The path
/// goes after `--`, so a name that starts with a dash is never read as an option.
pub fn open_path(path: &Path) -> bool {
    Command::new("/usr/bin/open")
        .arg("--")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

/// Move a file to the Trash (`FileHelpers.DeleteFile(path, sendToRecycleBin: true)`).
/// The error is the system's own sentence.
#[cfg(target_os = "macos")]
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};

    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|error| error.localizedDescription().to_string())
}

#[cfg(not(target_os = "macos"))]
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| e.to_string())
}

/// The computer's name in System Settings, asked of the system itself. (These four were read
/// through `scutil` and `defaults`, a program each, one after the other before the window.)
#[cfg(target_os = "macos")]
fn computer_name() -> Option<String> {
    use objc2_core_foundation::{CFRetained, CFString};
    use std::ffi::c_void;
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCopyComputerName(
            store: *const c_void,
            encoding: *mut u32,
        ) -> *mut CFString;
    }
    // SAFETY: both may be null: a store of its own is used, and the encoding is not told.
    let name = unsafe { SCDynamicStoreCopyComputerName(std::ptr::null(), std::ptr::null_mut()) };
    // SAFETY: a "Copy" function: what it gives is the caller's.
    let name = unsafe { CFRetained::from_raw(std::ptr::NonNull::new(name)?) };
    Some(name.to_string())
}

#[cfg(not(target_os = "macos"))]
fn computer_name() -> Option<String> {
    None
}

/// The machine's name, for the token list ("Modlight on `<name>`").
pub fn machine_name() -> String {
    let named = computer_name().map(|name| name.trim().to_string());
    if let Some(name) = named.filter(|name| !name.is_empty()) {
        return name;
    }
    std::env::var("HOST")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Mac".to_string())
}

/// The system locale identifier (`AppleLocale`, e.g. `en_PL`): numbers and dates.
pub fn system_locale() -> String {
    #[cfg(target_os = "macos")]
    if let Some(locale) = objc2_foundation::NSUserDefaults::standardUserDefaults()
        .stringForKey(objc2_foundation::ns_string!("AppleLocale"))
    {
        return locale.to_string();
    }
    "en_US".to_string()
}

/// The first preferred language (`AppleLanguages`, e.g. `pl-PL`): the interface
/// language when the setting is Automatic. One chosen for this app alone, in System
/// Settings, is first in the list.
pub fn preferred_language() -> String {
    #[cfg(target_os = "macos")]
    if let Some(language) = objc2_foundation::NSUserDefaults::standardUserDefaults()
        .stringArrayForKey(objc2_foundation::ns_string!("AppleLanguages"))
        .and_then(|list| list.firstObject())
    {
        return language.to_string();
    }
    "en".to_string()
}

/// Whether the system asks for less motion (the counterpart of Windows' client-area
/// animations switch, `ClientAreaAnimation.Enabled`).
pub fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    return objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    false
}

/// The accent colour of System Settings, "Appearance" (`PlatformColorValues.AccentColor1`).
pub fn accent_color() -> Option<Rgba> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSColor, NSColorSpace};
        let color =
            NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
        let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        Some(Rgba([
            channel(color.redComponent()),
            channel(color.greenComponent()),
            channel(color.blueComponent()),
            255,
        ]))
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Tell the system what goes on out of sight; called in every frame, on the main thread.
/// macOS puts an app without a window on screen to rest ("App Nap": its timers run late,
/// its threads and its network come last), and this one is meant to work like that. While
/// it is `working` it is left alone; while it is `recording` its timers are exact as well,
/// and the Mac and its display do not go to sleep for want of a key press.
#[cfg(target_os = "macos")]
pub fn set_working(working: bool, recording: bool) {
    use objc2::rc::Retained;
    use objc2::runtime::{NSObjectProtocol, ProtocolObject};
    use objc2_foundation::{NSActivityOptions as Options, NSProcessInfo, NSString};
    use std::cell::RefCell;

    type Activity = Retained<ProtocolObject<dyn NSObjectProtocol>>;
    thread_local! {
        static CURRENT: RefCell<Option<(bool, Activity)>> = const { RefCell::new(None) };
    }
    let wanted = (working || recording).then_some(recording);
    CURRENT.with_borrow_mut(|current| {
        if current.as_ref().map(|(recording, _)| *recording) == wanted {
            return;
        }
        let process = NSProcessInfo::processInfo();
        let next = wanted.map(|recording| {
            let (options, reason) = if recording {
                let options = Options::UserInitiated
                    | Options::LatencyCritical
                    | Options::IdleDisplaySleepDisabled;
                (options, "Recording the screen")
            } else {
                (
                    Options::UserInitiatedAllowingIdleSystemSleep,
                    "Uploading, downloading or taking screenshots",
                )
            };
            let reason = NSString::from_str(reason);
            let activity = process.beginActivityWithOptions_reason(options, &reason);
            (recording, activity)
        });
        // The new one begins before the old one ends.
        if let Some((_, activity)) = std::mem::replace(current, next) {
            // SAFETY: what `beginActivityWithOptions:reason:` returned, ended once.
            unsafe { process.endActivity(&activity) };
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn set_working(_working: bool, _recording: bool) {}

#[cfg(test)]
mod tests {
    /// What the system says about itself is what its own tools print, which were asked before.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_says_what_its_tools_say() {
        let printed = |program: &str, arguments: &[&str]| {
            let output = std::process::Command::new(program)
                .args(arguments)
                .output()
                .unwrap();
            let text = String::from_utf8(output.stdout).unwrap();
            output.status.success().then(|| text.trim().to_string())
        };
        if let Some(name) = printed("/usr/sbin/scutil", &["--get", "ComputerName"]) {
            assert_eq!(super::machine_name(), name);
        }
        if let Some(locale) = printed("/usr/bin/defaults", &["read", "-g", "AppleLocale"]) {
            assert_eq!(super::system_locale(), locale);
        }
        if let Some(list) = printed("/usr/bin/defaults", &["read", "-g", "AppleLanguages"]) {
            // One language in quotation marks per line, between brackets.
            let first = list.split(['(', ')', ',', '"', '\n']).map(str::trim);
            let first = first.clone().find(|item| !item.is_empty());
            assert_eq!(super::preferred_language(), first.unwrap());
        }
        let _ = super::reduce_motion();
    }

    /// The system lists what each process keeps it from: `pmset -g assertions`.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_recording_keeps_the_mac_awake_and_uploads_do_not() {
        let held = || {
            let list = std::process::Command::new("/usr/bin/pmset")
                .args(["-g", "assertions"])
                .output()
                .unwrap();
            let mine = format!("pid {}(", std::process::id());
            String::from_utf8_lossy(&list.stdout)
                .lines()
                .filter(|line| line.contains(&mine))
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        super::set_working(true, false);
        assert_eq!(held(), Vec::<String>::new());
        super::set_working(true, true);
        super::set_working(true, true);
        let recording = held();
        assert!(
            recording
                .iter()
                .any(|line| line.contains("PreventUserIdleSystemSleep"))
                && recording
                    .iter()
                    .any(|line| line.contains("PreventUserIdleDisplaySleep")),
            "{recording:?}"
        );
        super::set_working(false, false);
        assert_eq!(held(), Vec::<String>::new());
    }

    /// "Browser path" was stored and links went to the default browser all the same.
    #[test]
    fn a_link_goes_to_the_browser_the_settings_name() {
        let line = |url: &str, browser: &str| {
            super::browser_command(url, browser).map(|command| {
                std::iter::once(command.get_program())
                    .chain(command.get_args())
                    .map(|part| part.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
        };
        let link = "https://example.com/a?b=c";
        assert_eq!(line(link, "  "), None);
        assert_eq!(line("file:///etc/passwd", "Safari"), None);
        assert_eq!(
            line(link, "\"/Applications/Firefox.app\""),
            Some(vec![
                "/usr/bin/open".to_string(),
                "-a".into(),
                "/Applications/Firefox.app".into(),
                link.into(),
            ])
        );
        assert_eq!(
            line(link, "/usr/bin/true"),
            Some(vec!["/usr/bin/true".to_string(), link.into()])
        );
    }

    #[test]
    fn only_web_links_are_opened() {
        assert!(!super::open_url("file:///etc/passwd"));
        assert!(!super::open_url("-a Calculator"));
        assert!(!super::open_url("javascript:alert(1)"));
    }
}

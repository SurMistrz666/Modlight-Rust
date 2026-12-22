//! Cmd+V on the main window. egui hears a paste only when the clipboard holds text, but
//! upstream's Ctrl+V uploads whatever is there (a picture, files), so the key itself is
//! watched with an AppKit local monitor. A local monitor sees this app's own key events
//! only and needs no permission.
//!
//! The same monitor tells the shortcuts page about the keys egui makes something else of
//! while a hotkey is typed: Cmd+C, Cmd+X and Cmd+V with any other modifier (copy, cut and
//! paste, so Cmd+Shift+C could not be bound at all) and the number pad (its 5 was bound as
//! the 5 above T).

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static PRESSED: AtomicBool = AtomicBool::new(false);
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Whether a hotkey is being typed.
static CAPTURING: AtomicBool = AtomicBool::new(false);
/// The last key pressed since that egui gets wrong.
static TYPED: Mutex<Option<KeyPress>> = Mutex::new(None);

/// A key press, as the shortcuts page binds it: a WinForms `Keys` value and the modifiers
/// a binding names (`ctrl` is Command, `alt` Option and `win` Control).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyPress {
    pub key: u32,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

/// A hotkey is being typed from now on, or no longer.
pub fn capture(on: bool) {
    CAPTURING.store(on, Ordering::SeqCst);
    // What was pressed before is not the binding.
    take_key();
}

/// The key pressed since the last call while a hotkey is typed, if egui gets it wrong.
pub fn take_key() -> Option<KeyPress> {
    TYPED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// The WinForms `Keys` value of a key egui gets wrong: by its place for the number pad, by
/// what it types for the letters.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn misread(code: u16, types: &str, command: bool) -> Option<u32> {
    match code {
        65 => return Some(110),
        67 => return Some(106),
        69 => return Some(107),
        75 => return Some(111),
        78 => return Some(109),
        82..=89 => return Some(96 + u32::from(code - 82)),
        91 | 92 => return Some(104 + u32::from(code - 91)),
        _ => {}
    }
    let letter = types.chars().next()?.to_ascii_uppercase();
    (command && matches!(letter, 'C' | 'X' | 'V')).then_some(letter as u32)
}

/// Start watching (once, on the main thread, when the window opens).
pub fn install() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(target_os = "macos")]
    mac::install();
}

/// Whether the key is being watched; when it is not, the caller falls back to egui's
/// paste event.
pub fn monitoring() -> bool {
    INSTALLED.load(Ordering::SeqCst)
}

/// Whether Cmd+V was pressed since the last call.
pub fn take_command_v() -> bool {
    PRESSED.swap(false, Ordering::SeqCst)
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ptr::NonNull;
    use std::sync::atomic::Ordering;

    use block2::RcBlock;
    use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags};

    pub fn install() {
        let block = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit hands the handler a valid event for the call's duration.
            let key = unsafe { event.as_ref() };
            let command = key.modifierFlags().contains(NSEventModifierFlags::Command);
            let is_v = key
                .charactersIgnoringModifiers()
                .is_some_and(|c| c.to_string().eq_ignore_ascii_case("v"));
            if command && is_v {
                super::PRESSED.store(true, Ordering::SeqCst);
            }
            if super::CAPTURING.load(Ordering::SeqCst) {
                let types = key.charactersIgnoringModifiers();
                let types = types.map(|c| c.to_string()).unwrap_or_default();
                if let Some(code) = super::misread(key.keyCode(), &types, command) {
                    let held = |flag| key.modifierFlags().contains(flag);
                    *super::TYPED.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(super::KeyPress {
                            key: code,
                            ctrl: command,
                            shift: held(NSEventModifierFlags::Shift),
                            alt: held(NSEventModifierFlags::Option),
                            win: held(NSEventModifierFlags::Control),
                        });
                }
            }
            // The event goes on to the window unchanged.
            event.as_ptr()
        });
        // SAFETY: the handler returns the event it was given, which is valid.
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        };
        // The monitor lives as long as the app.
        std::mem::forget(monitor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only the keys egui gets wrong: the number pad by its place, and the letters of
    /// copy, cut and paste while Command is held.
    #[test]
    fn the_number_pad_and_the_clipboard_letters_are_told_apart() {
        assert_eq!(misread(87, "5", false), Some(101), "the number pad's 5");
        assert_eq!(misread(82, "0", true), Some(96));
        assert_eq!(misread(92, "9", false), Some(105));
        assert_eq!(misread(78, "-", false), Some(109));
        assert_eq!(misread(23, "5", false), None, "the 5 above T");
        assert_eq!(misread(8, "C", true), Some(67));
        assert_eq!(misread(9, "v", true), Some(86));
        assert_eq!(misread(8, "c", false), None, "egui reports a plain C");
        assert_eq!(misread(0, "a", true), None);
        assert_eq!(misread(122, "", true), None);
        capture(false);
        assert_eq!(take_key(), None);
    }
}

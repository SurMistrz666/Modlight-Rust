//! The parts of Modlight App that are macOS: where the token is kept, how a link is
//! opened, and what the system says about language, region and motion.
//!
//! Everything here goes through the system's own command-line tools, so no build of the
//! app becomes the owner of a Keychain item (an item created by the app binary is tied
//! to that exact build, and every rebuild would stop at a password prompt).
//!
//! Off macOS the crate still builds (its functions answer "not here"), so the workspace
//! and its tests build everywhere; what only macOS uses is then unused.

#![cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, unused_imports, clippy::needless_return)
)]

pub mod ax;
pub mod capture;
#[cfg(target_os = "macos")]
mod delegate;
pub mod dock;
pub mod editor;
pub mod hotkeys;
pub mod input;
pub mod integration;
pub mod keychain;
pub mod keys;
pub mod menu;
pub mod network;
pub mod open;
pub mod pasteboard;
pub mod pictures;
pub mod print;
pub mod quit;
pub mod sound;
pub mod system;
pub mod windows;
// Phase 3, media: the YouTube sign-in window.
pub mod webview;
// Phase 5, tools: text recognition.
pub mod ocr;

pub use keychain::KeychainStore;
/// The name the app uses on every system (`platform::SecretStore`).
pub use keychain::KeychainStore as SecretStore;

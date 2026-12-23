//! The ShareX tools of Modlight App (`ShareX.Tools`, the colour picker of
//! `ShareX.HelpersLib`, the screen colour picker of `ShareX.Avalonia`, the history views of
//! `ShareX.HistoryLib`) without their windows: what they compute, convert, build and
//! parse. The windows are in `modlight-app`; the system calls in `modlight-windows` and
//! `modlight-macos`.

pub mod analyze;
pub mod background;
pub mod borderless;
pub mod color;
pub mod color_format;
pub mod color_picker;
pub mod combine;
pub mod dotnet;
pub mod film;
pub mod history;
pub mod history_search;
pub mod images;
pub mod indexer;
pub mod metadata;
pub mod ocr;
pub mod pin;
pub mod print;
// Not upstream: what a picture's text gives away.
pub mod private_data;
pub mod qr;
pub mod settings;
pub mod video;

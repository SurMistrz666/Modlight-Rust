//! ShareX-compatible custom uploaders (`.sxcu`): images, texts and files to a host of the
//! person's own choosing, and short links from one. An option, off by default; with it off
//! nothing here runs and everything goes to Modlight as before.
//!
//! * [`address`]: where its requests go, as it is shown.
//! * [`item`]: one uploader, its JSON and what it makes of an input.
//! * [`syntax`]: `{...}` and its functions, on [`json`] and [`json_path`], [`xml_path`] and
//!   [`pattern`].
//! * [`request`] and [`http`]: the request, and sending it. [`engine`]: one run.
//! * [`import`]: reading a `.sxcu` and what to say about it. [`store`]: `CustomUploaders.json`.
//! * [`redact`]: what must not be seen. [`limits`]: what nothing may exceed.
//!
//! The tasks' side (which upload goes where, questions to the person) is
//! [`crate::tasks::custom`].

pub mod address;
pub mod engine;
pub mod http;
pub mod import;
pub mod item;
pub mod json;
pub mod json_path;
pub mod limits;
pub mod pattern;
pub mod redact;
pub mod request;
pub mod store;
pub mod syntax;
pub mod text;
pub mod xml_path;

pub use address::Address;
pub use engine::Report;
pub use http::Limits;
pub use import::{Import, ImportPreview, Warning};
pub use item::{Body, CustomUploaderItem, DestinationTypes, RequestMethod, UploaderKind};
pub use request::{Payload, SentRequest};
pub use store::{
    CUSTOM_UPLOADERS_FILE, Choice, CustomTarget, CustomUploaderStore, CustomUploaders, LoadProblem,
};
pub use syntax::{EvalError, PromptError, Prompter};

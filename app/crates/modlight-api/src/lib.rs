//! The Modlight server protocol, as the desktop app speaks it.
//!
//! A port of the network half of the Windows client (`ShareX/Modlight/*.cs`, the
//! uploader and the URL shortener): the same endpoints, headers, bodies, timeouts and
//! refusal handling, with no GUI and no settings. Every call takes a [`Credential`] and
//! sends its token in the `x-api-key` header only; redirects are never followed.
//!
//! Not upstream: [`vault`], the calls an account whose files are encrypted needs, and the
//! grant its content requests carry; [`metadata`], the account's switch that removes
//! metadata from its uploads on the server.

pub mod account;
pub mod client;
pub mod downloads;
pub mod error;
pub mod extras;
pub mod host;
pub mod library;
pub mod metadata;
pub mod mime;
pub mod models;
pub mod proxy;
pub mod signin;
pub mod tus;
pub mod upload;
pub mod vault;
pub mod web;

pub use client::{API_KEY_HEADER, Api, Credential, REQUEST_TIMEOUT};
pub use downloads::{
    DOWNLOADS_PATH, DownloadsListing, DownloadsPlatform, PublishedBuild, parse_build,
    parse_downloads,
};
pub use error::{ApiError, ApiResult, FilesLocked, reason_phrase};
pub use extras::{
    DISK_PATH, DISK_TIMEOUT, DUPLICATE_SCAN_TIMEOUT, SETTINGS_CLIENT, SettingsAnswer,
    THEME_TIMEOUT, UploadAnswer, is_worth_queuing, server_text,
};
pub use host::{
    escape_data_string, is_plausible_token, rewrite_to_host, same_origin, try_normalize_host,
};
pub use library::{
    MAX_DELETE_IDS, MAX_MOTION_BYTES, MAX_THUMBNAIL_BYTES, Progress, ROOT_FOLDER,
    THUMBNAIL_TIMEOUT, UploadQuery, ZipOf,
};
pub use metadata::STRIP_METADATA_PATH;
pub use mime::{
    DEFAULT_MIME_TYPE, is_image_mime_type, mime_type_from_extension, mime_type_from_file_name,
};
pub use models::*;
pub use signin::{SignInFailure, SignedIn, display_name};
pub use tus::{
    TUS_CHUNK_SIZE, TransferOutcome, TransferReason, TransferResult, TusClient, TusFile,
    TusSession, TusSource, TusTimings,
};
pub use upload::{
    DEFAULT_BUFFER_SIZE, LiveOutcome, LiveUpload, ServerAnswer, UploadRefusal, UploadSource,
    buffer_size_for_power,
};
pub use vault::{
    EncryptionStatus, UNLOCK_HEADER, UnlockFailure, UnlockGrant, VaultAnswer, VaultProgress,
    VaultState,
};

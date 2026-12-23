//! Screen recording to video and GIF through ffmpeg (`ScreenRecordManager`,
//! `ScreenRecorder`, `ScreenRecordingOptions`, `FFmpegOptions`, `FFmpegCLIManager`).

pub mod args;
pub mod encoders;
pub mod ffmpeg;
pub mod mp4;
pub mod options;
pub mod recovery;
pub mod session;

pub use args::ScreenRecordingOptions;
pub use options::{FFmpegOptions, FFmpegVideoCodec, ScreenRecordOutput};
pub use session::{RecordState, RecorderControl, RecordingStatus};

//! `ScreenRecordingOptions.GetFFmpegCommands` / `GetFFmpegArgs` and the encode commands
//! of `ScreenRecorder`, as argument VECTORS (PORT.md section 5): nothing is ever handed
//! to a shell, and every path ffmpeg reads or writes is absolute, so no file name can be
//! mistaken for an option.
//!
//! The screen input is the platform's: raw BGRA frames (on Windows from DXGI Desktop
//! Duplication, GDI where it cannot serve; ScreenCaptureKit's on a Mac) on ffmpeg's
//! standard input, in place of upstream's
//! `gdigrab`/`ddagrab` devices. Microphones and cameras are upstream's on Windows,
//! ffmpeg's `dshow` device with upstream's buffer options (`video=`, `audio=`); on a Mac
//! they come through ffmpeg's `avfoundation` device. The hardware encoders get
//! upstream's options on Windows and become VideoToolbox on a Mac.

use std::path::{Path, PathBuf};

use super::options::{
    FFmpegAudioCodec, FFmpegOptions, FFmpegPaletteGenStatsMode, FFmpegPaletteUseDither,
    FFmpegPreset, FFmpegTune, FFmpegVideoCodec, capture_device,
};
use crate::capture::geometry::IRect;

/// `ScreenRecordingOptions`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenRecordingOptions {
    pub is_recording: bool,
    pub is_lossless: bool,
    pub input_path: Option<PathBuf>,
    pub output_path: PathBuf,
    pub fps: i64,
    /// The recorded area of the desktop, in points.
    pub capture_area: IRect,
    /// The size of the frames ScreenCaptureKit delivers for that area, in pixels.
    pub frame_size: (u32, u32),
    /// How those frames hold their pixels.
    pub frame_format: FrameFormat,
    /// Seconds; zero records until stopped.
    pub duration: f64,
    pub draw_cursor: bool,
    pub ffmpeg: FFmpegOptions,
    /// This ffmpeg takes what older ones refuse ([`super::ffmpeg::is_recent`]).
    pub recent_ffmpeg: bool,
}

impl Default for ScreenRecordingOptions {
    fn default() -> Self {
        ScreenRecordingOptions {
            is_recording: false,
            is_lossless: false,
            input_path: None,
            output_path: PathBuf::new(),
            fps: 30,
            capture_area: IRect::default(),
            frame_size: (0, 0),
            frame_format: FrameFormat::Bgra,
            duration: 0.0,
            draw_cursor: true,
            ffmpeg: FFmpegOptions::default(),
            recent_ffmpeg: false,
        }
    }
}

/// How a frame for the pipe holds its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameFormat {
    /// Blue, green, red and a byte to spare: what a screen is made of.
    #[default]
    Bgra,
    /// What most videos are made of: the brightness of every pixel, then the colour of
    /// every two by two of them (BT.709, video range). The graphics card turns the screen
    /// into it for next to nothing, and it is three eighths of the bytes: ffmpeg took
    /// 3024 x 1964 pixels 80 times a second as BGRA and 205 times as this.
    Nv12,
}

impl FrameFormat {
    /// ffmpeg's name of it.
    fn name(self) -> &'static str {
        match self {
            FrameFormat::Bgra => "bgra",
            FrameFormat::Nv12 => "nv12",
        }
    }

    /// The size of a frame, in bytes. (Both sides of an [`FrameFormat::Nv12`] are even.)
    pub fn bytes(self, (width, height): (u32, u32)) -> usize {
        let pixels = width as usize * height as usize;
        match self {
            FrameFormat::Bgra => pixels * 4,
            FrameFormat::Nv12 => pixels * 3 / 2,
        }
    }
}

/// The screen's RGB as the YUV of an HD video, and a word in the file that says so. Left
/// to itself ffmpeg counts by the rule for SD (BT.601) and does not say it, and a player
/// takes a video of 720 lines and more for HD: red (255, 0, 0) played as (255, 24, 0) and
/// green (0, 255, 0) as (0, 216, 0), upstream's recordings too.
const TRUE_COLOURS: &str = "scale=out_color_matrix=bt709:out_range=tv,\
     setparams=color_primaries=bt709:color_trc=iec61966-2-1";

/// An MP4 that plays although nobody finished it. Its index, without which nothing opens
/// it, stays in ffmpeg's memory until the recording ends: after a power cut, or with ffmpeg
/// killed, hours of recording were a file that could not be played. This writes the index
/// of every second along with it, at once to the disk, and turns the file into a plain MP4
/// at the end, the same packet for packet. (Not upstream.)
const RECOVERABLE: [&str; 6] = [
    "-movflags",
    "+hybrid_fragmented+delay_moov",
    "-frag_duration",
    "1000000",
    "-flush_packets",
    "1",
];

/// The seconds between two frames after which the later ones are counted, not timed: the
/// computer slept, or its clock was set. ffmpeg filled the hours of a closed lid with one
/// still picture, frame by frame. (Not upstream.)
const LONGEST_GAP: &str = "60";

/// The longest side of a picture a Mac's hardware H.264 encoder takes. (Its HEVC takes a
/// 6K display.)
pub const HARDWARE_H264_SIDE: u32 = 4096;

/// Whether arguments name an input by its number (`-map 1:a`, `[0:v]`): whoever wrote them
/// counted the screen as the first.
fn number_inputs(args: &[String]) -> bool {
    args.iter().any(|arg| {
        arg.starts_with("-map")
            || arg
                .split('[')
                .skip(1)
                .any(|label| label.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// Whether arguments have a filter graph. What it does not say where it takes it from, it
/// takes from the inputs in their order: `-i logo.png -filter_complex overlay` lays the logo
/// over the screen only while the screen is the first.
fn has_filter_graph(args: &[String]) -> bool {
    args.iter().any(|arg| {
        // (`-/filter_complex` reads it from a file.)
        let option = arg.strip_prefix("-/").or(arg.strip_prefix('-'));
        option.is_some_and(|name| name == "lavfi" || name.starts_with("filter_complex"))
    })
}

/// Where ffmpeg's frames come from while recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordingInput {
    /// Raw frames on standard input (the screen).
    Pipe,
    /// An avfoundation device only (a camera and/or a microphone): standard input is
    /// free, and `q` on it stops the recording as upstream does.
    Devices,
    /// Not recording (an encode of a file).
    File,
}

/// `Path.ChangeExtension`.
pub fn change_extension(path: &Path, extension: &str) -> PathBuf {
    path.with_extension(extension)
}

/// `$duration$` and `-t` use one decimal and the invariant culture.
fn duration_text(seconds: f64) -> String {
    format!("{seconds:.1}")
}

/// Split a command line the way upstream's string reached `Process.Start`
/// (`CommandLineToArgvW`): whitespace separates, double quotes group, `\"` is a quote.
pub fn split_command_line(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' => {
                // Backslashes are literal unless they precede a quote.
                let mut count = 0;
                while i < chars.len() && chars[i] == '\\' {
                    count += 1;
                    i += 1;
                }
                if i < chars.len() && chars[i] == '"' {
                    current.extend(std::iter::repeat_n('\\', count / 2));
                    if count % 2 == 1 {
                        current.push('"');
                        i += 1;
                    }
                } else {
                    current.extend(std::iter::repeat_n('\\', count));
                }
                has_token = true;
                continue;
            }
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
        i += 1;
    }
    if has_token {
        args.push(current);
    }
    args
}

fn push(args: &mut Vec<String>, items: &[&str]) {
    args.extend(items.iter().map(|s| s.to_string()));
}

/// The memory the frames may take that ffmpeg has read and not encoded yet.
const FRAMES_WAITING: u64 = 512 * 1024 * 1024;

impl ScreenRecordingOptions {
    /// Which input this recording reads.
    pub fn input(&self) -> RecordingInput {
        if !self.is_recording {
            RecordingInput::File
        } else if self.ffmpeg.is_video_source_selected()
            && capture_device::is_screen(&self.ffmpeg.VideoSource)
        {
            RecordingInput::Pipe
        } else {
            RecordingInput::Devices
        }
    }

    /// Whether a microphone is recorded beside the screen. ffmpeg then has two inputs, of
    /// which only the screen's ends: `q` cannot be typed where frames come in, and the end
    /// of the frames stopped nothing. Stop never came back, and with the app closed ffmpeg
    /// went on recording the microphone. The recording ends with its shortest stream now
    /// (`-shortest`).
    pub fn has_microphone_beside_the_screen(&self) -> bool {
        self.input() == RecordingInput::Pipe && self.ffmpeg.is_audio_source_selected()
    }

    /// The codec the screen is encoded with: the chosen one, but for a picture larger than
    /// a Mac's hardware H.264 takes. A whole 5K or 6K display was not recorded at all
    /// ("Cannot create compression session"). x264 writes the same kind of file. (Not
    /// upstream, which records on Windows only.)
    fn codec(&self) -> FFmpegVideoCodec {
        let (width, height) = self.frame_size;
        let hardware_h264 = matches!(
            self.ffmpeg.VideoCodec,
            FFmpegVideoCodec::h264_nvenc | FFmpegVideoCodec::h264_amf | FFmpegVideoCodec::h264_qsv
        );
        if cfg!(not(windows))
            && hardware_h264
            && self.input() != RecordingInput::Devices
            && width.max(height) > HARDWARE_H264_SIDE
        {
            FFmpegVideoCodec::libx264
        } else {
            self.ffmpeg.VideoCodec
        }
    }

    /// The codec of the sound: the chosen one, where the file takes it. A WebM holds Opus and
    /// Vorbis only, and AAC, which is chosen until somebody chooses another, made ffmpeg give
    /// up at once: VP8 or VP9 with a microphone was never recorded. An AVI takes no Opus.
    /// (Not upstream.)
    fn audio_codec(&self) -> FFmpegAudioCodec {
        use FFmpegAudioCodec::{libmp3lame, libopus, libvoaacenc};
        match (self.written_extension(), self.ffmpeg.AudioCodec) {
            ("webm", libvoaacenc | libmp3lame) => libopus,
            ("avi", libopus) => libmp3lame,
            (_, chosen) => chosen,
        }
    }

    /// The extension of the file ffmpeg writes: a first pass is an MP4 whatever comes of it.
    fn written_extension(&self) -> &'static str {
        if self.is_lossless {
            "mp4"
        } else {
            self.ffmpeg.extension()
        }
    }

    /// Whether the recording is written as a [`RECOVERABLE`] file, unless its own arguments
    /// say how it is to be written.
    fn is_recoverable(&self) -> bool {
        let own = split_command_line(&self.ffmpeg.UserArgs);
        self.recent_ffmpeg
            && self.is_recording
            && matches!(self.written_extension(), "mp4" | "m4a")
            && !own
                .iter()
                .any(|arg| matches!(arg.as_str(), "-f" | "-movflags" | "-frag_duration"))
    }

    /// Whether ffmpeg may be told by arguments of one's own to end before it is asked to.
    pub fn ends_by_itself(&self) -> bool {
        let own = split_command_line(&self.ffmpeg.UserArgs);
        self.ffmpeg.UseCustomCommands
            || own.iter().any(|arg| {
                matches!(
                    arg.as_str(),
                    "-t" | "-to" | "-fs" | "-shortest" | "-vframes"
                ) || arg.starts_with("-frames")
            })
    }

    /// Whether ffmpeg has nothing left to do after the last frame but to encode what waits
    /// and close the file. Not when the index still has to move to the front of a long one,
    /// nor with commands or filters of one's own, which may only begin there.
    pub fn ends_with_the_last_frame(&self) -> bool {
        let own = split_command_line(&self.ffmpeg.UserArgs);
        !self.ffmpeg.UseCustomCommands
            && (self.is_recoverable() || !matches!(self.written_extension(), "mp4" | "m4a"))
            && !own.iter().any(|arg| {
                matches!(arg.as_str(), "-vf" | "-af" | "-lavfi") || arg.starts_with("-filter")
            })
    }

    /// The input arguments for the screen pipe. A frame counts from the moment it arrives,
    /// as gdigrab's do upstream: counted by their number, the frames a busy computer had
    /// not the time for were missing from the video's length, which played too fast and
    /// ran ahead of its sound. And as many frames wait for the encoder as fit in
    /// [`FRAMES_WAITING`]: upstream's 1024 are 8 GB of a 1080p screen.
    fn pipe_input(&self, framerate: &str) -> Vec<String> {
        let mut input = Vec::new();
        let args = &mut input;
        let (w, h) = self.frame_size;
        let frame = (self.frame_format.bytes(self.frame_size) as u64).max(1);
        let waiting = (FRAMES_WAITING / frame).clamp(8, 1024);
        push(
            args,
            &["-f", "rawvideo", "-pix_fmt", self.frame_format.name()],
        );
        if self.frame_format == FrameFormat::Nv12 {
            // Raw frames do not say what their numbers mean; the video is to say it.
            push(
                args,
                &[
                    "-color_range",
                    "tv",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "iec61966-2-1",
                ],
            );
        }
        args.push("-video_size".into());
        args.push(format!("{w}x{h}"));
        args.push("-framerate".into());
        args.push(framerate.into());
        push(args, &["-use_wallclock_as_timestamps", "1"]);
        push(args, &["-dts_error_threshold", LONGEST_GAP]);
        args.push("-thread_queue_size".into());
        args.push(waiting.to_string());
        push(args, &["-i", "pipe:0"]);
        input
    }

    /// The place of the screen among a custom command's arguments: behind its other inputs
    /// (see `build_args`), and first of all where they are numbered or their order counts.
    fn place_of_the_screen(args: &[String]) -> usize {
        if number_inputs(args) || has_filter_graph(args) {
            return 0;
        }
        args.iter()
            .rposition(|arg| arg == "-i")
            .map_or(0, |i| (i + 2).min(args.len()))
    }

    /// Whether the video is made of the screen's colours in RGB ([`TRUE_COLOURS`]): not one
    /// of an RGB format, nor one whose own arguments say what to do with the picture.
    fn takes_rgb_screen(&self) -> bool {
        let rgb = matches!(
            self.ffmpeg.VideoCodec,
            FFmpegVideoCodec::gif | FFmpegVideoCodec::libwebp | FFmpegVideoCodec::apng
        );
        let own = split_command_line(&self.ffmpeg.UserArgs);
        let own = own.iter().any(|arg| {
            matches!(arg.as_str(), "-vf" | "-lavfi" | "-pix_fmt") || arg.starts_with("-filter")
        });
        (self.is_lossless || !rgb) && !own && capture_device::is_screen(&self.ffmpeg.VideoSource)
    }

    /// Whether the video keeps no more colour than an [`FrameFormat::Nv12`] frame has: then
    /// the screen may come as that. Not a first pass (a GIF has the colour of every
    /// pixel), nor a recording whose own arguments ask for a pixel format or, with custom
    /// commands, may do anything.
    pub fn ends_in_yuv420(&self) -> bool {
        let rgb = matches!(
            self.ffmpeg.VideoCodec,
            FFmpegVideoCodec::gif | FFmpegVideoCodec::libwebp | FFmpegVideoCodec::apng
        );
        !rgb && !self.is_lossless
            && !self.ffmpeg.UseCustomCommands
            && !self.ffmpeg.UserArgs.contains("pix_fmt")
    }

    /// `AppendInputDevice(args, "dshow", audio)`: the queue, a 256 MB real-time buffer
    /// and, for a microphone, an 80 ms device buffer.
    #[cfg(windows)]
    fn device_input(args: &mut Vec<String>, audio: bool) {
        push(
            args,
            &[
                "-f",
                "dshow",
                "-thread_queue_size",
                "1024",
                "-rtbufsize",
                "256M",
            ],
        );
        if audio {
            push(args, &["-audio_buffer_size", "80"]);
        }
    }

    /// `AppendInputDevice` for avfoundation.
    #[cfg(not(windows))]
    fn device_input(args: &mut Vec<String>, audio: bool) {
        push(args, &["-f", "avfoundation", "-thread_queue_size", "1024"]);
        if audio {
            // The counterpart of dshow's -audio_buffer_size: avfoundation has none; the
            // queue size above is what keeps audio from dropping.
        }
    }

    /// The input name of a microphone alone: `audio=<name>` (dshow), `:<name>`
    /// (avfoundation). One argument whatever the name holds.
    fn audio_device(name: &str) -> String {
        if cfg!(windows) {
            format!("audio={name}")
        } else {
            format!(":{name}")
        }
    }

    /// The input name of a camera, with a microphone or without: `video=<camera>` and
    /// `:audio=<microphone>` (dshow), `<camera>:<microphone>` or `<camera>:none`
    /// (avfoundation).
    fn camera_device(camera: &str, microphone: Option<&str>) -> String {
        if cfg!(windows) {
            match microphone {
                Some(microphone) => format!("video={camera}:audio={microphone}"),
                None => format!("video={camera}"),
            }
        } else {
            format!("{camera}:{}", microphone.unwrap_or("none"))
        }
    }

    /// `GetFFmpegCommands`.
    pub fn ffmpeg_commands(&self) -> Option<Vec<String>> {
        if !self.is_lossless
            && self.ffmpeg.UseCustomCommands
            && !self.ffmpeg.CustomCommands.trim().is_empty()
        {
            let output = change_extension(&self.output_path, self.ffmpeg.extension());
            let text =
                replace_ignore_case(&self.ffmpeg.CustomCommands, "$fps$", &self.fps.to_string());
            let text = replace_ignore_case(&text, "$area_x$", &self.capture_area.x.to_string());
            let text = replace_ignore_case(&text, "$area_y$", &self.capture_area.y.to_string());
            let text =
                replace_ignore_case(&text, "$area_width$", &self.capture_area.width.to_string());
            let text = replace_ignore_case(
                &text,
                "$area_height$",
                &self.capture_area.height.to_string(),
            );
            let text =
                replace_ignore_case(&text, "$cursor$", if self.draw_cursor { "1" } else { "0" });
            let text = replace_ignore_case(&text, "$duration$", &duration_text(self.duration));
            let mut args = split_command_line(&text);
            if self.input() == RecordingInput::Pipe {
                // Commands from before `-shortest` was in the template, or from ShareX,
                // would never end beside a microphone. (A file ends by itself, and a tune
                // shorter than the recording is not to end that.)
                if args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "avfoundation" | "dshow"))
                    && !args.iter().any(|arg| arg == "-shortest")
                    && let Some(at) = args
                        .iter()
                        .position(|arg| arg.to_ascii_lowercase().contains("$output$"))
                {
                    args.insert(at, "-shortest".into());
                }
                let at = Self::place_of_the_screen(&args);
                args.splice(at..at, self.pipe_input(&self.fps.to_string()));
            }
            // The output is one argument whatever it contains, so it is put in place
            // after the split rather than spliced into the text.
            for arg in &mut args {
                *arg = replace_ignore_case(arg, "$output$", &output.to_string_lossy());
            }
            return Some(args);
        }
        self.ffmpeg_args()
    }

    /// `GetFFmpegArgs`.
    pub fn ffmpeg_args(&self) -> Option<Vec<String>> {
        self.build_args(false)
    }

    /// `GetFFmpegArgs()` as the text the options window shows, and `GetFFmpegArgs(true)`,
    /// the template "Use custom commands" starts from: `$fps$`, `$duration$` and
    /// `$output$` in place of the values. The screen's pipe input is not part of a
    /// template: a custom command gets it by itself (`place_of_the_screen`).
    pub fn ffmpeg_args_text(&self, custom: bool) -> Option<String> {
        self.build_args(custom).map(|args| join_command_line(&args))
    }

    fn build_args(&self, custom: bool) -> Option<Vec<String>> {
        let ffmpeg = &self.ffmpeg;
        if self.is_recording
            && !ffmpeg.is_video_source_selected()
            && !ffmpeg.is_audio_source_selected()
        {
            return None;
        }
        let mut args = Vec::new();
        let framerate = if custom {
            "$fps$".to_string()
        } else {
            self.fps.to_string()
        };

        if self.is_recording {
            if ffmpeg.is_video_source_selected() {
                if capture_device::is_screen(&ffmpeg.VideoSource) {
                    if ffmpeg.is_audio_source_selected() {
                        Self::device_input(&mut args, true);
                        args.push("-i".into());
                        args.push(Self::audio_device(&ffmpeg.AudioSource));
                    }
                    if !custom {
                        // Not upstream: the microphone comes first. ffmpeg opens its inputs
                        // one after the other and counts each from its own beginning, and
                        // a microphone takes its time: the picture began when it had not
                        // been opened yet, and the sound ran ahead by as much (0.7 s for one
                        // that takes 0.8 s). The screen waits at the pipe, and begins with it.
                        let own = split_command_line(&ffmpeg.UserArgs);
                        let at = if number_inputs(&own) { 0 } else { args.len() };
                        args.splice(at..at, self.pipe_input(&framerate));
                    }
                } else {
                    // A camera: one device input carrying video and audio.
                    Self::device_input(&mut args, ffmpeg.is_audio_source_selected());
                    args.push("-framerate".into());
                    args.push(framerate.clone());
                    args.push("-i".into());
                    let microphone = ffmpeg
                        .is_audio_source_selected()
                        .then_some(ffmpeg.AudioSource.as_str());
                    args.push(Self::camera_device(&ffmpeg.VideoSource, microphone));
                }
            } else if ffmpeg.is_audio_source_selected() {
                Self::device_input(&mut args, true);
                args.push("-i".into());
                args.push(Self::audio_device(&ffmpeg.AudioSource));
            }
        } else {
            args.push("-i".into());
            args.push(
                self.input_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }

        if !ffmpeg.UserArgs.trim().is_empty() {
            args.extend(split_command_line(&ffmpeg.UserArgs));
        }

        if ffmpeg.is_video_source_selected() {
            let rgb = custom || self.frame_format == FrameFormat::Bgra;
            if self.is_recording && rgb && self.takes_rgb_screen() {
                push(&mut args, &["-vf", TRUE_COLOURS]);
            }
            let codec = self.codec();
            if self.is_lossless || codec != FFmpegVideoCodec::apng {
                let encoder = if self.is_lossless {
                    FFmpegVideoCodec::libx264.encoder()
                } else {
                    codec.encoder()
                };
                push(&mut args, &["-c:v", encoder]);
                args.push("-r".into());
                args.push(framerate.clone());
            }

            if self.is_lossless {
                push(
                    &mut args,
                    &[
                        "-preset",
                        FFmpegPreset::ultrafast.name(),
                        "-tune",
                        FFmpegTune::zerolatency.name(),
                        "-qp",
                        "0",
                    ],
                );
            } else {
                match codec {
                    FFmpegVideoCodec::libx264 | FFmpegVideoCodec::libx265 => {
                        push(&mut args, &["-preset", ffmpeg.x264_Preset.name()]);
                        if self.is_recording {
                            push(&mut args, &["-tune", FFmpegTune::zerolatency.name()]);
                        }
                        if ffmpeg.x264_Use_Bitrate {
                            args.push("-b:v".into());
                            args.push(format!("{}k", ffmpeg.x264_Bitrate));
                        } else {
                            args.push("-crf".into());
                            args.push(ffmpeg.x264_CRF.to_string());
                        }
                        push(&mut args, &["-pix_fmt", "yuv420p"]);
                        if !self.is_recoverable() {
                            push(&mut args, &["-movflags", "+faststart"]);
                        }
                    }
                    FFmpegVideoCodec::libvpx | FFmpegVideoCodec::libvpx_vp9 => {
                        if self.is_recording {
                            push(&mut args, &["-deadline", "realtime"]);
                        }
                        args.push("-b:v".into());
                        args.push(format!("{}k", ffmpeg.VPx_Bitrate));
                        push(&mut args, &["-pix_fmt", "yuv420p"]);
                    }
                    FFmpegVideoCodec::libxvid => {
                        args.push("-qscale:v".into());
                        args.push(ffmpeg.XviD_QScale.to_string());
                    }
                    FFmpegVideoCodec::h264_nvenc | FFmpegVideoCodec::hevc_nvenc => {
                        // NVENC is Windows hardware; on a Mac VideoToolbox takes its
                        // bitrate and nothing else.
                        if cfg!(windows) {
                            push(&mut args, &["-preset", ffmpeg.NVENC_Preset.name()]);
                            push(&mut args, &["-tune", ffmpeg.NVENC_Tune.name()]);
                        }
                        args.push("-b:v".into());
                        args.push(format!("{}k", ffmpeg.NVENC_Bitrate));
                        if !self.is_recoverable() {
                            push(&mut args, &["-movflags", "+faststart"]);
                        }
                    }
                    FFmpegVideoCodec::h264_amf | FFmpegVideoCodec::hevc_amf => {
                        if cfg!(windows) {
                            push(&mut args, &["-usage", ffmpeg.AMF_Usage.name()]);
                            push(&mut args, &["-quality", ffmpeg.AMF_Quality.name()]);
                        }
                        args.push("-b:v".into());
                        args.push(format!("{}k", ffmpeg.AMF_Bitrate));
                        push(&mut args, &["-pix_fmt", "yuv420p"]);
                    }
                    FFmpegVideoCodec::h264_qsv | FFmpegVideoCodec::hevc_qsv => {
                        if cfg!(windows) {
                            push(&mut args, &["-preset", ffmpeg.QSV_Preset.name()]);
                        }
                        args.push("-b:v".into());
                        args.push(format!("{}k", ffmpeg.QSV_Bitrate));
                    }
                    FFmpegVideoCodec::libwebp => {
                        push(
                            &mut args,
                            &["-lossless", "0", "-preset", "default", "-loop", "0"],
                        );
                    }
                    FFmpegVideoCodec::apng => {
                        push(&mut args, &["-f", "apng", "-plays", "0"]);
                    }
                    FFmpegVideoCodec::gif => {}
                }
                if matches!(
                    codec,
                    FFmpegVideoCodec::libx265
                        | FFmpegVideoCodec::hevc_nvenc
                        | FFmpegVideoCodec::hevc_amf
                        | FFmpegVideoCodec::hevc_qsv
                ) {
                    push(&mut args, &["-tag:v", "hvc1"]);
                }
            }
        }

        if ffmpeg.is_audio_source_selected() {
            match self.audio_codec() {
                FFmpegAudioCodec::libvoaacenc => {
                    push(&mut args, &["-c:a", "aac", "-ac", "2", "-b:a"]);
                    args.push(format!("{}k", ffmpeg.AAC_Bitrate));
                }
                FFmpegAudioCodec::libopus => {
                    // Not upstream: two channels, as of AAC. Of a device with 3, 4 or 16 (an
                    // audio interface, a virtual one) ffmpeg wrote nothing ("Invalid channel
                    // layout").
                    push(&mut args, &["-c:a", "libopus", "-ac", "2", "-b:a"]);
                    args.push(format!("{}k", ffmpeg.Opus_Bitrate));
                }
                FFmpegAudioCodec::libvorbis => {
                    push(&mut args, &["-c:a", "libvorbis", "-qscale:a"]);
                    args.push(ffmpeg.Vorbis_QScale.to_string());
                }
                FFmpegAudioCodec::libmp3lame => {
                    push(&mut args, &["-c:a", "libmp3lame", "-qscale:a"]);
                    args.push(ffmpeg.MP3_QScale.to_string());
                }
            }
        }

        if self.has_microphone_beside_the_screen() {
            args.push("-shortest".into());
            if self.recent_ffmpeg {
                // With a microphone gone silent ffmpeg keeps the frames of this many
                // seconds, not of ten: those are 3.7 GB of a 4K screen.
                push(&mut args, &["-shortest_buf_duration", "1"]);
            }
        }
        if self.is_recoverable() {
            push(&mut args, &RECOVERABLE);
        }

        if self.duration > 0.0 {
            args.push("-t".into());
            args.push(if custom {
                "$duration$".into()
            } else {
                duration_text(self.duration)
            });
        }

        args.push("-y".into());
        args.push(if custom {
            "$output$".into()
        } else {
            change_extension(&self.output_path, self.written_extension())
                .to_string_lossy()
                .into_owned()
        });
        Some(args)
    }
}

/// An argument vector as one line that [`split_command_line`] reads back: arguments
/// with spaces, quotes or nothing in them are quoted (`Helpers.EscapeCLIText`).
pub fn join_command_line(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
                return arg.clone();
            }
            let mut quoted = String::from("\"");
            let mut backslashes = 0;
            for c in arg.chars() {
                match c {
                    '\\' => backslashes += 1,
                    '"' => {
                        quoted.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                        quoted.push('"');
                        backslashes = 0;
                    }
                    c => {
                        quoted.extend(std::iter::repeat_n('\\', backslashes));
                        quoted.push(c);
                        backslashes = 0;
                    }
                }
            }
            quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
            quoted.push('"');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `ScreenRecorder.FFmpegEncodeAsGIF`: the two-filter palette pass.
///
/// Not upstream: the recording is read twice, as two inputs. The one palette of all its
/// frames is there when the last has been seen, and with one input ffmpeg kept every frame
/// until then, unpacked: 1.9 GB for ten seconds of 1512 x 982 at 30 frames a second, 16 GB
/// for half a minute of a whole MacBook screen. Now 0.2 GB however long it is, in half the
/// time, and the GIF is the same to the byte. (A palette for each frame waits for nothing.)
pub fn gif_encode_args(input: &Path, output: &Path, options: &FFmpegOptions) -> Vec<String> {
    let of_each = options.GIFStatsMode == FFmpegPaletteGenStatsMode::single;
    let mut lavfi = format!(
        "{}palettegen=stats_mode={}[palette],[0:v][palette]paletteuse=dither={}",
        if of_each { "" } else { "[1:v]" },
        options.GIFStatsMode.name(),
        options.GIFDither.name()
    );
    if options.GIFDither == FFmpegPaletteUseDither::bayer {
        lavfi.push_str(&format!(":bayer_scale={}", options.GIFBayerScale));
    }
    if of_each {
        lavfi.push_str(":new=1");
    }
    let input = input.to_string_lossy().into_owned();
    let mut args = vec!["-i".into(), input.clone()];
    if !of_each {
        args.extend(["-i".into(), input]);
    }
    args.extend([
        "-lavfi".into(),
        lavfi,
        "-y".into(),
        output.to_string_lossy().into_owned(),
    ]);
    args
}

/// `FFmpegCLIManager.ConcatenateVideos`: the list file's text and the arguments.
pub fn concat_args(inputs: &[PathBuf], list_file: &Path, output: &Path) -> (String, Vec<String>) {
    let contents = inputs
        .iter()
        .map(|p| format!("file '{}'", p.to_string_lossy().replace('\'', "'\\''")))
        .collect::<Vec<_>>()
        .join("\n");
    let args = vec![
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_file.to_string_lossy().into_owned(),
        "-c".into(),
        "copy".into(),
        // Not upstream: asked whether to write over a file, and with nobody to answer,
        // ffmpeg does nothing and calls it a success.
        "-y".into(),
        output.to_string_lossy().into_owned(),
    ];
    (contents, args)
}

/// The device list command: upstream's `-list_devices true -f dshow -i dummy` on
/// Windows (`GetDirectShowDevices`), the avfoundation listing on a Mac.
pub fn list_devices_args() -> Vec<String> {
    let args: &[&str] = if cfg!(windows) {
        &["-list_devices", "true", "-f", "dshow", "-i", "dummy"]
    } else {
        &[
            "-hide_banner",
            "-f",
            "avfoundation",
            "-list_devices",
            "true",
            "-i",
            "",
        ]
    };
    args.iter().map(|s| s.to_string()).collect()
}

/// Cameras and microphones, read from the device list's output. On a Mac the "Capture
/// screen" entries are left out: the screen is recorded through ScreenCaptureKit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub video: Vec<String>,
    pub audio: Vec<String>,
}

/// `GetDirectShowDevices`' reading of ffmpeg's output: a `[dshow @ ...]` or `[in#0 @
/// ...]` line with a quoted name is a device; the section headers of older ffmpeg
/// builds ("DirectShow video devices", "DirectShow audio devices") and the "(video)" or
/// "(audio)" a newer one prints after the name say which kind. An "Alternative name"
/// line is not a device.
#[cfg(windows)]
pub fn parse_devices(output: &str) -> Devices {
    let mut devices = Devices::default();
    let mut audio = false;
    for line in output.lines() {
        if line.contains("] DirectShow video devices") {
            audio = false;
            continue;
        }
        if line.contains("] DirectShow audio devices") {
            audio = true;
            continue;
        }
        // \[(?:dshow|in#0) @ \w+\] +"(.+)"
        let Some(start) = line.find("[dshow @ ").or_else(|| line.find("[in#0 @ ")) else {
            continue;
        };
        let rest = &line[start..];
        let Some(close) = rest.find(']') else {
            continue;
        };
        let address = rest[..close].rsplit(' ').next().unwrap_or("");
        if address.is_empty() || !address.chars().all(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let after = &rest[close + 1..];
        let trimmed = after.trim_start_matches(' ');
        if trimmed.len() == after.len() || !trimmed.starts_with('"') {
            continue;
        }
        // `(.+)"`: greedy, up to the last quote of the line.
        let Some(end) = trimmed.rfind('"').filter(|end| *end > 1) else {
            continue;
        };
        let name = trimmed[1..end].to_string();
        if line.ends_with("\" (video)") {
            audio = false;
        } else if line.ends_with("\" (audio)") {
            audio = true;
        }
        if audio {
            devices.audio.push(name);
        } else {
            devices.video.push(name);
        }
    }
    devices
}

#[cfg(not(windows))]
pub fn parse_devices(output: &str) -> Devices {
    let mut devices = Devices::default();
    let mut audio = false;
    for line in output.lines() {
        if line.contains("AVFoundation video devices") {
            audio = false;
            continue;
        }
        if line.contains("AVFoundation audio devices") {
            audio = true;
            continue;
        }
        // "[AVFoundation indev @ 0x...] [0] FaceTime HD Camera"
        let Some(rest) = line.split_once("] [").map(|(_, rest)| rest) else {
            continue;
        };
        let Some((index, name)) = rest.split_once("] ") else {
            continue;
        };
        if index.parse::<u32>().is_err() {
            continue;
        }
        let name = name.trim().to_string();
        if audio {
            devices.audio.push(name);
        } else if !name.starts_with("Capture screen") {
            devices.video.push(name);
        }
    }
    devices
}

fn replace_ignore_case(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return text.to_string();
    }
    let lower = text.to_ascii_lowercase();
    let needle = from.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut start = 0;
    while let Some(found) = lower[start..].find(&needle) {
        let at = start + found;
        out.push_str(&text[last..at]);
        out.push_str(to);
        last = at + from.len();
        start = last;
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording() -> ScreenRecordingOptions {
        ScreenRecordingOptions {
            is_recording: true,
            output_path: PathBuf::from("/Users/q/Screenshots/2026-10/clip.mp4"),
            fps: 30,
            capture_area: IRect::new(100, 50, 640, 360),
            frame_size: (1280, 720),
            ..ScreenRecordingOptions::default()
        }
    }

    #[test]
    fn a_screen_recording_reads_frames_from_the_pipe() {
        let args = recording().ffmpeg_commands().unwrap();
        assert_eq!(
            args,
            [
                "-f",
                "rawvideo",
                "-pix_fmt",
                "bgra",
                "-video_size",
                "1280x720",
                "-framerate",
                "30",
                "-use_wallclock_as_timestamps",
                "1",
                "-dts_error_threshold",
                "60",
                "-thread_queue_size",
                "145",
                "-i",
                "pipe:0",
                "-vf",
                TRUE_COLOURS,
                "-c:v",
                "libx264",
                "-r",
                "30",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-crf",
                "28",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                "-y",
                "/Users/q/Screenshots/2026-10/clip.mp4"
            ]
        );
        assert_eq!(recording().input(), RecordingInput::Pipe);
    }

    /// With the sound's codec left at AAC no VP8 or VP9 recording had a microphone.
    #[test]
    fn the_sound_is_one_the_file_can_hold() {
        use FFmpegAudioCodec::{libmp3lame, libopus, libvoaacenc, libvorbis};
        let sound = |video, audio, first_pass| {
            let mut options = recording();
            options.ffmpeg.VideoCodec = video;
            options.ffmpeg.AudioSource = "Mic".into();
            options.ffmpeg.AudioCodec = audio;
            options.is_lossless = first_pass;
            let args = options.ffmpeg_commands().unwrap();
            let from = args.iter().position(|arg| arg == "-c:a").unwrap();
            let to = args.iter().position(|arg| arg == "-shortest").unwrap();
            args[from + 1..to].join(" ")
        };
        use FFmpegVideoCodec::{libvpx_vp9, libx264, libxvid};
        for chosen in [libvoaacenc, libmp3lame, libopus] {
            assert_eq!(sound(libvpx_vp9, chosen, false), "libopus -ac 2 -b:a 128k");
        }
        assert_eq!(sound(libvpx_vp9, libvorbis, false), "libvorbis -qscale:a 3");
        for chosen in [libopus, libmp3lame] {
            assert_eq!(sound(libxvid, chosen, false), "libmp3lame -qscale:a 4");
        }
        // An ffmpeg that has Vorbis writes it into an AVI as well (`encoders`).
        assert_eq!(sound(libxvid, libvorbis, false), "libvorbis -qscale:a 3");
        // An MP4 holds them all; so does the first of two passes, which is one.
        assert_eq!(sound(libx264, libopus, false), "libopus -ac 2 -b:a 128k");
        assert_eq!(sound(libvpx_vp9, libvoaacenc, true), "aac -ac 2 -b:a 128k");
    }

    /// A Mac's hardware H.264 refuses a side of more than 4096 pixels, and the recording of
    /// a whole 5K display failed as it began.
    #[cfg(not(windows))]
    #[test]
    fn a_display_too_large_for_hardware_h264_is_still_recorded() {
        let encoder = |codec, frame_size| {
            let mut options = recording();
            options.ffmpeg.VideoCodec = codec;
            options.frame_size = frame_size;
            let args = options.ffmpeg_commands().unwrap();
            let at = args.iter().position(|arg| arg == "-c:v").unwrap();
            args[at + 1..].join(" ")
        };
        use FFmpegVideoCodec::{h264_nvenc, h264_qsv, hevc_nvenc};
        let fits = encoder(h264_nvenc, (4096, 2304));
        assert!(fits.starts_with("h264_videotoolbox "), "{fits}");
        for (codec, size) in [(h264_nvenc, (5120, 2880)), (h264_qsv, (2880, 5120))] {
            let large = encoder(codec, size);
            assert!(large.starts_with("libx264 "), "{large}");
            assert!(large.contains("-crf 28 -pix_fmt yuv420p"), "{large}");
            assert!(large.ends_with("clip.mp4"), "{large}");
        }
        let hevc = encoder(hevc_nvenc, (6016, 3384));
        assert!(hevc.starts_with("hevc_videotoolbox "), "{hevc}");

        // The second pass of a recording in two failed as well.
        let mut second = recording();
        second.is_recording = false;
        second.input_path = Some(PathBuf::from("/in/first.mp4"));
        second.ffmpeg.VideoCodec = h264_nvenc;
        second.frame_size = (5120, 2880);
        let second = second.ffmpeg_commands().unwrap().join(" ");
        assert!(second.contains("-c:v libx264 "), "{second}");
    }

    /// Frames that are YUV already say which one, and nothing converts them again.
    #[test]
    fn yuv_frames_say_what_their_numbers_mean() {
        let mut options = recording();
        assert!(options.ends_in_yuv420());
        options.frame_format = FrameFormat::Nv12;
        let text = options.ffmpeg_commands().unwrap().join(" ");
        assert!(text.starts_with(
            "-f rawvideo -pix_fmt nv12 -color_range tv -colorspace bt709 \
             -color_primaries bt709 -color_trc iec61966-2-1 -video_size 1280x720"
        ));
        assert!(!text.contains("-vf"), "{text}");
        assert_eq!(FrameFormat::Nv12.bytes((1280, 720)), 1_382_400);
        assert_eq!(FrameFormat::Bgra.bytes((1280, 720)), 3_686_400);
        // More frames of the smaller kind wait for the encoder in the same room.
        assert!(text.contains("-thread_queue_size 388 "), "{text}");
    }

    /// A GIF keeps the colour of every pixel, and arguments of one's own come first.
    #[test]
    fn the_screen_stays_rgb_for_whoever_needs_it() {
        let mut gif = recording();
        gif.ffmpeg.VideoCodec = FFmpegVideoCodec::gif;
        assert!(!gif.ends_in_yuv420());
        let mut first_pass = recording();
        first_pass.is_lossless = true;
        assert!(!first_pass.ends_in_yuv420());
        let text = first_pass.ffmpeg_args().unwrap().join(" ");
        assert!(text.contains(TRUE_COLOURS), "{text}");

        let mut custom = recording();
        custom.ffmpeg.UseCustomCommands = true;
        assert!(!custom.ends_in_yuv420());
        for (arguments, yuv) in [("-pix_fmt yuv444p", false), ("-vf scale=640:-2", true)] {
            let mut own = recording();
            own.ffmpeg.UserArgs = arguments.into();
            assert_eq!(own.ends_in_yuv420(), yuv, "{arguments}");
            let text = own.ffmpeg_args().unwrap().join(" ");
            assert!(!text.contains(TRUE_COLOURS), "{text}");
        }
        // A camera says itself what it sends.
        let mut camera = recording();
        camera.ffmpeg.VideoSource = "FaceTime HD Camera".into();
        let text = camera.ffmpeg_args().unwrap().join(" ");
        assert!(!text.contains(TRUE_COLOURS), "{text}");
    }

    #[test]
    fn the_custom_template_has_placeholders_and_no_pipe() {
        let mut options = recording();
        options.duration = 5.0;
        let template = options.ffmpeg_args_text(true).unwrap();
        assert_eq!(
            template,
            format!(
                "-vf {TRUE_COLOURS} -c:v libx264 -r $fps$ -preset ultrafast -tune zerolatency -crf 28 -pix_fmt yuv420p -movflags +faststart -t $duration$ -y $output$"
            )
        );
        // Used as custom commands, the template records the same as the defaults.
        options.ffmpeg.UseCustomCommands = true;
        options.ffmpeg.CustomCommands = template;
        let custom = options.ffmpeg_commands().unwrap();
        options.ffmpeg.UseCustomCommands = false;
        assert_eq!(custom, options.ffmpeg_args().unwrap());
    }

    #[test]
    fn a_joined_command_line_splits_back() {
        let args: Vec<String> = [
            "-i",
            ":MacBook Pro Microphone",
            "",
            "a\\\"b",
            "C:\\x\\",
            "plain",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let text = join_command_line(&args);
        assert!(text.starts_with("-i \":MacBook Pro Microphone\" \"\""));
        assert_eq!(split_command_line(&text), args);
    }

    #[cfg(not(windows))]
    #[test]
    fn microphone_bitrate_duration_and_hevc_tag() {
        let mut options = recording();
        options.ffmpeg.AudioSource = "MacBook Pro Microphone".into();
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::libx265;
        options.ffmpeg.x264_Use_Bitrate = true;
        options.ffmpeg.x264_Bitrate = 5000;
        options.duration = 3.0;
        let args = options.ffmpeg_args().unwrap();
        let text = args.join(" ");
        // The microphone is opened before the picture begins.
        assert!(text.starts_with(
            "-f avfoundation -thread_queue_size 1024 -i :MacBook Pro Microphone -f rawvideo"
        ));
        assert!(text.contains("-c:v libx265"));
        assert!(text.contains("-b:v 5000k"));
        assert!(!text.contains("-crf"));
        assert!(text.contains("-tag:v hvc1"));
        assert!(text.contains("-c:a aac -ac 2 -b:a 128k"));
        assert!(text.ends_with("-shortest -t 3.0 -y /Users/q/Screenshots/2026-10/clip.mp4"));
        // The device name is ONE argument, spaces and all.
        assert!(args.iter().any(|a| a == ":MacBook Pro Microphone"));
    }

    /// A microphone beside the screen never ends by itself: the recording ends with the
    /// picture. Whoever counts the inputs finds the screen where it was, and custom
    /// commands from before end as well.
    #[test]
    fn a_recording_with_a_microphone_ends_with_the_picture() {
        let mut options = recording();
        assert!(!options.has_microphone_beside_the_screen());
        assert!(!options.ffmpeg_args().unwrap().contains(&"-shortest".into()));
        options.ffmpeg.AudioSource = "Microphone".into();
        assert!(options.has_microphone_beside_the_screen());
        let place = |args: &[String], what: &str| args.iter().position(|a| a == what);
        let microphone = if cfg!(windows) {
            "audio=Microphone"
        } else {
            ":Microphone"
        };
        let args = options.ffmpeg_commands().unwrap();
        assert!(place(&args, microphone) < place(&args, "pipe:0"));
        assert!(args.contains(&"-shortest".into()));
        assert!(!args.contains(&"-shortest_buf_duration".into()));
        options.recent_ffmpeg = true;
        let args = options.ffmpeg_commands().unwrap();
        assert!(args.contains(&"-shortest_buf_duration".into()));
        options.recent_ffmpeg = false;

        for own in ["-map 0:v -map 1:a", "-filter_complex [0:v]hflip"] {
            options.ffmpeg.UserArgs = own.into();
            let args = options.ffmpeg_commands().unwrap();
            assert!(
                place(&args, "pipe:0") < place(&args, microphone),
                "{args:?}"
            );
        }
        options.ffmpeg.UserArgs.clear();

        // The template records the same as the defaults here too.
        let template = options.ffmpeg_args_text(true).unwrap();
        let defaults = options.ffmpeg_args().unwrap();
        options.ffmpeg.UseCustomCommands = true;
        options.ffmpeg.CustomCommands = template;
        assert_eq!(options.ffmpeg_commands().unwrap(), defaults);
        options.ffmpeg.CustomCommands =
            "-f dshow -i audio=x -map 0 -map 1 -c:v libx264 -y $output$".into();
        let args = options.ffmpeg_commands().unwrap();
        assert_eq!(place(&args, "pipe:0"), Some(15), "{args:?}");
        assert_eq!(args[args.len() - 2], "-shortest");
        // A tune ends by itself, and is not to end the recording.
        options.ffmpeg.CustomCommands = "-i tune.mp3 -c:v libx264 -y $output$".into();
        let args = options.ffmpeg_commands().unwrap();
        assert!(!args.contains(&"-shortest".into()));
        assert!(place(&args, "tune.mp3") < place(&args, "pipe:0"));
        // A second picture is laid over the screen, not the screen over it: the video had
        // the size of the logo, and the recording lay on top.
        for graph in [
            "-filter_complex overlay=10:10",
            "-lavfi overlay",
            "-/filter_complex marks.txt",
        ] {
            options.ffmpeg.CustomCommands = format!("-i logo.png {graph} -c:v libx264 -y $output$");
            let args = options.ffmpeg_commands().unwrap();
            assert!(
                place(&args, "pipe:0") < place(&args, "logo.png"),
                "{args:?}"
            );
        }
        // A GIF has no sound, and a camera with its microphone is stopped by `q`.
        options.ffmpeg.UseCustomCommands = false;
        options.ffmpeg.VideoSource = "Camera".into();
        assert!(!options.has_microphone_beside_the_screen());
        assert!(!options.ffmpeg_args().unwrap().contains(&"-shortest".into()));
    }

    /// With an ffmpeg that can, an MP4 is written so that it plays though nobody finished
    /// it, a first pass and a microphone alone as well. Not where one's own arguments say
    /// how it is written, nor as text for the window.
    #[test]
    fn an_mp4_is_written_to_be_recovered() {
        let recoverable = |options: &ScreenRecordingOptions| {
            let text = options.ffmpeg_commands().unwrap().join(" ");
            let both = text.contains("+hybrid_fragmented") && text.contains("+faststart");
            assert!(!both, "ffmpeg refuses the two together: {text}");
            text.contains("+hybrid_fragmented")
        };
        let mut options = recording();
        assert!(!recoverable(&options));
        assert!(!options.ends_with_the_last_frame(), "the index has to move");
        options.recent_ffmpeg = true;
        assert!(recoverable(&options));
        assert!(options.ends_with_the_last_frame());
        for (own, still) in [("-g 60", true), ("-movflags +frag_keyframe", false)] {
            options.ffmpeg.UserArgs = own.into();
            assert_eq!(recoverable(&options), still, "{own}");
        }
        options.ffmpeg.UserArgs = "-vf hflip".into();
        assert!(recoverable(&options) && !options.ends_with_the_last_frame());
        options.ffmpeg.UserArgs.clear();
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::libvpx_vp9;
        assert!(!recoverable(&options), "a WebM is one as it is");
        options.is_lossless = true;
        assert!(recoverable(&options));
        options.is_lossless = false;
        options.ffmpeg.VideoSource = String::new();
        options.ffmpeg.AudioSource = "Microphone".into();
        assert!(recoverable(&options), "an M4A");
        options.is_recording = false;
        options.ffmpeg = FFmpegOptions::default();
        assert!(!recoverable(&options), "an encode of a file");
    }

    #[test]
    fn lossless_first_pass_then_gif_palette() {
        let mut options = recording();
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::gif;
        options.is_lossless = true;
        options.output_path = PathBuf::from("/tmp/x/clip.gif");
        let args = options.ffmpeg_args().unwrap();
        let text = args.join(" ");
        assert!(text.contains("-c:v libx264 -r 30 -preset ultrafast -tune zerolatency -qp 0"));
        assert!(text.ends_with("-y /tmp/x/clip.mp4"));
        let gif = gif_encode_args(
            Path::new("/tmp/x/clip.mp4"),
            Path::new("/tmp/x/clip.gif"),
            &options.ffmpeg,
        );
        assert_eq!(
            gif,
            [
                "-i",
                "/tmp/x/clip.mp4",
                "-i",
                "/tmp/x/clip.mp4",
                "-lavfi",
                "[1:v]palettegen=stats_mode=full[palette],[0:v][palette]paletteuse=dither=sierra2_4a",
                "-y",
                "/tmp/x/clip.gif"
            ]
        );
        options.ffmpeg.GIFDither = FFmpegPaletteUseDither::bayer;
        options.ffmpeg.GIFStatsMode = FFmpegPaletteGenStatsMode::single;
        let gif = gif_encode_args(Path::new("/a.mp4"), Path::new("/a.gif"), &options.ffmpeg);
        assert_eq!(gif.iter().filter(|a| *a == "-i").count(), 1);
        assert!(gif[3].starts_with("palettegen=stats_mode=single"));
        assert!(gif[3].ends_with("dither=bayer:bayer_scale=2:new=1"));
    }

    #[test]
    fn encoding_a_file_and_the_codecs_sections() {
        let mut options = ScreenRecordingOptions {
            input_path: Some(PathBuf::from("/in/a b.mp4")),
            output_path: PathBuf::from("/out/a b.mp4"),
            ..ScreenRecordingOptions::default()
        };
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::libvpx_vp9;
        let args = options.ffmpeg_args().unwrap();
        assert_eq!(&args[..2], ["-i", "/in/a b.mp4"]);
        let text = args.join(" ");
        assert!(text.contains("-c:v libvpx-vp9 -r 30 -b:v 3000k -pix_fmt yuv420p"));
        assert!(!text.contains("realtime"), "only a recording is real time");
        assert!(text.ends_with("/out/a b.webm"));
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::apng;
        let text = options.ffmpeg_args().unwrap().join(" ");
        assert!(!text.contains("-c:v"));
        assert!(text.contains("-f apng -plays 0"));
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::h264_nvenc;
        let text = options.ffmpeg_args().unwrap().join(" ");
        #[cfg(not(windows))]
        assert!(text.contains("-c:v h264_videotoolbox -r 30 -b:v 3000k -movflags +faststart"));
        #[cfg(windows)]
        assert!(
            text.contains(
                "-c:v h264_nvenc -r 30 -preset p4 -tune ll -b:v 3000k -movflags +faststart"
            )
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn no_source_records_nothing() {
        let mut options = recording();
        options.ffmpeg.VideoSource.clear();
        options.ffmpeg.AudioSource.clear();
        assert!(options.ffmpeg_args().is_none());
        options.ffmpeg.AudioSource = "Mic".into();
        let args = options.ffmpeg_args().unwrap();
        assert_eq!(
            &args[..6],
            [
                "-f",
                "avfoundation",
                "-thread_queue_size",
                "1024",
                "-i",
                ":Mic"
            ]
        );
        assert_eq!(options.input(), RecordingInput::Devices);
        assert!(args.last().unwrap().ends_with("clip.m4a"));
    }

    #[test]
    fn user_args_and_custom_commands_are_split_not_shelled() {
        let mut options = recording();
        options.ffmpeg.UserArgs = r#"-vf "scale=640:-2, fps=30" -metadata title="a \"b\"""#.into();
        let args = options.ffmpeg_args().unwrap();
        assert!(args.iter().any(|a| a == "scale=640:-2, fps=30"));
        assert!(args.iter().any(|a| a == r#"title=a "b""#));
        options.ffmpeg.UseCustomCommands = true;
        options.ffmpeg.CustomCommands =
            "-c:v libx264 -r $FPS$ -t $duration$ -vf crop=$area_width$:$area_height$ -y $output$; rm -rf /".into();
        options.duration = 2.5;
        let args = options.ffmpeg_commands().unwrap();
        assert_eq!(&args[..16][14..], ["-i", "pipe:0"]);
        let text = args.join(" ");
        assert!(
            text.contains(
                "-r 30 -t 2.5 -vf crop=640:360 -y /Users/q/Screenshots/2026-10/clip.mp4;"
            )
        );
        // Nothing runs a shell: "rm" is just another argument ffmpeg will refuse.
        assert!(args.iter().any(|a| a == "rm"));
        options.is_lossless = true;
        assert!(
            !options
                .ffmpeg_commands()
                .unwrap()
                .join(" ")
                .contains("crop")
        );
    }

    #[test]
    fn command_lines_split_like_windows() {
        assert_eq!(split_command_line(r#"a "b c" d"#), ["a", "b c", "d"]);
        assert_eq!(split_command_line(r#""" x"#), ["", "x"]);
        assert_eq!(
            split_command_line(r#"C:\path\ "q\"uote""#),
            [r"C:\path\", "q\"uote"]
        );
        assert_eq!(split_command_line("   "), Vec::<String>::new());
    }

    #[cfg(not(windows))]
    #[test]
    fn concat_list_and_devices() {
        let (contents, args) = concat_args(
            &[
                PathBuf::from("/a/x-concat.mp4"),
                PathBuf::from("/a/it's.mp4"),
            ],
            Path::new("/a/x-temp.mp4.txt"),
            Path::new("/a/x-temp.mp4"),
        );
        assert_eq!(contents, "file '/a/x-concat.mp4'\nfile '/a/it'\\''s.mp4'");
        assert_eq!(
            args[..6],
            ["-f", "concat", "-safe", "0", "-i", "/a/x-temp.mp4.txt"]
        );
        assert_eq!(args[6..], ["-c", "copy", "-y", "/a/x-temp.mp4"]);
        let output = "[AVFoundation indev @ 0x1] AVFoundation video devices:\n\
            [AVFoundation indev @ 0x1] [0] FaceTime HD Camera\n\
            [AVFoundation indev @ 0x1] [1] Capture screen 0\n\
            [AVFoundation indev @ 0x1] AVFoundation audio devices:\n\
            [AVFoundation indev @ 0x1] [0] MacBook Pro Microphone\n\
            [in#0 @ 0x2] Error opening input: Input/output error";
        let devices = parse_devices(output);
        assert_eq!(devices.video, ["FaceTime HD Camera"]);
        assert_eq!(devices.audio, ["MacBook Pro Microphone"]);
    }

    #[cfg(windows)]
    #[test]
    fn microphone_through_dshow_with_upstreams_buffers() {
        let mut options = recording();
        options.ffmpeg.AudioSource = "Microphone (Realtek(R) Audio)".into();
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::libx265;
        options.ffmpeg.x264_Use_Bitrate = true;
        options.ffmpeg.x264_Bitrate = 5000;
        options.duration = 3.0;
        let args = options.ffmpeg_args().unwrap();
        let text = args.join(" ");
        assert!(text.contains(
            "-f dshow -thread_queue_size 1024 -rtbufsize 256M -audio_buffer_size 80 -i audio=Microphone (Realtek(R) Audio) -f rawvideo"
        ));
        assert!(text.contains("-c:v libx265"));
        assert!(text.contains("-b:v 5000k"));
        assert!(text.contains("-tag:v hvc1"));
        assert!(text.contains("-c:a aac -ac 2 -b:a 128k"));
        // The device name is ONE argument, spaces and parentheses included.
        assert!(
            args.iter()
                .any(|a| a == "audio=Microphone (Realtek(R) Audio)")
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_camera_and_a_microphone_are_one_dshow_input() {
        let mut options = recording();
        options.ffmpeg.VideoSource = "Integrated Camera".into();
        options.ffmpeg.AudioSource = "Microphone Array".into();
        let args = options.ffmpeg_args().unwrap();
        assert_eq!(options.input(), RecordingInput::Devices);
        assert_eq!(
            &args[..12],
            [
                "-f",
                "dshow",
                "-thread_queue_size",
                "1024",
                "-rtbufsize",
                "256M",
                "-audio_buffer_size",
                "80",
                "-framerate",
                "30",
                "-i",
                "video=Integrated Camera:audio=Microphone Array"
            ]
        );
        options.ffmpeg.AudioSource.clear();
        let args = options.ffmpeg_args().unwrap();
        assert_eq!(
            &args[..10],
            [
                "-f",
                "dshow",
                "-thread_queue_size",
                "1024",
                "-rtbufsize",
                "256M",
                "-framerate",
                "30",
                "-i",
                "video=Integrated Camera"
            ]
        );
        // A microphone alone.
        options.ffmpeg.VideoSource.clear();
        options.ffmpeg.AudioSource = "Mic".into();
        let args = options.ffmpeg_args().unwrap();
        assert_eq!(args[8..10], ["-i", "audio=Mic"]);
        assert!(args.last().unwrap().ends_with("clip.m4a"));
    }

    #[cfg(windows)]
    #[test]
    fn hardware_encoders_get_upstreams_options() {
        let mut options = recording();
        let line = |options: &ScreenRecordingOptions| {
            let args = options.ffmpeg_args().unwrap();
            let start = args.iter().position(|a| a == "-c:v").unwrap();
            let end = args.iter().position(|a| a == "-y").unwrap();
            args[start..end].join(" ")
        };
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::hevc_nvenc;
        options.ffmpeg.NVENC_Preset = super::super::options::FFmpegNVENCPreset::p6;
        options.ffmpeg.NVENC_Tune = super::super::options::FFmpegNVENCTune::hq;
        assert_eq!(
            line(&options),
            "-c:v hevc_nvenc -r 30 -preset p6 -tune hq -b:v 3000k -movflags +faststart -tag:v hvc1"
        );
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::h264_amf;
        assert_eq!(
            line(&options),
            "-c:v h264_amf -r 30 -usage lowlatency -quality speed -b:v 3000k -pix_fmt yuv420p"
        );
        options.ffmpeg.VideoCodec = FFmpegVideoCodec::hevc_qsv;
        options.ffmpeg.QSV_Bitrate = 8000;
        assert_eq!(
            line(&options),
            "-c:v hevc_qsv -r 30 -preset fast -b:v 8000k -tag:v hvc1"
        );
    }

    #[cfg(windows)]
    #[test]
    fn directshow_devices_are_read_like_upstream() {
        assert_eq!(
            list_devices_args(),
            ["-list_devices", "true", "-f", "dshow", "-i", "dummy"]
        );
        // ffmpeg 5 and later: the kind after the name, an alternative name per device.
        let newer = "[dshow @ 000001c4c1b0e5c0] \"Integrated Camera\" (video)\r\n\
            [dshow @ 000001c4c1b0e5c0]   Alternative name \"@device_pnp_\\\\?\\usb#vid_04f2\"\r\n\
            [dshow @ 000001c4c1b0e5c0] \"OBS Virtual Camera\" (none)\r\n\
            [dshow @ 000001c4c1b0e5c0] \"Microphone Array (Realtek(R) Audio)\" (audio)\r\n\
            [dshow @ 000001c4c1b0e5c0]   Alternative name \"@device_cm_{33D9A762}\\wave_{A1B2}\"\r\n\
            [in#0 @ 000001c4c1b0d2c0] Error opening input: Immediate exit requested\r\n\
            dummy: Immediate exit requested\r\n";
        let devices = parse_devices(newer);
        assert_eq!(devices.video, ["Integrated Camera", "OBS Virtual Camera"]);
        assert_eq!(devices.audio, ["Microphone Array (Realtek(R) Audio)"]);
        // Older builds: section headers.
        let older = "[dshow @ 0000020f] DirectShow video devices (some may be both video and audio devices)\n\
            [dshow @ 0000020f]  \"HD Webcam\"\n\
            [dshow @ 0000020f]     Alternative name \"@device_pnp_x\"\n\
            [dshow @ 0000020f] DirectShow audio devices\n\
            [dshow @ 0000020f]  \"Line In (USB)\"\n";
        let devices = parse_devices(older);
        assert_eq!(devices.video, ["HD Webcam"]);
        assert_eq!(devices.audio, ["Line In (USB)"]);
        assert_eq!(parse_devices("ffmpeg version 8.1"), Devices::default());
    }
}

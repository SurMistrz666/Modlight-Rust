//! The download queue's rows and the queue itself (`DownloadItemViewModel`, the queue
//! half of `DownloadViewModel`): states, what each row says, which buttons it offers,
//! and which row runs next. No process and no window here - the tab starts runs and
//! feeds their events back in.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use super::Destination;
use super::format::{AudioFormat, DownloadFormat, MediaKind, Quality};
use super::kept::{FromList, KeptRow, Stand};
use super::link::DownloadLink;
use super::run::{self, FormatResult, Outcome, Progress};
use crate::format::local_size;
use crate::icons;
use crate::l10n::{Arg, format, port, s, t};

/// Where one queued download has got to (`DownloadState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Queued,
    Starting,
    Downloading,
    Working,
    Paused,
    Completed,
    Failed,
    Canceled,
}

/// What the tab has to do with a finished file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Stayed on this computer: show the "saved" notice.
    Saved(PathBuf),
    /// Hand it to the upload flow (and, for `Both`, it also stays).
    Upload(PathBuf),
}

/// One row of the queue.
#[derive(Clone, Debug)]
pub struct DownloadItem {
    pub id: u64,
    pub link: DownloadLink,
    pub destination: Destination,
    /// What was asked for, frozen at the moment the row was queued.
    pub format: DownloadFormat,
    /// Where yt-dlp writes. Fixed for the row's whole life, so a resume finds its .part.
    pub folder: PathBuf,
    /// The folder is ours (a Modlight-only download's scratch copy).
    pub folder_is_scratch: bool,
    pub state: State,
    pub title: String,
    /// What it has from a list; nothing for an address of its own.
    pub list: FromList,
    pub detail: String,
    pub percent: f64,
    pub size_text: String,
    pub speed_text: String,
    pub eta_text: String,
    pub file_path: Option<PathBuf>,
    /// What was asked for, until yt-dlp says what it found.
    pub format_text: String,
    requested_format_text: String,
    pub note: String,
    pub needs_sign_in: bool,
    pub needs_update: bool,
    pub updating_tool: bool,
    /// This stop is a pause.
    pausing: bool,
    cancel: Option<CancellationToken>,
    /// Runs begun so far.
    runs: u32,
    /// Every file this row has brought, over all its runs, and how many of them have been
    /// handed on already.
    files: Vec<PathBuf>,
    delivered: usize,
    /// The name of the file being fetched, which its unfinished halves begin with.
    unfinished: Option<PathBuf>,
}

/// A local file's size the way the rest of the app spells it, or empty for nothing.
pub fn size(bytes: i64, binary: bool) -> String {
    if bytes > 0 {
        local_size(bytes, binary, 1)
    } else {
        String::new()
    }
}

/// `TimeSpan` as "m:ss", or "h:mm:ss" from an hour.
pub fn clock(seconds: i32) -> String {
    let seconds = seconds.clamp(0, 359_999);
    let (h, m, s) = (seconds / 3600, (seconds / 60) % 60, seconds % 60);
    if h >= 1 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl DownloadItem {
    pub fn new(
        id: u64,
        link: DownloadLink,
        folder: PathBuf,
        folder_is_scratch: bool,
        destination: Destination,
        format: DownloadFormat,
        format_label: &str,
    ) -> DownloadItem {
        DownloadItem {
            id,
            title: link.url.clone(),
            list: FromList::default(),
            link,
            destination,
            format,
            folder,
            folder_is_scratch,
            state: State::Queued,
            detail: t(s::Download_StateQueued).to_string(),
            percent: 0.0,
            size_text: String::new(),
            speed_text: String::new(),
            eta_text: String::new(),
            file_path: None,
            format_text: format_label.to_string(),
            requested_format_text: format_label.to_string(),
            note: String::new(),
            needs_sign_in: false,
            needs_update: false,
            updating_tool: false,
            pausing: false,
            cancel: None,
            runs: 0,
            files: Vec::new(),
            delivered: 0,
            unfinished: None,
        }
    }

    /// What is kept of the row for the next time the app runs; nothing of one that is done.
    pub fn kept(&self) -> Option<KeptRow> {
        let stopping = self.cancel.as_ref().is_some_and(|c| c.is_cancelled());
        let state = match self.state {
            State::Completed | State::Canceled => return None,
            State::Failed => Stand::Failed,
            State::Paused => Stand::Paused,
            // Asked for, and yt-dlp is still ending.
            _ if stopping && self.pausing => Stand::Paused,
            _ if stopping => return None,
            _ => Stand::Waiting,
        };
        let failed = state == Stand::Failed && !self.updating_tool;
        Some(KeptRow {
            url: self.link.url.clone(),
            state,
            destination: self.destination.name().into(),
            media_kind: self.format.kind.name().into(),
            quality: self.format.quality.name().into(),
            audio_format: self.format.audio_format.name().into(),
            folder: self.folder.clone(),
            scratch: self.folder_is_scratch,
            title: self.title.clone(),
            list: self.list.clone(),
            turn: self.id,
            // Not of one that runs: it would be written several times in a second.
            percent: if self.state == State::Paused {
                self.percent
            } else {
                0.0
            },
            reason: if failed {
                self.detail.clone()
            } else {
                String::new()
            },
            needs_sign_in: self.needs_sign_in,
            needs_update: self.needs_update,
            runs: self.runs,
            files: self.files.clone(),
            delivered: self.delivered,
            unfinished: self.unfinished.clone(),
        })
    }

    /// The row that was kept, or `None` when this version makes nothing of it. `label` is
    /// what a format is called.
    fn brought_back(
        id: u64,
        row: KeptRow,
        label: &impl Fn(&DownloadFormat) -> String,
    ) -> Option<DownloadItem> {
        fn named<T: Copy>(all: &[T], name: fn(T) -> &'static str, text: &str) -> Option<T> {
            all.iter().copied().find(|value| name(*value) == text)
        }
        let format = DownloadFormat::new(
            named(&MediaKind::ALL, MediaKind::name, &row.media_kind)?,
            named(&Quality::ALL, Quality::name, &row.quality)?,
            named(&AudioFormat::ALL, AudioFormat::name, &row.audio_format)?,
        );
        let mut item = DownloadItem::new(
            id,
            DownloadLink::parse(&row.url)?,
            row.folder,
            row.scratch,
            named(&Destination::ALL, Destination::name, &row.destination)?,
            format,
            &label(&format),
        );
        item.named(&row.title);
        item.list = row.list;
        match row.state {
            Stand::Waiting => {}
            Stand::Paused => {
                item.state = State::Paused;
                item.detail = t(s::Download_StatePaused).to_string();
                item.percent = row.percent;
            }
            Stand::Failed => {
                item.state = State::Failed;
                item.needs_sign_in = row.needs_sign_in;
                item.needs_update = row.needs_update;
                item.detail = if row.reason.is_empty() {
                    t(s::Download_ErrorUnknown).to_string()
                } else {
                    row.reason
                };
            }
        }
        item.runs = row.runs;
        item.delivered = row.delivered.min(row.files.len());
        item.files = row.files;
        item.unfinished = row.unfinished;
        Some(item)
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.state,
            State::Starting | State::Downloading | State::Working
        )
    }

    pub fn is_finished(&self) -> bool {
        matches!(
            self.state,
            State::Completed | State::Failed | State::Canceled
        )
    }

    pub fn show_progress(&self) -> bool {
        matches!(
            self.state,
            State::Starting | State::Downloading | State::Working | State::Paused
        )
    }

    pub fn is_indeterminate(&self) -> bool {
        matches!(self.state, State::Starting | State::Working)
    }

    pub fn can_pause(&self) -> bool {
        matches!(
            self.state,
            State::Downloading | State::Starting | State::Queued
        )
    }

    pub fn can_resume(&self) -> bool {
        self.state == State::Paused
    }

    pub fn can_cancel(&self) -> bool {
        !self.is_finished()
    }

    pub fn can_retry(&self) -> bool {
        matches!(self.state, State::Failed | State::Canceled)
    }

    pub fn can_sign_in(&self) -> bool {
        self.state == State::Failed && self.needs_sign_in
    }

    pub fn can_update_tool(&self) -> bool {
        self.state == State::Failed && self.needs_update && !self.updating_tool
    }

    pub fn can_reveal(&self) -> bool {
        self.state == State::Completed && !self.folder_is_scratch && self.file_path.is_some()
    }

    pub fn has_numbers(&self) -> bool {
        !self.speed_text.is_empty() || !self.size_text.is_empty() || !self.eta_text.is_empty()
    }

    pub fn is_failed(&self) -> bool {
        self.state == State::Failed
    }

    pub fn is_done(&self) -> bool {
        self.state == State::Completed
    }

    /// The glyph on the left of the row: the state at a glance.
    pub fn icon(&self) -> char {
        match self.state {
            State::Queued => icons::CLOCK,
            State::Paused => icons::CIRCLE_PAUSE,
            State::Completed => icons::CIRCLE_CHECK,
            State::Failed => icons::TRIANGLE_ALERT,
            State::Canceled => icons::BAN,
            _ => icons::ARROW_DOWN_TO_LINE,
        }
    }

    /// Begin, or begin again after a pause. Returns the token the run listens to.
    pub fn start(&mut self) -> Option<CancellationToken> {
        if self.is_active() {
            return None;
        }
        self.runs += 1;
        self.pausing = false;
        self.needs_sign_in = false;
        self.needs_update = false;
        self.note.clear();
        self.format_text = self.requested_format_text.clone();
        let token = CancellationToken::new();
        self.cancel = Some(token.clone());
        self.state = State::Starting;
        self.detail = t(s::Download_StateStarting).to_string();
        self.speed_text.clear();
        self.eta_text.clear();
        Some(token)
    }

    /// Stop, keep what has been fetched, and expect to be asked again.
    pub fn pause(&mut self) {
        if self.state == State::Queued {
            self.state = State::Paused;
            self.detail = t(s::Download_StatePaused).to_string();
            return;
        }
        if !self.is_active() {
            return;
        }
        self.pausing = true;
        if let Some(cancel) = &self.cancel {
            cancel.cancel();
        }
    }

    pub fn resume(&mut self) {
        if self.state != State::Paused {
            return;
        }
        self.state = State::Queued;
        self.detail = t(s::Download_StateQueued).to_string();
    }

    pub fn cancel(&mut self) {
        if self.is_finished() {
            return;
        }
        self.pausing = false;
        if self.is_active() {
            if let Some(cancel) = &self.cancel {
                cancel.cancel();
            }
            return;
        }
        self.stopped(t(s::Download_StateCanceled), State::Canceled);
    }

    pub fn retry(&mut self) {
        if !self.can_retry() {
            return;
        }
        self.percent = 0.0;
        self.size_text.clear();
        self.speed_text.clear();
        self.eta_text.clear();
        self.state = State::Queued;
        self.detail = t(s::Download_StateQueued).to_string();
    }

    /// Called when the row is dropped from the list, so nothing is left running.
    pub fn dispose(&mut self) {
        self.pausing = false;
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
    }

    pub fn named(&mut self, found: &str) {
        if !found.is_empty() {
            self.title = found.to_string();
        }
    }

    /// yt-dlp is about to write this file: what is left of it goes with a row that is
    /// canceled, also when the app was closed in between.
    pub fn announced(&mut self, path: PathBuf) {
        self.unfinished = Some(path);
    }

    /// yt-dlp has picked a format: say what it is, and whether it is what was asked for.
    pub fn chose(&mut self, chosen: &FormatResult) {
        if chosen.resolution > 0 {
            self.format_text = format(
                t(s::Download_QualityHeight),
                &[Arg::from(chosen.resolution)],
            );
        }
        self.note = chosen.note.clone();
    }

    pub fn apply(&mut self, progress: &Progress, binary: bool) {
        if !self.is_active() {
            // A last update that crossed with a pause.
            return;
        }
        if progress.is_working {
            self.state = State::Working;
            self.detail = t(s::Download_StateWorking).to_string();
            self.speed_text.clear();
            self.eta_text.clear();
            return;
        }
        self.state = State::Downloading;
        self.detail = t(s::Download_StateDownloading).to_string();
        self.percent = progress.percent;
        self.size_text = if progress.total > 0 {
            format(
                t(s::Download_SizeFormat),
                &[
                    Arg::from(size(progress.downloaded, binary)),
                    Arg::from(size(progress.total, binary)),
                ],
            )
        } else {
            size(progress.downloaded, binary)
        };
        self.speed_text = if progress.speed > 0.0 {
            format(
                t(s::Download_SpeedFormat),
                &[Arg::from(size(progress.speed as i64, binary))],
            )
        } else {
            String::new()
        };
        self.eta_text = if progress.eta >= 0 {
            format(t(s::Download_EtaFormat), &[Arg::from(clock(progress.eta))])
        } else {
            String::new()
        };
    }

    /// The run ended. Returns what the tab must do with what it brought.
    ///
    /// Not upstream, which knows one file per row: an address can hold several (a post
    /// with three videos, an album), all of which came down while only the last one was
    /// sent. What a run finished before it failed goes too, and once.
    pub fn finish(&mut self, outcome: &Outcome, binary: bool) -> Vec<Delivery> {
        self.cancel = None;
        if let Some(title) = &outcome.title {
            self.named(title);
        }
        // A run that ended before it had a name (no network) leaves the older one.
        if outcome.success || outcome.announced.is_some() {
            self.unfinished.clone_from(&outcome.announced);
        }
        for file in outcome.more_files.iter().chain(&outcome.file_path) {
            if !self.files.contains(file) {
                self.files.push(file.clone());
            }
        }
        if outcome.canceled {
            if self.pausing {
                self.pausing = false;
                self.state = State::Paused;
                self.detail = t(s::Download_StatePaused).to_string();
                self.speed_text.clear();
                self.eta_text.clear();
                return Vec::new();
            }
            self.stopped(t(s::Download_StateCanceled), State::Canceled);
            return Vec::new();
        }
        let Some(path) = outcome.file_path.clone().filter(|_| outcome.success) else {
            self.needs_sign_in = outcome.needs_sign_in;
            self.needs_update = outcome.needs_update;
            let reason = if outcome.error.is_empty() {
                t(s::Download_ErrorUnknown).to_string()
            } else {
                outcome.error.clone()
            };
            let reason = if self.files.is_empty() {
                reason
            } else {
                format(
                    t(port::DownloadSomeMissing),
                    &[Arg::from(self.files.len()), Arg::from(reason)],
                )
            };
            self.stopped(&reason, State::Failed);
            // What stays here is in its folder; what was meant for the server goes there.
            return self.uploads();
        };
        self.file_path = Some(path.clone());
        self.percent = 100.0;
        self.speed_text.clear();
        self.eta_text.clear();
        self.size_text = size(
            self.files
                .iter()
                .filter_map(|file| std::fs::metadata(file).ok())
                .map(|m| m.len() as i64)
                .sum(),
            binary,
        );
        self.title = self
            .files
            .first()
            .and_then(|file| file.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if self.files.len() > 1 {
            self.title += &format!(" (+{})", self.files.len() - 1);
        }
        if outcome.already_there && self.runs == 1 {
            // Not upstream, whose row says "1080p" over a file that was there before in
            // any quality at all: yt-dlp leaves a file with the right name alone.
            self.note = t(port::DownloadAlreadyThere).to_string();
        }
        let folder = self.folder.display().to_string();
        self.state = State::Completed;
        match self.destination {
            Destination::Disk => {
                self.detail = format(t(s::Download_SavedTo), &[Arg::from(folder)]);
                vec![Delivery::Saved(path)]
            }
            Destination::Both => {
                self.detail = format(t(s::Download_SavedAndSent), &[Arg::from(folder)]);
                self.uploads()
            }
            Destination::Modlight => {
                self.detail = t(s::Download_Sent).to_string();
                self.uploads()
            }
        }
    }

    /// The files that still have to go to the server.
    fn uploads(&mut self) -> Vec<Delivery> {
        if self.destination == Destination::Disk {
            return Vec::new();
        }
        let from = std::mem::replace(&mut self.delivered, self.files.len());
        self.files[from..]
            .iter()
            .cloned()
            .map(Delivery::Upload)
            .collect()
    }

    /// The upload could not even be handed over.
    pub fn delivery_failed(&mut self, message: &str) {
        self.detail = format(t(s::Download_ErrorRaw), &[Arg::from(message)]);
    }

    fn stopped(&mut self, reason: &str, last: State) {
        self.speed_text.clear();
        self.eta_text.clear();
        self.detail = reason.to_string();
        self.state = last;
    }
}

/// The queue: newest first on screen, oldest waiting row first to run, one at a time.
#[derive(Clone, Debug, Default)]
pub struct DownloadQueue {
    items: Vec<DownloadItem>,
    next_id: u64,
    changes: u64,
}

impl DownloadQueue {
    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    /// Another number than the last time when a row may have changed since. (A list can bring
    /// a thousand of them, and what is kept of them is asked for in every frame.)
    pub fn changes(&self) -> u64 {
        self.changes
    }

    fn items_mut(&mut self) -> &mut Vec<DownloadItem> {
        self.changes += 1;
        &mut self.items
    }

    /// Put a row at the top. Returns its id.
    pub fn enqueue(
        &mut self,
        link: DownloadLink,
        folder: PathBuf,
        folder_is_scratch: bool,
        destination: Destination,
        format: DownloadFormat,
        format_label: &str,
    ) -> u64 {
        self.next_id += 1;
        let item = DownloadItem::new(
            self.next_id,
            link,
            folder,
            folder_is_scratch,
            destination,
            format,
            format_label,
        );
        self.items_mut().insert(0, item);
        self.next_id
    }

    /// The `count` rows that came last are the videos of one list: they stand in its order,
    /// the one that runs first on top.
    pub fn stand_as_a_list(&mut self, count: usize) {
        let count = count.min(self.items.len());
        self.items_mut()[..count].reverse();
    }

    /// What is kept of the list for the next time the app runs.
    pub fn kept(&self) -> Vec<KeptRow> {
        self.items.iter().filter_map(DownloadItem::kept).collect()
    }

    /// The rows of the last time, before any other is asked for.
    pub fn bring_back(&mut self, rows: Vec<KeptRow>, label: impl Fn(&DownloadFormat) -> String) {
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|at| (rows[*at].turn, Reverse(*at)));
        let mut ids = vec![0; rows.len()];
        for at in order {
            self.next_id += 1;
            ids[at] = self.next_id;
        }
        for (row, id) in rows.into_iter().zip(ids) {
            let item = DownloadItem::brought_back(id, row, &label);
            self.items_mut().extend(item);
        }
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut DownloadItem> {
        self.items_mut().iter_mut().find(|i| i.id == id)
    }

    pub fn get(&self, id: u64) -> Option<&DownloadItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn remove(&mut self, id: u64) {
        if let Some(at) = self.items.iter().position(|i| i.id == id) {
            let mut item = self.items_mut().remove(at);
            item.dispose();
        }
    }

    pub fn clear_finished(&mut self) {
        self.items_mut().retain(|i| !i.is_finished());
    }

    /// Whether this is waiting for its turn already, or being fetched.
    pub fn has(
        &self,
        link: &DownloadLink,
        folder: &Path,
        destination: Destination,
        format: DownloadFormat,
    ) -> bool {
        // Each that only goes to Modlight has a folder of its own.
        let place = |item: &DownloadItem| {
            item.destination == destination
                && (destination == Destination::Modlight || item.folder == folder)
        };
        let mut waiting = self.items.iter().filter(|item| !item.is_finished());
        waiting.any(|item| item.link.url == link.url && item.format == format && place(item))
    }

    /// The other rows of the list that the row `id` was chosen from.
    pub fn others_of_its_list(&self, id: u64) -> impl Iterator<Item = &DownloadItem> {
        let one = self.get(id).filter(|item| !item.list.name.is_empty());
        self.items.iter().filter(move |item| {
            one.is_some_and(|one| {
                item.id != id && item.list.name == one.list.name && item.folder == one.folder
            })
        })
    }

    /// Stop everything that runs or waits, to be asked again.
    pub fn pause_all(&mut self) {
        for item in self.items_mut().iter_mut().filter(|item| item.can_pause()) {
            item.pause();
        }
    }

    pub fn resume_all(&mut self) {
        for item in self.items_mut() {
            item.resume();
        }
    }

    pub fn cancel_all(&mut self) {
        for item in self.items_mut() {
            item.cancel();
        }
    }

    pub fn has_finished(&self) -> bool {
        self.items.iter().any(DownloadItem::is_finished)
    }

    /// The next row to start, or `None` while one is running (`Pump`).
    pub fn next_to_start(&self) -> Option<u64> {
        if self.items.iter().any(DownloadItem::is_active) {
            return None;
        }
        let waiting = self.items.iter().filter(|i| i.state == State::Queued);
        waiting.map(|i| i.id).min()
    }

    /// Every row that failed for want of a session goes back in the queue, after a
    /// session was actually captured.
    pub fn retry_sign_in_failures(&mut self) {
        for item in self.items_mut() {
            if item.can_sign_in() {
                item.retry();
            }
        }
    }

    /// Delete what the cancelled rows left half done. Not upstream, whose cancel leaves
    /// it: gigabytes under names nobody asked for, in a folder of the person's, that
    /// nothing will ever finish. Another row for the same address goes on from them.
    pub fn discard_canceled(&mut self) {
        for at in 0..self.items.len() {
            if self.items[at].state != State::Canceled {
                continue;
            }
            let Some(announced) = self.items_mut()[at].unfinished.take() else {
                continue;
            };
            let item = &self.items[at];
            let wanted = self.items.iter().any(|other| {
                !other.is_finished()
                    && other.link.url == item.link.url
                    && other.folder == item.folder
            });
            if !wanted {
                run::discard_unfinished(&announced);
            }
        }
    }

    /// Stop everything: the window is going away for good.
    pub fn shutdown(&mut self) {
        for item in self.items_mut() {
            item.dispose();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::format::{AudioFormat, MediaKind, Quality};

    fn queue_with(count: usize) -> DownloadQueue {
        let mut queue = DownloadQueue::default();
        for i in 0..count {
            queue.enqueue(
                DownloadLink::parse(&format!("https://youtu.be/{i}")).unwrap(),
                PathBuf::from("/d"),
                false,
                Destination::Disk,
                DownloadFormat::new(MediaKind::Video, Quality::H1080, AudioFormat::M4a),
                "1080p",
            );
        }
        queue
    }

    /// The list was gone with the app, the links and what had come of them.
    #[test]
    fn the_list_comes_back_as_it_was() {
        let profile = tempfile::tempdir().unwrap();
        let mut queue = queue_with(8);
        let row = |queue: &mut DownloadQueue, id: u64, change: &dyn Fn(&mut DownloadItem)| {
            change(queue.get_mut(id).unwrap())
        };
        let stopped = Outcome {
            canceled: true,
            title: Some("Film".into()),
            announced: Some("/d/Film [2].mp4".into()),
            ..Outcome::default()
        };
        // 1 runs, 2 is paused half way, 3 and 4 are being paused and canceled, 5 failed with
        // two of its files sent, 6 is done, 7 was canceled, 8 waits.
        row(&mut queue, 1, &|item| {
            item.start();
            item.named("Runs");
            item.announced("/d/Runs [1].mp4".into());
        });
        row(&mut queue, 2, &|item| {
            item.start();
            let half = Progress {
                percent: 50.0,
                total: 10,
                downloaded: 5,
                ..Progress::default()
            };
            item.apply(&half, false);
            item.pause();
            item.finish(&stopped, false);
        });
        row(&mut queue, 3, &|item| {
            item.start();
            item.pause();
        });
        row(&mut queue, 4, &|item| {
            item.start();
            item.cancel();
        });
        row(&mut queue, 5, &|item| {
            item.destination = Destination::Both;
            item.start();
            let sent = item.finish(
                &Outcome {
                    error: "No.".into(),
                    needs_sign_in: true,
                    file_path: Some("/d/b.mp4".into()),
                    more_files: vec!["/d/a.mp4".into()],
                    ..Outcome::default()
                },
                false,
            );
            assert_eq!(sent.len(), 2);
        });
        row(&mut queue, 6, &|item| {
            item.start();
            item.finish(
                &Outcome {
                    success: true,
                    file_path: Some("/d/c.mp4".into()),
                    ..Outcome::default()
                },
                false,
            );
        });
        row(&mut queue, 7, &|item| item.cancel());
        crate::download::kept::write(profile.path(), &queue.kept());

        let mut back = DownloadQueue::default();
        let rows = crate::download::kept::read(profile.path());
        back.bring_back(rows, |format| format!("{:?}", format.quality));
        back.enqueue(
            DownloadLink::parse("https://youtu.be/new").unwrap(),
            "/d".into(),
            false,
            Destination::Disk,
            queue.items[0].format,
            "1080p",
        );
        let is = |item: &DownloadItem| (item.link.url.clone(), item.state, item.title.clone());
        let film = |id: u64| format!("https://youtu.be/{}", id - 1);
        assert_eq!(
            back.items[1..].iter().map(is).collect::<Vec<_>>(),
            [
                (film(8), State::Queued, film(8)),
                (film(5), State::Failed, film(5)),
                (film(3), State::Paused, film(3)),
                (film(2), State::Paused, "Film".into()),
                (film(1), State::Queued, "Runs".into()),
            ]
        );
        let [_, _, failed, _, paused, runs] = &mut back.items[..] else {
            panic!("six rows");
        };
        assert_eq!(runs.format_text, "H1080");
        assert_eq!(runs.unfinished, Some("/d/Runs [1].mp4".into()));
        assert_eq!((paused.percent, paused.can_resume()), (50.0, true));
        assert!(failed.can_sign_in() && failed.detail.contains("No."));
        // What was sent before is not sent again.
        failed.retry();
        failed.start();
        let sent = failed.finish(
            &Outcome {
                success: true,
                file_path: Some("/d/c.mp4".into()),
                more_files: vec!["/d/a.mp4".into(), "/d/b.mp4".into()],
                ..Outcome::default()
            },
            false,
        );
        assert_eq!(sent, [Delivery::Upload("/d/c.mp4".into())]);
        assert_eq!(back.next_to_start(), Some(runs_id(&back)));
    }

    /// The row at the bottom, which has waited longest.
    fn runs_id(queue: &DownloadQueue) -> u64 {
        queue.items.last().unwrap().id
    }

    #[test]
    fn the_oldest_waiting_row_runs_first_and_alone() {
        let mut queue = queue_with(3);
        assert_eq!(queue.items[0].id, 3, "newest on top");
        assert_eq!(queue.next_to_start(), Some(1));
        let token = queue.get_mut(1).unwrap().start().unwrap();
        assert_eq!(queue.next_to_start(), None);
        queue.get_mut(1).unwrap().pause();
        assert!(token.is_cancelled());
        queue.get_mut(1).unwrap().finish(
            &Outcome {
                canceled: true,
                ..Outcome::default()
            },
            false,
        );
        assert_eq!(queue.get(1).unwrap().state, State::Paused);
        assert_eq!(queue.next_to_start(), Some(2));
        queue.get_mut(1).unwrap().resume();
        assert_eq!(queue.next_to_start(), Some(1));
    }

    /// The videos of a list are many rows, and had to be stopped one by one.
    #[test]
    fn all_the_rows_can_be_stopped_together() {
        let mut queue = queue_with(4);
        for id in [1, 2, 4] {
            queue.get_mut(id).unwrap().list.name = "A list".into();
        }
        let states = |queue: &DownloadQueue| -> Vec<State> {
            queue.items().iter().rev().map(|item| item.state).collect()
        };
        let run = queue.get_mut(1).unwrap().start().unwrap();
        let changes = queue.changes();
        queue.pause_all();
        assert!(run.is_cancelled() && queue.changes() != changes);
        queue.get_mut(1).unwrap().finish(
            &Outcome {
                canceled: true,
                ..Outcome::default()
            },
            false,
        );
        assert_eq!(states(&queue), [State::Paused; 4]);
        queue.resume_all();
        assert_eq!(states(&queue), [State::Queued; 4]);
        assert_eq!(queue.next_to_start(), Some(1));

        let link = queue.get(2).unwrap().link.clone();
        let format = queue.get(2).unwrap().format;
        let has = |queue: &DownloadQueue, folder: &str, destination| {
            queue.has(&link, Path::new(folder), destination, format)
        };
        assert!(has(&queue, "/d", Destination::Disk));
        assert!(!has(&queue, "/e", Destination::Disk));
        assert!(!has(&queue, "/d", Destination::Both));
        let others: Vec<u64> = queue.others_of_its_list(2).map(|item| item.id).collect();
        assert_eq!(others, [4, 1]);
        assert_eq!(queue.others_of_its_list(3).count(), 0);
        queue.cancel_all();
        assert_eq!(states(&queue), [State::Canceled; 4]);
        assert!(!has(&queue, "/d", Destination::Disk));
    }

    /// Rows run from the lowest up. Of a list that would be its last video first, and its
    /// first one under all the others.
    #[test]
    fn a_list_stands_and_runs_in_its_order() {
        let mut queue = queue_with(5);
        queue.stand_as_a_list(3);
        let ids = |queue: &DownloadQueue| -> Vec<u64> {
            queue.items().iter().map(|item| item.id).collect()
        };
        assert_eq!(ids(&queue), [3, 4, 5, 2, 1]);
        for id in 1..=5 {
            queue.get_mut(id).unwrap().named(&format!("video {id}"));
        }
        let run = |queue: &mut DownloadQueue| -> Vec<String> {
            let mut titles = Vec::new();
            while let Some(id) = queue.next_to_start() {
                let item = queue.get_mut(id).unwrap();
                titles.push(item.title.clone());
                item.cancel();
            }
            titles
        };
        let kept = queue.kept();
        let first_to_last = ["video 1", "video 2", "video 3", "video 4", "video 5"];
        assert_eq!(run(&mut queue), first_to_last);
        // After a restart too.
        let mut back = DownloadQueue::default();
        back.bring_back(kept, |_| String::new());
        let titles: Vec<&str> = back.items().iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            ["video 3", "video 4", "video 5", "video 2", "video 1"]
        );
        assert_eq!(run(&mut back), first_to_last);
    }

    #[test]
    fn a_waiting_row_can_be_paused_and_cancelled_without_a_process() {
        let mut queue = queue_with(1);
        let item = queue.get_mut(1).unwrap();
        item.pause();
        assert_eq!(item.state, State::Paused);
        item.cancel();
        assert_eq!(item.state, State::Canceled);
        assert!(item.can_retry());
        item.retry();
        assert_eq!(item.state, State::Queued);
    }

    #[test]
    fn a_failure_offers_what_the_run_said() {
        let mut queue = queue_with(1);
        let item = queue.get_mut(1).unwrap();
        item.start();
        item.chose(&FormatResult {
            resolution: 720,
            note: "lower".into(),
        });
        assert_eq!(item.format_text, "720p");
        item.finish(
            &Outcome {
                error: "nope".into(),
                needs_sign_in: true,
                ..Outcome::default()
            },
            false,
        );
        assert!(item.can_sign_in() && !item.can_update_tool());
        assert_eq!(item.detail, "nope");
        queue.retry_sign_in_failures();
        let item = queue.get_mut(1).unwrap();
        assert_eq!(item.state, State::Queued);
        item.start();
        assert_eq!(
            item.format_text, "1080p",
            "a new run starts from what was asked"
        );
        assert!(item.note.is_empty());
    }

    #[test]
    fn progress_is_spelled_in_local_units() {
        let mut queue = queue_with(1);
        let item = queue.get_mut(1).unwrap();
        item.start();
        item.apply(
            &Progress {
                percent: 50.0,
                downloaded: 12_400_000,
                total: 24_800_000,
                speed: 2_500_000.0,
                eta: 3725,
                is_working: false,
            },
            false,
        );
        assert_eq!(item.state, State::Downloading);
        assert!(item.size_text.contains("12.4 MB") && item.size_text.contains("24.8 MB"));
        assert!(item.speed_text.contains("2.5 MB"));
        assert!(item.eta_text.contains("1:02:05"));
        assert_eq!(clock(65), "1:05");
        assert_eq!(clock(-3), "0:00");
    }

    #[test]
    fn a_finished_file_is_delivered_where_the_destination_says() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("video [x].mp4");
        std::fs::write(&file, b"v").unwrap();
        for (destination, upload) in [
            (Destination::Disk, false),
            (Destination::Modlight, true),
            (Destination::Both, true),
        ] {
            let mut item = DownloadItem::new(
                1,
                DownloadLink::parse("https://youtu.be/x").unwrap(),
                dir.path().to_path_buf(),
                destination == Destination::Modlight,
                destination,
                DownloadFormat::new(MediaKind::Video, Quality::Best, AudioFormat::M4a),
                "Best",
            );
            item.start();
            let delivery = item.finish(
                &Outcome {
                    success: true,
                    file_path: Some(file.clone()),
                    ..Outcome::default()
                },
                false,
            );
            assert_eq!(item.state, State::Completed);
            assert_eq!(item.title, "video [x].mp4");
            match delivery.as_slice() {
                [Delivery::Upload(_)] => assert!(upload),
                [Delivery::Saved(_)] => assert!(!upload),
                other => panic!("delivered {other:?}"),
            }
            assert_eq!(item.can_reveal(), destination != Destination::Modlight);
        }
    }
}

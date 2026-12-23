//! Not upstream, whose tab makes one row of one address: the videos behind the address of a
//! YouTube list or channel, so that they can be chosen and get a row each. yt-dlp goes through
//! the list and says a line of every video as soon as it knows of it; nothing is fetched.
//!
//! Only YouTube's: elsewhere a "list" can be one post with several videos, which stays one
//! row (`run::build_arguments`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::error::Failure;
use super::link::DownloadLink;
use super::run;
use crate::components::process;

/// So many videos of a list are read. A channel has up to three lists.
pub const LONGEST: usize = 1000;

/// Marks a video's line, as the others do in `run`.
const VIDEO_MARKER: &str = "@MV|";

/// What the address of a video or a list has to do with a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// It is the address of a list or a channel, and of no one video.
    Whole,
    /// It is a video, opened from a list.
    Within,
}

/// The first folder of an address, and what it says is its list.
fn first_and_list(url: &Url) -> (&str, Option<String>) {
    let first = url.path_segments().and_then(|mut path| path.next());
    let mut pairs = url.query_pairs();
    let list = pairs.find(|(key, value)| key == "list" && !value.is_empty());
    (
        first.unwrap_or_default(),
        list.map(|(_, list)| list.into_owned()),
    )
}

/// What `link` has to do with a YouTube list; `None` for nothing.
pub fn listed(link: &DownloadLink) -> Option<Listed> {
    if !link.is_youtube {
        return None;
    }
    let url = Url::parse(&link.url).ok()?;
    let (first, list) = first_and_list(&url);
    let part = |at| url.path_segments().and_then(|mut path| path.nth(at));
    let of_a_video = url
        .query_pairs()
        .any(|(key, id)| key == "v" && !id.is_empty());
    match first {
        "playlist" | "watch" if !of_a_video => list.map(|_| Listed::Whole),
        "embed" if part(1) == Some("videoseries") => list.map(|_| Listed::Whole),
        "browse" => Some(Listed::Whole),
        // What a channel is showing live is one video.
        "channel" | "c" | "user" => (part(2) != Some("live")).then_some(Listed::Whole),
        _ if first.starts_with('@') => (part(1) != Some("live")).then_some(Listed::Whole),
        _ => list.map(|_| Listed::Within),
    }
}

/// Whether a list has no end that anybody gave it: all that a channel ever published, or a
/// mix, to which YouTube adds for as long as it is asked. Few mean all of it by its address.
pub fn is_endless(link: &DownloadLink) -> bool {
    let Ok(url) = Url::parse(&link.url) else {
        return false;
    };
    match first_and_list(&url) {
        // "RDCLAK…" are the lists of YouTube Music's editors.
        (_, Some(list)) => {
            list.starts_with("UU") || (list.starts_with("RD") && !list.starts_with("RDCLAK"))
        }
        (first, None) => first != "browse",
    }
}

/// Which of a channel's lists it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Videos,
    Streams,
    Shorts,
}

/// Whether there is a video to fetch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Live {
    #[default]
    No,
    /// It would be fetched for as long as it goes on.
    Now,
    /// It is announced.
    Later,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListedVideo {
    pub link: DownloadLink,
    pub title: String,
    pub seconds: Option<i32>,
    pub live: Live,
    /// The list's name, or the channel's.
    pub list: String,
    /// None in a list somebody made.
    pub tab: Option<Tab>,
}

/// What one line said.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Video(ListedVideo),
    /// Its place in the list, which nobody can watch any more: deleted, or private.
    Gone,
}

#[derive(Deserialize)]
struct Line {
    ie_key: Option<String>,
    url: Option<String>,
    title: Option<String>,
    duration: Option<f64>,
    live_status: Option<String>,
    playlist_title: Option<String>,
    playlist_webpage_url: Option<String>,
}

/// One line of yt-dlp's; `None` when it is about no video.
fn read_line(line: &str) -> Option<Found> {
    let line: Line = serde_json::from_str(line.strip_prefix(VIDEO_MARKER)?)
        .inspect_err(|error| log::warn!("Download: a line of a list could not be read: {error}"))
        .ok()?;
    // A list can hold lists (a channel's page of them).
    if line.ie_key.as_deref() != Some("Youtube") {
        return None;
    }
    let link = DownloadLink::parse(&line.url?).filter(|link| link.is_youtube)?;
    let title = one_line(line.title.as_deref().unwrap_or_default());
    if line.duration.is_none() && matches!(title.as_str(), "[Private video]" | "[Deleted video]") {
        return Some(Found::Gone);
    }
    let page = line.playlist_webpage_url.unwrap_or_default();
    let tab = match page.rsplit('/').next() {
        Some("videos") => Some(Tab::Videos),
        Some("streams") => Some(Tab::Streams),
        Some("shorts") => Some(Tab::Shorts),
        _ => None,
    };
    let mut list = one_line(line.playlist_title.as_deref().unwrap_or_default());
    if tab.is_some()
        && let Some((channel, _)) = list.rsplit_once(" - ")
    {
        // "Blender - Videos"
        list = channel.to_string();
    }
    Some(Found::Video(ListedVideo {
        title: if title.is_empty() {
            link.url.clone()
        } else {
            title
        },
        link,
        seconds: line
            .duration
            .filter(|seconds| *seconds >= 0.0)
            .map(|seconds| seconds as i32),
        live: match line.live_status.as_deref() {
            Some("is_live") => Live::Now,
            Some("is_upcoming") => Live::Later,
            _ => Live::No,
        },
        list,
        tab,
    }))
}

fn one_line(text: &str) -> String {
    let text = text.replace(char::is_control, " ");
    text.trim().to_string()
}

/// The folder for the videos of a list, by the list's name; `None` when that makes none.
pub fn folder_name(list: &str) -> Option<String> {
    // Those that Windows takes in no name, on a Mac too, as yt-dlp does with the files.
    let word = |c: char| !c.is_whitespace() && !c.is_control() && !r#"<>:"|?*/\"#.contains(c);
    let words: Vec<&str> = list
        .split(|c| !word(c))
        .filter(|word| !word.is_empty())
        .collect();
    let name: String = words.join(" ").chars().take(80).collect();
    let name = name.trim_matches(['.', ' ']);
    (!name.is_empty()).then(|| name.to_string())
}

/// What a reading of a list is made of.
#[derive(Clone, Debug)]
pub struct ListSpec {
    pub tool: PathBuf,
    pub link: DownloadLink,
    /// The YouTube jar, as for a download: some lists are only for their owner.
    pub cookies: Option<PathBuf>,
}

fn arguments(spec: &ListSpec, cookies: Option<&Path>) -> Vec<String> {
    let mut out: Vec<String> = ["--color", "never", "--flat-playlist", "--yes-playlist"]
        .map(String::from)
        .into();
    // Each as soon as it is read, not all of them at the end.
    out.push("--lazy-playlist".into());
    out.push("--playlist-items".into());
    out.push(format!("1:{LONGEST}"));
    if let Some(cookies) = cookies {
        out.push("--cookies".into());
        out.push(cookies.to_string_lossy().into_owned());
    }
    out.push("--print".into());
    out.push(format!(
        "{VIDEO_MARKER}%(.{{ie_key,url,title,duration,live_status,playlist_title,playlist_webpage_url}})j"
    ));
    out.push("--".into());
    out.push(spec.link.url.clone());
    out
}

/// Go through the list and say what is `found`, in its order, until the end of the list or
/// until `cancel`, which is no failure.
pub async fn read(
    spec: &ListSpec,
    profile: &Path,
    found: impl Fn(Found) + Send + Sync + 'static,
    cancel: &CancellationToken,
) -> Result<(), Failure> {
    let lent = spec.cookies.as_deref().and_then(run::lend);
    let jar = lent
        .as_ref()
        .map(|lent| lent.path())
        .or(spec.cookies.as_deref());
    let mut command = process::command(&spec.tool, &arguments(spec, jar));
    command.current_dir(std::env::temp_dir());
    let rest = Arc::new(Mutex::new(run::Diagnosis::default()));
    let heard = rest.clone();
    let on_line = Arc::new(move |line: &str| {
        if line.starts_with(VIDEO_MARKER) {
            read_line(line).into_iter().for_each(&found);
        } else if let Ok(mut rest) = heard.lock() {
            rest.add(line);
        }
    });
    let ended = run::listen(command, on_line, cancel).await;
    if cancel.is_cancelled() {
        return Ok(());
    }
    if let Some(lent) = lent {
        lent.give_back();
    }
    let status = ended.map_err(|error| Failure {
        message: run::start_failed(&error),
        needs_sign_in: false,
        needs_update: false,
    })?;
    if status.is_some_and(|status| status.success()) {
        return Ok(());
    }
    let raw = rest
        .lock()
        .map(|rest| rest.last_error())
        .unwrap_or_default();
    log::info!(
        "Download: a list of {} was not read to its end: {raw}",
        spec.link.source
    );
    Err(run::failure(&raw, &spec.tool, &spec.link, profile).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(url: &str) -> DownloadLink {
        DownloadLink::parse(url).unwrap()
    }

    /// The address of a list fetched its first video, and nothing said that there were more.
    #[test]
    fn the_addresses_of_lists_are_known() {
        for (url, wanted, endless) in [
            (
                "https://www.youtube.com/playlist?list=PL1",
                Some(Listed::Whole),
                false,
            ),
            (
                "https://music.youtube.com/playlist?list=OLAK5uy_1&si=x",
                Some(Listed::Whole),
                false,
            ),
            (
                "https://music.youtube.com/browse/MPREb_1",
                Some(Listed::Whole),
                false,
            ),
            (
                "https://www.youtube.com/watch?list=PL1",
                Some(Listed::Whole),
                false,
            ),
            (
                "https://www.youtube.com/embed/videoseries?list=PL1",
                Some(Listed::Whole),
                false,
            ),
            (
                "https://www.youtube.com/@somebody",
                Some(Listed::Whole),
                true,
            ),
            (
                "https://www.youtube.com/@somebody/",
                Some(Listed::Whole),
                true,
            ),
            (
                "https://www.youtube.com/@somebody/shorts",
                Some(Listed::Whole),
                true,
            ),
            (
                "https://www.youtube.com/channel/UC1/videos",
                Some(Listed::Whole),
                true,
            ),
            (
                "https://www.youtube.com/c/somebody",
                Some(Listed::Whole),
                true,
            ),
            (
                "https://www.youtube.com/watch?v=a&list=PL1&index=3",
                Some(Listed::Within),
                false,
            ),
            ("https://youtu.be/a?list=PL1", Some(Listed::Within), false),
            (
                "https://www.youtube.com/watch?v=a&list=RDa&start_radio=1",
                Some(Listed::Within),
                true,
            ),
            (
                "https://music.youtube.com/watch?v=a&list=RDCLAK5uy_1",
                Some(Listed::Within),
                false,
            ),
            (
                "https://www.youtube.com/watch?v=a&list=UU1",
                Some(Listed::Within),
                true,
            ),
        ] {
            assert_eq!(listed(&link(url)), wanted, "{url}");
            assert_eq!(is_endless(&link(url)), endless, "{url}");
        }
        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/watch?v=a",
            "https://www.youtube.com/watch?v=a&list=",
            "https://www.youtube.com/playlist",
            "https://www.youtube.com/shorts/a",
            "https://www.youtube.com/@somebody/live",
            "https://www.youtube.com/channel/UC1/live",
            "https://youtu.be/a",
            "https://vimeo.com/showcase/1?list=PL1",
        ] {
            assert_eq!(listed(&link(url)), None, "{url}");
        }
    }

    #[test]
    fn a_line_says_which_video_it_is() {
        let said = |json: serde_json::Value| read_line(&format!("{VIDEO_MARKER}{json}"));
        let of_a_channel = said(serde_json::json!({
            "ie_key": "Youtube", "url": "https://www.youtube.com/watch?v=a",
            "title": " Żółw\n— part 1 ", "duration": 1681.0, "live_status": "was_live",
            "playlist_title": "Blender - Tutorials - Live",
            "playlist_webpage_url": "https://www.youtube.com/@Blender/streams",
        }));
        let wanted = ListedVideo {
            link: link("https://www.youtube.com/watch?v=a"),
            title: "Żółw — part 1".into(),
            seconds: Some(1681),
            live: Live::No,
            list: "Blender - Tutorials".into(),
            tab: Some(Tab::Streams),
        };
        assert_eq!(of_a_channel, Some(Found::Video(wanted)));

        let short = |title: &str, live: &str| {
            said(serde_json::json!({
                "ie_key": "Youtube", "url": "https://www.youtube.com/shorts/b", "title": title,
                "live_status": live, "playlist_title": "Ala - kot",
                "playlist_webpage_url": "https://www.youtube.com/playlist?list=PL1",
            }))
        };
        let Some(Found::Video(video)) = short("", "is_upcoming") else {
            panic!()
        };
        assert_eq!(video.title, "https://www.youtube.com/shorts/b");
        assert_eq!(
            (video.seconds, video.live, video.tab),
            (None, Live::Later, None)
        );
        assert_eq!(video.list, "Ala - kot");
        assert_eq!(short("[Private video]", ""), Some(Found::Gone));

        // A list on a channel's page of lists, an address that is none of YouTube's, no JSON.
        let list = serde_json::json!({
            "ie_key": "YoutubeTab", "url": "https://www.youtube.com/playlist?list=PL1",
        });
        assert_eq!(said(list), None);
        let stranger = serde_json::json!({ "ie_key": "Youtube", "url": "file:///etc/passwd" });
        assert_eq!(said(stranger), None);
        assert_eq!(read_line("@MV|{"), None);
        assert_eq!(read_line("[youtube:tab] Extracting URL"), None);
    }

    #[test]
    fn a_list_names_a_folder() {
        for (list, folder) in [
            ("Blender Conference 2026", Some("Blender Conference 2026")),
            (
                "C++: kurs / część 1?\t(\"pełny\")",
                Some("C++ kurs część 1 ( pełny )"),
            ),
            ("..", None),
            (" ../../etc ", Some("etc")),
            ("Mix...", Some("Mix")),
            ("", None),
        ] {
            assert_eq!(folder_name(list).as_deref(), folder, "{list}");
        }
        assert_eq!(folder_name(&"ż".repeat(300)).unwrap().chars().count(), 80);
    }

    /// A program that says what yt-dlp would, and how the reading of it ended.
    #[cfg(unix)]
    async fn read_from(
        script: &str,
        cancel: CancellationToken,
        until: impl Fn(&Found) + Send + Sync + 'static,
    ) -> (Vec<Found>, Result<(), Failure>) {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let tool = folder.path().join("yt-dlp");
        std::fs::write(&tool, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let spec = ListSpec {
            tool,
            link: link("https://www.youtube.com/playlist?list=PL1"),
            cookies: None,
        };
        let all = Arc::new(Mutex::new(Vec::new()));
        let found = all.clone();
        let found = move |one: Found| {
            until(&one);
            found.lock().unwrap().push(one);
        };
        let ended = read(&spec, folder.path(), found, &cancel).await;
        let all = std::mem::take(&mut *all.lock().unwrap());
        (all, ended)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_list_is_read_as_it_comes() {
        let line = |id: &str, title: &str| {
            format!(
                r#"echo '@MV|{{"ie_key": "Youtube", "url": "https://youtu.be/{id}", "title": "{title}"}}'"#
            )
        };
        let (a, b, gone) = (line("a", "A"), line("b", "B"), line("c", "[Deleted video]"));
        // The address is the last thing it is given, after what ends the options.
        let good = format!(
            r#"for last; do before="$now"; now="$last"; done
            [ "$before $now" = "-- https://www.youtube.com/playlist?list=PL1" ] || exit 3
            echo "WARNING: something" >&2; {a}; {gone}; {b}"#
        );
        let (found, ended) = read_from(&good, CancellationToken::new(), |_| {}).await;
        assert!(ended.is_ok(), "{ended:?}");
        let names: Vec<&str> = (found.iter())
            .map(|one| match one {
                Found::Video(video) => video.title.as_str(),
                Found::Gone => "-",
            })
            .collect();
        assert_eq!(names, ["A", "-", "B"]);

        // What was read before something went wrong is there.
        let broken = format!(
            "{a}; echo 'ERROR: [youtube:tab] PL1: Unable to download API page: \
            HTTP Error 404: Not Found' >&2; exit 1"
        );
        let (found, ended) = read_from(&broken, CancellationToken::new(), |_| {}).await;
        assert_eq!(found.len(), 1);
        let gone = crate::l10n::t(crate::l10n::s::Download_ErrorGone);
        assert_eq!(ended.unwrap_err().message, gone);

        // Stopped after the first one, by somebody who has seen enough.
        let cancel = CancellationToken::new();
        let enough = cancel.clone();
        let endless = format!("{a}; sleep 600; {b}");
        let (found, ended) = read_from(&endless, cancel, move |_| enough.cancel()).await;
        assert!(ended.is_ok() && found.len() == 1);
    }

    /// `MODLIGHT_TEST_YT_DLP=<yt-dlp> MODLIGHT_TEST_LIST=<address>`: the real program, and what
    /// YouTube says today.
    #[tokio::test]
    #[ignore = "asks YouTube"]
    async fn a_real_list_is_read() {
        let set = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"));
        let folder = tempfile::tempdir().unwrap();
        let spec = ListSpec {
            tool: set("MODLIGHT_TEST_YT_DLP").into(),
            link: link(&set("MODLIGHT_TEST_LIST")),
            cookies: None,
        };
        let started = std::time::Instant::now();
        let count = Arc::new(Mutex::new(0));
        let counted = count.clone();
        let found = move |one: Found| {
            *counted.lock().unwrap() += 1;
            println!("{:6.1} s {one:?}", started.elapsed().as_secs_f32());
        };
        let ended = read(&spec, folder.path(), found, &CancellationToken::new()).await;
        println!("{:6.1} s {ended:?}", started.elapsed().as_secs_f32());
        assert!(ended.is_ok() && *count.lock().unwrap() > 0);
    }
}

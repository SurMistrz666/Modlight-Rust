//! Not upstream, where every file of a folder went into the one My space was showing, all of
//! them side by side: the folders it is made of, made in Modlight for its files to go to.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use futures_util::{StreamExt, TryStreamExt};
use modlight_api::{Api, ApiError, ApiResult, Credential, Folder};

use crate::names::helpers::composed;

/// The server's ceilings: how many levels folders may have, and how long a name is
/// (`MAX_FOLDER_DEPTH` and `FOLDER_NAME_MAX` in `server/src/folders.rs`).
const LEVELS: usize = 8;
const LONGEST: usize = 120;

/// More than this many are not offered (the panel's ceiling, `FOLDERS_AT_ONCE` there).
pub const MOST: usize = 500;

/// How many are asked for at the same time.
const AT_ONCE: usize = 4;

/// Where a file lies in the folder that is sent: `["Holidays", "Rome"]`.
pub type Place = Vec<String>;

/// A name as the server would write it. macOS may have "ż" as two characters.
fn as_named(name: &str) -> String {
    let units: Vec<u16> = composed(name.trim()).encode_utf16().take(LONGEST).collect();
    String::from_utf16_lossy(&units)
}

/// Of `Holidays/Rome/1.jpg`, `Holidays` being the `folder`. A whole disk has no name.
pub fn place_of(folder: &Path, file: &Path) -> Place {
    let inside = file.strip_prefix(folder).ok().and_then(Path::parent);
    folder
        .file_name()
        .into_iter()
        .chain(inside.into_iter().flat_map(Path::iter))
        .map(|name| as_named(&name.to_string_lossy()))
        .filter(|name| !name.is_empty())
        .collect()
}

/// How many folders `places` are, those on the way to them counted.
pub fn count(places: &[Place]) -> usize {
    let all = places.iter().flat_map(|p| (1..=p.len()).map(|n| &p[..n]));
    all.collect::<HashSet<_>>().len()
}

/// The folder in Modlight for each of `places`, below `into` (`None`: the account's default
/// folder, `root`: no folder), made where it is not there yet. One that is there by its name
/// is the one: sent once more, after an upload that broke off, the files go where the first
/// ones went. What lies deeper than folders may goes into the last that may be.
pub async fn make(
    api: &Api,
    credential: &Credential,
    into: Option<String>,
    places: &[Place],
) -> ApiResult<HashMap<Place, String>> {
    let there = api.get_folders(credential).await?.folders;
    let there = there.unwrap_or_default();
    let into = match into {
        Some(into) => Some(into),
        None => api
            .get_account(credential)
            .await?
            .and_then(|account| account.default_folder_id),
    };
    let into = into.filter(|id| !id.is_empty() && id != "root");
    let levels = LEVELS.saturating_sub(depth_of(&there, into.as_deref()));
    let mut known: HashMap<(Option<String>, String), String> = HashMap::new();
    for folder in there {
        if let (Some(id), Some(name)) = (folder.id, folder.name) {
            let key = (folder.parent_id, composed(&name).into_owned());
            known.entry(key).or_insert(id);
        }
    }

    // One level after the other: a folder needs the one it lies in.
    let mut made: HashMap<Place, String> = HashMap::new();
    for level in 1..=levels {
        let wanted: BTreeSet<&[String]> = places.iter().filter_map(|p| p.get(..level)).collect();
        let mut missing = Vec::new();
        for place in wanted {
            let (name, above) = place.split_last().expect("a level is not empty");
            let parent = made.get(above).or(into.as_ref()).cloned();
            match known.get(&(parent.clone(), name.clone())) {
                Some(id) => {
                    made.insert(place.to_vec(), id.clone());
                }
                None => missing.push(async move {
                    let folder = api.create_folder(credential, name, parent.as_deref());
                    let id = folder.await?.and_then(|folder| folder.id);
                    let id = id.ok_or_else(|| ApiError::Decode("no folder".into()))?;
                    ApiResult::Ok((place.to_vec(), id))
                }),
            }
        }
        let missing = futures_util::stream::iter(missing).buffer_unordered(AT_ONCE);
        made.extend(missing.try_collect::<Vec<_>>().await?);
    }
    let of = |place: &Place| made.get(&place[..place.len().min(levels)]).cloned();
    let found = places.iter().filter_map(|p| Some((p.clone(), of(p)?)));
    Ok(found.collect())
}

/// How many levels down `id` is; 0 for no folder.
fn depth_of(folders: &[Folder], id: Option<&str>) -> usize {
    let above = |id: &str| {
        let folder = folders.iter().find(|f| f.id.as_deref() == Some(id))?;
        folder.parent_id.as_deref()
    };
    // Not for ever, whatever the server says.
    std::iter::successors(id, |id| above(id))
        .take(LEVELS)
        .count()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn a_place_is_the_folder_and_what_is_in_it() {
        let folder = Path::new("/Users/alex/Holidays");
        let of = |file: &str| place_of(folder, &folder.join(file));
        assert_eq!(of("1.jpg"), ["Holidays"]);
        assert_eq!(of("Rome/Night/1.jpg"), ["Holidays", "Rome", "Night"]);
        // `Zdjęcia`, as a Mac may write it.
        assert_eq!(of("Zdje\u{328}cia/1.jpg"), ["Holidays", "Zdjęcia"]);
        assert_eq!(of(" /1.jpg"), ["Holidays"]);
        assert_eq!(of(&format!("{}/1", "ż".repeat(300)))[1], "ż".repeat(120));
        assert!(place_of(Path::new("/"), Path::new("/1.jpg")).is_empty());
        let places = ["a/b/c/1", "a/2", "a/b/d/3"].map(of);
        assert_eq!(count(&places), 5);
    }

    /// A library's folders on 127.0.0.1 (id, parent, name), with "in" for the default one
    /// when it has it; and the folders it was asked to make. `full`: it makes no more.
    struct Library {
        folders: Vec<(String, Option<String>, String)>,
        made: Vec<String>,
        full: bool,
    }

    impl Library {
        fn answer(&mut self, request: &str, body: &str) -> (u16, serde_json::Value) {
            use serde_json::json;
            let one = |(id, parent, name): &(String, Option<String>, String)| json!({"id": id, "parentId": parent, "name": name});
            if request.starts_with("GET /api/me") {
                let own = self.folders.iter().find(|f| f.0 == "in");
                return (
                    200,
                    json!({"tag": "alex", "defaultFolderId": own.map(|f| &f.0)}),
                );
            }
            if request.starts_with("GET") {
                let folders: Vec<_> = self.folders.iter().map(one).collect();
                return (200, json!({"rootValue": "root", "folders": folders}));
            }
            if self.full {
                return (409, json!({"message": "No more.", "reason": "too-deep"}));
            }
            let body: serde_json::Value = serde_json::from_str(body).unwrap();
            let text = |name: &str| body[name].as_str().map(str::to_string);
            let new = (
                format!("f{}", self.folders.len()),
                text("parentId"),
                text("name").unwrap(),
            );
            let above = new.1.clone().unwrap_or_default();
            self.made.push(format!("{above}/{}", new.2));
            self.folders.push(new);
            (201, json!({"folder": one(self.folders.last().unwrap())}))
        }
    }

    async fn serve(folders: &[(&str, Option<&str>, &str)]) -> (Credential, Arc<Mutex<Library>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let folders = folders
            .iter()
            .map(|(id, above, name)| (id.to_string(), above.map(str::to_string), name.to_string()));
        let library = Arc::new(Mutex::new(Library {
            folders: folders.collect(),
            made: Vec::new(),
            full: false,
        }));
        let served = library.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = String::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let n = stream.read(&mut buffer).await.unwrap_or(0);
                    request.push_str(&String::from_utf8_lossy(&buffer[..n]));
                    let whole = request.ends_with('}')
                        || (request.starts_with("GET") && request.ends_with("\r\n\r\n"));
                    if n == 0 || whole {
                        break;
                    }
                }
                let (head, body) = request.split_once("\r\n\r\n").unwrap();
                let (status, answer) = served.lock().unwrap().answer(head, body);
                let answer = answer.to_string();
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        (Credential::new(origin, "token-0123456789"), library)
    }

    fn places(paths: &[&str]) -> Vec<Place> {
        let place = |path: &&str| path.split('/').map(str::to_string).collect();
        paths.iter().map(place).collect()
    }

    /// Every file of a folder went into the one that was open, side by side.
    #[tokio::test]
    async fn the_folders_are_made_once_each_in_the_one_above_it() {
        let api = Api::new("0.0.0").unwrap();
        let (account, library) = serve(&[("cv", None, "CV"), ("x", None, "Trip")]).await;
        let sent = places(&[
            "Trip/Rome",
            "Trip",
            "Trip/Rome/Night",
            "Trip/Paris",
            "Trip/Rome",
        ]);
        let into = Some("cv".to_string());
        let found = make(&api, &account, into.clone(), &sent).await.unwrap();
        let made = library.lock().unwrap().made.clone();
        // "Trip" of the top is another one. Those of one level are made at the same time.
        assert_eq!((made.len(), made[0].as_str()), (4, "cv/Trip"));
        for place in &sent {
            let (mut at, folders) = (&found[place], library.lock().unwrap().folders.clone());
            for name in place.iter().rev() {
                let folder = folders.iter().find(|f| f.0 == *at).unwrap();
                assert_eq!(folder.2, *name);
                at = folders
                    .iter()
                    .map(|f| &f.0)
                    .find(|id| Some(*id) == folder.1.as_ref())
                    .unwrap();
            }
            assert_eq!(at, "cv");
        }

        // Sent once more, after an upload that broke off: the same ones.
        assert_eq!(make(&api, &account, into, &sent).await.unwrap(), found);
        assert_eq!(library.lock().unwrap().made.len(), 4);
        // At the top it is the "Trip" that is there, as a Mac spells it or not.
        let top = Some("root".to_string());
        let found = make(&api, &account, top, &places(&["Trip"])).await.unwrap();
        assert_eq!(found[&places(&["Trip"])[0]], "x");
    }

    /// `None` is what an upload without a folder means: the account's default one.
    #[tokio::test]
    async fn nothing_said_is_the_default_folder() {
        let api = Api::new("0.0.0").unwrap();
        let (account, library) = serve(&[("in", None, "Inbox")]).await;
        make(&api, &account, None, &places(&["Trip"]))
            .await
            .unwrap();
        assert_eq!(library.lock().unwrap().made, ["in/Trip"]);
        library.lock().unwrap().folders.clear();
        make(&api, &account, None, &places(&["Trip"]))
            .await
            .unwrap();
        assert_eq!(library.lock().unwrap().made, ["in/Trip", "/Trip"]);
    }

    /// The server refuses a ninth level: the files stay in the last folder that may be.
    #[tokio::test]
    async fn what_lies_too_deep_goes_as_deep_as_it_may() {
        let api = Api::new("0.0.0").unwrap();
        let (account, library) = serve(&[("cv", None, "CV"), ("b", Some("cv"), "B")]).await;
        let deep = places(&["1/2/3/4/5/6/7/8/9", "1/2/3/4/5/6"]);
        let found = make(&api, &account, Some("b".into()), &deep).await.unwrap();
        assert_eq!(library.lock().unwrap().made.len(), 6);
        assert_eq!(found[&deep[0]], found[&deep[1]]);

        // In a folder of the last level: with no folders of their own.
        let last = found[&deep[0]].clone();
        assert!(
            make(&api, &account, Some(last), &deep)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(library.lock().unwrap().made.len(), 6);

        library.lock().unwrap().full = true;
        let refused = make(&api, &account, None, &places(&["Trip"])).await;
        assert!(
            matches!(refused, Err(ApiError::Refused { status: 409, .. })),
            "{refused:?}"
        );
    }

    fn folder(id: &str, parent: Option<&str>) -> Folder {
        Folder {
            id: Some(id.into()),
            parent_id: parent.map(str::to_string),
            ..Folder::default()
        }
    }

    #[test]
    fn a_circle_of_folders_ends() {
        let folders = [
            folder("a", None),
            folder("b", Some("a")),
            folder("x", Some("x")),
        ];
        assert_eq!(depth_of(&folders, None), 0);
        assert_eq!(depth_of(&folders, Some("b")), 2);
        assert_eq!(depth_of(&folders, Some("x")), LEVELS);
    }
}

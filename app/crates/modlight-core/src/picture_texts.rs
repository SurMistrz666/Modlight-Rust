//! Not upstream: what can be read on the pictures of the history, for the history windows
//! to find a picture by it. Read by the system on this computer, and it stays here.
//!
//! In a file of its own beside `History.db`, which is the Windows app's file. Nothing is
//! lost with it: the pictures can be read again.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, OpenFlags, params};

/// In the personal folder.
pub const FILE_NAME: &str = "HistoryTexts.db";

/// More letters of one picture are not kept.
const LONGEST: usize = 50_000;

/// A file as it was when its text was read: another one of that name, or one that was
/// edited since, is read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    size: i64,
    modified: i64,
}

impl Stamp {
    /// None without a file.
    pub fn of(path: &Path) -> Option<Stamp> {
        let file = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let modified = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(Stamp {
            size: file.len() as i64,
            modified: modified.as_millis() as i64,
        })
    }
}

#[derive(Debug)]
pub struct PictureTexts {
    /// None once it was closed.
    connection: Mutex<Option<Connection>>,
}

/// What is known of the pictures of a history.
#[derive(Debug, Default)]
pub struct Known {
    /// The texts by the paths of the pictures; those without one are left out.
    pub texts: HashMap<String, String>,
    /// Still to be read, in the order they were asked for.
    pub unread: Vec<String>,
}

impl PictureTexts {
    pub fn open(path: &Path) -> rusqlite::Result<PictureTexts> {
        match PictureTexts::connect(path) {
            // Cut short, or not one of these: it is made again.
            Err(error)
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
                ) =>
            {
                log::warn!("Modlight: the texts of pictures could not be read: {error}");
                remove(path);
                PictureTexts::connect(path)
            }
            opened => opened,
        }
    }

    fn connect(path: &Path) -> rusqlite::Result<PictureTexts> {
        // No SQLITE_OPEN_URI: the path is a file name.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let connection = Connection::open_with_flags(path, flags)?;
        // What is deleted is written over: a text can hold what nobody else is to read.
        connection.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS Texts (
                 Path TEXT PRIMARY KEY,
                 Size INTEGER NOT NULL,
                 Modified INTEGER NOT NULL,
                 Text TEXT NOT NULL
             ) WITHOUT ROWID;",
        )?;
        Ok(PictureTexts {
            connection: Mutex::new(Some(connection)),
        })
    }

    fn with<T: Default>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        let mut connection = (self.connection.lock()).unwrap_or_else(PoisonError::into_inner);
        match connection.as_mut() {
            Some(connection) => work(connection),
            // Nothing is known any more, and nothing is kept.
            None => Ok(T::default()),
        }
    }

    /// Lets go of the file, also for whoever still reads a picture for it.
    pub fn close(&self) {
        *(self.connection.lock()).unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// What is known of these pictures, which are all there are in the history: the text
    /// of any other one, and of one whose file went, is deleted.
    pub fn look_up(&self, paths: Vec<String>) -> rusqlite::Result<Known> {
        let mut all = self.all()?;
        let mut known = Known::default();
        let mut kept = HashSet::new();
        for path in &paths {
            let Some(stamp) = Stamp::of(Path::new(path)) else {
                continue;
            };
            if !kept.insert(path.as_str()) {
                continue;
            }
            match all.remove(path) {
                Some((of, text)) if of == stamp => {
                    if !text.is_empty() {
                        known.texts.insert(path.clone(), text);
                    }
                }
                _ => known.unread.push(path.clone()),
            }
        }
        self.keep(&kept)?;
        Ok(known)
    }

    /// Every text there is, by the path of its picture. The disk is not asked whether the
    /// pictures are still there.
    pub fn texts(&self) -> rusqlite::Result<HashMap<String, String>> {
        let all = self.all()?.into_iter();
        let texts = all.map(|(path, (_, text))| (path, text));
        Ok(texts.filter(|(_, text)| !text.is_empty()).collect())
    }

    /// Every text by the path of its picture, with the file it was read from.
    fn all(&self) -> rusqlite::Result<HashMap<String, (Stamp, String)>> {
        self.with(|connection| {
            let mut statement =
                connection.prepare("SELECT Path, Size, Modified, Text FROM Texts")?;
            let rows = statement.query_map([], |row| {
                let stamp = Stamp {
                    size: row.get(1)?,
                    modified: row.get(2)?,
                };
                Ok((row.get(0)?, (stamp, row.get(3)?)))
            })?;
            rows.collect()
        })
    }

    /// The text of a picture, empty where there is nothing to read.
    pub fn put(&self, path: &str, stamp: Stamp, text: &str) -> rusqlite::Result<()> {
        let text = match text.char_indices().nth(LONGEST) {
            Some((end, _)) => &text[..end],
            None => text,
        };
        self.with(|connection| {
            connection.execute(
                "INSERT OR REPLACE INTO Texts (Path, Size, Modified, Text) VALUES (?, ?, ?, ?)",
                params![path, stamp.size, stamp.modified, text],
            )
        })?;
        Ok(())
    }

    fn keep(&self, kept: &HashSet<&str>) -> rusqlite::Result<usize> {
        let paths: Vec<String> = self.with(|connection| {
            let mut statement = connection.prepare("SELECT Path FROM Texts")?;
            let paths = statement.query_map([], |row| row.get(0))?;
            paths.collect()
        })?;
        self.forget(paths.iter().filter(|path| !kept.contains(path.as_str())))
    }

    /// Deletes what was read on these pictures.
    pub fn forget(
        &self,
        paths: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> rusqlite::Result<usize> {
        self.with(|connection| {
            let transaction = connection.transaction()?;
            let mut gone = 0;
            for path in paths {
                let path = path.as_ref();
                gone += transaction.execute("DELETE FROM Texts WHERE Path = ?", [path])?;
            }
            transaction.commit()?;
            Ok(gone)
        })
    }

    /// A picture was given another name: its text is still the same.
    pub fn rename(&self, from: &str, to: &str) -> rusqlite::Result<usize> {
        self.with(|connection| {
            let rename = "UPDATE OR REPLACE Texts SET Path = ? WHERE Path = ?";
            connection.execute(rename, [to, from])
        })
    }
}

/// Deletes the file, with what SQLite may have left beside it.
pub fn remove(path: &Path) {
    for end in ["", "-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        if let Err(error) = std::fs::remove_file(&name)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("Modlight: the texts of pictures could not be deleted: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_kept_until_their_pictures_go() {
        let folder = tempfile::tempdir().unwrap();
        let picture = folder.path().join("a.png");
        assert_eq!(Stamp::of(&picture), None);
        std::fs::write(&picture, b"one").unwrap();
        let stamp = Stamp::of(&picture).unwrap();
        std::fs::write(&picture, b"another").unwrap();
        assert_ne!(Stamp::of(&picture), Some(stamp), "an edited file");

        let file = folder.path().join(FILE_NAME);
        let texts = PictureTexts::open(&file).unwrap();
        texts.put("/a.png", stamp, "Faktura 12").unwrap();
        texts.put("/a.png", stamp, "Faktura 13").unwrap();
        texts
            .put("/b.png", stamp, &"ż".repeat(LONGEST + 5))
            .unwrap();
        texts.put("/c.png", stamp, "tajne-haslo-7531").unwrap();
        drop(texts);
        let texts = PictureTexts::open(&file).unwrap();
        let all = texts.all().unwrap();
        assert_eq!(all["/a.png"], (stamp, "Faktura 13".to_string()));
        assert_eq!(all["/b.png"].1.chars().count(), LONGEST);

        // Deleted is not only hidden.
        let holds = |what: &str| {
            let bytes = std::fs::read(&file).unwrap();
            bytes.windows(what.len()).any(|w| w == what.as_bytes())
        };
        assert!(holds("tajne-haslo-7531"));
        assert_eq!(
            texts.keep(&HashSet::from(["/a.png", "/new.png"])).unwrap(),
            2
        );
        assert_eq!(texts.all().unwrap().len(), 1);
        assert!(!holds("tajne-haslo-7531") && holds("Faktura 13"));
    }

    #[test]
    fn only_what_is_not_known_yet_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let texts = PictureTexts::open(&folder.path().join(FILE_NAME)).unwrap();
        let path = |name: &str| folder.path().join(name).to_string_lossy().into_owned();
        for name in ["new.png", "read.png", "edited.png", "empty.png"] {
            std::fs::write(path(name), name).unwrap();
            let stamp = Stamp::of(Path::new(&path(name))).unwrap();
            let text = if name == "empty.png" { "" } else { name };
            if name != "new.png" {
                texts.put(&path(name), stamp, text).unwrap();
            }
        }
        std::fs::write(path("edited.png"), "with an arrow on it").unwrap();
        let stamp = Stamp::of(Path::new(&path("read.png"))).unwrap();
        texts.put(&path("gone.png"), stamp, "gone").unwrap();

        let asked = [
            "new.png",
            "read.png",
            "gone.png",
            "edited.png",
            "new.png",
            "empty.png",
        ];
        let known = texts.look_up(asked.map(path).to_vec()).unwrap();
        assert_eq!(known.unread, ["new.png", "edited.png"].map(path));
        assert_eq!(
            known.texts,
            HashMap::from([(path("read.png"), "read.png".to_string())])
        );
        assert_eq!(
            texts.all().unwrap().len(),
            3,
            "the one without a file is forgotten"
        );
        // Another name is no reason to read it again.
        std::fs::rename(path("read.png"), path("renamed.png")).unwrap();
        texts
            .rename(&path("read.png"), &path("renamed.png"))
            .unwrap();
        let known = texts
            .look_up(
                ["renamed.png", "edited.png", "empty.png"]
                    .map(path)
                    .to_vec(),
            )
            .unwrap();
        assert_eq!(known.texts[&path("renamed.png")], "read.png");
        assert_eq!(known.unread, [path("edited.png")]);
        // An entry went.
        assert_eq!(texts.forget([path("renamed.png")]).unwrap(), 1);
        assert_eq!(texts.all().unwrap().len(), 2);
        texts.look_up(vec![path("empty.png")]).unwrap();
        assert_eq!(texts.all().unwrap().len(), 1);
        texts.close();
        texts.put(&path("new.png"), stamp, "late").unwrap();
        assert!(texts.all().unwrap().is_empty());
    }

    #[test]
    fn a_broken_file_is_made_again() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE_NAME);
        std::fs::write(
            &file,
            b"nothing like a database, but long enough to be read",
        )
        .unwrap();
        assert!(PictureTexts::open(&file).unwrap().all().unwrap().is_empty());
        remove(&file);
        assert!(!file.exists());
        remove(&file);
    }
}

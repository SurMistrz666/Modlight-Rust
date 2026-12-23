//! What the windows before and after an upload show of its file: whether it is there, and
//! its picture. Not upstream, which read the picture before the window opened and asked for
//! the file again as the window was drawn, on the thread of all windows: a photo of 48
//! megapixels stopped them, and a disk that was busy, or a server that had gone away, did
//! for as long as it took to answer. Here another thread looks ([`Seen`]).

use std::path::Path;
use std::sync::Arc;

use egui::{Vec2, vec2};
use image::RgbaImage;
use modlight_core::names::file_helpers;
use modlight_core::tasks::info::{DataType, TaskInfo};

use crate::media::Preview;

/// The most these windows show of a picture, in points: in height what a window as high as a
/// display has for it.
const SHOWN: Vec2 = vec2(380.0, 1200.0);

/// A picture as these windows show it. Not for the thread of the windows.
pub fn preview(picture: Arc<RgbaImage>) -> Preview {
    Preview::within(picture, SHOWN)
}

/// What another thread found out about the file of an upload.
pub struct Seen {
    pub file_is_there: bool,
    pub preview: Option<Preview>,
}

impl Seen {
    /// For the window before the upload: the picture in memory, else the one in the file.
    pub fn before(info: &TaskInfo) -> Seen {
        let picture = info.metadata.image.clone();
        let picture = picture.or_else(|| read(info.file_path()));
        Seen::with(info, picture)
    }

    /// For the one after it, which shows pictures only: the one in the file, which an action
    /// may have changed, else the one in memory.
    pub fn after(info: &TaskInfo) -> Seen {
        let is_picture = info.data_type == DataType::Image;
        let picture = is_picture.then(|| read(info.file_path()).or(info.metadata.image.clone()));
        Seen::with(info, picture.flatten())
    }

    fn with(info: &TaskInfo, picture: Option<Arc<RgbaImage>>) -> Seen {
        Seen {
            file_is_there: Path::new(info.file_path()).is_file(),
            preview: picture.map(preview),
        }
    }
}

/// The picture in a file.
pub fn read(path: &str) -> Option<Arc<RgbaImage>> {
    if path.is_empty() || !file_helpers::is_image_file(path) {
        return None;
    }
    let picture = modlight_core::image_decode::open(Path::new(path)).ok()?;
    Some(Arc::new(picture.into_rgba8()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_look_for_the_picture_where_upstream_does() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        RgbaImage::new(3000, 20).save(&file).unwrap();
        let mut info = TaskInfo::new(Default::default());
        info.data_type = DataType::Image;
        info.set_file_path(&file.to_string_lossy());
        let width = |seen: &Seen| Some(seen.preview.as_ref()?.picture.width());
        for seen in [Seen::before(&info), Seen::after(&info)] {
            assert!(seen.file_is_there);
            assert_eq!(width(&seen), Some(3000));
        }
        // In memory too: before the upload it is that one, after it the file's.
        info.metadata.image = Some(Arc::new(RgbaImage::new(10, 10)));
        assert_eq!(width(&Seen::before(&info)), Some(10));
        assert_eq!(width(&Seen::after(&info)), Some(3000));
        std::fs::remove_file(&file).unwrap();
        let seen = Seen::after(&info);
        assert!(!seen.file_is_there);
        assert_eq!(width(&seen), Some(10));
        // A file that is no picture has none after the upload.
        info.data_type = DataType::File;
        assert_eq!(width(&Seen::after(&info)), None);
        assert_eq!(width(&Seen::before(&info)), Some(10));
    }
}

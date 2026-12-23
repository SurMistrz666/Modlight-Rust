//! The file panels and the picture plumbing the tool windows share: open and save panels
//! (QA and headless runs never open one: saves go to `<profile>/Saved`, opens take what a
//! test queued), loading a picture the way `ImageHelpers.LoadImage` does, and handing a
//! picture to the task flow (`MainFormUploadImage`, `UploadManager.RunImageTask`).

use std::path::{Path, PathBuf};

use image::RgbaImage;
use modlight_core::tasks::settings::{AfterCaptureTasks, TaskSettings};

use crate::state::AppState;

/// The picture extensions the open panels offer (`FilePickerFileTypes.ImageAll`), and what
/// the system reads for the app: an iPhone's photos.
pub const IMAGE_EXTENSIONS: [&str; 14] = [
    "png", "jpg", "jpeg", "jpe", "jfif", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif",
    "avif", "jxl",
];

impl AppState {
    /// The picture a tool was given. Not upstream, where a file that cannot be read opens
    /// nothing and nothing is said.
    pub fn picture_for_tool(&mut self, path: &Path) -> Option<RgbaImage> {
        read_image(path)
            .map_err(|error| self.show_error(&error))
            .ok()
    }

    fn panels_allowed(&self) -> bool {
        !self.env.qa && self.mode == crate::app::Mode::Normal
    }

    /// A save panel; QA and headless runs answer `<profile>/Saved/<file_name>`.
    pub fn tool_save_path(
        &mut self,
        title: &str,
        file_name: &str,
        filters: &[(&str, &[&str])],
    ) -> Option<PathBuf> {
        if !self.panels_allowed() {
            let folder = self.env.profile.join("Saved");
            let _ = std::fs::create_dir_all(&folder);
            return Some(folder.join(file_name));
        }
        let mut dialog = rfd::FileDialog::new()
            .set_title(title)
            .set_file_name(file_name);
        for (name, extensions) in filters {
            dialog = dialog.add_filter(*name, extensions);
        }
        dialog.save_file()
    }

    /// An open panel for one file; QA and headless runs take the next queued path.
    pub fn tool_open_file(&mut self, title: &str, filters: &[(&str, &[&str])]) -> Option<PathBuf> {
        if !self.panels_allowed() {
            return self.tools.qa_open.pop_front();
        }
        let mut dialog = rfd::FileDialog::new().set_title(title);
        for (name, extensions) in filters {
            dialog = dialog.add_filter(*name, extensions);
        }
        dialog.pick_file()
    }

    /// An open panel for several files.
    pub fn tool_open_files(&mut self, title: &str, filters: &[(&str, &[&str])]) -> Vec<PathBuf> {
        if !self.panels_allowed() {
            return self.tools.qa_open.drain(..).collect();
        }
        let mut dialog = rfd::FileDialog::new().set_title(title);
        for (name, extensions) in filters {
            dialog = dialog.add_filter(*name, extensions);
        }
        dialog.pick_files().unwrap_or_default()
    }

    /// A folder panel.
    pub fn tool_pick_folder(&mut self, title: &str, start: Option<&Path>) -> Option<PathBuf> {
        if !self.panels_allowed() {
            return self.tools.qa_open.pop_front();
        }
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(start) = start.filter(|p| p.is_dir()) {
            dialog = dialog.set_directory(start);
        }
        dialog.pick_folder()
    }

    /// `MainFormUploadImage`: the picture uploaded as it is.
    pub fn tool_upload_image(&mut self, image: RgbaImage, settings: Option<TaskSettings>) {
        let mut upload = settings.unwrap_or_else(|| self.default_task_settings());
        upload.after_capture_job = AfterCaptureTasks::UploadImageToHost;
        let ctx = self.uploads.ctx.clone();
        modlight_core::tasks::upload_manager::run_image_task(
            &mut self.uploads.tasks,
            image,
            None,
            &upload,
            &ctx,
        );
    }

    /// `UploadManager.RunImageTask(image, taskSettings)`: the after-capture tasks run on
    /// the picture (the image combiner's result, a pinned picture's "upload").
    pub fn tool_image_task(&mut self, image: RgbaImage, settings: TaskSettings) {
        self.run_image_task(crate::capture_flow::PendingImage {
            metadata: modlight_core::tasks::info::TaskMetadata {
                image: Some(std::sync::Arc::new(image)),
                ..Default::default()
            },
            settings,
            file: None,
            skip_quick_menu: false,
        });
    }
}

/// `ImageHelpers.LoadImage`: any picture the `image` crate reads, turned the way its
/// EXIF orientation says while `RotateImageByExifOrientationData` is on (the app copies
/// the setting to the tools every frame, `jobs::apply_app_options`).
pub fn load_image(path: &Path) -> Option<RgbaImage> {
    modlight_tools::images::load(path).ok()
}

/// The same, or the file and what is wrong with it.
pub fn read_image(path: &Path) -> Result<RgbaImage, String> {
    match modlight_core::image_decode::open(path) {
        Ok(picture) => Ok(picture.into_rgba8()),
        Err(error) => Err(unreadable(path, &error)),
    }
}

pub fn unreadable(path: &Path, error: &image::ImageError) -> String {
    let why = modlight_core::messages::picture(error);
    format!("{}\n{why}", path.display())
}

#[cfg(test)]
mod tests {
    use crate::myspace::actions::tests::settle;

    /// An iPhone's photo: the tools said it could not be read, and the open panels did not
    /// let it be chosen.
    #[cfg(target_os = "macos")]
    #[test]
    fn an_iphone_photo_opens_in_the_tools_and_in_the_editor() {
        modlight_core::image_decode::set_system_reader(crate::platform::editor::load_image);
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.png");
        image::RgbImage::from_pixel(64, 48, image::Rgb([200, 60, 20]))
            .save(&source)
            .unwrap();
        let photo = folder.path().join("IMG_0412.HEIC");
        let written = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", "heic"])
            .arg(&source)
            .arg("--out")
            .arg(&photo)
            .output()
            .unwrap();
        assert!(written.status.success(), "{written:?}");
        assert_eq!(super::read_image(&photo).unwrap().dimensions(), (64, 48));

        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let settings = state.default_task_settings();
        state.pin_file(&photo, None, &settings);
        state.open_image_effects(Some(photo.clone()), settings);
        state.annotate_file(&photo);
        settle(&mut state, |s| !s.windows.editors.sessions.is_empty());
        assert!(state.uploads.windows.messages.is_empty());
        assert_eq!(state.windows.editors.sessions.len(), 1);
        assert!(state.windows.editors.sessions[0].editor.has_image());

        // The viewer goes through the folder's pictures, that one among them.
        let mut viewer = crate::tools::image_viewer::ImageViewerWindow::empty(
            1,
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0)),
        );
        assert!(viewer.load_file(&photo));
        assert!(viewer.can_navigate_right());
        assert!(super::IMAGE_EXTENSIONS.contains(&"heic"));
    }

    /// A tool given a picture that cannot be read says so. Nothing happened, as if the menu
    /// had not been used.
    #[test]
    fn a_picture_that_cannot_be_read_is_said() {
        let mut state = crate::qa::state(&crate::qa::Look::default(), false);
        let folder = tempfile::tempdir().unwrap();
        let broken = folder.path().join("a.png");
        std::fs::write(&broken, "not a picture").unwrap();
        let settings = state.default_task_settings();
        let opened = state.tools.windows.len();
        state.open_image_viewer_file(&broken);
        state.pin_file(&broken, None, &settings);
        state.ocr_file(broken.clone(), settings.clone());
        state.open_image_effects(Some(broken.clone()), settings);
        state.annotate_file(&broken);
        settle(&mut state, |s| s.uploads.windows.messages.len() == 5);
        assert_eq!(state.tools.windows.len(), opened);
        assert!(state.windows.editors.sessions.is_empty());
        let messages = &state.uploads.windows.messages;
        assert_eq!(messages.len(), 5);
        for message in messages {
            let text = &message.text;
            assert!(text.starts_with(&*broken.to_string_lossy()), "{text}");
            assert!(text.lines().count() > 1, "and why: {text}");
        }
    }
}

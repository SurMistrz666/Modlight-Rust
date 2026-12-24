//! The menus of My space (`BuildCloudBackgroundMenu`, `BuildFolderMenu`,
//! `BuildCloudFileMenu` and their submenus), in upstream's order and wording.

use modlight_api::ZipOf;
use modlight_core::icons;
use modlight_core::l10n::{Arg, format, port, s, t};
use modlight_core::library::{CloudFolder, FolderMove, LinkFormat, NoMove, convert};

use crate::commands::Command;
use crate::menus::{Entry, Toggle};
use crate::state::AppState;

/// A right click on the empty part of the library.
pub fn background(state: &AppState) -> Vec<Entry> {
    let space = &state.space;
    let mut entries = Vec::new();
    if space.can_upload() {
        entries.push(Entry::item(
            t(s::MySpace_UploadHere),
            icons::UPLOAD,
            Command::UploadToMySpace(space.current_folder.clone()),
        ));
        let label = if space.can_go_up() {
            t(s::MySpace_NewSubfolder)
        } else {
            t(s::MySpace_NewFolder)
        };
        entries.push(Entry::item(
            label,
            icons::FOLDER_PLUS,
            Command::NewFolder(space.current_folder.clone()),
        ));
    }
    if space.has_files() {
        entries.push(Entry::Separator);
        entries.push(Entry::item(
            t(s::MySpace_SelectAll),
            icons::CHECK,
            Command::SelectAll,
        ));
    }
    entries.push(Entry::Separator);
    // Not upstream: what is open here as one archive, at the top the whole library.
    if space.can_upload() && space.current_kind.is_none() && space.has_content() {
        let (label, what) = match &space.current_folder {
            Some(id) => (port::MySpaceDownloadZip, ZipOf::Folder(id.clone())),
            None => (port::MySpaceDownloadAll, ZipOf::Library),
        };
        entries.push(Entry::item(
            t(label),
            icons::DOWNLOAD,
            Command::DownloadZip(what),
        ));
    }
    entries.push(Entry::item(
        t(s::MySpace_Refresh),
        icons::REFRESH_CW,
        Command::Reload,
    ));
    entries
}

/// A folder tile or a folder row.
pub fn folder(state: &AppState, folder: &CloudFolder) -> Vec<Entry> {
    let mut entries = vec![Entry::item(
        t(s::MySpace_OpenFolder),
        icons::FOLDER_OPEN,
        Command::NavigateTo(Some(folder.id.clone())),
    )];
    let zip = Entry::item_if(
        t(port::MySpaceDownloadZip),
        icons::DOWNLOAD,
        Command::DownloadZip(ZipOf::Folder(folder.id.clone())),
        folder.file_count > 0,
    );
    if !folder.is_real_folder() {
        entries.push(zip);
        return entries;
    }
    let id = folder.id.clone();
    entries.push(Entry::item(
        t(s::MySpace_UploadToFolder),
        icons::UPLOAD,
        Command::UploadToMySpace(Some(id.clone())),
    ));
    entries.push(Entry::Separator);
    entries.push(Entry::item(
        t(s::MySpace_NewSubfolder),
        icons::FOLDER_PLUS,
        Command::NewFolder(Some(id.clone())),
    ));
    entries.push(Entry::item(
        t(s::MySpace_RenameFolder),
        icons::FOLDER_PEN,
        Command::RenameFolder(id.clone()),
    ));
    // Not upstream, where a folder stays where it was made.
    entries.push(Entry::submenu(
        t(s::MySpace_MoveToFolder),
        icons::FOLDER_INPUT,
        true,
        move_folder(state, &id),
    ));
    entries.push(Entry::check(
        t(s::MySpace_FolderPublic),
        icons::GLOBE,
        folder.is_public,
        Command::SetFolderPublic(id.clone(), !folder.is_public),
    ));
    if folder.is_public && !folder.slug.is_empty() && !state.account.account().tag.is_empty() {
        entries.push(Entry::item(
            t(s::MySpace_OpenGallery),
            icons::EXTERNAL_LINK,
            Command::OpenGallery(id.clone()),
        ));
        entries.push(Entry::item(
            t(s::MySpace_CopyGalleryLink),
            icons::LINK,
            Command::CopyGalleryLink(id.clone()),
        ));
    }
    entries.push(Entry::Separator);
    entries.push(Entry::item(
        t(s::MySpace_ShowInPanel),
        icons::EXTERNAL_LINK,
        Command::ShowInPanel(id.clone()),
    ));
    // Not upstream.
    entries.push(zip);
    entries.push(Entry::Separator);
    entries.push(Entry::item(
        t(s::MySpace_DeleteFolder),
        icons::TRASH_2,
        Command::DeleteFolder(id),
    ));
    entries
}

/// A card: the whole selection when the card is part of it, the card alone otherwise.
pub fn file(state: &AppState, id: &str) -> Vec<Entry> {
    let space = &state.space;
    let selected = space.selected_ids();
    let is_selected = selected.iter().any(|s| s == id);
    let many = selected.len() > 1 && is_selected;
    let targets: Vec<String> = if many { selected } else { vec![id.to_string()] };
    if space.trashed {
        trash_menu(state, &targets, many)
    } else {
        library_menu(state, id, &targets, many)
    }
}

fn library_menu(state: &AppState, id: &str, targets: &[String], many: bool) -> Vec<Entry> {
    let space = &state.space;
    let Some(file) = space.file(id) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    if many {
        entries.push(Entry::header(
            format(t(s::MySpace_SelectionCount), &[Arg::from(targets.len())]),
            Some(icons::CHECK_CHECK),
        ));
    } else {
        entries.push(Entry::item(
            t(s::MySpace_Details),
            icons::INFO,
            Command::ShowDetails(id.to_string()),
        ));
    }
    entries.push(Entry::Separator);
    let copyable = targets
        .iter()
        .filter(|t| space.file(t).is_some_and(|f| f.has_link()))
        .count();
    let copy_label = if many {
        format(t(s::MySpace_CopyLinkMany), &[Arg::from(copyable)])
    } else {
        t(s::MySpace_CopyLink).to_string()
    };
    entries.push(Entry::item_if(
        copy_label,
        icons::LINK,
        Command::CopyLinks(targets.to_vec()),
        copyable > 0,
    ));
    entries.push(Entry::submenu(
        t(s::MySpace_CopyAs),
        icons::COPY,
        copyable > 0,
        copy_as(targets),
    ));
    entries.push(Entry::Separator);
    if !many {
        entries.push(Entry::item_if(
            t(s::MySpace_OpenInBrowser),
            icons::EXTERNAL_LINK,
            Command::OpenInBrowser(id.to_string()),
            file.can_open(),
        ));
        entries.push(Entry::item_if(
            t(s::MySpace_Download),
            icons::DOWNLOAD,
            Command::Download(id.to_string()),
            file.has_media_base(),
        ));
        let formats = convert::options_for(
            file.row.kind.as_deref(),
            file.row.mime_type.as_deref(),
            file.row.ext.as_deref(),
        );
        let enabled = !formats.is_empty() && file.has_media_base();
        entries.push(Entry::submenu(
            t(s::MySpace_DownloadAs),
            icons::FILE_DOWN,
            enabled,
            download_as(id, &formats),
        ));
        entries.push(Entry::Separator);
    } else {
        // Not upstream: a selection could not be downloaded at all.
        entries.push(Entry::item(
            format(t(port::MySpaceDownloadZipMany), &[Arg::from(targets.len())]),
            icons::DOWNLOAD,
            Command::DownloadZip(ZipOf::Files(targets.to_vec())),
        ));
        entries.push(Entry::Separator);
    }
    let move_label = if many {
        format(t(s::MySpace_MoveManyToFolder), &[Arg::from(targets.len())])
    } else {
        t(s::MySpace_MoveToFolder).to_string()
    };
    entries.push(Entry::submenu(
        move_label,
        icons::FOLDER_INPUT,
        true,
        move_to(state, targets),
    ));
    if many {
        entries.push(Entry::item(
            format(t(s::MySpace_MakePublicMany), &[Arg::from(targets.len())]),
            icons::GLOBE,
            Command::SetPublished(targets.to_vec(), true),
        ));
        entries.push(Entry::item(
            format(t(s::MySpace_MakePrivateMany), &[Arg::from(targets.len())]),
            icons::GLOBE_LOCK,
            Command::SetPublished(targets.to_vec(), false),
        ));
    } else {
        // Not upstream.
        entries.push(Entry::item(
            t(port::RenameFile),
            icons::PENCIL,
            Command::RenameFile(id.to_string()),
        ));
        let (label, icon) = if file.published {
            (t(s::MySpace_MakePrivate), icons::GLOBE_LOCK)
        } else {
            (t(s::MySpace_MakePublic), icons::GLOBE)
        };
        entries.push(Entry::item(
            label,
            icon,
            Command::SetPublished(targets.to_vec(), !file.published),
        ));
        entries.push(Entry::item(
            t(s::MySpace_CustomUrl),
            icons::SQUARE_PEN,
            Command::CustomUrl(id.to_string()),
        ));
        entries.push(Entry::item(
            t(s::MySpace_LinkSettingsMenu),
            icons::SETTINGS_2,
            Command::LinkSettings(id.to_string()),
        ));
    }
    entries.push(Entry::Separator);
    let deletable = targets
        .iter()
        .filter(|t| space.file(t).is_some_and(|f| f.can_trash()))
        .count();
    let delete_label = if many {
        format(t(s::MySpace_DeleteMany), &[Arg::from(deletable)])
    } else {
        t(s::MySpace_Delete).to_string()
    };
    entries.push(Entry::item_if(
        delete_label,
        icons::TRASH_2,
        Command::Trash(targets.to_vec()),
        deletable > 0,
    ));
    entries
}

fn trash_menu(state: &AppState, targets: &[String], many: bool) -> Vec<Entry> {
    let _ = state;
    let mut entries = Vec::new();
    if many {
        entries.push(Entry::header(
            format(t(s::MySpace_SelectionCount), &[Arg::from(targets.len())]),
            Some(icons::CHECK_CHECK),
        ));
    } else {
        entries.push(Entry::item(
            t(s::MySpace_Details),
            icons::INFO,
            Command::ShowDetails(targets[0].clone()),
        ));
    }
    entries.push(Entry::Separator);
    let restore = if many {
        format(t(s::MySpace_RestoreMany), &[Arg::from(targets.len())])
    } else {
        t(s::MySpace_Restore).to_string()
    };
    entries.push(Entry::item(
        restore,
        icons::UNDO_2,
        Command::Restore(targets.to_vec()),
    ));
    entries.push(Entry::Separator);
    let forever = if many {
        format(t(s::MySpace_DeleteForeverMany), &[Arg::from(targets.len())])
    } else {
        t(s::MySpace_DeleteForever).to_string()
    };
    entries.push(Entry::item(
        forever,
        icons::TRASH_2,
        Command::DeleteForever(targets.to_vec()),
    ));
    entries
}

fn copy_as(targets: &[String]) -> Vec<Entry> {
    LinkFormat::ALL
        .iter()
        .map(|format| {
            Entry::item(
                format.label(),
                icons::COPY,
                Command::CopyAs(targets.to_vec(), *format),
            )
        })
        .collect()
}

fn download_as(id: &str, formats: &[convert::DownloadOption]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut headed = false;
    for option in formats {
        if option.loses_motion && !headed {
            headed = true;
            entries.push(Entry::Separator);
            entries.push(Entry::header(t(s::MySpace_ConvertFrameSection), None));
        }
        entries.push(Entry::item(
            convert::option_header(option),
            icons::FILE_DOWN,
            Command::DownloadAs(id.to_string(), option.to.clone()),
        ));
    }
    entries
}

/// "Move to folder" of a folder: the top level, then every folder it can go into. Its own
/// are left out; one that lies too deep for it is there, but cannot be chosen.
fn move_folder(state: &AppState, id: &str) -> Vec<Entry> {
    let folders = &state.space.folders;
    let Some(moving) = FolderMove::of(folders, id) else {
        return Vec::new();
    };
    let entry = |label: String, icon: char, place: Option<&str>| {
        let answer = moving.to(place);
        Entry::Item {
            label,
            icon: Some(icon),
            enabled: answer != Err(NoMove::TooDeep),
            toggle: Toggle::Check(answer == Err(NoMove::Here)),
            command: Some(Command::MoveFolder(
                id.to_string(),
                place.map(str::to_string),
            )),
        }
    };
    let top = t(port::MySpaceTopLevel).to_string();
    let mut entries = vec![entry(top, icons::LAYERS, None), Entry::Separator];
    for folder in folders {
        let place = Some(folder.id.as_str());
        if moving.to(place) != Err(NoMove::Inside) {
            let label = format!("{}{}", " ".repeat(folder.depth * 3), folder.name);
            entries.push(entry(label, icons::FOLDER, place));
        }
    }
    if entries.len() == 2 {
        entries.pop();
    }
    entries
}

/// "Move to folder": unfiled, every folder indented by depth, then a new folder.
pub fn move_to(state: &AppState, targets: &[String]) -> Vec<Entry> {
    let space = &state.space;
    let folders: Vec<Option<String>> = targets
        .iter()
        .filter_map(|id| space.file(id))
        .map(|f| f.folder_id.clone())
        .collect();
    // Not upstream, which says of files from several folders that they are in none.
    let shared = folders
        .first()
        .filter(|first| folders.iter().all(|f| f == *first));
    let mut entries = vec![
        Entry::check(
            t(s::MySpace_Unfiled),
            icons::INBOX,
            shared == Some(&None),
            Command::MoveTo(targets.to_vec(), None),
        ),
        Entry::Separator,
    ];
    for folder in space.panel_folders() {
        if !folder.is_real_folder() {
            continue;
        }
        let label = format!("{}{}", " ".repeat(folder.depth * 3), folder.name);
        entries.push(Entry::check(
            label,
            icons::FOLDER,
            shared.is_some_and(|f| f.as_deref() == Some(folder.id.as_str())),
            Command::MoveTo(targets.to_vec(), Some(folder.id.clone())),
        ));
    }
    entries.push(Entry::Separator);
    entries.push(Entry::item(
        t(s::MySpace_NewFolder),
        icons::FOLDER_PLUS,
        Command::MoveToNewFolder(targets.to_vec()),
    ));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::myspace::actions::tests::{listing, offline_state};

    /// Files of several folders: the menu said that all of them were in none.
    #[test]
    fn files_of_several_folders_share_none() {
        let mut state = offline_state();
        listing(&mut state, 1, 30, 3, &["a", "b", "c"]);
        state.space.folders = vec![CloudFolder::new(&modlight_api::Folder {
            id: Some("one".into()),
            name: Some("One".into()),
            ..Default::default()
        })];
        state.space.files[0].file.folder_id = Some("one".into());
        let ticked = |ids: &[&str]| -> Vec<String> {
            let ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
            let entries = move_to(&state, &ids).into_iter();
            let ticked = entries.filter_map(|entry| match entry {
                Entry::Item {
                    label,
                    toggle: Toggle::Check(true),
                    ..
                } => Some(label),
                _ => None,
            });
            ticked.collect()
        };
        assert_eq!(ticked(&["a"]), ["One"]);
        assert_eq!(ticked(&["b", "c"]), [t(s::MySpace_Unfiled)]);
        assert_eq!(ticked(&["a", "b"]), Vec::<String>::new());
    }
}

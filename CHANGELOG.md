# Changelog

The versions of the app, newest first. The server and its panel have no numbers of their
own: what a version says about them is what they do when they are built from its commit.
The first version listed is the one after `dd8398d9` (2026-12-01), the last build that was
published as 0.7.7. Details and measurements: [`docs/audit/hunt-2026-12-22`](docs/audit/hunt-2026-12-22/README.md).

## 0.7.8 (2026-12-23)

### App

- **New:** undo for moves, sizes, colours and texts in the image editor; trimming in the video
  converter; "Last region" works after a restart; files selected in My space, or a folder, come
  down as one ZIP (needs a server of this version); pictures without their metadata for custom
  uploaders.
- **Recording:** true colours, the right length, sound in time with the picture, Stop with a
  microphone, a recording that survives a crash or a full disk, 5K displays with hardware
  H.264. VP8, VP9 and Xvid record. A GIF takes 0.2 GB of memory instead of 1.9 GB, and half the
  time.
- **Uploads:** what is under way when the app quits goes on at the next start; a finished
  upload is not sent again; captures of the same second do not overwrite each other; watched
  folders wait for large files.
- **With the main window hidden or covered (macOS):** hotkeys, notices and uploads go on.
  Quitting asks about, or waits for, whatever is not saved.
- **Video converter:** 107 of 110 tried combinations of a file and an encoder work (91 did); a
  hanging ffmpeg can be stopped.
- **Scrolling capture:** pages longer than 65,535 pixels were saved empty.
- **Faster:** the region overlay opens in 78 ms instead of 265 ms from a hidden window; PNG
  files, effects and blurs use every core; no window waits for a picture or a file any more.

### Server and panel

- **Security:** a profile picture cannot name another file in storage any more; sign-in
  attempts sent side by side are all counted, and codes of a second factor are limited per
  account; the code of a renamed or deleted release cannot be taken over; conversions of a file
  go when it is encrypted, deleted or hidden. A running server is open to these until it is
  updated.
- **Uploads:** a new upload cannot overwrite the bytes of an older one; an upload whose bytes
  had all arrived is not lost with a restart; files of the panel and the app are found by the
  search for duplicates; end-to-end encrypted uploads keep their keys when the page is left.
- **New in the panel:** a selection, a folder or the whole library as one ZIP; undo for "Moved
  to trash"; several files restored at once; a choice of folder on the upload page; a screenshot
  can be pasted on any page; pictures in the trash.
- **Fixed in the panel:** tile checkboxes, menus of a selection that acted on one file, actions
  that emptied the selection or moved the open details.

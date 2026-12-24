# Port status, per upstream screen and feature

Legend: **done** = ported 1:1 and covered by tests or snapshots; **partial** = there,
with the gaps named; **phase N** = not started, belongs to that phase of `PORT.md`.
Substitutions for Windows-only mechanisms are in `MACOS.md`. The same screens build for
Windows; what that build uses, and what it has not yet been checked with in a real
session, is in `WINDOWS.md`.

Snapshots of every screen below that is drawn live in
`crates/modlight-app/tests/snapshots/<screen>/{dark,light}-{en,pl}.png`
(`cargo test -p modlight-app --test snapshots`; `UPDATE_SNAPSHOTS=1` to refresh), the main
window's in the Graphite skin too: `graphite-dark-pl.png` and `graphite-light-en.png`, and
the pages of its side panel, `side-settings` and `side-information`.

## Main window (`Presentation/MainWindow`)

| Upstream | State | Notes |
|---|---|---|
| Shell: title band, tab strip, storage chip, account button and menu, settings menu | done | |
| Tray icon and menu (`TrayIconService`) | partial | Account, Capture, Upload, Tools, after-capture and after-upload tasks, the hotkey switch, Settings, screenshots folder, recent items, Show Modlight, Exit, built from the same entries as the window's menus; every Tools entry opens its tool (phase 5). Not yet checked in a real window. |
| Toasts in the window corner (`UploadToastViewModel`) | done | |
| My space tab | done | See below. |
| Upload tab (`UploadView`) | done | Transfers with progress, speed and time left; the offline queue with countdowns, Send now and Cancel; history from `History.db` and this session's tasks, with copy, open and Try again. Snapshots `tab-upload`, `tab-upload-busy`. |
| Download tab (`DownloadView`, yt-dlp) | done | Queue with pause/resume/cancel/retry/remove, format and destination strip, folder, ffmpeg and yt-dlp notices, error wording, update-and-retry, upload through the task flow. Not run against a real yt-dlp in a window yet. Snapshots `tab-download`, `tab-download-busy`, `tab-download-missing`, `download-youtube`. |
| YouTube sign-in (`YouTubeSignInForm`, `YouTubeCookies`) | partial | WKWebView window; never opened by automation; real-window check needed. |
| Capture tab (`IsCreateSelected`) | done | Tiles with their shortcuts, the capture menu, every capture kind (`capture_flow`). Snapshots `tab-create`, `tab-create-problem`, `capture-menu`. |
| Tools tab cards | done | Cards drawn from the same list as upstream; every card runs its tool (phase 5, see "ShareX tools" and "Image effects" below). |
| Server tab (`AdminView`, disk report) | done | Read when opened (fresh for 2 min) and on Refresh; 404 settled through `/api/me`. Snapshots `tab-server`, `tab-server-problem`, `tab-server-loading`. |
| Hotkey problem notice (`HotkeyProblemViewModel`) | done | On the Capture tab, with "Change shortcut". Snapshot `tab-create-problem`. |

## My space (`Presentation/MySpace`)

| Upstream | State | Notes |
|---|---|---|
| Header and breadcrumbs, library panel, folder shelf, file grid, thumbnails, motion previews, type plates | done | |
| Panels: signed out, loading, empty, error; error footer; pager bar | done | |
| Details drawer (every section and link format) | done | |
| Context menus, keyboard, drag cards onto folders | done | Keys mapped as in `MACOS.md`. |
| Not upstream: a folder can be moved into another one, by its menu or dragged; moving is undone in its notice | done | `move_folder`, `undo_move` in `myspace/actions.rs`, `myspace/drag.rs`; `PATCH /api/folders` with `parentId`, which every server knows. |
| Actions: move, publish, custom URL, link settings, trash, restore, delete for good, empty trash, new / rename / public / delete folder, download, download as (conversion check) | done | |
| Not upstream: one search for commands, settings, folders and tabs (Cmd+K), and for files of My space and of the history | done | `finder.rs`, `finder_files.rs`, `settings_index.rs`, `landmarks.rs`; single settings in the search of the settings window. Snapshots `finder`, `finder-found`, `finder-files`, `settings-search`. |
| Not upstream: rename a file | done | `PATCH /api/uploads` with `filename`; an older server is told apart. Snapshot `prompt-rename`. |
| Not upstream: a selection or a folder as one ZIP | done | From this port's server (`GET /api/uploads/zip`); an older one is told apart before the save panel opens. |
| Not upstream: downloads show how far they are, can be cancelled, and shown in their folder | done | `myspace/fetches.rs`, `Api::download_watched`. Snapshot `my-space-download`. |
| Not upstream: search, order, undo of "Move to trash", a Refresh that keeps the place | done | `myspace/search.rs`; the parameters `search` and `sort` of `GET /api/uploads`. Snapshots `my-space-search`, `my-space-search-nothing`. |
| Duplicates window | done | |
| Upload into a folder ("Upload here", folder tile button, Finder drop) | done | Through the task flow and the offline queue (`TargetedSettings`). winit reports no pointer position during an OS drag, so the app asks the system for it (`myspace/drag.rs`, `pointer_in_window`). |
| Not upstream: an account whose files are encrypted on the server (the server's `docs/ENCRYPTION.md`) | done | `GET /api/encryption` with every reload of the library; a `423 Locked` (never read as a refused token) or a locked state puts a banner over the files (file password, "Remember on this computer for 30 days", Unlock; wrong password and too many attempts said in it); after unlocking the pictures, the drawer's preview and the downloads the lock stopped load again; the account card and menu say the files are encrypted and offer "Lock files" / "Unlock files...". The grant is kept like the token (`MACOS.md`, "Behaviour that differs on purpose"). Snapshots `my-space-locked`, `my-space-locked-wrong`, `my-space-unlocked`; tests `modlight-api/tests/vault.rs`, `modlight-core/src/vault.rs`, `modlight-app/src/vault.rs`, `modlight-app/tests/vault_banner.rs`. Not yet tried against a real encrypted account in a window. |

## Sign-in and account

| Upstream | State | Notes |
|---|---|---|
| Sign-in window (browser loopback, manual token) | done | Loopback hardened as `MACOS.md` says. |
| `/api/me`, admin flag, account adoption | done | |
| Settings sync (`/api/client-settings`) and skin sync (`/api/theme`) | done | Document format shared with Windows installs. |

## Settings window (`Presentation/Settings`)

| Page | State |
|---|---|
| Navigation, search box, every page's header | done |
| Account: profile, links, storage | done |
| Appearance: theme and colours | done |
| Application: language and tray (with tray actions and the updates card), macOS integration, components, local folders, backup and cleanup, print, proxy, advanced | done. Settings that nothing reads are not shown (`MACOS.md`, "Settings that did nothing") |
| Sharing: copy formats (with their editor), from clipboard, upload limits, history | done |
| Not upstream: Sharing -> Limits and retries, the card "Metadata": the account's "Remove metadata from files on upload" switch, kept by the server (`GET`/`PUT /api/strip-metadata`, the server's `docs/SKELETON.md` 9.47) | done: read when the settings open, set at once, put back with the server's words when refused, greyed with the reason while signed out; both skins draw it (the page is the same function). Snapshot `settings-upload-limits`; tests `modlight-api/tests/strip_metadata.rs`, `modlight-app/tests/strip_switch.rs`. Not yet tried against a real server in a window. |
| Capture: region, screenshots (preconfigured region through the overlay), image format, effects, thumbnails, file names (previews) | done ("Image effects configuration..." opens the presets window, see "Image effects") |
| Screen recording page and FFmpeg options window (`FFmpegOptionsWindow`) | done; snapshots `settings-recorder`, `ffmpeg-options*` |
| Text from image | done (Vision's languages; see "ShareX tools") |
| Sounds and notifications (with the notification buttons editor) | done |
| Tools: editor, colour picker, external programs (with the action editor), watch folders (with their editor) | done |
| Keyboard shortcuts (`HotkeySettingsView`) and one hotkey's settings window (`SettingsWindow(TaskSettings)`) | done; snapshots `settings-hotkeys*`, `hotkey-task-*` |
| Advanced: application options, capture options | done |

## Windows reached from the task flow

| Upstream | State |
|---|---|
| Desktop notice (`NotificationWindow`): tip | done |
| Desktop notice after a task, with its image, buttons and click actions | done (snapshot `notification-upload`) |
| Before upload, after upload, large file warning, multi-upload confirmation, file exists, message box | done (snapshots) |
| Drag and drop upload, clipboard upload, paste (text with language), text upload, shorten URL, URL upload | done (snapshots) |
| After capture, auto capture, quick task menu and its editor | done (snapshots `after-capture*`, `auto-capture`, `quick-task-*`); no image editor selector, there is one editor (`MACOS.md`) |
| First run (`FirstTimeConfig`), about, debug log, components | done (snapshots `first-run`, `about`, `debug-log*`, `components`) |
| Region capture overlay, recording frame and toolbar, scrolling capture window | done in drawing and behaviour with the fake desktop; real-window checks listed in `docs/handoff/app-3.md` (snapshots `region-capture*`, `recording-toolbar*`, `scrolling-capture`) |
| The recording's own icon in the menu bar or notification area (`ScreenRecordWindow._trayIcon`) | done (`recording_tray.rs`); what it shows and does is tested without an icon | Not looked at in a real menu bar yet: the time beside it, Control and a click. |
| History and image history windows (`ShareX.HistoryLib` views) | done (phase 5; see "ShareX tools") |
| Image editor | done in drawing and behaviour headlessly; see "Image editor" below |
| ShareX tools | done (phase 5; see "ShareX tools") |
| Image effects window, after-capture "Add image effects" | done (phase 5; see "Image effects") |

## ShareX tools (phase 5: crate `modlight-tools`, windows in `modlight-app/src/tools/`)

Each tool runs from its hotkey, the tray's Tools menu and the Tools tab (`tools::jobs::run`),
and from the after-capture tasks and the history windows where upstream reaches it. Real-window
checks and the permissions they need are in `docs/handoff/app-5-tools.md`.

| Upstream | State | Notes |
|---|---|---|
| Colour picker (`ColorPickerWindow`, `ColorPickerViewModel`) | done | Recent colours, standard palette, formats, copy; also the settings' and editor's colour dialogs' "pick from screen". Snapshots `color-picker*`. |
| Screen colour picker (`ScreenColorPickerWindow`) | done | Frozen desktop (ScreenCaptureKit), magnifier, info text, copy formats; the editor's "Pick colour from screen". Snapshot `screen-color-picker`. |
| Pin to screen (`PinToScreenWindow`, startup, options, close all) | done | From the screen, clipboard, file, a task, the editor and the notices; zoom, opacity, move, toolbar, minimise. Snapshots `pin-*`, `pinned-image`. |
| Image viewer (`ImageViewerWindow`) | done | Full-screen, folder navigation, the history's neighbours. Snapshot `image-viewer`. |
| Input box, output box, error window | done | The output box shows a failed recording's ffmpeg output; the error window catches panics off the UI thread. Snapshots `input-box`, `output-box`, `error-window`. |
| Print (`PrintWindow`, `PrintHelper`) | done | `NSPrintOperation`; preview as a PDF in Preview. Snapshots `print`, `print-settings`. |
| Image combiner | done | Snapshots `image-combiner*`. |
| Video converter | done | ffmpeg from Components; tested with Homebrew's ffmpeg (`tests/tools_video.rs`). Snapshots `video-converter*`. Not upstream: a part of the video chosen in a window of its own (`tools/trim.rs`, snapshot `video-trim`); every encoder with GIFs, odd sides, stereo and 5.1 sound, 5K and names with dots, on Homebrew's ffmpeg and the one from Components (`MODLIGHT_TEST_FFMPEG` names another; WebP only where ffmpeg has `libwebp`). |
| Metadata viewer, strip metadata | done | ExifTool (Perl) from Components; tested with a stand-in script. Snapshots `metadata*`. |
| Directory indexer (HTML, text, XML, JSON) and the clipboard upload's folder indexing | done | Output tests per format. |
| QR code (generate, decode a picture, scan the screen or a region) | done | rxing (ZXing); round-trip tests. Snapshots `qr-code*`. |
| OCR (`OCRWindow`, silent mode, the after-capture task) | done | Apple Vision. Snapshots `ocr*`. |
| Analyze image (`AnalyzeImageWindow`, options) | done | OpenAI (Responses and legacy Chat Completions), Gemini, OpenRouter; requests tested against a stub on 127.0.0.1. Not in the menus, as upstream. Snapshots `analyze-image*`. |
| Background remover | done | ONNX Runtime with Core ML or the CPU (`modlight_core::background_removal`, also behind `remove_background`); tested with a hand-written ONNX model. Snapshots `background-remover*`. |
| Active window borderless | done (closest macOS behaviour) | Fills the screen through Accessibility; see `MACOS.md`. |
| Active window top-most | not possible | macOS gives no public way; the hotkey says so (`MACOS.md`). |
| History, image history | done | On `History.db`. Not upstream: pictures are found by the text on them (`MACOS.md`). Snapshots `history*`, `image-history*`. |
| Toggle tray menu (`HotkeyType.ToggleTrayMenu`) | done | The app's menu opens at the pointer; not seen on a real screen yet. |

## Image effects (phase 5: crate `modlight-effects`, window in `modlight-app/src/tools/image_effects.rs`)

Pixel code is in `modlight-effects` (no GUI); what differs from Windows is in `MACOS.md`
("Image effects"). Handoff: `docs/handoff/app-5-effects.md`.

| Upstream | State | Notes |
|---|---|---|
| Editor effects (`ShareX.ImageEditor/Core/ImageEffects`): Adjustments 32, Manipulations 33, Filters 149, Drawings 16 | done | Ids, names, categories, icons, parameters, ranges and defaults as upstream; pixels against SkiaSharp goldens (677 cases, `tests/golden.rs`, every effect required). The rows of a picture are shared out to every core (`helpers::rows`, `change_rows`), with the same pixels as on one. Remove background is upstream's classic algorithm (the model is the Background remover's). |
| Classic effects (`ShareX.ImageEffectsLib`, 51 classes) and `ImageEffectPreset` | done | Presets read and written in upstream's Newtonsoft JSON (`$type`, TypeConverter strings), stored in `ImageSettings.ImageEffectPresets`. No goldens (GDI+ is Windows-only); unit tests and the contact sheet. |
| `ImageEffectPackager` (`.sxie`) | done | Export of `Config.json` and the assets folder's pictures; import refuses entries that leave the folder, links and non-pictures, 100 MB ceiling. |
| `ImageEffectsWindow` (presets, tool and editor modes), options panel, gradient flyout, packager and confirmation windows | done | Snapshots `image-effects*`. |
| Image effects hotkey, Tools menu and Tools tab card (`OpenImageEffects`) | done | |
| Task settings "Image effects configuration..." (`OpenImageEffectsSingleton`) | done | One presets window at a time. |
| After capture "Add image effects" (`ApplyImageEffects`): the window first when asked, random or selected preset | done | `TaskQuestion::ImageEffects`; no picture ends the task as upstream. |
| Tray: "Add image effects" presets submenu (`BuildImageEffectPresetMenu`) | done | See `MACOS.md`. |
| `.sxie` import (`ImportImageEffect`) | done | By a double click in Finder, on the Dock icon or by dropping on the window (`MACOS.md`). |

## Image editor (`ShareX.ImageEditor`, crate `modlight-editor`)

The map of the crate and the effect registry contract are in `EDITOR.md`. Snapshots:
`crates/modlight-editor/tests/snapshots/<scene>/` (30 scenes) and the app's
`image-editor*` screens.

| Upstream | State | Notes |
|---|---|---|
| `EditorCore`, history (mementos, canvas mementos, crop/cut-out, flatten, z-order), clipboard, image insert, new image | done | Unit tests in the crate; ids of pasted and duplicated annotations are new (upstream kept the copied id). |
| Annotations: rectangle, ellipse, line, arrow (5 styles, curves), freehand, text (outlined), speech balloon, step (5 types, tail), image, emoji, cursor, smart eraser, blur, pixelate, highlight, magnify, spotlight, crop, cut-out | done | Rendered with tiny-skia (`examples/gallery.rs` draws each); handles, snapping, Shift and Cmd modifiers, rotation, tails, curve points. |
| Editor window (`EditorWindow`, `EditorView`, built-in toolbars) | done | Canvas with zoom levels, Cmd+wheel, pinch, middle-button pan, scroll; overlay chrome; text boxes; context menu; toast; options persisted in `ToolsSettings.ImageEditorOptions`. Real-window checks in `docs/handoff/app-4.md`. |
| Annotation toolbar, tool options row and every picker (colour with `ColorView`, width, border style, corner radius, font family, alignment, arrow style, cursor type, font size, bold, italic, step type, start number, strength, spotlight blur, ellipse, tail, shadow with its options) | done | `ColorView` is an approximation (see `MACOS.md`). |
| Background panel (margin, padding, smart padding, corner, shadow, ratio, gradient presets, colour, image, wallpaper) | done | Wallpaper through `NSWorkspace`. |
| Effect browser, schema-driven dialog, preview | done | All 230 effects of `modlight-effects`, registered at start (`EDITOR.md`). Snapshots `image-editor-effects`, `image-editor-effect-dialog`. |
| Dialogs: start screen, new image, insert image, emoji picker, exit confirmation, toolbar customisation | done | |
| "Cover private data", also in every capture (not upstream) | done | Read by Vision on a Mac; on Windows by `Windows.Media.Ocr`, compiled and linted, not run there. `MACOS.md`, "Behaviour that differs on purpose". |
| Integration: Image editor hotkey, after-capture "Annotate image" (task mode), "Beautify image" (Background panel open), the notice's "Annotate image", save, copy, upload, open, URL, clipboard, print, pin to screen, the screen colour picker | done | Print, pin and the screen colour picker are phase 5's tools. |
| Region capture's annotation tools (`EditorView` as the overlay's workspace) | done | The editor under the overlay (one canvas per display), the tool strip beside the region tool with the options row, keys to the editor first; the annotations go with the captured picture. Snapshot `region-capture-annotate`; `modlight-app/tests/capture_tools.rs` uses the tools as a person does. |

## Engine

| Upstream | State |
|---|---|
| Name patterns (`NameParser`), after-upload formats (`UploadInfoParser`), `FileHelpers` / `URLHelpers` pieces | done |
| Live upload (`Modlight.Upload`: one streamed multipart `POST /upload`) and its refusal sentences | done; files over 50 MiB go over tus in 50 MiB chunks (Cloudflare's 100 MB request limit, see MACOS.md) |
| Duplicate check before uploading (`POST /api/uploads/check`) | done, though upstream's desktop app has none (only its web panel asks): `modlight-core/src/tasks/copies.rs`, `dialogs/already_there.rs`, see MACOS.md |
| Uploading a folder with its folders | done, not upstream: `modlight-core/src/upload/folders.rs`, `modlight-app/src/sent_folder.rs`, see MACOS.md; the panel asks the same (`server/docs/SKELETON.md`, section 9, item 59) |
| API client: every endpoint the desktop app uses, refusal handling, timeouts | done |
| Task flow (`TaskManager`, `WorkerTask`, `UploadManager`, `UploadInfoManager`) | done for uploads (file, folder, clipboard, text, paste, URL download, shorten, share); capture jobs phase 3. Tested against the reference server (`modlight-core/tests/task_flow.rs`). |
| Offline queue (`ModlightUploadQueue`, `ModlightQueueStore`, `Queue.json`) and resumable uploads (tus) | done; resume after a cut and after a restart tested against the reference server; `PATCH`es of at most 50 MiB, each confirmed chunk saved at once |
| History store (`History.db`) | done (same table and value shapes as the Windows app) |
| Watch folders | done (FSEvents; see `MACOS.md`) |
| Captures (fullscreen, monitor, window, region, last/custom region and window, auto, scrolling), recording (video and GIF through ffmpeg, two-pass, pause), hotkeys, components with pinned SHA-256, yt-dlp | done; captures tested from the fake desktop through upload to the reference server and back (`modlight-app/tests/capture_upload.rs`), recording against Homebrew's ffmpeg (`modlight-core/tests/recording.rs`) |
| Not upstream: recordings that survive a crash, a full disk or a microphone that goes away | done, with the real ffmpeg behind a stand-in for the microphone (`modlight-core/tests/recording.rs`); see "A recording survives a crash" in `MACOS.md`. Not run yet with a real microphone, nor on Windows |
| Not upstream: pictures sent to custom uploaders without their metadata | done (`modlight-core/src/strip`, `modlight-core/tests/custom_uploader_flow.rs`); snapshots `settings-custom-uploaders*` |

## Packaging

| Upstream | State |
|---|---|
| Installer | done as `scripts/build-app.sh` (`MACOS.md`) and `build-app.ps1` (`WINDOWS.md`), each making the zip the server's Downloads takes and publishing it when configured |
| Update check and install (`ModlightUpdateChecker`, `DownloaderWindow`) | done against the Downloads of the signed-in server: on start, every 30 minutes and "Check now"; the download verified by size and SHA-256; put in place by a helper after the app quits (on a Mac only a build signed by the same developer). Snapshots `update-available`, `update-download`, `about`. Not yet run with a real signed build on a Mac, nor on Windows (`MACOS.md`, `WINDOWS.md`, "Updates and publishing") |
| Settings backup (`SettingManager.Export/Import/ResetSettings`) | done (`modlight_core::backup`) |

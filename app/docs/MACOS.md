# Windows to macOS: what the port substitutes, and why

Upstream (`upstream/Modlight-App`) is a Windows program. Where Windows has a mechanism
macOS lacks, the port uses the closest macOS mechanism and records the swap here.
Everything not listed behaves as upstream does. The per-screen state is in
`STATUS.md`; the working rules in `PORT.md`.

## Platform services

| Windows (upstream) | macOS (this port) | Notes |
|---|---|---|
| Token encrypted with DPAPI inside `UploadersConfig.json` | Login Keychain, generic password, service `Modlight`, written and read through `/usr/bin/security` | An item created by the app binary itself would be tied to that build and every rebuild would prompt; `security` is a stable owner. QA runs (`--qa-profile`) keep the token in a plain file in the profile instead and never touch the Keychain. The item holds the token together with the origin it was issued for: with the host in one place and the token in another, a host changed in `UploadersConfig.json` (an edited file, somebody else's backup) would otherwise receive the token. A host that is not that origin reads as signed out until the person signs in there; a token saved without its origin (an earlier build) asks for one new sign-in. The file still says whether the account is signed in (`SignedInAt`, cleared by a sign-out), so a sign-out sticks even when the Keychain would not delete the item. |
| Personal folder `Documents\Modlight` (`Program.PersonalFolder`) | `~/Library/Application Support/Modlight` | Same file names inside: `ApplicationConfig.json`, `Queue.json`, `Queue/`, `History.db`. |
| Notification area icon and its menu (`TrayIconService`) | Menu bar extra (`tray-icon` + `muda`) | Normal mode only; never in QA mode. Exit closes the main window like Quit; should no frame come to receive the close, the process ends three seconds later. "Show tray icon" takes it away and brings it back at once. |
| The app at work with its window hidden, covered or minimised (WinForms' message loop runs whatever the windows look like) | A second window that is never shown (`app.rs keep_running_unseen`); an activity (`NSProcessInfo`) while something is under way | All the app does is done in the main window's frame, and eframe 0.36 draws none of a window the system reports as not visible. On a Mac that is a hidden window and one wholly behind others, so nothing worked from the menu bar: no hotkey, no notice, no upload's next step, and a capture that hides the window first was never taken. eframe does draw them while a child window may be seen, and it takes a window the system has said nothing about for one. With no window in sight frames come at most 20 times a second (`rest_unseen`). The main loop is the app's own around eframe's (`main_loop.rs`): eframe puts a frame of an unseen window off by 100 ms and draws it where no window can be opened, so the first notice or overlay asked for from the menu bar ended the app; and what a hotkey, the tray or a finished upload asks for is drawn at once (a hotkey's overlay is up in 78 ms where it took 265). The activity keeps App Nap off while the app uploads, downloads, auto captures or records; while it records the Mac and its display do not go to sleep either. |
| Window chrome: custom title bar with caption buttons | Native traffic lights over a full-size content view | The logo and title start at x = 78 to clear the lights; the band drags and double-click zooms the window. |
| Main window bounds (`SaveWindowBounds`, `RestoreWindowBounds`: maximised as a state, the rest clamped to a screen's working area) | The same rules; zoom stands for maximised, full screen for Avalonia's full screen | egui reads a Mac window's zoom state only when the window opens: a zoom from the title band is remembered as maximised, one made with Option and the green button as a size. Bounds are written to disk a second after they stop changing (the menu bar's Exit leaves without `on_exit`). |
| `Ctrl` shortcuts | `Cmd` | `Cmd` stands for `Ctrl` everywhere. Up a folder: Backspace, Alt+Left or Cmd+Up. Trash: Delete (Fn+Backspace) or Cmd+Backspace. Delete for good: Shift with those, Cmd+Option+Backspace, or the same keys in the trash view. |
| Explorer drag and drop onto the window | Finder drag and drop (winit's dropped files) | Same overlay, same targets (the open folder, a folder tile). |
| `Process.Start(url)`, `BrowserPath` | `/usr/bin/open` with http and https links only; `open -a <name or path>` when "Browser path" names an app, or that program itself when it is a plain one | Anything else is refused rather than handed to the system. A browser that is not there is no reason not to open the link: the default one does (not upstream). |
| Region format (`CurrentCulture`) | `AppleLocale` region (`NSUserDefaults`) | en-US and pl-PL are modelled exactly as .NET formats them; other regions format like en-US. Interface language from `AppleLanguages`, where one chosen for this app alone comes first. |
| "Reduce motion" (`SystemParameters`) | `NSWorkspace.accessibilityDisplayShouldReduceMotion` | Read once at start. |
| Desktop notice placement (`NotificationWindow`, screen working area) | The visible frame of the main screen (menu bar and Dock excluded) | |
| Explorer "Show in folder" | `open -R` (reveal in Finder) | Opening a file or folder is `open -- <path>`. |
| `NetworkChange` events + `NetworkInterface.GetIsNetworkAvailable` | `getifaddrs`: an interface other than loopback that is up, running and has an address that is not link-local IPv6, read before every pass of the queue (at least every 15 s) | Nothing is sent to find out. A Mac on no network keeps tunnels (`utun`) and AirDrop's `awdl0`/`llw0` up with only `fe80::` addresses (Windows leaves tunnels out too). There is no change event: the queue's 15 s poll and its wake-ups stand in for `NetworkAvailabilityChanged`. |
| `FileSystemWatcher` (watch folders) | FSEvents through the `notify` crate | Same filter rules, 1 s duplicate timer and "wait until the size stops changing" timing. FSEvents repeats flags and does not pair renames, so files are tracked by device, inode and birth time; a rename inside one folder is ignored, unless the file came under the old name and was not reported (what an app saves as "a.png.sb-1a2b" and then calls "a.png", a browser's download: upstream never uploads them), and so is a document that its program saves by putting another file in its place (that one has the birth time of the one before), a move between folders or from outside is reported (as Windows' Deleted + Created). Folders and symlinks are never reported. On SMB volumes only this Mac's own changes are seen. A watched folder's "move to the screenshots folder" takes a unique name when the name exists instead of asking (nobody is at the window). See "Watched folders" below for what differs on both systems. |
| Clipboard (`ClipboardHelpers`) | NSPasteboard through `arboard` | Text, images and Finder file lists. Reading asks for the file list first: Finder also puts the file's icon and name on the pasteboard, which upstream's image-then-text order would upload instead of the file. A picture is read as its PNG or TIFF bytes (PNG first, as the pasteboard holds it) and decoded under the app's limits, not by arboard. QA and headless runs never read the real clipboard (macOS may ask for paste permission). |
| Taskbar progress (`TaskbarManager`, `TaskbarProgressEnabled`) | A bar over the Dock icon (`modlight-macos/src/dock.rs`, `NSDockTile`), with the average of the uploads under way, as the task bar button shows it on Windows | The switch is called "Show progress on the Dock icon". The icon is drawn again only when the percentage changes. |
| Inno Setup installer | `scripts/build-app.sh`: release build, `Modlight.app` with `Info.plist`, `.icns` cut from `ShareX/Modlight_Icon.ico`, signed with the Keychain's Apple Development certificate when there is one (the same signature every build, so macOS keeps the app's permissions), ad hoc otherwise (`MODLIGHT_SIGN_IDENTITY` chooses); then `Modlight-<version>-<build>-macos-<arch>.zip`, published to the server's Downloads when configured (see "Updates and publishing") | Bundle id `org.modlight.Modlight` (to confirm with the owner). The script never starts the app. A DMG and components downloaded from the Components window come with phase 3. |
| Start with Windows (`StartupManager`) | Login item through `SMAppService.mainApp` | Only a copy inside an app bundle can register; the check box says why it cannot change (turned off in System Settings, waiting for approval, not an app bundle) and offers System Settings' Login Items. |
| Explorer context menu "Upload with Modlight" and "Send to" | Finder Services: `NSServices` in `Info.plist` (`uploadFiles`, any file or folder; `editPictures`, "Edit with Modlight" for pictures), provider installed at start | macOS lists the service by itself; it cannot be switched on or off from the app, so the integration page and the first-run window explain where they are and open the Services shortcuts. Files arrive through `uploadFiles:userData:error:` and go through the task flow. The Polish name is upstream's "Prześlij za pomocą Modlight" (`ServicesMenu.strings`). |
| Files on the command line (uploaded), `-ImageEditor <file>`, the file associations of `.sxie` and `.sxcu` | "Open With" and the Dock icon: `CFBundleDocumentTypes` in `Info.plist`, `application:openURLs:` added to winit's delegate (`modlight_macos::open`) before the app starts, so a file it is started with is there in the first frame | `crates/modlight-app/src/opened.rs`: a picture opens in the image editor (more than five at once are asked about), a `.sxie` in the presets, a `.sxcu` on the custom uploaders page, anything else is uploaded. "Open With" offers Modlight for pictures only; any file can be dropped on the Dock icon. |
| Print Screen and global hotkeys (`RegisterHotKey`) | `global-hotkey` (Carbon `RegisterEventHotKey`, no permission) | Mapping: `Control` = Cmd, `Alt` = Option, `Win` = Control, `Shift` = Shift. Print Screen, Scroll Lock and Pause are F13, F14 and F15 (their place on Apple keyboards) and are labelled so; typing F13 stores Print Screen, so a binding means the same key on Windows. Defaults avoid the system's Cmd+Shift+3/4/5/6: region Cmd+Shift+2, full screen Cmd+Shift+1, active window Cmd+Shift+7, recording Cmd+Shift+8, GIF Cmd+Shift+9. Registered in the real app only. |
| Typing a hotkey on the shortcuts page (`IgnoreHotkeys` while capturing) | Every hotkey is unregistered while one is typed, and registered again after | A combination the system already delivers to this app as a hotkey would never arrive as a key press. The AppKit key monitor reports the keys egui makes something else of: Cmd+C, Cmd+X and Cmd+V with another modifier (copy, cut and paste, so Cmd+Shift+C could not be bound) and the number pad (its 5 was bound as the 5 above T). With Shift a key goes by its place on the keyboard, which is what a Mac registers (Cmd+Shift+1 was "!", no key at all). A row nothing was typed for keeps its key, and Escape removes it; upstream's loses it with a click on the button and another one elsewhere. |
| `DisableHotkeysOnFullscreen` | The active app's presentation options include full screen | |
| GDI / DXGI capture (`Screenshot`, `CaptureHelpers`) | ScreenCaptureKit (`SCScreenshotManager`) for pictures; `CGWindowListCopyWindowInfo` for windows; CoreGraphics for displays and the pointer | Coordinates are CoreGraphics global points (top left of the main display); a picture is taken at the highest scale of the displays it covers, in sRGB (see "Colours" below). Needs Screen Recording permission; without it a capture, a tool's area, the screen colour picker or a recording asks to open System Settings → Privacy & Security → Screen & System Audio Recording (once, however often it is tried) instead of taking a black picture or doing nothing. |
| Region capture forms (`RegionCaptureWindow`, `RegionCaptureLightForm`) | One borderless always-on-top viewport per display, raised above the menu bar and full-screen spaces (`NSWindow` level 1000, all spaces) | Same selection state machine (window and control detection, magnifier, crosshair, keyboard, multi-monitor, info text). Annotation tools from the image editor, drawn on the frozen desktop. |
| Scrolling capture (`ScrollingCaptureManager`, `InputHelpers.SendMouseWheel`) | Posted CoreGraphics scroll and key events | macOS delivers posted events only for apps trusted under Accessibility; the stitcher is upstream's. |
| Screen recorder input (`gdigrab`, `ddagrab`, dshow) | ScreenCaptureKit (`SCStream`, own app excluded) frames piped to ffmpeg's standard input (`-f rawvideo -pix_fmt nv12`, or `bgra` for a GIF, WebP, APNG, a first pass, custom commands and arguments with a `-pix_fmt` of their own), cameras and microphones through ffmpeg's avfoundation | NV12 is three eighths of the bytes and made by the GPU: ffmpeg took 3024 x 1964 pixels 205 times a second instead of 80. Frames carry the time they arrived (`-use_wallclock_as_timestamps`), so a Mac that cannot take every one makes a video as long as the recording was; they were counted, which made it shorter and let the sound run behind. After a gap of more than a minute (the Mac slept, or its clock was set) they are counted all the same, or ffmpeg fills the gap with a still picture (`-dts_error_threshold`). As many wait for the encoder as fit in 512 MB. Stop closes standard input (ffmpeg prints no "Press [q]" for a pipe, so the first frame written marks the recording as started); pause records segments joined with concat, as upstream. The screen source is stored as upstream's `gdigrab`, and `ddagrab`, `screen-capture-recorder` and the old "GDI grab" all mean the screen, so a document synced to Windows records the screen there too. A saved Windows hardware encoder records with VideoToolbox; its H.264 takes no side of more than 4096 pixels, so a whole 5K or 6K display is recorded with x264. |
| FFmpeg options window (`FFmpegOptionsWindow`) | Same window | Sources list the screen and avfoundation devices ("DirectShow" in the status line reads "AVFoundation", from `Mac.resx`); no "Get recorder devices" (a DirectShow filter). NVENC, AMF and Quick Sync are not offered; a synced value naming one encodes with VideoToolbox and keeps only its bitrate. The custom command template starts after the pipe input, which a custom command always gets: behind its microphone, or first where it counts its inputs (`-map`, `[0:v]`) or has a filter graph (`-filter_complex`), which takes them in their order. |
| `TaskHelpers.CheckFFmpeg` | Same: the components window offers FFmpeg and the recording goes on when it arrives | |
| WebView2 (YouTube sign-in) | WKWebView | See the components rows below. |
| `DebugHelper.Logger` and `Logs\Modlight-Log-yyyy-MM.txt` | The same line format in `Logs/Modlight-Log-yyyy-MM.txt` of the personal folder; the app's crates from Info, others from Warn | Upstream's main menu no longer reaches the Debug log window; the port links it from About. "Loaded assemblies" is not ported (there are none). |
| Installer's first-time configuration (`FirstTimeConfigWindow`) | Opens on the first launch of the app bundle (no settings file yet) | Its Windows options become the login item and the note on the Finder services. |
| Settings backup (`.sxb`: ApplicationConfig, UploadersConfig, HotkeysConfig, History) | ApplicationConfig.json, HotkeysConfig.json and History.db | There is no UploadersConfig.json on a Mac (the token stays in the Keychain). Import restores exactly `ApplicationConfig.json` and `HotkeysConfig.json`, by name; `History.db` is passed over as upstream does. Upstream took any `.json`/`.xml` entry: every other entry (`UploadersConfig.json`, `Queue.json`, any name with a folder, `..` or a dot first) is left out and named in a message after the import. |
| Personal folder setting (`PersonalPath.cfg` next to the exe) | Fixed at `~/Library/Application Support/Modlight` | The page shows it with Open; Browse stays off. |
| Advanced paths: `UseMachineSpecificUploadersConfig`, `CustomUploadersConfigPath`, `CustomHotkeysConfigPath` | Not offered (see "Settings that did nothing") | There is no `UploadersConfig.json` on a Mac (the token is in the Keychain). `HotkeysConfig.json` stays in the personal folder: a hotkeys file read from a path the settings name would bypass the checks a backup import makes on the hotkeys it restores (a backup could point it at a file that starts programs). `CustomScreenshotsPath2` is applied. |
| Windows OCR | Vision | See "ShareX tools". |
| Import of ShareX settings | Not applicable | There is no ShareX on macOS. |
| `CaptureHelpers.IsActiveWindowFullscreen` (`DisableNotificationsOnFullscreen`) | The active app's presentation options include full screen (`NSApplication.currentSystemPresentationOptions`) | Read on the main thread when a task finishes. |
| `FileHelpers.DeleteFile(path, sendToRecycleBin)` (the notice's "Delete file") | `NSFileManager.trashItemAtURL` (to the Trash) | After the same Yes/No question. |
| `Directory.GetFiles(folder, "*.*", AllDirectories)` for a folder upload | The same walk, without what the Finder and Explorer keep in a folder and do not show: `.DS_Store`, `._name`, `Thumbs.db`, `desktop.ini` | A Mac writes `.DS_Store` into nearly every folder it opens, and a `._photo.jpg` beside each `photo.jpg` on a disk that Windows reads, too. On both systems: nobody who sends a folder means these. |
| `Ctrl+V` on the main window (`KeyDown`) | `Cmd+V` through an AppKit local key monitor | egui only reports a paste when the clipboard holds text; the monitor sees the key whatever is on the pasteboard. A local monitor needs no permission. |
| `SystemSounds` / `SoundPlayer` (task sounds) | `NSSound` with upstream's WAV files | Normal mode only. |
| Drag-and-drop upload window (`DragDropUploadWindow`) | An undecorated, always-on-top viewport at the configured screen corner | Text dragged onto it is not accepted: winit delivers only files. |
| Proxy settings (`ProxySettings`, `HelpersOptions.CurrentProxy`) | Applied to every request the app makes, and handed to the programs it starts (yt-dlp, FFmpeg) as `http_proxy`/`https_proxy`/`no_proxy` | "Automatic" (the default, also for "Manual" without a host or port): the environment's proxy, else the one of the Mac's network settings; a PAC script is not run. "Manual": the host and port given, `socks5://` in front of the host for a SOCKS proxy. "None": straight to the server, not even the Mac's proxy (not upstream, whose `None` still took the system's). Never through a proxy: this computer, names without a dot, `.local`. `modlight-api/src/proxy.rs`, tests `modlight-api/tests/proxy.rs`. |

## ShareX tools (phase 5)

| Windows (upstream) | macOS (this port) | Notes |
|---|---|---|
| Windows OCR (`Windows.Media.Ocr`) | Apple Vision (`VNRecognizeTextRequest`, accurate level) | No permission of its own. Languages are Vision's BCP 47 tags, named in the app's language and sorted by name; a tag saved on Windows ("en", "pl") selects the Vision language with the same language subtag. In silent mode the picture is scaled up at most 4 times, as in the window. The text file beside a picture never replaces a file with another text (`notes.png` cost the person their `notes.txt` upstream): the next free name is taken. Upstream's help button (getsharex.com) is not drawn. |
| Screen colour picker on a GDI copy of the desktop | A frozen desktop from ScreenCaptureKit, one texture per display | Screen Recording permission (as captures). `Ctrl` keys are `Cmd`. |
| Pinned pictures (layered top-most forms) | Transparent, undecorated, always-on-top viewports | Opacity with Cmd+wheel (Ctrl+wheel upstream). |
| ZXing.Net | rxing 0.9.3 (a Rust port of ZXing) | Same formats and hints; SVG output written like ZXing.Net's. |
| Video converter: `ffmpeg.exe` with NVENC, AMF, Quick Sync | ffmpeg from Components (or the recorder's own ffmpeg path, which a backup import resets) | The Windows hardware encoders are not offered; a saved one encodes with VideoToolbox (`h264_videotoolbox`, `hevc_videotoolbox`). Arguments are passed as a vector, never through a shell. |
| Metadata: `exiftool.exe` | ExifTool's Perl distribution from Components, run with `/usr/bin/perl` | Upstream's arguments (`-G -t -m -q`; strip `-all= -overwrite_original -q`). |
| Analyze image keys: `[JsonEncrypt]` (DPAPI) inside the settings file | The login Keychain only: service `Modlight`, accounts `ai-openai-api-key`, `ai-gemini-api-key`, `ai-openrouter-api-key`, written through `/usr/bin/security` | The settings file never holds a key and a key found in one (an import) is not read. QA runs keep keys in memory. Requests go out only when the person runs an analysis, "Test connection" or "Load models". |
| Background remover: ONNX Runtime with DirectML on the adapter with the most video memory | ONNX Runtime 1.31 through `ort` 2.0.0-rc.15, linked statically (the build fetches Microsoft's library from pyke's CDN and checks its pinned SHA-256); "GPU" is Core ML, "Auto" Core ML then the CPU | Same pre- and post-processing (Skia's Catmull-Rom without mipmaps, ImageNet normalisation, sigmoid for logits, `DstIn`). WebP saves are lossless (Skia's were lossy at quality 100). The guide button (getsharex.com) is not drawn. |
| Active window borderless (window styles off, `SetWindowPos` to the screen) | The frontmost app's focused window moved and sized to its screen (or the area free of the menu bar and Dock, "exclude taskbar area") through the Accessibility API; the same hotkey on that window puts it back | Another app's title bar cannot be taken off without private APIs, so the frame stays. Needs Accessibility permission (the system asks once; the hotkey then explains where to allow it). |
| Active window top-most (`WS_EX_TOPMOST`) | Not possible: the hotkey says so and points at Pin to screen | Window levels belong to the app that owns the window; changing another app's needs private APIs (`CGSSetWindowLevel` from that app's connection) or code injection. |
| History windows: shell thumbnails, Avalonia date pickers, dragging rows out | Thumbnails decoded from the files (no Quick Look); the date range as text in the culture's short date; no dragging out (egui has no drag source) | "Delete file and history item" deletes the file for good, as upstream (the dialog says so). The preview of an uploaded picture is fetched (30 s, 32 MB at most) and decoded under the app's limits. |
| Printing: `PrintDocument`, `PrintDialog`, `PrintPreviewDialog` | `NSPrintOperation` (with the print panel when "Show print dialog" is on); the preview is the page as a PDF opened in Preview | Placement in .NET's hundredths of an inch, turned into points, so a picture prints at the size it printed on Windows. The printer override is a printer's name (`NSPrinter`). |
| `ImageHelpers.LoadImage` on files, the clipboard and URLs; `SKBitmap.Decode` in the image editor and the background remover | `modlight_core::image_decode` for all of them: its limits, the EXIF orientation applied while the setting asks for it | Not upstream: the editor and the background remover opened a phone's photo on its side. Files the `image` crate has no decoder for (HEIC, HEIF, AVIF, JPEG XL) are read by ImageIO, turned into sRGB; the open panels offer them, and the history, the viewer and the notices treat them as pictures (`is_picture_file`). How a file is uploaded still goes by upstream's `IsImageFile`. |
| Unhandled exceptions window | Panics on background threads open the error window | |

## Image effects (phase 5)

| Windows (upstream) | macOS (this port) | Notes |
|---|---|---|
| SkiaSharp 3.119 (the editor's effects, `ShareX.ImageEditor/Core/ImageEffects`) | `modlight_effects::sk`: Skia's arithmetic in Rust over tiny-skia | Colour filters, convolution, morphology, blurs, blend modes, sampling, hairlines, rectangle anti-aliasing and sprite blits follow Skia m119's code; pixels compared with goldens rendered by the real SkiaSharp in Docker (230 effects, 677 cases, `tests/golden.rs`). Skia's analytic anti-aliasing of rotated and curved shapes is tiny-skia's supersampling here (edges within 3% of pixels: Rounded corners, Art deco border, Celtic knot border, Stripe overlay), and small dots at the canvas edge (Color halftone, Engraving, Pointillism) are compared blurred. |
| Gamma (`SKColorFilter.CreateTable(null, t, t, t)`) | The table applied to the colour channels, alpha untouched | SkiaSharp 3.119.4 throws `ArgumentNullException` for the null alpha table, so the effect fails on Windows; the port does what it was written to do. |
| Windows fonts in the text effects (ASCII art, Draw text, Text watermark, Matrix digital rain) | The macOS font of the same family when there is one, else the app's Inter | Their goldens are rendered and kept but not compared (Linux fonts in the container). |
| GDI+ (`System.Drawing`) of the classic effects (`ShareX.ImageEffectsLib`, the task settings' presets) | The same operations written out over Skia-style rasterisation (`modlight_effects::classic::gdi`) | System.Drawing exists only on Windows in .NET 10, so no goldens can be made in a container: the classic effects are covered by unit tests of their arithmetic and a contact sheet (`contact_sheet` test, ignored). Bicubic resampling is Catmull-Rom with GDI+'s widened kernel; text is drawn with the fonts above. A bitmap GDI+ could not make (more than 2 GiB of pixels, from margins, sizes or scales up to the options panel's million) is refused before anything is allocated, with GDI+'s "Parameter is not valid." (`refused_by_gdi`); `classic_edge` runs every class at the panel's ends. |
| `%ShareXImageEffects%`, `Documents\Modlight\ImageEffects` | `~/Library/Application Support/Modlight/ImageEffects` | Packages (`.sxie`) unpack there; imported presets keep picture paths only inside it. |
| `TryGetSafeLocalPath`: no reparse point on the way to a picture | No symbolic link on the way, except macOS's own `/tmp`, `/var` and `/etc` (links into `/private` that every temporary path passes through) | |
| `.sxie` file association and `ShareX.exe -ImageEffect <file>` | A double click on a `.sxie` in Finder, or dropping one on the Dock icon or the Image effects window | `AppState::import_image_effect` (unpack, presets window, "enable image effects?"). |
| `ColorView` in the options panel and the gradient flyout | The editor's colour panel (see the editor rows) | |
| "Image effects page..." (getsharex.com) | Not drawn | As the other help buttons. |
| Tray: "Add image effects" with its presets as children of a checked item | A submenu whose first item is the "Enable add image effects" check | Menu bar menus cannot both check an item and open a submenu from it. |

## Components, downloads and updates (phase 3, media)

| Windows (upstream) | macOS (this port) | Notes |
|---|---|---|
| Components in `Documents\Modlight\Tools` / `Models` | `~/Library/Application Support/Modlight/Tools` / `Models` | Same staging (`.incoming`), part names, retired-file names. |
| ShareX/FFmpeg 8.1 win zip | Martin Riedl's macOS arm64 8.1 zip (one `ffmpeg`) | SHA-256 `cc3a7e0c...01fa3a`, 27185234 bytes, hash published beside the zip. |
| yt-dlp.exe / yt-dlp_arm64.exe | `yt-dlp_macos` 2026.08.19 (universal), installed as `Tools/yt-dlp` | SHA-256 `0f192b7e...f7b202`, 37146048 bytes; GitHub's digest, `SHA2-256SUMS` (GPG-signed) and our hash agree. Self-update needs both published digests to agree and an https artefact on exactly `github.com` (upstream accepted either digest). |
| ExifTool 13.29 Windows zip | ExifTool 13.59 Perl tarball; `exiftool` + `lib/` in `Tools/ExifTool/`, run with `/usr/bin/perl` | SHA-256 `668ea3ac...8fd65a`, 7916358 bytes (exiftool.org checksums). SourceForge keeps only recent versions: the pin will need a bump. |
| Background model | upstream's pin, unchanged (`bria-rmbg-2.0.onnx`, 1024331469 bytes, `5b486f08...e79958`) | Checked by metadata only. |
| Installer component page and first-run components window | Components are offered by the features that need them and by Settings -> Components | |
| `ChildProcessJob` | Process group per child, killed as a group on cancel and at exit | A crash leaves children to finish on their own. |
| Tool search: beside the exe, `Tools`, PATH | Same, plus Homebrew, MacPorts and `~/.local/bin` | An app opened from Finder inherits only the system PATH. |
| Bundled QuickJS | Not bundled; found in `Tools` or the search above | |
| WebView2 with its own profile for the YouTube sign-in | `WKWebView` in a native window, non-persistent data store, Safari's product token in the user agent | Cookies go to a Netscape jar (folder 0700, file 0600); for a YouTube link yt-dlp gets a copy of it, which comes back at the end of the run unless somebody signed out or in meanwhile (upstream hands over the jar itself, and yt-dlp wrote the session back after "Sign out"). Google may refuse an embedded browser: a real-window check. |
| Update: Inno Setup `.exe` downloaded and run | The build zip from the Downloads of the server the app is signed in to, verified, unpacked, checked to be signed by the same developer, and put in place of the running `Modlight.app` by a helper once the app has quit | See "Updates and publishing" below. |

## Updates and publishing

The app updates itself from the Downloads of the server it is signed in to
(`modlight_core::update`, `modlight-app/src/update_window.rs`), and `scripts/build-app.sh`
publishes there. The server's side is its own: `GET /api/downloads` lists the builds per
system, newest first, and `GET {server}{url}` with the same token returns a build's zip.

- **Which build this is.** The version (Cargo), the build (the commit,
  `git rev-parse --short=8 HEAD`, empty outside git) and the time it was built (UTC, written
  `2026-10-27T14:03:05Z`) are compiled in (`modlight-core/build.rs`,
  `modlight_core::build_info`). `build-app.sh` passes the values it publishes
  (`MODLIGHT_BUILD`, `MODLIGHT_BUILT`); any other build takes them from git and the clock.
  About shows them ("Build: 1a2b3c4d, 2026-10-27 14:03 UTC") and the update question names
  both builds ("0.7.8 (1a2b3c4d)").
- **Check.** On start and every 30 minutes while "Automatically check for updates" is on
  (`AutoCheckUpdate`), and on "Check now" (About, the Information page) and when About
  opens: `GET {server}/api/downloads` with the account's token in `x-api-key`. Signed out,
  nothing is asked. The newest build for this system and processor (`macos`/`windows`,
  `arm64`/`x64`) is offered when its version or commit differs from this build's and it was
  built later: a rebuild of the same commit is not offered again, and deleting the newest
  build on the server never sends anybody back to an older one. A build whose address is
  not on the server (`//host`, `@host`, a scheme), whose file name is not a plain `.zip`
  name, or that lacks a size, a SHA-256 or a build time is passed over. A server without
  Downloads (404) is "up to date". An answer about an account that signed out meanwhile is
  dropped.
- **Install.** Only after Yes in the question. The zip is downloaded with the same token
  (no redirect followed) into `$TMPDIR/Modlight/Update` and refused unless its size and
  SHA-256 are the listing's. It is checked before it is unpacked (every entry under
  `Modlight.app/`, no absolute names, no `..`, links only downward and nothing stored
  through one), unpacked with `ditto` (which restores the extended attributes `ditto -c`
  stored), and the new `Modlight.app` must be signed by the same developer as the running
  one: the same team identifier and bundle identifier, intact (`codesign --verify --deep
  --strict`), and satisfying the running app's designated requirement (`-R`). The running
  copy must be an app bundle, not run by App Translocation, in a folder it may write, and
  signed by a developer team; an ad hoc build (`MODLIGHT_SIGN_IDENTITY=-`, or no Apple
  Development certificate in the Keychain) never installs an update: the question then
  offers the server's Downloads page (`{server}/dashboard/downloads`), and so does every refusal. A
  helper (`/bin/sh`, `update::helper::MACOS_SCRIPT`), started in a process group of its own,
  waits for the app to quit (at most 120 s; otherwise nothing changes), sets the old bundle
  aside in the update folder, moves the new one to the same path, moves the old one to the
  Trash (NSFileManager through `osascript -l JavaScript`, which asks for no permission; a
  move into `~/.Trash` if that fails) and opens the new one. When the new one cannot be
  moved in, the old one goes back and is opened. Nothing is deleted. Its output goes to
  `update.log`, which the next start writes to the debug log before it clears the update
  folder (moving an old bundle still set aside to the Trash).
- **Publish.** `build-app.sh` zips the signed bundle as
  `Modlight-<version>-<build>-macos-<arch>.zip` (`ditto -c -k --keepParent`), writes its
  description beside it (`<zip name>.json`: platform, arch, version, build, built, size,
  sha256, filename, note) and, when a server and a publish token are configured, publishes it:
  `POST {server}/api/downloads/upload` with the description and the note, `PUT
  .../upload/{upload}/{n}` for each chunk of the server's `chunkSize` (at most 50 MiB),
  `POST .../upload/{upload}/finish`, each with `Authorization: Bearer <publish token>`,
  which curl reads from a file of the run's own (never a command line, never printed).

```sh
export MODLIGHT_PUBLISH_SERVER=https://files.example.com
export MODLIGHT_PUBLISH_TOKEN='<publish token>'
export MODLIGHT_PUBLISH_NOTE='What changed'        # optional, shown with the update
app/scripts/build-app.sh
```

Instead of the two variables, `~/.config/modlight/publish.json`, mode 600 (the script
refuses a file others can read): `{"server": "https://files.example.com", "token": "<publish
token>"}`. `MODLIGHT_PUBLISH=0` builds without publishing; without a server and a token
the build is not published either. A failed publish leaves the build as it is and prints
the command that publishes it again:
`app/scripts/build-app.sh --publish app/dist/Modlight-<version>-<build>-macos-arm64.zip`
(the zip's description must be beside it; the note it was built with goes along). Tested
against a stand-in server (`modlight-core/tests/publish_script.rs`).

A release: a new `version` in `app/Cargo.toml` (then `cargo update --workspace` for the lock
file), what it brings in [`CHANGELOG.md`](../../CHANGELOG.md), a commit, `build-app.sh`. The
reference pictures of the tests show 0.7.7 whatever the version (`build_info::show_version`).

Not yet tried with a real signed build in `/Applications`: the swap was run on throwaway
bundles signed ad hoc (`update::install` tests), the signature rule against `codesign`'s
own output and two Developer ID apps.

## Texts

- Where upstream's text names Windows, a PC, DirectShow or Explorer, the port draws the
  macOS text from `assets/mac/l10n/Mac.resx` / `Mac.pl.resx` (`modlight_core::l10n::mac`):
  the hotkey notice, the FFmpeg device status and path placeholder, the integration and
  local folders pages and their navigation entries, the watch folders and file names
  hints, the first-run window, the print dialog check box.
- Inter's Latin subsets have no "→"; it is drawn with Lucide's arrow.

## Look

- **Font.** Upstream asks for `Geist, Segoe UI Variable Text, Segoe UI, Inter`. On a Mac
  none but Inter exists, so Inter is what Avalonia itself would draw with there, and it
  is what the port bundles (Regular, Medium, SemiBold; Latin and Latin Extended). The
  Windows screenshots use Segoe UI, whose line height is 1.33 against Inter's 1.21:
  heights that follow text are a few pixels shorter (a file card is 195 px instead of
  201 px) and lines run a little longer, so a header that fits one line in Segoe UI may
  wrap to two. Monospace is egui's Hack instead of Cascadia Mono / Consolas.
- **Text colour and weight.** Upstream's global `TextBlock` style makes every
  TextBlock SemiBold and `Text.Secondary` unless the element says otherwise, and as a
  style setter it beats a colour inherited from a parent (a selected list row, a
  hovered button). Labels the caller wrote into a button as TextBlocks follow it; a
  button whose `Content` is a plain string draws its label in the button's own
  Foreground (`Text`; Accent.Foreground on `.primary`), as the Windows screenshots
  show. The port follows both rules rather than egui's defaults.
- **Shadows.** egui has no negative spread; the notice's drop shadow approximates
  Avalonia's blur and alpha.
- **Toasts** in the window corner stack newest first (upstream's `Insert(0)`); a notice
  with an empty name or detail line keeps the line's height, as Avalonia does.

## Behaviour that differs on purpose

- **Errors of the system and of the network** are said as a sentence in the app's language
  (`modlight_core::messages`: `reason` for a call to the server, `web` for other requests,
  `io` and `picture` for files, `plain` for a text that has the system's words in it).
  Upstream shows .NET's English. What nobody knows a sentence for stays as it is; the log
  keeps the original.
- **Name previews** on the file names page are computed when an input changes, as
  upstream's `UpdatePreviews`, not on every frame.
- **About** keeps the team and the project page; upstream's links to getsharex.com and
  ShareX's stores and social accounts are left out (PORT.md). The logo's clicker game is
  not ported.
- **The Graphite skin** (the port's own) puts every place of the app in a side panel of
  the main window: the tabs, then the settings window's tree (Settings), the rest of the
  settings menu (the task menus, the screenshots folder, the history windows) and About.
  A settings section opens in the main window instead of the settings window, and About
  is a page there too, with an Updates card over the same check the About window makes.
  Choosing a tab closes the settings as closing their window does; switching to another
  skin moves an open settings page into its own window. The other skins keep upstream's
  tab strip and windows.
- **Trimming in the video converter** (not upstream): "Trim..." beside "Browse" opens the
  film as a strip of pictures with a handle at each end (mouse, arrow keys, or a time
  typed in), the picture at the handle large above it. The part goes to ffmpeg as
  `-ss`/`-to` before `-i`, exact to the picture, and belongs to this one input: it is not
  saved. `modlight-app/src/tools/trim.rs`, `modlight-tools/src/film.rs`.
- **A file that is on the server already** (not upstream, whose web panel asks the same)
  is not sent a second time unasked: before a file somebody chose, dropped or pasted goes up,
  the app takes its SHA-256 and asks `POST /api/uploads/check`. If the account has it, a
  window shows that file and offers its link at once, a second copy, or neither, and the same
  for the files still waiting. Captures, texts, watched folders and custom uploaders are not
  asked about, and nothing here can stop an upload: no answer within five seconds, an older
  server or a file that would take more than 15 seconds to read means "upload". The switch is
  under Advanced, App options (`AskAboutCopies`). `modlight-core/src/tasks/copies.rs`.
- **A folder can keep its folders** (not upstream, which sends every file of it to one place,
  side by side). When a folder is dropped, chosen or pasted, a window offers the same folders in
  Modlight, all the files together, or neither, with "Do the same every time"; the choice is also
  under Advanced, App options (`KeepFolders`: `Ask`, `Always`, `Never`). They are made before the
  first file goes, by the same calls as "New folder", so an older server will do; those that are
  there by their name are used. When they cannot be made, nothing is sent and a message says why.
  What lies deeper than eight levels goes into the eighth, and more than 500 folders are not
  offered. Custom uploaders have no folders and are not asked about. The folder is read in the
  background: the windows used to stand still while a slow disk listed it.
  `modlight-core/src/upload/folders.rs`, `modlight-app/src/sent_folder.rs`.
- **A text file goes to the folder it was dropped on.** Upstream's `ModlightTextUploaderService`
  leaves the folder out (its image service has a comment on why it must not), so a `.txt` went to
  the account's default folder while the notice named the other one. The same for a text typed or
  pasted while My space shows a folder. All three services report where the file landed, too.
- **Every word can be read** (`modlight-app/tests/words.rs` holds it for each screen, skin
  and language). Upstream's fixed widths cut nineteen labels in Polish: a column of labels is
  now as wide as its longest (`tools/kit.rs` `label_width`), an open list as its longest entry
  (`widgets.rs` `combo_rounded`), and a current entry that is cut is shown whole on hover.
  Skins that colour the window's own bars (light Deco and Riso: navy blue) had the page's
  black letters on them: the title band, the tab strip, the settings' and My space's side
  panels take their colours from `Colors::chrome()`. Words and icons in the accent colour use
  `accent_ink()`, a chosen row `chosen_row()`, warnings and errors `warning_text(colors)` and
  `error_text(colors)`: each as near to the skin's colour as can still be read there.
- **Polish where upstream left English.** The settings of the image editor's effects, some
  six hundred labels and choices, are English in upstream whatever the language; so are the
  names of the quick tasks and a few buttons its Polish table repeats in English. Ours:
  `assets/port/l10n/EffectSettings.pl.tsv` (English label, tab, Polish),
  `assets/port/l10n/Upstream.pl.resx` (laid over upstream's Polish by `build.rs` while that
  is missing or the same as the English, or still has the mistake named in `was="..."`: its
  "Przeslij") and `QuickTask_*` in `Port.resx`. The settings file keeps the English names of
  the quick tasks.
- **One search for everything** (`finder.rs`, Cmd+K, Ctrl+K on Windows). Upstream has a search
  over the pages of its settings window; under the Graphite skin, whose settings are in the
  main window, there was none at all. This one finds the tabs, the entries of the menus, the
  pages of the settings and every setting on them, the folders of My space; words may stand in
  any order and without accents, and some are known by another word ("autostart"). What it
  finds is run as the menu's entry would be. Below come files (`finder_files.rs`): a fifth of a
  second after the last letter, two letters at least, the server is asked for the five newest of
  My space (`GET /api/uploads?search=`), and `History.db` is looked through here with what is
  known of the texts on its pictures. What was captured and sent is one row, that of My space.
  Enter shows a file in My space with its details and a capture in the viewer; Cmd+Enter copies
  the link, or the picture where there is none. The settings are listed in `settings_index.rs`; a
  test draws every page and compares, so a new setting that is not in the list fails it.
  `landmarks.rs` scrolls a page to the setting and frames it for 2.6 seconds. The search field
  of the settings window lists single settings too, at most six under a page. New keys of the
  main window: Cmd+1 to Cmd+6 (tabs), Cmd+comma (settings), Cmd+F where the page has no search
  of its own.
- **The quick task menu** stays on the screen: near the right or the lower edge it opens to
  the other side of the pointer, as the system does with upstream's context menu.
- **Windows at their smallest size** keep every control in reach. Upstream's layouts have
  fixed columns: at the minimum size the options of the image combiner close up to nothing,
  "Settings" of the history windows and both sides of the editor's start screen leave the
  window. Here the search box, the list or the picture gives way first; the options of Pin to
  screen and Analyze image and the metadata window have a larger minimum. The two notes of
  the download page go below their row when there is no room beside it.
- **Cmd+W and Cmd+M** (`window_keys.rs`) close the window in front and put it into the Dock. The menu
  that winit makes has neither.
- **The Hotkeys page** says which row has the key that another one failed to get, and what stands on
  the key ("," for "Oemcomma"; on Windows, where that depends on the layout, upstream's words). While
  a key is typed there, the window's own keys wait, and another program in front ends the typing.
- **Escape in the search of the settings** empties it first; upstream closes the window.
- **Letters the app's fonts do not have** (`system_fonts.rs`: Chinese, Japanese, Korean, Arabic,
  Hebrew, Thai, Hindi; Vietnamese in most skins) are written with a font of the system, which is
  read when one of them is on the screen. Arabic and Hebrew run from left to right: egui has no
  other direction.
- **A menu higher than the window scrolls** (`menus.rs`). Upstream's are windows of their own.
- **A camera or microphone that is not there stays chosen** in the recording options
  (`ffmpeg_window.rs`), marked as not connected; upstream saves the screen or "None" in its place.
- **Settings that cannot be written** are said once (`AppState::write_config`), until a save works
  again.
- **A wheel turns one step a notch, a trackpad one every 40 or 50 points**
  (`controls::Wheel`): upstream takes a step for each event, and a trackpad sends dozens of
  them for one swipe. A number box turns only while it has the keyboard, as Avalonia's.
- **Enter presses the button that has the focus** (`dialogs/chrome.rs`
  `enter_is_for_the_default`), the default button only when no control has it, as in WPF and
  Avalonia; a ring marks the button.
- **Failures are said** where upstream only writes them into its log: a picture a tool cannot
  read, a result that cannot be saved, a strip of metadata, a model of the background remover
  or a print that did not work (`AppState::show_error`). A file of the history that could not
  be renamed or deleted keeps its entry as it was.
- **My space.** The trash is read again before it is emptied, and only what is still in it
  goes; so is a list of duplicates before a clean-up, and a set whose other copies are gone
  keeps its last one. When files leave the page, those that follow move up into it. The notice
  after an edit tells what the server did, not what was asked. An answer that was asked for
  before files were trashed, moved or uploaded here is asked for again
  (`MySpace::changes`, `landed`), and after a request whose answer was lost the page and the
  folders are read again. Escape calls a drag off.
- **Finding a file in My space** (`myspace/search.rs`). The Windows app has neither a search
  nor an order there, although the server's API always took both and its web panel shows
  them. The field in the header (Cmd+F) looks through the names of all folders, or of the
  trash, a moment after the last key; the last answer stays on the grid until the next one is
  there. Escape, the cross or opening a folder ends the search; another view on the left keeps
  it. During it nothing is uploaded "here". The order is not kept after the app is closed.
- **My space has keys** (`myspace/keys.rs`): the arrows, Page Up, Page Down, Home and End go
  through the shelf and the cards and stretch the selection with Shift, Enter or Cmd+Down does
  what a double click does, Space shows or closes the details, which follow the selection.
  Cmd+C copies the links of the selection, Cmd+R or F5 refreshes, Down in the search field
  goes to the first thing found. After a step up the folder one came from is marked. A file
  that is only passed by is not asked for (its larger picture waits 150 ms).
- **A file can be renamed** (`ask_rename_file` in `myspace/actions.rs`): from its menu, with the
  pencil of its details, with F2, which renames the marked folder too. The dialog has the name
  without its extension, which stays (`split_name`, as the panel's `splitName`). A server that
  does not know `filename` answers 400 without a `reason`, and the notice says that it cannot
  rename files yet.
- **Searches ignore accents** (`names::helpers::fold`), as the server's do: "zolw" finds "Żółw".
  My space, both history windows, the settings, the effects browser and the metadata window.
- **A folder can be moved into another one** (upstream's app cannot): from its menu ("Move
  to folder"), or dragged, as a card or a row of the list on the left, onto a card, a row, a folder of
  the path above the files, or "All files", which is the top level. Only what the server would
  take is offered (`FolderMove` in `modlight-core/src/library/folders.rs`: not into itself or
  what it holds, eight levels at most).
- **Folders are listed as a tree** (`in_tree_order`), in the list, in the menus and in the
  folder picker of the settings. The server's list is by name wherever a folder is, and
  upstream only indents it: "Rome", which is in "Holidays", stood below "Projects".
- **"Moved to the trash" can be undone** in its notice (or with Cmd+Z while it shows, 12
  seconds). So can moving files, each to the folder it was in, and moving a folder.
- **Files from Finder can be dropped on a folder**, a tile or a row of the list on the left
  (`myspace/drag.rs`), and go there; anywhere else in My space they go into the folder that is
  open, as upstream's. What is under the pointer is marked, and the words over the window say
  which folder it is. winit tells a Mac nothing about the pointer during a drag, so the app
  asks the system for its place.
- **A view limit counts from now on** (`dialogs/link_settings.rs`). The server compares its
  number with all views, so upstream's "One-time link" on a file that had been opened ten times
  ended the link at once. The window shows what is left and how often the link was opened. The
  app sends `viewsLeft`, which the server adds to the views it has by then, beside the
  `maxViews` for a server that does not know it.
- **Tasks after a capture** (`modlight-core/src/tasks/`), where upstream loses a picture or
  says nothing:
  - an action that converts pictures takes a free name for its result unless "If file exists"
    says "Overwrite", and only what this run has written counts as its result. With one name
    for a day upstream goes on with the picture made first and deletes the new one. An action
    whose program is gone, or ended with an error, says so in a notice;
  - on a Mac an application (a folder ending in `.app`) can be an action: `open -n -W -a`, and
    the task waits until it is quit, as for any other program;
  - with "Process images during file upload" an action does not run on the person's own file:
    its result replaced the picture that had been annotated;
  - "Scan QR code" and "Save thumbnail" work without "Save image to file"; the thumbnail never
    takes the name of its picture;
  - "Show after upload window" does not need the notice; a recording takes one number of the
    counter (`%i`), whichever way it is encoded;
  - names of files and folders are cut to the 255 characters a disk takes, a pattern that gives
    nothing falls back to the default one, and a "/" typed into the name after a capture
    becomes "_";
  - an auto capture counts the pictures it took, not its attempts, and stops when macOS
    refuses the screen.
- **"This file already exists"** (`dialogs/file_exists.rs`): closing the window writes nothing,
  where upstream's writes over the file. A new name typed there that is taken as well is asked
  about like the first one, and a "/" in it is no folder.
- **Stop ends a task at once** (`tasks/worker.rs`), also one that waits for an answer, for a
  download from an address or for the program of an action. Upstream's stands at "Stopping...",
  and its question still comes up. The program goes on; it is waited for on a thread of its own.
- **An upload that was declined was cancelled** (Cancel before the upload, the sign-in window
  closed, a copy that was skipped). Upstream reports a failure without a reason and lists it as
  done. What was to be sent and is nowhere on the disk, a paste say, goes to the screenshots folder,
  so that "Retry" has something to send. "Shorten URL" that was refused has failed, too: upstream
  copies the long address and keeps it as the link.
- **Files sent in one go leave all their links in the clipboard** (`SentTogether`), one per line and
  in their order; upstream's leave the link of the one that was done last.
- **The formats of a link are those that work with it** (`dialogs/after_upload.rs
  create_formats`). Upstream has the person's own, and those around a picture, only for a link that
  ends in the name of a picture; Modlight's is the file's page. The own ones are there for every
  link, those around a picture when there is a link that shows it.
- **The title of a window in a name** is put in when all codes are replaced
  (`names/name_parser.rs`): a "%" in it is no code. Upstream reads "%un" out of a title as the login
  name. On a Mac a dot that would begin the name of a file or a folder is left out: Finder does not
  show what has one.
- **"Cover private data"** (not upstream) in the image editor, in the options row of Blur and
  Pixelate and in the menu of the canvas. The system's text recognition reads the picture (the
  languages of "Text recognition", the app's and English, nothing leaves the computer), and what
  looks like an e-mail address, a telephone, a card, account or document number, a computer's
  address, a password or a key gets the chosen effect, over the tool's own strength where that
  would leave the letters readable. Each place is an annotation like any other, all of them one
  step of Undo, laid over the other effects and under what was drawn. The notice counts them and
  asks to look the picture over: what the engine does not read is not found.
  `modlight-tools/src/private_data.rs` has the rules, `modlight-editor/src/editor/private_data.rs`
  the covering. The menu of the canvas scrolls in a window lower than it.
- **"Cover private data in captures"** (not upstream), on the page "Format and quality" of the
  settings, off at first. The same search, over every capture of the screen (region, window, screen,
  scrolling and auto capture) before anything is done with it: the task asks for it first
  (`TaskQuestion::CoverPrivateData`, `ImageSettings.CoverPrivateData`), so the editor, the clipboard,
  the file, the actions and the server get the pixelated picture. Its notice says what was covered.
  A capture whose text cannot be read, or whose task is stopped meanwhile, is only saved on the
  computer, and the task says why. "Copy" in the window after the capture and in the one of the
  scrolling capture, which show it as it was taken, copies it covered. Switched on in the defaults it
  holds for every hotkey, also for one with image settings of its own; one hotkey can have it alone.
  Recordings, pinned pictures and what the other tools take from the screen are not looked at.
- **An upload that waits in the queue** has its row there alone. Upstream lists it as
  "Cancelled" too, with a "Retry" that sends the file a second time.
- **"Retry" on the Upload tab** sends the file into the folder it was meant for and with the
  settings of the hotkey it came from, as they are now; upstream's goes to the default folder with
  the default task settings. When the server said that there is no such folder, it goes to the
  default one. A picture that has its effects in it does not get them once more.
- **A folder typed as `~/Pictures`** is the one in the home folder
  (`file_helpers::expand_folder_variables`); as a relative path it was a folder inside the app.
- **A setting that cannot be read** (a wrong type, `null`) keeps its default, and the log names
  it; the settings beside it are read (`tasks::settings::read_members`).
- **A restored backup and "Reset settings" are changes of the person's.** Signed in, they go to
  the account at the next round, and so to the other computers. Upstream takes the machine for
  one that lags behind and puts the account's settings back over them.
- **Custom uploaders**: a file older than 13.7.1 keeps the backslashes of its regular
  expressions (the original's migration drops them, and `\d+` found nothing);
  `{json:$[0].url}` reads the first entry of a list.
- **Refresh keeps the page, the place on it and the selection**; upstream starts over at the
  first page. The files are read again too when somebody comes back to the window after more
  than half a minute: what was sent from another computer meanwhile is there.
- **The scrolling capture** takes blank rows as a page that moved as far as the last time
  (upstream: as the end of the page), and asks for the Accessibility permission before the
  area is chosen: without it macOS drops the scrolling. It ends when three pictures in a row
  bring nothing new, two scroll delays later than upstream's, which ends at the first picture
  like the one before: a page that took its time once was cut there, and one on which something
  moves never ended, or had its last rows added again with every picture. A page of which more
  than half moves can still go on until somebody stops it.
- **A running scrolling capture has a bar beside its area** (`ScrollingWindow::bar_ui`): how large
  the picture is by now, and "Stop". Escape does the same from whatever program is in front: it is
  a global hotkey for that time, which nobody else gets, and is given back when the capture ends.
  Upstream's window is out of the way meanwhile, and only the capture's own hotkey, if there is
  one, stops it. Where the area leaves no room beside it the bar lies on it: the capture is taken
  without the app's floating windows (`LeaveOut::own_floating`: those above the normal level, a
  pinned picture too). Windows cannot leave them out, so there is no bar in that case, only
  Escape. Stopped before its first picture the capture has not failed: the window is as before.
- **The toolbar of a recording stays on the display**, between the menu bar and the Dock: under
  the area, else above it, else in it (it is not in the video). Upstream has it under the area
  always, off the screen for a whole display. Dragged by its timer the area follows the pointer
  and stays on the desktop.
- **The recording's icon in the menu bar** (`recording_tray.rs`; upstream's `_trayIcon`) is a ring
  in colour, not a template: red with a square while it records (a click stops), amber with a dot
  or two bars while it waits. The time stands beside it, in digits of one width, unless "Show
  timer" is off. Control and a click opens the menu, as the right button does. While the second
  pass runs the ring fills up, the percentage is beside it, and the menu can still abort, without
  the question: that is asked on the toolbar, which is away then. Upstream's menu is off then.
- **A set length of a recording** goes on counting after a pause; upstream's begins anew. From an
  hour on the clock shows the hours (`1:05:12:34`); upstream's starts at zero again.
- **An auto capture that comes due while an area is being chosen** waits until the overlay is
  gone. Upstream takes a picture of the darkened overlay. It leaves the icons of the desktop out,
  too, when captures do (on a Mac; on Windows they would blink every few seconds).
- **A capture is pinned at the size it had on the screen**, by "Pin to screen" after a capture, in
  the image editor opened by one and on its notice (`TaskMetadata::scale`). Upstream takes a point
  for every pixel: a capture of a Retina display came out twice as large. So do a file and the
  picture on the clipboard, unless they say that they show such a screen (the next entry).
- **A picture of a Retina screen says how dense it is** (`modlight-core/src/density.rs`), as the
  system's own screenshots do: 144 pixels per inch, in the PNG or JPEG that is saved and uploaded and
  in the one put on the clipboard. Without it Preview opens it, and Pages, Mail or Keynote take it
  in, at twice the size it had on the screen. Effects and the image editor keep it unless they
  make the picture smaller, and so does the editor for a file it opens. On the clipboard the picture
  is a PNG (`platform::pasteboard::set_png`), of which the system makes a TIFF for whoever asks for
  one; arboard puts a TIFF there alone. On Windows nothing is written, and nothing read.
- **An area of a fixed size, a square and a snapped one lie on whole pixels**, and the size at the
  pointer is that of the picture. A Mac's pointer stands between pixels, and 400 x 300 came out
  as 401 x 301.
- **The colour picker** remembers the hue of a grey and the inks as typed.
- **Names** are compared, sorted and drawn whichever way their accents are written
  (`names::helpers::composed`): macOS writes "ż" as two characters into the names of files.
- **A folder with links in it** gives each file once (`upload_manager::expand_paths`).
  Upstream follows every link: the frameworks of a Mac app came three times, and a link to a
  folder above itself went round 32 times.
- **The last region** is kept in the settings (`ModlightLastRegion`, which does not
  travel with the account), so "Last region" repeats it after a restart; upstream forgets
  it on exit. When the display it was on has gone, or when there is no area yet, the area
  is chosen, for a recording too (upstream's recording then does nothing).
- **Image effects** is the effects branch's; until it lands its settings are edited and
  stored and its buttons say "later". Printing and OCR are phase 5's tools.
- **No image editor selector.** Upstream asks once which of its two editors to open. The
  legacy (Greenshot) editor is a WinForms program and is not ported, so both answers
  opened the same window: the question and its switch ("Use the legacy image editor") are
  gone, and the editor opens at once.
- **Settings that did nothing.** Every switch of the settings window does what it says, or
  is not there. Upstream itself keeps some that nothing reads any more, and some belong to
  Windows alone. What is left out keeps its value in the settings file and in the sync, so
  a Windows installation of the same account does not lose it:
  - read by nothing upstream either: the page "Main window and tiles", "Show the most
    recent task first", "Show only edited workflows", "Ignore emoji when encoding URLs",
    "Text format";
  - without a counterpart in the port, on both systems: the legacy editor, the "HDR
    screenshot color corrector" (a Mac's pictures are in sRGB whatever the display shows),
    three about how WinForms puts pictures on the clipboard and takes them from it, the
    paths of `UploadersConfig.json` and `HotkeysConfig.json`, the overlay's "FPS limit";
  - on a Mac alone: "Use the white icon" (the menu bar colours the icon itself), "Capture
    client area" (nothing tells where a window's title bar ends), "Shadow offset" (a window
    is handed over with the whole of its shadow), "Also detect controls inside windows"
    (it would need the Accessibility permission).
- **What a capture leaves out** (`CaptureAutoHideDesktopIcons`, `CaptureAutoHideTaskbar`).
  Upstream hides the real icons and the real task bar for the moment of the capture. Here
  nothing on the screen moves: ScreenCaptureKit takes the display without Finder's window
  of desktop icons, or without the Dock's (`modlight-macos/src/capture.rs`, `left_out`).
  The icons are left out of every capture; the Dock, as upstream's task bar, out of
  captures of a window only.
- **The region overlay's keys and drawing**: Shift draws a square, Option snaps to the
  sizes of the settings ("Snap sizes"), Space carries the area while it is drawn, as
  upstream. The magnifier has upstream's square and round form and its pixel size, the
  crosshair of the screen and of the magnifier follow their switches, and the information
  text can be one's own (the codes stand below its field).
- **Language** applies at once; upstream asks for a restart. Only Automatic, English and
  Polish are offered, because those are the two translations upstream ships.
- **QA mode** (`--qa-profile <dir>`, `--qa-shot <screen> <out.png>`): settings, queue,
  history and token in the given folder, no tray, no Keychain, no global hotkeys, no
  login item, no browser, downloads to `<dir>/Downloads` without a save panel. Captures
  come from a fake desktop (`<dir>/qa-capture/{desktop.png,layout.json}` or a built-in
  one), hotkeys from a fake backend (pressed through `captures.simulated`), devices of
  the FFmpeg window from a fixed list, and "Save as" writes to `<dir>/Saved`; no
  ScreenCaptureKit, Accessibility, camera, microphone or login item call is made.
- **Settings backup import** restores what runs by itself switched off: an external
  program of "Perform actions", the "Perform actions" step after capture, and watch
  folders, whenever the backup switches one on that this installation did not already
  have switched on for the same task (the default task settings; a hotkey by its place
  in the list; a program only when the very same one was on). A custom FFmpeg path
  (`OverrideCLIPath` with `CLIPath`) that this task did not already start comes back to
  the FFmpeg from Components. An AI provider address in a task's
  `ToolsSettings.AIOptions` (`OpenAICustomURL`, and any other `...URL` / `...Endpoint`
  member) that this task did not already use comes back to the provider's default
  (security review 2026-10-24, A1): otherwise the next "Analyze image" would send the
  OpenAI key from the Keychain and the picture to the backup's host. The browser every
  link is opened with (`BrowserPath`) comes back to the default one unless it was this
  installation's already. These two are the only paths to a program the settings hold:
  yt-dlp and ExifTool are found in Tools and the usual places, never read from the
  settings. A message after the import names each one, and they are set again in the task
  settings. Upstream restores the file whole, so a backup from somebody else could start
  a program on the next capture or recording. Restoring one's own backup on the same Mac
  changes nothing; on another Mac these wait to be set again.
- **Pictures from outside the app** (thumbnails, previews and the account picture from
  the server, Upload from URL previews, the editor's "open from URL", the clipboard,
  files opened, inserted or uploaded) are decoded under limits
  (`modlight_core::image_decode`): at most 32768 px a side and 512 MiB for a still
  picture, 128 MiB per frame of a moving preview, decoded one frame at a time. A larger
  one counts as no picture (the editor says upstream's "The URL does not point to a
  valid image" or "Failed to load image file"); the editor stops a download from an
  address past 256 MiB. Files the system decodes (ImageIO, HEIC) are
  measured first and refused by the same limits. Upstream (SkiaSharp) decoded whatever
  size a file claimed.
- **Pictures larger than the GPU takes** (over 16384 px a side on Apple GPUs: a long
  scrolling capture, many screenshots combined) are shown by the image viewer, a pinned
  picture and the image combiner's preview from a copy that fits (`tools::kit::texture`);
  the picture itself is untouched. Uploading it whole fails, which wgpu treats as fatal.
- **Deleting the folder you stand in** reloads the folder list; upstream loses that
  refresh and keeps showing the deleted folder until the next reload.
- **A page emptied by trashing, restoring, deleting or moving its files** is listed
  again, at the same page or the last one that still exists, when the listing has other
  files. Upstream leaves an empty grid under a bar that has already clamped itself to the
  new last page, so that page's button does nothing until Refresh.
- **Downloads from My space** are written to a hidden `.<name>.<random>.part` file beside
  the destination and renamed over it only when the whole body has arrived. Upstream
  wrote straight into the destination and deleted it on any failure, so a file the
  person had agreed to replace was lost even when the server refused before sending a
  byte. A body that brings nothing for 100 seconds (or an answer that has not started
  after 300 seconds; the server allows a conversion 150) ends the download as a failure;
  upstream's 100-second limit ran over the whole download, so a large file on a slow line
  never arrived. Upload from URL writes the same way (upstream read the whole answer
  before opening the file).
- **A download from My space can be watched and called off** (`myspace/fetches.rs`): a card under
  the notices with a bar, the speed and the time left, one for all that are under way. Of an
  archive that is packed on the way the server does not say how large it will be; then the
  card says how much there is. Upstream says "Downloading ..." and "Saved". The card comes after
  0.4 seconds, the notice at the end has "Show in folder", and quitting works as over a
  conversion (`quit.rs`). The Dock and the taskbar show the progress when nothing is sent.
- **A selection or a folder of My space comes down as one ZIP** ("Download as ZIP" in their
  menus), the open folder, the files in no folder or the whole library too (a right click on
  the empty part). Upstream's app downloads one file at a time. The archive is this port's server's
  (`GET /api/uploads/zip`, `server/docs/CONTRACT.md` section 11); the server is asked first, so
  one that is older says so before anybody chooses where to save.
- **The loose-files shelf's count** follows files in no folder that are moved, trashed,
  deleted or restored, as every folder's count does. Upstream skipped files whose folder
  is null, so the shelf kept its old count until the next reload.
- **A custom URL** moves the file's cached previews (and a "no moving preview" answer)
  from its old code to the new one. Upstream's caches are keyed by code and kept the old
  entries, so a file that later took the freed code was drawn with the other file's
  picture. The caches also belong to one server and are emptied when the library lists
  another: a code is unique on one deployment only.
- **Sign-in loopback** follows the audit (PORT.md section 5): CORS limited to the
  server's origin, and a request with the wrong `state` is answered and ignored instead
  of ending the sign-in. `Access-Control-Allow-Private-Network: true` is granted, but only
  to the server's origin: without it Chrome's Private Network Access stops a public
  server's page (e.g. behind Cloudflare) from handing the token to 127.0.0.1.
- **Sign-in pickup** (not in the Windows client): the browser may still never deliver
  the loopback POST (Safari refuses an https page's request to `http://127.0.0.1`;
  Chrome drops it when its local-network permission was dismissed). Each sign-in
  therefore also sends a PKCE-style `challenge` (SHA-256 of a 32-byte random verifier
  that never leaves the app) in the authorize link and polls
  `POST <host>/api/authorize/pickup` with `{state, verifier}` every 2 s, without
  `x-api-key`, without redirects, on the sign-in origin only. The first answer wins; a
  refusal there ends the sign-in like a loopback refusal; `/api/me` checks the token as
  before. Against a server without the route the polls get 404 and the loopback works as
  it always did. While it waits, the sign-in window shows a confirmation code
  (`XXX-XXX`, from the challenge); the authorize page shows the same code next to Approve
  and asks the person to approve only if the two match (security review 2026-10-24,
  P2: a link somebody else generated shows a code no app of the person's shows).
  `modlight-api/src/signin.rs`, tests `signin_pickup_fake.rs` and `signin_pickup.rs`,
  snapshot screen `sign-in-waiting`.
- **Settings sync digests the content, not the bytes** (logic review 2026-10-24). The
  server keeps the synced document in a Postgres `jsonb` column and hands it back
  through JavaScript: every object's members in jsonb's order (shorter names first) and
  `3.0` as `3`. Upstream's digest of the bytes therefore never matched the server's copy
  of the same settings, so every round alternated between "the server moved" (adopt)
  and "an unsent local change" (push), writing to the account every other round, and a
  machine that had just adopted pushed its unchanged settings over a change another
  machine sent in between. The port hashes a canonical form (members sorted by name,
  integral numbers without a point); a marker written by an earlier build is recognised
  by its old digest. `modlight-core/src/sync/document.rs`, tests `tests/settings_sync.rs`.
- **The account page says how the settings sync is doing** (`SyncNote` in
  `modlight-app/src/sync.rs`, `SyncEnd` in the engine): when this computer and the account last
  held the same, or what is in the way, and "Sync now". Upstream has a line in the debug log. A
  round that brings newer settings stands down while the settings are open, as upstream's, but
  not for whoever asks for it on the account page, which edits nothing. Overtaken by another
  computer, the next round comes after 20 seconds, not after a quarter of an hour.
- **What the settings sync carries** (the same file and tests), where it does more than
  upstream's, or less:
  - a setting taken out on one computer (by a reset or an older backup) is taken out on the
    others that were in step with the account. This app's settings file holds what was set
    and nothing else, so nothing said that it had gone: the others kept it, took it for a
    change of their own and sent it back. A computer that joins still adds what it has;
  - the default task settings travel with their pages (General, Image, Capture, Upload,
    Tools, Advanced). In the Windows app's file they carry switches that say "use the
    default settings", of the defaults themselves; upstream believes them and has never sent
    the pages. A document without them (the Windows app's, this one's up to 0.12) changes
    nothing on the pages here;
  - of those pages stay on their computer: the camera, the microphone and a custom FFmpeg
    command, the custom area and window, and where the switch for them is on the actions,
    which are programs by their paths. A hotkey's own travel, as upstream's;
  - a round waits not only for the settings window but also for a hotkey's own and for the
    editor of the quick task menu.
- **A skin this build does not know** (the website is updated first) stays the account's.
  Upstream noted it as confirmed, took the skin on the screen for one picked here and sent
  that over it at the next start. One picked and taken back while the first is on its way is
  sent too.
- **Uploads that wait go with their account.** After a new tag chosen on the website they wait
  under the new one (upstream: for ever, for an account nobody can sign in to), and those the
  server refused because of a revoked token go on once the person has signed in again.
- **The Download tab**, where upstream loses files or says what is not so
  (`modlight-core/src/download/`):
  - an address with several files (a post with three videos, an album) sends all of them, and
    after a failure those that did come down; upstream sent the last one, or none;
  - the address of a YouTube playlist or channel opens a window with its videos
    (`download_list.rs`), read by yt-dlp without fetching any (`download/listing.rs`,
    `--flat-playlist`): they come in while it reads, up to 1000 of a list. All of a playlist are
    chosen at first; none of a channel, of a mix that never ends, or of streams that go on.
    Each chosen one is a row of its own, in the order of the list, and they go to a folder with
    the list's name, on the disk and on Modlight (a check in the window, `DownloadListInFolder`);
    the files of a playlist can begin with their places in it ("07 - ", `DownloadListNumbered`,
    off at first). Upstream says "one link is one file" and fetched everything there is into one
    row. A video whose address names a list
    too is one video, as upstream; a line under the address offers the list;
  - all rows can be paused, resumed or cancelled at once (upstream has no more than "Clear
    finished"), and the videos of a list that stay on the disk end with one notice;
  - a file that was in the folder already is called that (yt-dlp leaves a file with the right
    name alone, whatever quality was asked for); every download that is only uploaded has a
    temporary folder of its own;
  - the list outlives the app (`download/kept.rs`): the rows that are not done are in
    `Downloads.json` of the profile from the moment they are in the list. At the next start what
    ran or waited goes on by itself, from its half-finished file, once the computer is on a
    network; a paused one stays paused, a failed one keeps "Try again". Upstream's list goes with
    the app;
  - "Cancel" deletes the unfinished files of that download; a pause keeps them. yt-dlp is asked
    to end and killed two seconds later, so that it takes its unpacked copy away (not on
    Windows, where there is no such question);
  - "Update and try again" with a yt-dlp from elsewhere (Homebrew) installs the app's own and
    leaves the other alone; one that has moved is looked for again;
  - yt-dlp's publisher is asked once a day, not once a start.
- **Components**: a server that takes the request and never answers is given up after a minute;
  an interrupted download needs room only for the rest; the window serves every feature that
  asked for something, each by its own component, and comes to the front; "Check now" says when
  it checked and when nobody answered.
- **"Sign out" does not wait** for a sign-in window that is waiting for the browser: it ends that
  wait. (It did nothing, and Settings showed the account as gone.)
- **A backup that could not be made** leaves the one it was to replace, and a settings file that
  cannot be read is an error, not a backup without it.
- **Encrypted files** (not upstream; the server's `docs/ENCRYPTION.md`, section 6). An
  account can keep its files encrypted on the server; reading their contents then needs
  a grant that the file password buys (`POST /api/encryption/unlock`). The app asks
  `GET /api/encryption` with every reload of the library. While the files are locked
  (the server says so, or a picture, preview or download is answered `423 Locked`),
  My space shows a banner over the files: the lock, a short text, the file password,
  "Remember on this computer for 30 days" (ticked by default) and Unlock; a wrong
  password and too many attempts (the server's wait, in minutes) are said in it. A
  `423` is its own error (`ApiError::Locked`), never a refused token: nothing signs out,
  and 401 keeps meaning what it meant. Once unlocked, the grant goes in
  `X-Modlight-Unlock` with every content request of that credential (pictures, moving
  tiles, the drawer's preview, downloads, conversions, and the status), and with nothing
  else; the pictures, the preview and the downloads the lock stopped (to the place
  already chosen; "Download as" asks again) load again. The grant is kept like the token,
  in the login Keychain (service `Modlight`, account `vault-grant`; on Windows the
  credential `Modlight/vault-grant`; a QA profile's `vault-grant` file), together with
  the server and account it opens, and only when "Remember" is ticked; otherwise in
  memory for the run. It is forgotten on sign-out and on a switch to another account
  (and revoked on the server while the token still works), on a `423` or a status that
  shows it no longer opens the files, when the server says encryption is off, and on
  "Lock files" in the account menu (revoked with `POST /api/encryption/lock`; the
  pictures it opened leave the window). The account card shows a lock (open while
  unlocked); the account menu says "Files encrypted, unlocked / locked" with "Lock
  files" or "Unlock files...". Texts in `assets/port/l10n`. `modlight-api/src/vault.rs`,
  `modlight-core/src/vault.rs`, `modlight-app/src/vault.rs`.
- **Answers about an account that is no longer signed in are dropped** (logic review
  2026-10-24). Upstream's storage chip adopted an `/api/me` answer that set out before
  another account signed in (its `Owns` check did not cover a switch), renaming the new
  account after the old one: the tag decides whose queued uploads the new token sends
  and whose settings marker counts. A settings round, a skin answer and the Server tab's
  diagnosis likewise apply only for the credential they were asked with; the chip drops
  a request for the previous account and asks for the new one at once.
- **The account's skin never replaces a skin picked while it was being asked for.**
  Upstream's `ModlightTheme.SyncAsync` wrote the server's skin after the request even if
  the person had picked another meanwhile, contrary to its own rule; the port keeps the
  pick and records the server's skin as confirmed, so the pick is pushed.
- **AI keys** live in the Keychain (service `Modlight`, `ai-*-api-key`). The OpenAI key
  is stored together with the base URL it was entered for (the custom URL, or the
  default endpoint); it is sent only to that base. Settings that point `OpenAICustomURL`
  elsewhere get no key, and the analyze window asks for it again (review A1). A key
  saved by an earlier build counts as entered for the default endpoint.
- **Redirects** are never followed by any request that carries the token (upstream
  followed them in the library client). A stored tus session URL is moved onto the
  account's current origin before every request, so the token can never follow a
  `Location` to another host.
- **A stored resumable session is kept when asking about it gets no real answer.** A `HEAD`
  of the session answered 408, 429, 502, 503 or 504 (the queue's "never reached the
  application") ends the attempt as that server error and the next attempt asks again;
  upstream took any refusal of that `HEAD` for a forgotten session and sent the whole
  file again from zero (`modlight_api::tus`, test `a_busy_server_does_not_cost_a_stored_session`).
- **A `Queue.json` that cannot be read is kept, and so is the spool.** A queue file that is
  there but cannot be read (damaged, unreadable, or a newer build's `Version`) is moved to
  `Queue.json.unreadable-<UTC time>` (never over an earlier one; a copy when the move is
  refused) before anything saves a new queue, the debug log says so, and no spooled file
  is removed that run, since nobody knows which of them it still needs. Upstream read it
  as an empty queue, overwrote it on the next change and deleted every spooled capture
  (`modlight_core::upload::store`, test `an_unreadable_queue_file_is_kept_and_so_is_the_spool`).
- **The queue's room check belongs to one account, and "Send now" asks again.** The answer
  about the room left is trusted for a minute for the account it was asked about only, and
  "Send now" drops it. Upstream kept one answer for a minute whoever was signed in, so the
  next account's items were stopped with the previous account's figures, and "Send now"
  pressed after freeing space (what its own comment expects) stopped the item again with
  the old ones (`modlight_core::upload::queue`, tests `send_now_asks_for_the_room_again`,
  `the_room_of_one_account_is_not_another_ones`).
- **"Delete file locally" waits for the upload to succeed.** In a task that uploads, the
  after-capture task deletes the file only once the upload went through. When the upload
  failed, was refused, was stopped or cancelled (the before-upload window, the large-file
  question), was handed to the offline queue, or could not run (uploads switched off), the
  file stays, so it can be retried. A task with no upload step deletes the file as
  before. This is the meaning the fork's own sign-in gate and queue give the flag
  ("delete it once it is safely uploaded"). Upstream deleted the file whatever became of
  the upload (`modlight_core::tasks::worker`, test
  `delete_file_locally_waits_for_the_upload_to_succeed`).
- **Live upload refusals** are read as soon as the server answers, without sending the
  rest of the body (upstream wrote the whole file first). A file name containing `"`,
  CR or LF goes out percent-encoded in the multipart header.
- **Uploads behind Cloudflare: no request carries more than 50 MiB of a file.**
  Cloudflare's proxy refuses any single request body over the plan's limit (100 MB on
  Free and Pro) with 413 before the server sees it, so upstream's two single requests
  could never carry a large file through it:
  - **Resumable (tus) uploads** send the remainder as consecutive `PATCH`es of at most
    50 MiB (`modlight_api::tus::TUS_CHUNK_SIZE`, the size the web panel's Uppy sends),
    each from the offset the server confirmed for the one before; upstream sent ONE
    `PATCH` with everything. The stall watch (90 s) and every other rule apply to each
    `PATCH`; the links are read from the answer that finishes the upload only. The
    session URL and confirmed offset are written to `Queue.json` as soon as the server
    confirms them (the session made or found, then each chunk), so a crash or a forced
    quit mid-file resumes from the last confirmed chunk; upstream saved the queue only
    when an attempt ended.
  - **Live uploads of files over 50 MiB** (the `POST /upload` path, used upstream for
    every size) go over tus instead, in the same chunks. Their history entry has no
    deletion URL (tus answers carry none; the file is deleted from My space, as with
    the queue's uploads upstream), and the error sentences follow what the refusal means
    (too large, out of space, token) rather than the bare status. The session is kept
    by the task between its attempts (`MaxUploadFailRetry`) and handed to the offline
    queue with the file when nothing answered, so a cut large upload resumes instead of
    starting again; a session nobody will resume (stopped, or failed for good) is
    deleted on the server at once. Files up to 50 MiB, the ordinary screenshot or clip,
    still go as one `POST /upload` byte for byte as upstream sends it.
- **A server that is down behind Cloudflare is a server that did not answer.** Cloudflare
  answers for it with codes of its own (520 to 526, 530 behind a tunnel). Upstream took them
  for the server's refusal, so an upload made during a restart of the server failed for good
  instead of waiting in the offline queue. In the queue, 521, 522, 523 and 530 cost an item
  none of its attempts (`modlight-api/src/{extras,tus}.rs`).
- **An upload that is under way when the app quits is not lost.** Upstream closed over it.
  Captures and uploads have three seconds to end, their link is wanted; then what goes to
  Modlight is the offline queue's, a large file from where it stopped, and goes on the next
  time the app runs. A capture that waits for its turn is saved and queued. A custom uploader
  resumes nothing: what it was sending is kept in the screenshots folder if it has no file.
  A task that waits for an answer is not waited for (`tasks/worker.rs leave`, `quit.rs`).
- **Text recognition without a window says what came of it** ("Process OCR silently"): a notice
  with the first words that were copied, or that there is no text on the picture, with the sound
  of an error. Upstream empties the clipboard then, to the sound of a success.
- **Quitting over a video conversion is asked for twice** (`quit.rs` `puts_off`). The first
  time a notice says that it is not done, and the app goes on; a second time within a minute
  stops ffmpeg, which still finishes the file it is in, and closes. Upstream closes its windows
  and hangs unseen until ffmpeg is through. The tool windows close as with their own button then
  (`tools::close_all`), so their options are kept and a capture that waits for the Image effects
  window goes on. Downloads are not waited for: they go on the next time (above).
- **Error texts** keep upstream's shape (the readable sentence, then the request URL,
  status, headers and response) without the .NET stack trace section; transport errors
  are Rust's wording, and the HTTP reason phrase is the standard one for the status.
- **Upload from URL**: a download that answers with a non-success status is an error
  (upstream saved nothing and went on to upload a missing file). An address that ends in a slash or
  a question gives the file the last name in it; upstream does nothing with it.
- **Task questions** (large file, file exists, before upload) open one window at a
  time, oldest first; every task waiting for a sign-in hears the answer when the sign-in
  window closes.
- **Paste window**: the hint says "Ctrl+Enter" as upstream does; Cmd+Enter works too.
- **Desktop notice actions**: "Annotate image" opens the editor on the file; "Pin to
  screen" pins it (phase 5); every other action is upstream's.
- **GIF bit depth 4** is written as a 256-colour GIF (the encoder has no 16-colour
  palette mode). A custom time zone other than UTC in file name patterns falls back to
  local time.
- **Image editor operations and annotations** (logic review 2026-10-24): crop, cut out,
  rotate, flip, resize and canvas size move a bent line's or arrow's curve point with its
  ends (upstream left it behind, so the curve changed shape), and move a speech balloon's
  default tail once with its body (upstream took the tail after moving the body and moved
  it again; it hid this by fixing the tail on first selection). A cut-out through an
  annotation keeps the part before the strip and closes up the rest; upstream moved the
  whole annotation back by the strip's width. A crop area reaching past the image's
  left or top edge (a Shift-square quick crop) crops the part of the image it covers;
  upstream kept the area's full size from the edge. A picture, emoji or paste added
  while the Crop tool is active is its own undo step; upstream's core skipped the step
  for the crop annotation it drew, which the port's crop never adds to the document, so
  the undo took the addition and the step before it. Duplicate and paste move the whole copy
  20 pixels, curve point and tails included (upstream moved only the ends). Home, End,
  Page Up and Page Down reorder only the annotation shown as selected; upstream's keys
  reordered the one the core still remembered from an undone step. When the exit
  confirmation's "Yes" cannot save the picture, the error is shown and the editor stays
  open; upstream closed after the error and the picture was lost. Moving, resizing,
  rotating, restyling or retyping an annotation is an undo step of its own and leaves the
  annotation selected when undone; one drag, one run of arrow keys and one visit to a
  slider or a colour are one step each. Upstream recorded none of these, so undoing took
  away the last addition with every move made since. They have a limit of their own (100),
  so upstream's 50 steps are never pushed out by them, they count as unsaved changes
  (upstream marked only undoable steps, so edits made after a save were dropped on close
  without the exit confirmation), and "Auto copy image to clipboard" copies the picture
  once each is over. Selecting an annotation only reads its settings; upstream wrote them
  back, which cut an outline scaled with the image down to whole pixels. Resizing the image
  takes the text of a balloon, the number of a step and the strength of a blur or a
  pixelation along with their boxes; upstream left them, so in a picture made four times as
  large a pixelation showed what it had hidden. An effect's dialog follows a picture that
  changes under it (undo, a turn), and a copy or an upload made meanwhile has the effect in
  it, as the canvas does. Turning the image
  by 90 degrees or by a custom angle moves a rectangle, ellipse, text, balloon, picture,
  emoji, cursor or effect as a whole: its centre goes with the image, its size stays and
  it turns by the angle. Upstream moved two of its corners, which swaps width and height,
  and turned it as well, so a blur or pixelation lay across what it hid (that showed in
  the clear) and an inserted picture shrank. A picture loaded from an address on the
  start screen opens only while the start screen still waits for it; upstream opened it
  whenever the download ended, over a picture opened and annotated in the meantime.
- **What an annotation shows** (`modlight-editor/tests/in_use.rs`). A text that gets more
  words, a larger font or a smaller picture is given a box it fits in; upstream keeps the box
  and cuts off what is outside. One whose box somebody resized keeps its width and grows
  downwards. What lies under a highlighter, and a picture put into another one, keep their
  pixels at whatever zoom they were placed. A sticker goes into the visible part of the
  picture. "Flatten" with the Background panel open leaves the frame out of the picture (it
  was in it twice), a ratio chosen there is that of the whole result with its padding, and a
  right click on another annotation shows that one's options.
- **The annotation tools of a region capture** have no Image button: its file dialog would
  open under the frozen desktop, and the editor's question where to put the picture could
  make that desktop larger. Cmd+V puts the clipboard's picture into the middle of the display.
  "Pick color from screen" takes a pixel of the frozen desktop under the magnifier.
- **Colours.** A capture, a frame of a recording and the screen colour picker have the
  colours of the screen as sRGB numbers, and the app's own windows show sRGB
  (`capture.rs in_srgb`, `windows.rs show_srgb`). ScreenCaptureKit gives the display's own
  numbers unless asked, and a window draws in them, and every newer Mac has a display wider
  than sRGB: #FF0000 on the screen was #EE3C1B in the picture, the upload, the video and the
  picker, while the app's windows showed every picture too vivid. An H.264, HEVC or VP9
  recording is BT.709 and says so, on Windows too (`args.rs TRUE_COLOURS`): ffmpeg counted by
  the rule for SD without saying it, and a player takes a video of 720 lines or more for HD,
  so red played as (255, 24, 0) and green as (0, 216, 0). Upstream records that way.
- **Watched folders wait for a file as long as it takes.** Upstream gave a new file five
  seconds to stop growing and then forgot it, so a film being exported or a large file from
  the network was never uploaded, and nothing said so. The five seconds start again whenever
  the file grows, are not over before the file was looked at often enough to be found whole, and a
  file that a program has open for writing is not finished however long it pauses. A watched folder on a drive or a server that goes away is watched again when it
  is back, and "move to the screenshots folder" runs on a thread of its own (from another
  drive it is a copy, which stopped the windows). Such a copy has a name of its own
  (`.….modlight-copy`) until it is whole; quitting waits for the one that is being made, and
  what a crash leaves of one is deleted later. No folder is asked for on the thread of the
  windows: one on a server that does not answer stopped them. Which files are open for
  writing is asked of the kernel, of every file of every program, and while somebody writes
  to an exFAT disk it can take minutes to answer for a file there (191 s once). What is not
  answered within a second is left (`open_files.rs`), and only a file on such a disk waits.
  `modlight-core/src/watch.rs`, `tasks/naming.rs move_to_free_path`.
- **No window waits for a file.** The notice after a capture and the windows before and after
  an upload open at once and have their picture when another thread has read and shrunk it
  (`dialogs/upload_file.rs`, `media.rs Preview`). Upstream read it first, and every window
  stood still: 30 ms after a capture of a 5K screen, 0.2 s for a photo of 48 megapixels, and
  as long as it took on a busy disk or on a server that had gone away. The picture has the
  display's own pixels: drawn from the large one, lines of a capture went missing. The image
  history looks for missing files when it reads the history, where upstream asked for every
  one with every letter of a search, and the metadata window when it opens a file, where
  upstream asked whenever it was drawn.
- **Two captures of one second are two files.** With a name pattern that has no more than
  the time in it (`%y-%mo-%d %h-%mi-%s`), captures taken within a second (auto capture, two
  hotkeys) all found the name free and wrote over one another: of eight, two were left. A new
  name is now taken with an empty file as soon as it is chosen, and given back when nothing
  comes (`tasks/naming.rs claim_file_path`). A disk that fills up leaves no half of a picture.
- **PNG files are written on every core** (`modlight-core/src/png.rs`), at zlib's usual level.
  A screen of 3024 x 1964 pixels takes 5 ms and 473 KB, where the encoder's fastest setting on
  one core took 10 ms and 776 KB; a photograph takes longer (25 ms for 14) and is a quarter
  smaller. The size from which a PNG becomes a JPEG is reached later for it.
- **The editor saves in the format of the name.** `.webp` is a WebP (lossless), and Save on a
  picture the editor can open but not write (HEIC) asks where, with a `.png` beside it as the
  suggestion; upstream wrote a PNG under the photo's own name. A save that runs out of disk
  leaves the picture that was there.
- **A smart eraser goes on hiding what it hid** when the picture is turned or flipped: its
  box covers the same place and its fill turns with the picture. Upstream moved two of its
  corners (at 45 degrees most of what was hidden came out) and left the fill's stripes in
  their old direction, across the picture's.
- **Settings are written within a second of the change**, not only on quitting: the name
  counter, the recent items and the last save folder were lost with a crash or a power cut.
- **A recording with a microphone ends when it is stopped.** The screen comes to ffmpeg
  through its standard input, where upstream typed `q`, and the end of the frames ended only
  the picture: ffmpeg waited for the microphone, which has no end, so Stop never came back,
  and with the app closed it went on listening. The recording ends with its shortest stream
  now (`-shortest`; custom commands with a device get it too), and the app asks such an
  ffmpeg to finish when it exits. The microphone is opened before the screen: ffmpeg opens
  its inputs one after the other and counts each from its own start, so with the screen first,
  as upstream has it, the sound ran ahead of the picture by the time the microphone took to
  open (0.7 s for one that takes 0.8 s, 0.03 s now).
- **A microphone that goes away does not take the recording along.** ffmpeg waits for a
  silent one with the picture as well, so whatever came after headphones went back into
  their case was lost. Nothing moving for five seconds, the part is ended, the
  microphone tried once more, and the recording goes on, without sound if it has to, with a
  notice. All of it is one file (`session.rs PartEnd::MicrophoneGone`).
- **A recording survives a crash.** An MP4 has its index at the end, without which nothing
  plays it, and that was in ffmpeg's memory: a power cut, a killed ffmpeg or a full disk left
  hours of recording as a file nobody could open, and the app deleted what an ffmpeg that
  failed had written. ffmpeg 7.1 and later (the component is 8.1) write the index of every
  second with it (`args.rs RECOVERABLE`), make a plain MP4 of it at the end, packet for packet
  the same as before, and the app moves the index to the front as `+faststart` did. What had
  been recorded when ffmpeg failed is delivered with the reason, of the other formats too; a
  file that does not play stays where it is, and the message says where. A note in the
  profile (`Recordings/`) names a recording until it is in the history, and the next start
  brings in the ones left behind: joined, in order and with a notice, but not uploaded
  (`recording/recovery.rs`). Of two passes the second one is taken if it got to its end, else
  the first. A note stays, and is followed ten minutes later or at the next start, while its
  drive is not there or its file is still written to; that of a recording another Modlight
  is making is locked, and left alone. An older ffmpeg of one's own records as before.
- **A recording that cannot be converted is kept** as it was recorded (`-original.mp4`, or
  the next free name), and the message says where. Upstream deleted the first pass whether
  or not a GIF came of it.
  Joining the parts of a paused recording counts as done only when ffmpeg could read them
  all: it calls it a success to leave one out, and both were deleted.
- **An encoder this ffmpeg lacks is stood in for** (`recording/encoders.rs`). The one from
  Components has no `libxvid`, Homebrew's neither that nor `libvorbis` and `libwebp`: MPEG-4 /
  Xvid never recorded or converted, and a WebM with sound not with Homebrew's. ffmpeg's own
  MPEG-4 is written now, marked as Xvid's in an AVI, and Opus for Vorbis (MP3 in an AVI). WebP
  needs `libwebp`; without it the message says so. The AV1 encoder of the one from Components
  never comes back from a picture whose side is 16 pixels or less: Stop ends it then.
- **A recording has sound its file can hold**: Opus in a WebM where AAC or MP3 is chosen, MP3
  in an AVI where Opus is. AAC is chosen until somebody chooses another, and ffmpeg refuses it
  in a WebM: VP8 or VP9 with a microphone never recorded (upstream too). Opus gets two channels,
  as AAC does upstream: of a device with 3, 4 or 16 it wrote nothing.
- **A GIF is made in a tenth of the memory and half the time** (`gif_encode_args`; the
  converter's too): the video is read twice, once for the palette. ffmpeg kept every frame of
  it unpacked until the palette was known: 1.9 GB for ten seconds of 1512 x 982. The GIF is the
  same to the byte.
- **The video converter converts what its arguments failed on** (`modlight-tools/src/video.rs`;
  upstream has these). H.264, H.265 and Xvid lose the last column or row of an odd side, as a
  recording does ("width not divisible by 2"). Transparency is left out for VP8, VP9 and H.265,
  which could not write a GIF for it. A file whose name has a dot in it, as a Mac's own screen
  recordings have ("... at 23.09.27.mov"), gets its extension. A video of more than 4096 pixels
  a side, which hardware H.264 refuses, goes to x264. The 5.1 sound of a film, which Opus
  refuses in its usual arrangement, is rearranged. The message is the reason ffmpeg gives,
  not its last line ("Conversion failed!"). An ffmpeg that has written nothing ten seconds
  after Stop is ended, and an empty file does not stay behind.
- **A picture too long for a JPEG or a GIF is saved as a PNG** (`tasks/image.rs`): both end at
  65,535 pixels a side. A long page captured by scrolling was saved and uploaded as a file
  with nothing in it, with the settings as they come: a PNG over 2 MB becomes a JPEG.
- **The image viewer and pinned pictures follow a pinch.** In the viewer it enlarges the picture
  around the fingers (Cmd and the wheel, + and - do too), a drag or two fingers then move it,
  and 0 or the next picture fits it again; upstream's viewer shows a picture at most as large
  as the display.
- **The history windows** go by the keys of a list (Shift with the arrows, Page Up, Page Down,
  Home, End; Space shows the picture, as in the Finder), and Enter answers their questions.
  After a deletion the next entry is selected and nothing moves; upstream goes back to the top,
  where a second Delete takes the newest entry. A rename selects the old name and may change
  only its capitals. An import leaves out names that begin with a dot. Upstream's windows have
  rows of their own and undo each other's edits; here one that changes something tells the
  others (`tools/history.rs` `tell_others`), and what `History.db` refuses is said and stays
  as it was. A file of it that cannot be read is said to be, where "No history items" stood,
  and F5 opens it again. "Favorites" narrows a search (upstream's shows all of them, whatever
  is searched for), also in "Advanced". With "Load the next batch near the end" off, a button
  shows the next pictures. "Copy > Text" reads files of an older Windows, too.
- **New entries come into an open history window by themselves**; upstream shows them after F5.
  Only what was stored since is read (`HistoryStore::load_after`), and it goes in at the top once
  no row would move away from under a finger or an open menu (`tools/history.rs` `take_in`). A
  window that is scrolled down shows them when it is back at the top.
- **A picture of the history is found by the text on it** (not upstream, which searches names
  and tags). The words may be in any order and partly in the name; the list shows the line it was
  found by in place of the link, and the image history over the foot of the picture. The system
  reads the pictures (the engine of "Text recognition (OCR)", in its language, the app's and
  English) while a history window is open, one at a time, the newest first, about three in a
  second; how many are left stands in the toolbar. Nothing is read while no window is open, and
  nothing leaves the computer: the texts are in `HistoryTexts.db` beside `History.db`, which stays
  as the Windows app knows it. A text goes with its entry or its file, and all of them with the
  switch "Find pictures by the text on them" on the page of the history (`HistoryReadPictures`).
  "Copy > Text" copies what is on a picture. The advanced filters go by the name alone, as their
  field says. `modlight-core/src/picture_texts.rs`, `modlight-tools/src/history_search.rs`,
  `modlight-app/src/tools/picture_texts.rs`.
- **Image effects on a capture**: "Cancel" in their window leaves the picture as it is
  (upstream puts them on it whichever button closes it), and effects that fail, or that leave
  nothing of a small picture, leave the capture without them and a message says so; upstream
  drops the capture.
- **Windows that keep options write only what was changed in them** (`save_changed_options`):
  two windows for text recognition or for analyzing a picture, or one and the settings, wrote
  all of theirs over what the other one had saved. Two color pickers share their recent colors.
- **The QR code window says why there is no code**: the scan found none, or the text is too
  long. Upstream knows and shows it nowhere.
- **The image combiner makes one preview at a time**, the newest wish next: each step of an
  arrow held down made one more beside the others, with all the pictures in memory.
- **`{outputbox:...}` in the URL field of a custom uploader** needs no link, as `{output:...}`
  does: the answer was shown, and then the upload was an error, "URL is empty".
- **Custom uploaders can send pictures without their metadata** (off by default, "Remove
  metadata from pictures before sending" on their page): where a photo was taken, with what and when, for JPEG,
  PNG, WebP, GIF, HEIC and AVIF, by the rewriters the server uses for its own uploads
  (`modlight-core/src/strip`, compared with the server's by a test). The picture is not
  encoded again and the file on the disk stays as it is; one that cannot be cleaned, or that
  holds the diagram it was drawn from (draw.io, Excalidraw), is not
  sent, and the message says so. Videos and documents go as they are. ShareX has nothing
  of the kind.
- **Aborting a screen recording** is final whenever it is pressed: while the paused
  parts are being joined, during the second pass (its hotkey: the window is hidden then)
  or while ffmpeg is still starting, nothing is kept or uploaded. Upstream read the abort
  only inside its loop, and ffmpeg announcing that it had started turned the status back
  to "recording", so such an abort delivered the file anyway.
- **Image effects' Rotate with Upsize** (the classic presets) gives a picture the size of
  the rotated one, as the option says ("larger than the input and no clipping"); upstream's
  `RotateImage` computes that size but draws into a bitmap of the input's size and cuts
  the corners off.

## Image editor

| Upstream (Avalonia, SkiaSharp, Windows) | This port | Notes |
|---|---|---|
| `Ctrl` shortcuts of the editor (`Ctrl+Z`, `Ctrl+C`, `Ctrl+Shift+S`, ...) | `Cmd` | As everywhere. Delete also on Backspace (a Mac keyboard's Delete key); Shift+Backspace clears all. Cmd+H (toggle toolbars) is the system's Hide on a Mac and may never reach the window. Menus and tooltips show "Cmd". |
| Ctrl+mouse wheel zoom, middle-button pan | Cmd+wheel and trackpad pinch (one zoom level per step, 150 ms apart), middle-button pan, two-finger scroll | Not upstream: Cmd+plus and Cmd+minus, Cmd+0 for 100 %, Cmd+9 for the whole picture. |
| The bar of tools and the options of a tool in a narrow window: cut off at the edge | They scroll (wheel, two fingers), with an arrow at the end that has more; a tool chosen with its key comes into sight | Not upstream. |
| A pasted annotation: 20 px from the copied one, wherever that is | In the middle of what is shown when that place is out of sight; every further copy 20 px from the last | Not upstream. |
| A new speech balloon and its first text: two steps of undo | One step | Not upstream. |
| Cmd+V in the editor | AppKit key monitor (as the main window) | egui reports a paste only when the clipboard holds text. |
| Avalonia's default font (Inter) and `FontWeight.Bold` | Bundled Inter Regular and SemiBold; bold Inter text uses SemiBold (Bold is not bundled), other families bold and italic from the system or simulated (Skia's fake bold, 0.2 skew) | "Segoe UI" (upstream's default family) is not on a Mac and falls back to Inter, as Avalonia does there. |
| Emoji (`EmojiPreviewImage`, Segoe UI Emoji / Noto) | Apple Color Emoji `sbix` strikes | Those inside a text, a balloon or a step too: the font has no outlines, and an emoji typed there was an empty place. |
| Cursor annotation (`WindowsCursorBitmapRenderer`, Windows cursors; nothing on a Mac) | `NSCursor` pictures at 2x, trimmed to the cursor | Arrow, Default, AppStarting, Help and WaitCursor are the arrow; SizeAll/NoMove2D the open hand; vertical and horizontal kinds the resize cursors; diagonals macOS 15's frame-resize cursors (crosshair before). |
| Wallpaper background (`MacOSDesktopWallpaperService`: `osascript` to System Events, `defaults read`) | `NSWorkspace.desktopImageURL`/`desktopImageOptions` of the main screen, read through ImageIO (HEIC) | Upstream's way needs the Automation permission; this one needs none. Scaling none = Center, axes independently = Stretch, proportionally down = Fit, up or down = Fill (Fit without clipping). |
| `ColorView` (Avalonia's colour picker) | Same three tabs (spectrum, palette, components), `FluentColorPalette` with `ColorPickerPanel`'s three replacements, the previewer with accent shades, "Pick colour from screen" | Drawn by the port; sizes approximate Avalonia's template. "Pick colour from screen" is the tools' screen colour picker. |
| Font picker previews in each family | Drawn with the editor's text engine | egui renders only its own fonts. |
| Text box over a text annotation (Avalonia `TextBox` in the family) | egui text box in Inter at the annotation's size | The annotation itself is drawn in its family once the box closes. Rotated text is edited unrotated. |
| Printing, pin to screen | The tools' print window and pinned picture | See "ShareX tools". |
| `EditorWindow` maximised (`WindowState="Maximized"`) | Zoomed window (`with_maximized`) | "Remember window state" keeps size and zoom. |

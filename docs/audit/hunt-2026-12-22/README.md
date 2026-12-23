# Bug hunt, 2026-12-22

A second look at the whole code base after the November rounds, in one day: reading, a live
check of the panel in a browser against a real server with Postgres (S3 by tests against
MinIO), measurements, and at the end a review of the day's own changes, whose findings are
fixed too. Every fix has a test that failed before it wherever a test was possible. What
each change does and why is in `server/docs/SKELETON.md` (items 49 and 50) and
`app/docs/MACOS.md`, `WINDOWS.md`, `EDITOR.md`; this page is the summary. No database
migration, no new server setting.

## A server that is already running needs these

Upstream has these too unless noted. A deployed server is open to them until it is updated.

| What | Where |
|---|---|
| Any account could read any object in local storage, private and password-protected files included, and delete it, by naming it as its profile picture | `avatar::is_avatar_key`, `storage/local.rs` |
| Requests sent side by side all passed the sign-in limiter; the codes of a second factor were limited per address only | `auth/rate_limit.rs`, `two_factor::admit_code` |
| An IPv6 customer had as many attempts as addresses, and a flood of addresses switched the limits off | `password.rs` |
| Whoever took the code of a renamed or deleted release file had their own offered to every installed app | `releases_core.rs` |
| Plain conversions of a file stayed behind when it was encrypted, deleted or hidden meanwhile | `media/derived_cache.rs` |
| A file could be sealed for a key that no longer exists, and nobody could open it (this server's own) | `vault/write.rs`, `vault/unlock.rs` |

## Files that were lost, or stored twice

- A new upload whose code had belonged to another file could overwrite that file's bytes.
- A client that hung up while its last part went to the bucket locked its upload until the
  server was restarted. One that hung up during a delete of many files left rows without bytes.
- A large file that took longer to process than a proxy or the app waits was sent again,
  whole, and stored again, as often as that happened.
- A server stopped between an upload's last byte and its finish: the browser said "uploaded",
  and the file was never stored. Now it is finished when the browser asks.
- An upload another account had left unfinished in the same browser went on into that account.
- The search for duplicates, and the question before an upload, never saw what the panel or
  the app had sent: those files had no checksum. They get one, and older ones do by a scan.
- End-to-end encrypted uploads lost their only key when the page was left.
- App: two captures of one second wrote over each other (two of eight were left); watched
  folders gave up on files that took more than five seconds to arrive; a server that was down
  behind Cloudflare made an upload fail instead of wait; an upload under way when the app quit
  was gone. It waits a moment now, and then the offline queue has it.
- A long page captured by scrolling became a file with nothing in it, saved and uploaded, once
  it was over 65,535 pixels long: a JPEG or a GIF ends there. It is a PNG now. (With the
  settings as they come: a PNG over 2 MB becomes a JPEG.)

## Recording

- With a microphone, Stop never came back, and the sound ran ahead of the picture (0.7 s for
  a microphone that takes 0.8 s to open; 0.03 s now).
- A crash, a power cut, a killed ffmpeg or a full disk cost the whole recording. ffmpeg 7.1
  and later leave what was recorded until then, and the next start of the app brings it in.
- A microphone that goes away (headphones back in their case) no longer ends the recording.
- With a hardware H.264 encoder chosen, a whole 5K or 6K display was not recorded on a Mac:
  VideoToolbox takes no side of more than 4096 pixels. x264 records that one now.
- VP8 or VP9 with a microphone never recorded: the sound was AAC, which nobody had chosen and
  a WebM does not hold. It is Opus there now. An AVI with Opus chosen gets MP3. Opus itself
  took no device with 3, 4 or 16 channels; it gets two of them, as AAC always did.
- MPEG-4 / Xvid never recorded on a Mac: neither the ffmpeg from Components nor Homebrew's has
  libxvid. ffmpeg's own encoder writes it now. A 5K screen in two passes failed at the second.
- A GIF took 1.9 GB of memory for ten seconds of a 1512 x 982 screen, and more for each second.
  The video is read twice now: 0.2 GB however long it is, and half the time.
- Videos had the length of their frames, not of the time; red played as (255, 24, 0) and green
  as (0, 216, 0). On a wide-gamut display #FF0000 was saved as #EE3C1B.

## The video converter

Every encoder on its list was tried with eleven kinds of files, on Homebrew's ffmpeg 9 (which
lacks three encoders) and on the 8.1 from Components: 72 and 91 of 110 worked, 98 and 107 do
now. What is left is sound without a picture as an animation, and WebP without libwebp. What
failed: a file with a dot in its name (every screen recording a Mac makes itself), a side with
an odd number of pixels, a GIF as VP8, VP9 or H.265, WebM with sound and Xvid where ffmpeg lacks
their encoders, and more than 4096 pixels for hardware H.264. So did the 5.1 sound of a film as
AV1, or as WebM with Homebrew's. The message says why now, instead of "Conversion failed!". An
ffmpeg that hangs (AV1 of a picture of 16 x 16 does, with the one from Components) could not be
stopped; it can.

## The app with its window out of sight

- With the main window hidden or covered nothing worked on a Mac: no hotkey, no notice, no
  next step of an upload. The first window opened from there ended the app.
- Quitting (Cmd+Q, the Dock, the tray, a logout) closed over an edited picture, a recording,
  a file being moved and an upload. It asks, or waits, now.
- The pictures of every closed region overlay stayed on the GPU until the window was shown
  (59 MB for each capture of a 5K screen).

## Waiting for the disk

- While any program wrote a large file to an exFAT disk, watched folders and the recordings a
  crash had left behind waited for up to three minutes, on whatever disk they were: the kernel
  does not say which files are open before that disk has answered. They wait a second now.
- All windows stood still while the picture of a notice was read and shrunk, after every
  capture and upload, and before the windows before and after an upload opened. With "Filter
  missing files" on, the image history looked for each of its files with every letter of a
  search.
  The metadata window asked for its file five times a frame, and the start of the app for up
  to a hundred that had been uploaded. A drive that does not answer stopped the app for as
  long. Other threads do all that now. (Upstream too.)

## The panel

- A tile's checkbox could not be clicked, only used by the keyboard.
- Every action and every finished upload emptied the selection, moved the open details to
  another file, and reset the choices in the duplicate clean-up.
- Links did nothing while an action ran. The trash listed the 120 newest uploads and no more.
- Uppy's bars lay across the panel's own dialogs, and its words were English.
- With the encrypted uploader open, a file dropped beside its window, on the sidebar say, was
  sent unencrypted; one dropped on its description replaced the panel. (Upstream too.)
- Encrypted uploads went to the account's default folder, whatever folder the page was opened
  for.
- The upload page promised that a screenshot can be pasted on any page. Now it can.
- "Publish" for a selection turned each file round: one that another tab had published
  meanwhile was made private. "Make private" of one file did the same, the worse way: a file
  hidden from the app since the page was read became public.
- In the menu of a selection, under the heading "30 files", "Make private" was of the one under
  the pointer, and 29 stayed public. "Copy link" and "Download" were, too. They are of all of
  them now, and say how many. Escape, pressed to close that menu, let go of the selection.
- The panel's tests waited two seconds for a page and failed on a computer that was busy.

## New

Undo for moves, sizes, colours and texts in the editor, and for "Moved to trash" in the panel
(10 seconds); trimming in the video converter; "Last region" after a restart; pictures sent to
custom uploaders without their metadata (off by default); a choice of folder on the upload
page; pictures in the trash; a selection, a folder or the whole library as one ZIP
(`GET /api/uploads/zip`, in the panel's menus, in the app's My space and for scripts); an action
on a selection is one request; several files restored from the trash at once.

## Measured

On an M3 Max, before and after:

| What | Before | After |
|---|---|---|
| Hotkey to region overlay, main window hidden | 265 ms | 78 ms |
| PNG of a 3024 x 1964 screen | 9.9 ms, 776 KB | 5.4 ms, 473 KB |
| PNG of a 5120 x 2880 screen | 24.5 ms, 1589 KB | 9.8 ms, 995 KB |
| PNG with a photograph, 3024 x 1964 | 13.6 ms, 2834 KB | 25 ms, 2195 KB |
| Editor blur, 5120 x 2880 | 656 ms | 70 ms |
| All 230 effects, 2560 x 1600 | 34.1 s | 9.5 to 12 s |
| Frames ffmpeg takes, 3024 x 1964 | 80 a second | 205 a second |
| A frame of the history list with 4,000 rows selected (debug build) | 703 ms | 0.18 ms |
| All windows stand still for the notice of a 5120 x 2880 capture | 30 ms | 0.5 ms |
| The same for a photo of 48 megapixels: the notice, the window after the upload | 224 ms, 165 ms | 0.5 ms each |
| GIF of 10 s of a 1512 x 982 screen, 30 frames a second | 28.1 s, 1.9 GB of memory | 14.3 s, 0.2 GB |
| Pictures and videos packed into a ZIP, for each second of a processor | 28 MB | 8,000 MB |
| 120 files to the trash (panel and server on one computer, debug build) | 324 ms, 120 requests | 29 ms, one |

## Not checked here

- The real window on a Mac: hotkeys with the window hidden, Cmd+Q, recordings across two
  displays, real captures (they need the Screen Recording permission), a real microphone.
- Anything on Windows beyond compiling, linting and the tests that run on both. The snapshots
  `windows-*.png` of the changed screens (video converter, advanced ffmpeg options, custom
  uploaders) have to be made again on a PC.

## Left open

- Failed sign-ins are limited per address, not per account: a limit per account would let
  anybody lock its owner out. The link that confirms an address signs in without the second
  factor, and a code of the second factor can be used twice within its half minute. Decisions
  for the owner.
- An index on `uploads.storage_key` would help the sweep of a large trash; it needs a migration.
- A custom ffmpeg command that loses its microphone is not rescued.
- A watched folder on an exFAT disk to which some program writes a large file still waits for
  the kernel, up to two minutes. An app that is quit in such a moment goes away when the kernel
  has answered.

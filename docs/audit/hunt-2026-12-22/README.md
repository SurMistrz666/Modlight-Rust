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

## Recording

- With a microphone, Stop never came back, and the sound ran ahead of the picture (0.7 s for
  a microphone that takes 0.8 s to open; 0.03 s now).
- A crash, a power cut, a killed ffmpeg or a full disk cost the whole recording. ffmpeg 7.1
  and later leave what was recorded until then, and the next start of the app brings it in.
- A microphone that goes away (headphones back in their case) no longer ends the recording.
- With a hardware H.264 encoder chosen, a whole 5K or 6K display was not recorded on a Mac:
  VideoToolbox takes no side of more than 4096 pixels. x264 records that one now.
- Videos had the length of their frames, not of the time; red played as (255, 24, 0) and green
  as (0, 216, 0). On a wide-gamut display #FF0000 was saved as #EE3C1B.

## The app with its window out of sight

- With the main window hidden or covered nothing worked on a Mac: no hotkey, no notice, no
  next step of an upload. The first window opened from there ended the app.
- Quitting (Cmd+Q, the Dock, the tray, a logout) closed over an edited picture, a recording,
  a file being moved and an upload. It asks, or waits, now.
- The pictures of every closed region overlay stayed on the GPU until the window was shown
  (59 MB for each capture of a 5K screen).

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
- The panel's tests waited two seconds for a page and failed on a computer that was busy.

## New

Undo for moves, sizes, colours and texts in the editor, and for "Moved to trash" in the panel
(10 seconds); trimming in the video converter; "Last region" after a restart; pictures sent to
custom uploaders without their metadata (off by default); a choice of folder on the upload
page; pictures in the trash.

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
- The video converter still hands a video of more than 4096 pixels to the hardware H.264
  encoder, when that one is saved. A custom ffmpeg command that loses its microphone is not
  rescued.

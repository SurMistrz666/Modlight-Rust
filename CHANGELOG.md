# Changelog

The versions of the app, newest first. The server and its panel have no numbers of their
own: what a version says about them is what they do when they are built from its commit.
The first version listed is the one after `dd8398d9` (2026-12-01), the last build that was
published as 0.7.7. Details and measurements: [`docs/audit/hunt-2026-12-22`](docs/audit/hunt-2026-12-22/README.md).

## 0.15.0 (2026-12-24)

### App

- **New: a picture is found by the text on it.** Type a word that was on the screen into the search
  of the history or the image history, and the capture is there, with the line it was found by.
  Cmd+K looks for pictures too ("Look for ... in the image history"). The system reads them on this
  computer while a history window is open, and what it read stays here. "Find pictures by the text
  on them" in the settings of the history switches it off and deletes it.
- **New: Cmd+K finds files too.** The files of My space with these words in their names and what is
  in the history, also by the text on a picture, stand under the commands and settings, each with
  its picture, its folder and its age. Enter opens the file with its details, or the capture in the
  viewer; Cmd+Enter copies the link, or the picture of a capture that was never sent. Until now two
  rows led to searches elsewhere, and they are still there for more than the newest five.
- **New: a download from My space shows how far it is**, how fast it goes and how long it will take
  yet, and "Cancel" stops it. The notice at its end shows the file in its folder, and after a long one
  it is said outside the window too when another program is in front. Between "Downloading" and
  "Saved" nothing was to be seen, and quitting in the middle of one now has to be asked for twice.
- **New: captures without private data.** "Cover private data in captures", on the page "Format and
  quality" of the settings, pixelates e-mail addresses, telephone, card, account and document
  numbers, passwords and keys before a capture is saved, copied or sent, and the notice says what
  was covered. This computer reads the text. A capture it cannot read is saved and goes nowhere.
  Off at first; one hotkey can have it alone.
- **New: an open history window shows new captures and uploads by itself.** Until now they were in it
  after F5 only. What is selected stays selected, and a list that is scrolled down stays where it is.
- **New: downloads go on after the app was closed.** The list of the Download tab is kept: what ran
  or waited goes on by itself at the next start, from where it stopped, also after a crash; what was
  paused stays paused, and what failed can be tried again. The list was empty every time.
- **New: a whole playlist or channel can be downloaded.** The address of a YouTube list opens a window
  with its videos, which come in while the list is read: tick the ones you want (Shift takes a range),
  search among them, and each gets a row of its own in the queue, in the order of the list and in a
  folder with its name, on the disk or on Modlight. The files can be numbered as the list is. All of
  a playlist are ticked at first, of a channel none. Until now only the first video came. Of a video
  that is on a list "Download" takes only that one, and "Choose from the list" beside it opens the
  rest.
- **All downloads can be paused, resumed or cancelled at once**, the queue says how many wait, and the
  videos of a list end with one notice instead of one each.
- **A failed download says why** also when yt-dlp gave more than 200 warnings before.
- **Reading text off the screen without a window says what it copied**, or that there was no text.
- **"Copy > Text" in the menu of a picture** copies what is written on it. It did nothing. Text
  files of an older Windows are copied too, and what cannot be read is said to be.
- **Two open history windows no longer undo each other's edits.** A tag given in one was gone after
  the entry was marked in the other, and a renamed file could not be found. The same for a change
  made while the history was being read.
- **A history that cannot be read or written says so.** A damaged file looked like an empty history,
  uploads went into none without a word, and an edit that was refused looked done.
- **A capture is not lost to its image effects.** "Cancel" in their window put them on the picture all
  the same, and effects that left nothing of it (a crop larger than the capture) ended the task.
- **Quitting does not drop a video that is being converted.** The app says so and stays; quit once
  more and it stops the conversion. It hung unseen until ffmpeg was through. The options of the tool
  windows that are open are kept.
- **Windows for reading and analyzing pictures keep each other's options**: a key or a service added
  in one was gone when another one was closed. Two color pickers share their recent colors.
- **Search among the favorites**: with "Favorites" on, the search of the history did nothing.
- **Escape closes an open menu or list first**, not the whole window (history, color picker).
- **The QR code window says that a scan found no code**, or that the text is too long for one.
- **Image history**: with loading by itself switched off, a button shows the next pictures; there was
  no way to them.
- **Faster**: marking 50,000 entries as favorites took 5 to 8 seconds, now half a second at most. The
  image combiner makes one preview at a time instead of one for every step of an arrow.
- **Custom uploaders that show their answer** (`{outputbox:...}`) no longer end as an error. A preset
  of effects with a "/" in its name is packed under that name.
- **A capture of a Retina screen keeps its size**: opened in Preview, pasted into a letter or put on a
  slide, it was twice as large as on the screen. It says now how dense it is, as the Mac's own
  screenshots do, saved, uploaded or copied. The image editor keeps that, and "Pin to screen" goes by
  it for files and for the clipboard.
- **A copied picture is a PNG on the clipboard**, which some programs ask for; until now there was
  only a TIFF. Copying the picture of a 5K screen holds the windows up a fifth as long. (Mac)
- **New: a scrolling capture can be stopped on the screen**: a small bar beside the area says how
  large the picture is by now and has "Stop", and Escape does the same from any program. The
  window is out of the way while it captures, so a page that never ends ran on for whoever had no
  shortcut for it. Stopped, it keeps what it has.
- **A scrolling capture leaves out the pictures pinned over the page.** (Mac)
- **"Open Modlight when you log in" can be switched on.** The box was grey for everybody who had
  never used it, with an untrue reason beside it. Allowed in System Settings, the page says so as
  soon as you are back. (Mac)
- **A recording keeps its microphone.** Whoever opened the recording options while the headphones
  were in their case had "None" from then on, and recordings without sound. What is not there stays
  chosen and is marked "not connected".
- **A new shortcut is typed without surprises**: Cmd+Shift+2 opened the Upload tab instead of being
  taken, and all shortcuts stayed off when another program came to the front meanwhile. A shortcut
  that cannot be had says which row has it, and "Oemcomma" is "," now.
- **Names and texts in Chinese, Japanese, Korean, Arabic, Hebrew, Thai and Hindi** are written, with
  a font of the system. They were rows of boxes.
- **Long menus scroll**: with more than about 20 folders the last ones and "New folder" in "Move to
  folder" were out of reach.
- **"Follow system accent color" follows it.** It only took the colour's picker away.
- **"Minimize to tray on start" works on a Mac.**
- **Settings that cannot be saved say so** (a full disk, a folder without permission). They were gone
  with the next start, without a word.
- **Another account, another library**: after signing in as somebody else the account page, the
  folders to choose from, the folders of My space and the window with duplicates stayed those of the
  account before. "About" went on "Checking for updates..." with nothing asked.
- **After a backup or a reset with another theme** no part of the app stays in the old one, and after
  a change of the language neither do the storage figure, the Server tab and the app's own menu. The
  system's questions about the camera and the microphone are in Polish on a Polish Mac.
- **Dates and sizes follow the region**, also for American English with Poland as the region. (Mac)
- **Cmd+W closes the window in front, Cmd+M puts it into the Dock**, as everywhere on a Mac. The arrows
  Up and Down turn a number in the settings, and Escape empties their search before it closes them.
- **Smaller ones**: "Open" on the Paths page works before the month's first capture; "Screen recording
  options" come to the front when they are asked for again, with the options of the right shortcut;
  one unreadable `.sxcu` among several is named; "Remove password" of a link stays removed when
  something was typed and erased after it; the automatic update checks come back when they are
  switched on again after a "No".
- **The app starts faster**: it ran four of the system's programs one after the other to learn the
  computer's name, the language, the region and whether to go easy on animations. It asks the
  system itself now. The sign-in is read while the window is being made, not before. (Mac)
- **"Duplicates" always leaves a copy.** When the one that was to stay had been deleted on the website
  meanwhile, the button took the last one as well. What you unticked stays unticked after a clean-up.
- **"Undo" in My space can be tried again** when the server did not answer: the notice was gone, and
  with it the only knowledge of where the files had been. A folder that was deleted since no longer
  keeps the files of the others from going back.
- **My space shows what the server has.** Files that had just been trashed or moved came back on the
  grid, one just uploaded vanished from it, a trash emptied in part looked as if nothing had happened,
  and folders and the storage counted wrong when several things happened at once.
- **"Upload from URL" keeps names with accents** and those without quotes around them. Such a file was
  called "download", without an extension.
- **Escape calls off what is being dragged** in My space; the files moved all the same. On an open menu
  it closes the menu and nothing else.
- **My space, smaller ones**: a new name in the order of names keeps the page and the selection, "Move
  to folder" marks no folder for files from several ones, and no notice names a folder that is gone.
- **Image editor: what is drawn goes with the picture.** A border, the frame of a window or "Scale"
  moved the picture away from under its arrows, texts and blurs, so what a blur had hidden was saved
  for everybody to read. Cutting out a strip no longer squeezes texts, balloons and pictures, the tail
  of a balloon goes on pointing at what it pointed at, "Rotate 90°" no longer cuts lines and arrows
  that have a shadow, and the dialog that turns the picture shows them turned.
- **Image editor: "Save" does not write over what it cannot keep.** An animated GIF, WebP or APNG was
  replaced by one still picture; it is saved beside it now. A new picture never takes the place of
  another file with the same name.
- **Image editor: "Cover private data" says "already covered" only of what cannot be read.**
- **New in the image editor**: an annotation copied in one window can be pasted in another. The emoji
  picker searches all groups, not only the one on the screen, and by the names in your language too
  ("serce", "pizza"; Mac), and its groups are translated.
- **Image editor: a drag can be taken back** with Escape. A tool chosen by its key, or a dialog opened
  in the middle of one, no longer leaves half a shape behind. With "Quick crop" off the area can be
  confirmed after the picture was turned.
- **Image editor: undo by what you did.** An inserted picture and the room made for it are one step,
  a text emptied of its words is gone, a click of the pen is a dot, and a small balloon does not grow by
  itself. The tool in hand no longer takes over the options of another one.
- **Effects that did nothing or left holes**: the mosaics and "Pop art grid" no longer have holes, the
  light of "Bloom", "Halation" and "Neon edge glow" fades out instead of ending with an edge, and the
  clear margin of a window is not taken for black. "Ghost trail", the lava border, the scratches of the
  film strip and the shadow of the ornate border were never to be seen. "Exposure" goes in tenths.
- **Image editor, faster**: moving the slider of a blur takes half the time and that of a mosaic a
  quarter (2880 x 1800: 69 instead of 128 ms, 15 instead of 64 ms).
- **Image editor, smaller ones**: a picture of one colour is not cropped away to nothing, previews
  larger than the picture can be scrolled, a picture that cannot be read is named, "Open image" leaves no
  empty window when it is cancelled, and the folder of "Particles" can be chosen.

### Server and panel

- **New: the page of a ZIP shows what is in it**: its folders, to open and close, its files with
  their sizes, how large it is unpacked and whether it takes a password. Nobody has to download it
  to find out. It is as hidden as the file: behind its password, and not in the preview of a link.
- **New: one file out of a ZIP.** A click on a picture or a text in that list shows it, with arrows to
  the next one, and any other file is downloaded alone. A damaged one ends as a failed download, and
  one with a password has a lock beside it.
- **New: the pictures and videos of a shared folder, and of a public profile, open over the page**, one
  after the other with the arrows or a finger. Each used to open as a page of its own, with the folder
  between it and the next. "Back" leads to the folder, the address in the browser is that of the one
  that is open, and whoever looks at one counts as a view of it, as before. The files of your own
  library open like that from their details, where a picture was 400 pixels wide at most.
- **New: one search for everything in the panel.** Cmd+K, on other computers Ctrl+K, or the button
  above the navigation: type a part of a name and it finds files, folders and pages, down to a single
  card of the settings ("2FA" leads to the password and its codes). Enter opens what is marked, Cmd or
  Ctrl with Enter copies the link of a file. On a phone the search is in the bar at the top. A tab of
  the administration has an address of its own and is still open after a reload.
- **New: a link as a QR code**, to scan or to save as a picture: in a file's menu, in the window where a
  folder is shared and in the list of short links.
- **New: Modlight on the home screen of a phone.** The panel installs like an app, with a window of its
  own; "Integrations" has a QR code that leads there and says what to press. On Android it is in the
  "Share" menu of the other apps then: photos and films go to the folder you choose, an address becomes a
  short link, a text a paste. What was shared is shown first, and nothing is sent before you say so.
- **The panel tells a phone what a finger does.** It said to double-click, right-click and drag there.
- **The QR code that switches on two-factor sign-in can be scanned.** No camera read it, and the key
  had to be typed into the phone.
- **S3 with `S3_PREFIX`**: files sent from the panel or the app open, and go from the bucket when they
  are deleted. They were written outside the prefix, and the hourly sweep could abort the uploads of
  other programs in a shared bucket. Files from before open once they are copied from `<id>` to
  `<prefix>/<id>`.
- **S3**: an empty file opens; a cancelled upload leaves nothing behind; the readable original of a
  file that was encrypted or cleaned does not stay in the bucket when it cannot be deleted at once.
- **A refused release of the app leaves the last one in place.** A file that expires was refused, and
  from then on there was no download at all.
- **The last administrator stays one**: two who demoted, suspended or deleted each other at the same
  moment left nobody to administer the server.
- **Quota**: uploads in progress count towards it, so a file that will not fit is refused before it is
  sent, not after. The space of uploads that a crash cut off is given back at the next start.
- **A suspended account cannot finish uploads it had begun.**
- **Nothing is left in the storage** by a paste that failed, nor by a server that was killed while it
  was writing a file.
- **Sizes in the server's settings may have a unit**: `MAX_UPLOAD_SIZE=10GB`, `DEFAULT_USER_QUOTA=1.5TB`.
  Written like that they counted as "no limit", without a word. What cannot be read is pointed out in
  the log at the start.
- **A paste can be 5 million characters long.** From about a million on it was refused with an error
  that did not say why.
- **The panel says why something was refused**: that an address is taken, a folder too deep or the
  account full, and that the server does not answer, in the language of the panel. All of it was one
  English paragraph about "Server Components".
- **A password reset by mail signs the account out everywhere**, as changing it in the panel does.
- **What is left of a build of the app that was never sent to its end** goes after a day. It could take
  4 GB until the next one was sent.

### Tests

- Downloads and lists against a stand-in for yt-dlp, over an app that is closed in the middle of
  them, and downloads from My space against a server that stops half way.
- Captures with private data on them, through everything that is done with a capture; the rules
  against addresses, numbers, passwords and keys of many kinds, and against what only looks like one.
- My space against a server that answers late, loses an answer or refuses in the middle.
- The image editor as it is used, with the mouse and the keys; the effects on clear margins, and
  what is drawn after every change of the picture's size.
- The server's bucket with a prefix, against a real MinIO and against a stand-in that refuses things.
- The panel: galleries, archives, QR codes, sharing and the search as they are used. Its tests wait longer on
  a busy computer when they are told to (`PATIENCE=10`).

## 0.14.0 (2026-12-23)

### App

- **New: one search for everything in the app**: Cmd+K (Ctrl+K on Windows), or "Search" above the
  tabs of the Graphite skin. A few letters find a command, a setting by its own name, a page of the
  settings, a folder of My space or a tab; Enter does it or goes there, and the setting is framed on
  its page for a moment. What can be switched on and off is switched in the list. The last row looks
  for files with that name.
- **The search in the settings window finds single settings**, not only the pages: "JPEG quality"
  found nothing. They stand under their page, and a click opens the page at the setting.
- **New keys in the main window**: Cmd+1 to Cmd+6 for the tabs and Cmd+comma for the settings (Ctrl
  on Windows).
- **A window that is open already comes to the front when it is asked for again**: the settings,
  About, the debug log, signing in, the windows for text, addresses and the clipboard, auto capture.
  It stayed behind the others, as if nothing had happened.
- **New: a folder of My space can be moved into another one**: with "Move to folder" in its menu,
  or dragged onto another folder, onto one of the path above the files, or onto "All files", which
  is the top level. "Undo" in the notice, or Cmd+Z, takes it back.
- **Moving files can be undone**, each to the folder it was in.
- **Files sent together leave all their links in the clipboard**, one per line, in the order they
  were given. Only the link of the file that was done last was there.
- **Watched folders** upload what a browser downloads into them, and what a program first saves
  under another name (both get their real name in the end, which nobody noticed). A document that is
  saved again is not uploaded again with every save, and a file on a slow disk is not given up.
- **"Stop" stops at once**: a task that waits for an answer, a download from an address, the
  program of an action. After "Stop all uploads" the questions about the other files still came up
  one after another.
- **The program of an action holds nothing else up.** Four pictures left open in Preview stopped
  every upload, download and sign-in, and one was enough to keep the app from quitting.
- **"This file already exists" overwrites only when it is told to.** Closing the window did, and so
  did a new name that another file had already.
- **What was not sent is not lost.** A paste was gone when the sign-in window was closed, and a
  picture when the app quit over a question about it. They are kept in the screenshots folder, and
  "Retry" sends them. An upload you decline is "Cancelled", no longer "Upload failed" in the notice
  and "Done" in the list, and failed and cancelled ones stay on the Upload tab.
- **"Shorten URL" says when it was refused.** It ended as "Done", with the long address copied.
- **A shortcut is not lost by a click.** A click on its key and then elsewhere removed it; now the
  key stays, and Esc removes it.
- **Shortcuts that could not be typed can be**: Cmd+Shift+1 (one of the app's own), and
  `/`, `;`, `\`, `[` and `]` with Shift. On a German keyboard another key was taken than the one
  that was pressed.
- **The image editor opened by a shortcut goes by the settings of that shortcut**, and so does
  "Retry" for a file from its watched folder.
- **A "%" in the title of a window is a percent sign** in the name of a capture. "50%unit" put the
  name you sign in to this computer with into the name of a public file. And a title that begins
  with a dot (".zshrc") no longer makes a file that Finder does not show.
- **Your own copy formats** are offered for every link, not only for those that end in the name of a
  picture, which Modlight's do not. Those that would show a broken picture are left out.
- **A click on the picture opens it in the image viewer**, in the windows before and after an
  upload, after a capture and of the clipboard.
- **Escape closes an open list or menu**, and not the whole window around it: a paste went with it.
- **"Upload from URL"** takes addresses that end in a slash or a question.
- "Screen color picker", "Text recognition (OCR)" and "Scrolling capture" in the tray's menu no
  longer bring the main window over what is to be picked, read or scrolled. "Disable hotkeys" given
  to a shortcut while they are off works at once, and a removed shortcut leaves its key to the one
  that waited for it.
- **Folders inside folders stand below their own.** The list on the left and the menus showed
  them by name alone, so "Rome" out of "Holidays" stood, indented, below "Projects".
- **New: a file in My space can be renamed**: in its menu, with the pencil in its details or with
  F2, which renames a folder too. The link stays the same, and the extension stays what the file
  is. It needs a server of this version; an older one is told apart, and the app says so.
- **New: the account page tells when the settings were last synchronised**, and has a button that
  does it at once. It says as well when the server cannot be reached, refuses, or holds the
  settings of a newer version, and that newer settings wait until the settings are closed. All of
  that was in the debug log alone.
- **New: a folder can be uploaded with its folders.** The app asks: the same folders in Modlight,
  or all the files together, as it was until now, and can do the same every time (also in
  Settings, Advanced, App options). Folders that are there already are used. The windows no longer
  stand still while a folder with many files is read.
- **A text file goes to the folder it was dropped on.** Text files (`.txt`, `.json`, `.cs` and so
  on) and typed texts went to the account's default folder, and the notice named the folder they
  were not in.
- **What Finder and Explorer hide in a folder** (`._photo.jpg`, `Thumbs.db`, `desktop.ini`) is not
  uploaded with it; until now only `.DS_Store` stayed out, and only on a Mac.
- **Every search finds words without their accents**: "zolw" finds "Żółw" and the other way
  round, in My space, the history windows, the settings, the list of effects and the metadata
  window.
- **Thumbnails and downloads work with "leave my tag out of links".** With that setting of the
  account My space showed no thumbnail and "Download" failed for every file. It needs a server of
  this version.

### Server and panel

- **New: a folder can be moved into another one**: with "Move to…" in its menu, or dragged onto a
  folder, in the list and in the sidebar, onto one of the path above, or onto "Your folders", which
  is the top level. The window offers only places the folder can go to.
- **Moving can be undone**: files go back each to the folder it was in, a folder to its place.
- **"Day 2" stands before "Day 10"** in every list of folders.
- **New: a file can be renamed**: from its menu, from its details and with F2 (as folders are).
  Its links stay as they are, and whoever has one sees and downloads the new name. The extension
  stays. A file renamed by an administrator is in the log. For programs: `filename` of
  `PATCH /api/uploads`.
- **Searches find words without their accents**: the library, its API, the files of an account in
  the administration, the log, the accounts and the folders a file can be moved to. On an account
  with 100,000 files a search still takes less than a tenth of a second.
- **New: a dropped folder can keep its folders.** The panel asks: the same folders, or all the
  files together, as it was until now. Folders that are there already are used, so an upload that
  broke off goes on in the same place. The upload page can pick a folder, too, not only take a
  dropped one. End-to-end encrypted files go together as before: the names of their folders would
  not be secret.
- **What Finder and Explorer hide in a folder** (`.DS_Store`, `._photo.jpg`, `Thumbs.db`,
  `desktop.ini`) is not uploaded with it.
- **Old text files can be read.** A text from an older Windows, a CSV from Excel or the subtitles
  of a film showed "Za���" instead of "Zażółć" on its page and in the card of its
  link. Windows-1250, ISO-8859-2, Windows-1252, Windows-1251 and UTF-16 are told apart; the file
  itself stays as it is. Subtitles (`.srt`) show their text; their page only offered a download.
- **The way back to the panel lies over nothing.** On a phone, and in any window narrower than
  1290 pixels, it covered the left end of the "Source" switch above a text, the buttons of a PDF
  and the first line of an encrypted text. Pressing "Source" led to the panel, or to its login.
- **A one-time file can be downloaded.** Opening its page used up the only view, and then
  "Download", "Open original", the player and the frame of a PDF answered "not found" to the very
  person who had opened it. Whoever took the last view keeps the file for six hours. And one
  visit is one view: a sound counted twice, a PDF three times.
- **A public folder no longer uses up the one-time files in it.** Files with an expiry or a view
  limit are not listed in public folders, on profiles and in their ZIP, as the window where a
  folder is shared has always promised. The tile of a one-time picture was its only view.
- **A private file does not give itself away.** With "leave my tag out of links", the address of a
  private, expired or used-up file led to its owner's tag; it is "not found" now, like any other.
- **"Tidy up loose files" fills the folder that was named.** Files meant for "Документы" went into
  "Фото", and with "C++" into "C".
- **The window where a folder is shared tells the truth**: after the switch it still said "Only you
  can see this folder", or offered the link of another folder with the same name.
- **Moving files**: a selection from several folders can be dropped on any of them (on the folder of
  the grabbed one nothing happened); a file moved out of "All files" stays in that list; "Move to
  folder" shows how many files each folder has, not 0.
- **The buttons of the kinds count what is listed**, in a folder and beside a search, not the whole
  library. "Today", "7 days" and "30 days" begin at the reader's midnight. Names are in the order
  of the alphabet ("apple" before "Zebra", "łąka" beside "laka").
- **"Upload" over an open folder uploads into it**, an empty "Unsorted" no longer says that there are
  no files yet, and deleting the open folder leads to the folders, not to "Page not found".
- **A change through the API that is refused changes nothing.** `PATCH /api/uploads` and
  `PATCH /api/folders` wrote one field after the other until one was refused.
- **Code copied from the page of a file runs**: every empty line had an invisible character in it.
- **An account can be deleted only once the window has said what it holds.**
- A paste called "Документы" keeps its name (it was `-.txt`), and the paste editor counts lines
  and characters in proper Polish.
- **"You already have this file" was not asked about the first files dropped or pasted** after the
  panel had been opened: they were on their way before anything could ask.

### Tests

- Folders and names: the rules for moving and renaming against a real database (a folder into
  itself, too deep, somebody else's, two at once), the panel as it is used, with its undo, and the
  app against a stand-in server, an older one too.
- The search for everything: every command, setting and page is found by its own name in both
  languages, and leads where it says.
- Watched folders on a clock of their own and with the system's real events: names given in the
  end, documents saved over, slow disks.
- Tasks: stopped in every state, a program that does not end, an app that closes over a question.
- Tests that measure time count the processor time of their own thread, so that a busy computer
  does not fail them.

## 0.13.0 (2026-12-23)

### App

- **New: the image editor covers private data by itself.** One press (the crossed-out eye beside
  the strength of Blur and Pixelate, or the menu of the canvas) finds e-mail addresses, telephone,
  card, account and document numbers, computers' addresses, passwords and keys in the picture and
  covers them with the chosen effect, strongly enough for nobody to read them back. Undo takes it
  back in one step, and each cover can be moved or deleted. The picture is read on this computer.
  Look it over before you share it: what the system's text recognition misses stays visible.
- **The menu of the editor's canvas scrolls** in a window lower than the menu; its last lines were
  out of reach.
- **"Reset settings" stays reset.** With two computers on one account the other one sent the old
  values back within a quarter of an hour; the same after restoring a backup. And the pages of
  the default task settings (General, Image, Capture, Upload, Tools, Advanced) travel between
  computers whose settings came from the Windows app: they never did. After this update the next
  change on one computer brings its pages to the others. Microphone, camera, a custom FFmpeg
  command, the custom area and window and the actions stay on their computer.
- **Download tab.** A link with several files uploads all of them, not the last one alone, and
  after a failure those that came down. A YouTube playlist or channel is its first video, as the
  tab promises, not everything there is. The same video in another quality says that the file was
  there already (the row said "1080p, Completed" and sent the old copy). "Cancel" clears the
  unfinished files away. "Update and try again" works with a yt-dlp from Homebrew. yt-dlp is
  checked once a day, not once a start.
- **Signing out of YouTube is final**: at the end of a running download yt-dlp wrote the session
  back.
- **"Sign out" signs out while the sign-in window waits** for the browser; it did nothing, and
  Settings showed the account as gone.
- **Uploads that wait** go on after signing in again with a new token, and follow the account to a
  new tag chosen on the website; they waited for ever.
- **Components.** A server that never answers no longer holds a download, and every one after it,
  until the app is closed. An interrupted download goes on when the disk has room for the rest. A
  recording starts once FFmpeg is there, also when the window was open for something else.
  "Check now" says when it checked, or that nobody answered.
- **"Automatically check for updates"** works at once when a reset, a backup or another computer
  switched it on.
- **A skin** tried on and taken back at once stayed on the account, and one that this version does
  not know was overwritten at the next start.
- **An export that fails keeps the old backup**, and settings that cannot be read are an error, not
  a backup without them.
- **A diagram kept inside a PNG** (draw.io, Excalidraw) is not sent to a custom uploader that wants
  pictures without their metadata: it went out as a plain picture, without the diagram.

### Server and panel

- **New: a log for administrators.** Administration has a tab that says who changed accounts,
  settings and other people's files, when and from which address, the newest first, with a search
  and a filter. The server had been writing much of it down and showed it nowhere. Written down
  from now on, too: who made somebody an administrator, suspended them, changed their limit, tag
  or permissions, deleted an account or orphaned files, and every API token made or revoked.
- **New: help for somebody who lost the phone and the backup codes.** An administrator can switch
  off the two-factor authentication of an account in its edit dialog; the person is told by mail.
  It took somebody with access to the database.
- **Revoking an API token asks first**, and says what stops working. One press beside "Narrow" cut
  a program off for good.
- **"Replace this file" does not lose anything.** A recording with the microphone on a track of its
  own (OBS, NVIDIA) came out without it, one with sound that MP4 cannot hold came out silent, and
  an upright one turned into MKV lay on its side, with the original gone. All tracks come along,
  and what cannot is refused with the reason.
- **A link that was withdrawn stops working everywhere within five minutes.** Caches (Cloudflare, a
  browser) were allowed to hand out a hidden, deleted or locked file for up to a year.
- **A dropped folder comes in whole.** It ended without a word at the 500th file. More than 5000 at
  once are refused, with a message, and what could not be read is named.
- **Files that waited to be sent do not go to somebody else's account** when another person signs in
  on the same computer; signing out during an upload asks first.
- **Uploads.** One that takes more than a day is no longer thrown away while it is being sent; one
  picked up again goes to the folder it was dropped into now; one whose folder was deleted
  meanwhile is kept. The dock says why a file did not arrive ("Not enough room left on your
  account"). The same file can be sent again.
- **Trash and duplicates.** Emptying the trash no longer takes a file that is being restored; "Delete
  forever" says when the storage would not; cleaning up duplicates from a page left open cannot
  take the last copy.
- **A download carried on after the file was replaced** starts over; it was half of one file and half
  of the other.
- **A storage that does not answer for a moment** is an error that passes (503), not "Not found".
- **"Remove metadata"** leaves TIFFs with layers and diagrams kept inside a PNG (draw.io, Excalidraw)
  alone; it flattened them. The end-to-end mode no longer sends the names of a folder's files in
  the clear.
- **A server with several addresses**: the panel shows private pictures on every one of them, and its
  thumbnails do not use one-time links up.
- **Photos and recordings held upright** have the size they are shown in. HEIC, SVG and PSD files have
  a mark in public folders, lists and the trash, not an empty rectangle.

## 0.12.0 (2026-12-23)

### App

- **The editor's effects take about half the time** and give the same pictures, byte for byte.
  All 230 of them on a 2880 x 1800 picture: 4.1 s instead of 7.8 s (a Mac with 16 cores), and
  3 of them above a tenth of a second instead of 19. The dots, stitches and letters an effect
  draws by the thousand are worked out on every core together, not one after another.
- **New: a recording has an icon of its own in the menu bar** (on Windows in the notification
  area), with the time beside it. A click stops the recording; the right button has Pause, Restart
  and Abort. While a GIF or a WebP is being made it shows how far that is, and the menu can abort
  it: until now only a hotkey could.
- **Region capture: a click on the toolbar is only that.** With a window under the bar, choosing
  the ellipse captured that window at once, and a right click there cancelled the capture. An area
  drawn while the middle button went over to the tools no longer sticks to the pointer.
- **The scrolling capture gets to the end of a page** that took its time once (it had 400 rows of
  1000 and called that a success), and ends where something on the page moves: it went on for
  good, or added the last rows again and again.
- **Recording.** The buttons and the clock of a recording of the whole display are on the display;
  they were below its edge, and only the recording key could stop it. A set length goes on
  counting after a pause: 10 seconds paused after 4 were 14. The clock shows hours. While a GIF,
  a WebP or an APNG is being made the frame and the clock no longer come back, with an Abort that
  threw the finished recording away. Dragged by its timer the area follows the pointer (it went
  half as far, trembling).
- **A capture that macOS refuses says so** and offers the settings, also a transparent region, an
  area for the task settings or for auto capture, and a scrolling capture: nothing happened.
- **Sizes.** An area of 400 x 300 is 400 x 300 on a Mac, not 401 x 301, and the label says what
  the picture has. At the edge of a display "active monitor" takes that display, not the next one.
- **Auto capture waits for an area being chosen**; it photographed the darkened screen.
- **Pinned pictures** stay where they are put: after a drag they trembled between two places. And
  "Topmost" can be switched off.
- **"Pin to screen" after a capture shows it at the size it had.** On a Retina display it was twice
  as large. The same from the editor a capture opened and from the capture's notice.
- **"Retry" sends a failed upload where it was meant to go**: into the same folder, with the
  settings of the same hotkey. It went to the default folder with the default settings.
- **Auto capture leaves the desktop's icons out** when captures do (on a Mac).
- **"Scan region" and the pin's "Select region"** no longer leave their window grey for good when
  another capture was taking its picture just then.
- **A list that is switched off shows what is chosen in it**, not an empty box: the corner of the
  notifications, the sound encoder of a GIF.

### Server and panel

- **New: short links can be found and changed.** The page has a search (by address and by
  destination, "święta" too), a filter (working, expired, with a password), five orders and 30
  links at a time: with 3,000 of them it was 828 KB for every one that was made, now 8. The
  pencil beside a link changes its destination, its expiry and its password; the address stays,
  because other people have it. Links that have expired can be deleted together (the panel asks
  first); nothing ever removed them, and each kept its address taken. On a phone the buttons of a
  link are under it, as large as a finger needs.
- **A domain for short links** (`SHORTLINK_URL`): the panel shows and copies the short address,
  without `/s/`. A link or an account called `iconic` or `apiary` opens there; a code that began
  like one of the site's own files did not.
- **A password of spaces only is refused.** It made a short link that anybody could open.
- **Every word can be read in every skin**, light and dark, on a phone as well. In Windows 98
  the chosen row of the menu was black on navy and its icon could not be seen; "Off", "Active"
  and "25% free" were pale yellow and green on white in every light mode, the names of the
  menu's groups and the numbers beside them grey on grey. The area to drop files on has the
  skin's colours; it was the same grey box in all fifteen.

### Tests

- Panel: the contrast of every skin's words is worked out from the stylesheets, with every
  surface they stand on.
- Short links: the server's search, order and paging against a real database, and the page as it
  is used (search, filter, edit, delete those that have expired).
- Captures and recordings: a toolbar over a window, a page that loads slowly or has something
  moving on it, the place of the recording's buttons on every kind of display, a set length with
  pauses, areas of a fixed size on whole pixels, "active monitor" at a display's edge.
- The recording's icon: what it shows and what its menu does in every state; the scale a capture
  is pinned at; a retry into the folder the upload was meant for.

## 0.11.0 (2026-12-23)

### App

- **New: files from Finder can be dropped on a folder** of My space, on its tile or in the list
  on the left, and go there. The words over the window say which folder they would go to; it
  was always the open one.
- **New: "Open With" and the Dock icon** on a Mac. A picture opened with Modlight, or dropped
  on its icon in the Dock, opens in the image editor, any other file is uploaded; a double click
  on a `.sxcu` or `.sxie` imports it. "Edit with Modlight" is in Finder's Services for
  pictures, beside "Upload with Modlight".
- **"One-time link" on a file somebody had opened ended the link at once.** A view limit counts
  from now on, and its window shows what is left.
- **Captures that got lost or mixed up.** An action that converts pictures, with one file name
  for a day: the second capture was deleted and the first one uploaded again. An action after
  "Annotate" sent the original without what was drawn over it. A thumbnail with no suffix took
  the place of its picture. A window title longer than a file name may be, or a "/" typed into
  the name, left no file, or one in another folder.
- **Settings brought back from a backup, and "Reset settings", stay.** Signed in, the account's
  old settings replaced them within a minute; now they go to the account and the other computers.
- One damaged value in the settings file no longer resets everything beside it: uploads that
  had been switched off went out again.
- **On a Mac `~/Pictures/Shots` is the folder at home.** Captures went into the app itself, and
  into the Trash with it at the next update. An application (Preview, Pixelmator) can be an
  action; it was skipped without a word.
- An action whose program is gone or fails says so. "Scan QR code" and "Save thumbnail" work
  without "Save image to file", "Show after upload window" without the notice.
- An upload that waits for the server is no longer listed as "Cancelled" as well, with a "Retry"
  that sent it twice. A recording takes one number of the counter, not two. Auto capture counts
  the pictures it took and stops when macOS refuses the screen.
- Custom uploaders: files from before ShareX 13.7.1 with a regular expression gave a cut link,
  `{json:$[0].url}` an empty one. In the menu bar "Q&A" was listed as "QA". Fewer "Recent tasks"
  kept the oldest ones.

### Server and panel

- **A changed password shuts the door.** Links for a new password or an invitation sent before
  still worked after the address or the password was changed; whoever knew a file's old password
  still got in for a day. (Everybody who had unlocked a file types its password once more after
  this update.)
- **"New accounts must confirm their address" locked everybody out,** the administrator who
  switched it on first. Existing accounts are left alone, as the page says.
- **Two public folders of the same name** shared one address and one of them could not be
  opened. Correcting a capital letter in a name broke the link that had been sent. A folder
  could not be deleted when one in it had a namesake one level up.
- **Two-factor sign-in**: "Enable" in a tab left open replaced the authenticator in use;
  switching it off forgets every trusted device, not one.
- A view limit counts from now on and the dialog shows what is left; asking whether a link works
  (`HEAD`, a chat's preview) uses up no view and is no click. The owner can open a file whose
  link is over.
- A panel on a second address of `APP_DOMAINS` can change passwords and set up two-factor
  sign-in ("Invalid origin"). Ten people signing in from one office no longer shut it out for a
  quarter of an hour.
- An expired invitation can be sent again; one that could not be sent leaves the old link
  working. Confirmation mails are in the reader's language, and a refused one is said.
- A new paste with "Private by default" on says that nobody else can open it. Forms no longer
  hang when the server does not answer, and refusals are in the reader's language. On a phone
  the names of tokens and links and the state of an account can be read.
- "Święta 2026" makes the address `swieta-2026`, not `wi-ta-2026`. A deleted account leaves no
  pictures on the disk; a profile answers under its earlier tag.
- The name of a file sent from a Mac is stored with its accents as other systems write them:
  "Zdjęcie.png" looked torn apart on Windows and was not found there.

## 0.10.0 (2026-12-23)

### App

- **New: My space with the keyboard.** The arrows go through the folders and the files, Shift
  stretches the selection, Enter opens, Space shows the details, which then follow the arrows;
  Cmd+C copies the links of what is selected, Cmd+R refreshes. Down leads from the search field
  into what was found, and going up a level marks the folder one came from. The arrows and
  Escape work in the details as they were meant to: the panel never got the keyboard.
- **New: the whole library as one ZIP**, its folders as directories: a right click on the empty
  part of My space. The files that are in no folder, and the folder that is open, too.
- **New: photos from an iPhone** (HEIC, HEIF) and AVIF and JPEG XL files open in every tool, in
  the image editor, in the history and in the notices. The open panels did not let them be
  chosen.
- A photo taken with the phone upright no longer opens on its side in the image editor and in
  the background remover.
- **New: a closer look in the image viewer.** A pinch, Cmd and the wheel, + and - enlarge the
  picture; a drag or two fingers move it; 0 fits it again. A pinch scales a pinned picture too.
- **History:** Shift and the arrows, Page Up, Page Down, Home and End move through the list and
  stretch the selection, Space shows the picture, Enter answers the question about deleting.
  After a deletion the next entry is selected and the pictures stay where they were: the list
  went back to the top, where a second Delete took the newest entry.
- **The image editor with the Background panel open** keeps up with the hand: a frame while
  something is drawn or moved on a full screen takes 1.5 ms instead of 65, a step of the
  margin, corner or shadow sliders 13 instead of 110, saving and copying 22 instead of 139.
- **Image effects no longer hold the editor's window.** The sliders move at once and the
  picture follows when it is ready; a third of the effects held everything for over a tenth of
  a second on a full screen, some for a second, with every step. What is applied, copied or
  saved is always what the sliders say.
- **New in the editor:** Cmd+plus, Cmd+minus, Cmd+0 (100 %) and Cmd+9 (the whole picture) zoom.
  In a narrow window the bar of tools scrolls, with an arrow at the end that has more: up to
  half of the tools could not be reached. A pasted annotation appears where one looks, the next
  one beside it. A new balloon and its text are undone together.
- The start screen no longer opens the picture of an address that was cancelled for another.
- **Errors say what is wrong, in the app's language.** "failed to lookup address information:
  nodename nor servname provided, or not known" is now "The server's address was not found.
  Check the internet connection and the address."; the same for a server that is off, a
  connection that broke, a bad certificate, a full disk, a file one may not open and a damaged
  picture.
- An annotation with a shadow that reaches past the visible part of the picture is drawn in its
  place; it was up to a pixel beside it and moved while the canvas was scrolled.
- Renaming a file selects its old name, and "photo" can become "Photo". An import of a folder
  leaves out what the Finder hides (`.DS_Store`, `._photo.png`).

## 0.9.0 (2026-12-23)

### App

- **New: a search in My space** (Cmd+F), through the files of every folder or of the trash,
  by one or more words of the name or by the code of the link. **New: an order** for them:
  newest, oldest, largest, smallest, by name, by views.
- **New: "Undo"** in the notice about files that went to the trash (or Cmd+Z).
- Refresh keeps the page, the place on it and the selection. Coming back to the window brings
  the files up to date: what was sent from another computer is there without a Refresh.
- **Region capture:** Cmd+V puts the clipboard's picture on the capture, "Pick color from
  screen" and the stickers work, a right click removes a drawing as the settings say, and
  colours and sizes chosen there are remembered. A click on the toolbar no longer draws on the
  desktop under it, the stickers' button no longer blocks every other tool, and C and U no
  longer crop the screen.
- **Image editor:**
  - A click on a bar reached the picture under it: the selection was lost before its colour
    could be changed, a step appeared under the button, the tick of the crop tool did nothing.
  - A text that gets a larger font or more words is no longer cut off, nor in a picture made
    smaller. Text under a highlighter and pictures put into another picture stay sharp.
  - Escape closes the open colour or text box only, not the editor. A colour can be typed into
    its field. The colours of the effects can be picked from the screen.
  - Cmd+Shift+C copies the drawing, not the whole picture. "Flatten" with a background open
    no longer frames the picture twice, and a chosen ratio is that of the saved picture.
  - Faster on a picture as large as the screen: drawing a rectangle 87 ms a frame, now 4;
    saving 202 ms, now 123.

### Server and panel

- A search looks for every word, in any order ("invoice may" finds `invoice_2026_may.pdf`), and
  finds Polish letters in names that came from the Finder.

### Tests

- The editor and the tools of a region capture are used as a person does it, with clicks and
  keys (`modlight-editor/tests/in_use.rs`, `modlight-app/tests/capture_tools.rs`).

## 0.8.0 (2026-12-23)

### App

- **New: a file that is on the server already is not sent a second time unasked.** The app
  asks before it uploads a file you chose, dropped or pasted, shows the one that is there and
  offers its link at once, a second copy, or neither; the same for all that still wait, if you
  like. The switch is under Advanced, App options.
- **Polish everywhere:** the settings of all 230 effects of the image editor, the buttons of
  the history windows and the quick tasks were English in the Polish app.
- **Every word can be read.** In the light Deco and Riso skins the tabs were black on navy
  blue, in others the chosen tab or a warning was nearly as pale as the page. Labels that did
  not fit in Polish have the room they need, and a list opens as wide as its longest entry.
- **Small windows:** made as small as they go, the image combiner, both history windows, the
  editor's start screen, the window after an upload and the download page hid or cut a part
  of their controls. Everything has its place now.
- **The wheel and the trackpad:** scrolling a settings page changed the numbers that passed
  under the pointer, and saved them. A short swipe turned thirty pictures in the image viewer
  and blew a pinned picture up to 500 %; it is a step or two now.
- **Fixed, uploading and My space:** a folder with links in it (every Mac app has them) was
  uploaded with each file up to three times. "Empty trash" deleted a file somebody had put
  back in the meantime. Several chosen files could not be dragged onto a folder. "Move to a
  new folder" did nothing when the list had changed while the name was typed. Deleting page
  by page left files out. Files with very long names could not be downloaded, and a download
  that waited for the server was thrown away after a day.
- **Fixed, the keyboard:** Enter with the focus on "Cancel" uploaded, deleted or overwrote.
  It presses the button that has the focus, and that button is marked.
- **Fixed, history:** a rename or a deletion that had failed was shown as done; Shift+click
  after a search chose the wrong rows and "Delete" took them; an import could double entries.
- **Fixed, tools:** a scrolling capture ended at a blank part of the page, and without the
  system's permission it took the first view and said that all was well. A preset made in one
  window of the image effects was lost when another saved, and "Save" could write another
  picture than the one shown. The colour picker ended in another colour than was typed.
  Names with Polish letters are found and sorted as they should be, however the Finder wrote
  them. Tools that could not read or write a file say so.
- **Fixed:** the menu of quick tasks opened beyond the edge of the screen when the pointer
  was near it.
- **Faster:** marking 500 entries of the history as favourites takes a hundredth of a second
  instead of three; saving from the image effects waits for nothing.

### Server and panel

- **Fixed:** a refusal decided before the whole file had arrived (no room, an upload that is
  gone) reached the browser or the app as a broken connection when the file was sent in
  parts or was larger than 256 MB. The reason arrives now.
- Checksums of whole files are taken six times faster on ARM machines (a Mac with Docker, an
  ARM server).
- Administration: a storage limit switched on and left empty was saved as "no limit". The
  field now says how much the entry is, so that "5" is not taken for 5 GB.

### Tests

- The suites that need a running server can use this repository's own
  (`MODLIGHT_QA_SERVER`, `app/docs/PORT.md`).
- Every screen is read in all 15 skins, light and dark, in both languages, and in windows as
  small as they go: no word cut short or too faint, no English left on a Polish screen
  (`modlight-app/tests/words.rs`).

## 0.7.9 (2026-12-23)

Every setting does what it says, or is not there. Some thirty of them were stored and read by
nothing.

### App

- **Proxy:** the proxy page works, for uploads, downloads and everything else the app asks
  the network for: none, your own (HTTP or SOCKS), or the system's.
- **Region capture:** Shift draws a square, Option (Alt) snaps to your sizes, Space carries
  the area. The square magnifier, its pixel size, the crosshair, your own information text and
  the frames per second follow their switches.
- **Captures leave out** the desktop icons, and the Dock (the task bar) from pictures of a
  window.
- **New:** the progress of uploads on the Dock icon; a hotkey that opens the app's menu at the
  pointer; links in the browser you name; the captures directly in the tray menu. On a Mac the
  tray icon comes and goes with its switch, without a restart.
- **Windows** (not run on a PC yet): controls inside windows are found in region capture, the
  window's shadow reaches as far as set, a white tray icon for a dark task bar.
- **Gone:** settings nothing reads, the page "Main window and tiles", and the question which
  image editor to open, whose answers opened the same one. Their values stay in the file.
- **Fixed:** cards that reached out of the settings window in Polish.
- A backup cannot bring a browser of its own that every link would then be opened with.

### Server and panel

- Pages of a large library open faster: the search for duplicates behind each of them takes
  21 ms instead of 120 with 100,000 files.
- The ZIP of a public folder is no longer cut when one of its files is missing from the
  storage. What is missing is named in the archive and in the log.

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

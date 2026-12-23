# ShareX as a client

[ShareX](https://getsharex.com) can send its screenshots, text and files to this
server and shorten links with it. That is optional, off until somebody imports a
configuration, and separate from the Modlight desktop app. Two ShareX "custom
uploaders" cover it, each with a token of its own:

| | Uploads | Short links |
|---|---|---|
| ShareX destination | image, text and file uploader | URL shortener |
| Request | `POST <server>/upload`, multipart | `POST <server>/api/shortlinks`, JSON |
| Token scope | `upload` ("Upload only") | `links` ("Short links only") |

`<server>` is the address the account publishes on (Settings, Link domain).

1. [From the panel](#1-from-the-panel)
2. [Uploads by hand](#2-uploads-by-hand)
3. [Short links by hand](#3-short-links-by-hand)
4. [Values ShareX would interpret](#4-values-sharex-would-interpret)
5. [ShareX versions](#5-sharex-versions)
6. [Limits](#6-limits)
7. [Security](#7-security)
8. [When something does not work](#8-when-something-does-not-work)

## 1. From the panel

Panel, **Integrations** (Integracje), section ShareX:

- **Download ShareX config**: everything (images, text, files) to the account's
  default folder; ShareX copies the page link.
- **More options and short links**:
  - *Uploads*: what ShareX sends (images, text, files), the folder, which link
    it copies, the token's name.
  - *Short links*: a second file for ShareX's URL shortener.

Every download makes a new token and writes it into the file. The tokens are in
the list on the same page, where they are revoked.

Double-click the `.sxcu` file. ShareX asks whether to set the uploader as active
for what it can send: **Yes** switches those destinations to this server, **No**
only adds it to the list (Destinations, Custom uploader settings), **Cancel**
imports nothing. Short links are then made wherever ShareX shortens addresses:
*Upload, Shorten URL*, or *After upload tasks, Shorten URL*.

The dialog of a new token under **Advanced** offers the same files, but only for
a token that may go into one (`upload`, `links`).

## 2. Uploads by hand

In ShareX: Destinations, Custom uploader settings, New. Or save this as
`modlight.sxcu` and double-click it:

```json
{
  "Version": "16.1.0",
  "Name": "Modlight",
  "DestinationType": "ImageUploader, TextUploader, FileUploader",
  "RequestMethod": "POST",
  "RequestURL": "https://files.example.com/upload",
  "Headers": { "x-api-key": "<token>" },
  "Body": "MultipartFormData",
  "Arguments": { "folderId": "<folder id>" },
  "FileFormName": "upload",
  "URL": "{json:url}",
  "ThumbnailURL": "{json:raw_url}",
  "DeletionURL": "{json:deletionUrl}",
  "ErrorMessage": "{json:message}"
}
```

| Field | Value |
|---|---|
| Destination type | any of image, text and file uploader |
| Method | `POST`, nothing else |
| URL | `<server>/upload` or `<server>/api/upload`. `https` when the server has it, and no slash at the end: a 301 or 302 turns the upload into a `GET`, and the others (307, 308: this server's own answer to `/upload/`, most proxies' `http` to `https`) are sent again by some ShareX versions and not by others |
| Headers | `x-api-key: <token>`, or `Authorization: Bearer <token>`. The token is checked before the file is read, and uploads of any size the account allows are taken |
| Body | form data (`multipart/form-data`). Binary, JSON, XML and URL encoded bodies are refused |
| File form name | any name; the server takes the first file part. It must not be empty: a text upload without one sends no file |
| Arguments | both optional, below; other names are ignored |
| URL | `{json:url}` the page, `{json:raw_url}` the file itself, `{json:copy_url}` whichever of the two the account chose in its profile |
| Thumbnail URL | `{json:raw_url}` |
| Deletion URL | `{json:deletionUrl}`: a page that asks before it deletes |
| Error message | `{json:message}` |

Arguments (form fields):

- `folderId`: the id of one of the account's folders, `root` for no folder, or
  left out for the account's default folder. Anything else (a deleted folder,
  another account's, a name instead of an id) does not fail the upload: the file
  lands in the default folder and the answer says `"folder_warning":
  "unknown-folder"`. The panel's generator writes the id; it is also in the
  address of the folder's page (`?folder=<id>`).
- `code`: the code in the link instead of a generated one (letters, digits and
  dashes, at most 60; it is simplified first). A blank value is no error: the
  code is generated. One that is taken, reserved, or has nothing usable in it
  (`!!!`) is refused with 409 `Custom url code already exists.`. With ShareX's
  `{inputbox:Link name}` as the value, ShareX asks for it on every upload; left
  empty, the code is generated.
- `token`: the token as a form field, for configurations older than the header.
  It is only honoured without a header token, and before it has been read at
  most 8 MiB are taken. Use the header.

The answer to a stored upload is `201` and JSON:

| Member | |
|---|---|
| `version`, `message` | `"0.1.0"`, `"OK"` |
| `url` | the page of the file |
| `raw_url` | the file itself |
| `copy_url` | the one of those two the account copies |
| `deletionUrl` | the page that deletes it |
| `folder` | the id of the folder it landed in, or `null` |
| `folder_warning` | only when `folderId` could not be honoured |
| `duplicate_of` | only when the account already holds the same bytes: `{code, filename, size, created_at, folder, url, raw_url, copy_url}` of the older copy. The upload is stored all the same |

Refusals are JSON `{"version": "0.1.0", "message": "..."}`, which is what
`ErrorMessage` shows:

| Status | Message |
|---|---|
| 400 | `Invalid multipart request.` (the body is not form data) |
| 400 | `Request without file attached.` |
| 400 | `Token not specified.` |
| 400 | `Upload stream failed.` (the request broke off) |
| 401 | `Account disabled.` |
| 403 | the token may not upload (with `reason: "insufficient_scope"`, `scope` and `required_scope`), or its scope is unknown (`invalid_scope`), or the account's files cannot be encrypted at the moment |
| 404 | `Token specified not found.` (wrong or revoked) |
| 409 | `Custom url code already exists.` |
| 413 | `File too large.` (the server's `MAX_UPLOAD_SIZE`), or too large without a header token |
| 507 | `User disk quota exceeded.`, `Server is low on disk space; upload rejected.` |
| 500 | `Upload failed.` |

A refusal is decided as early as possible (the token before the file), and the
answer reaches ShareX although it is still sending: the rest of the file is read
and thrown away for up to 60 seconds, at most 64 MiB when the token was not
accepted and 256 MiB when it was (a full quota, a file too large), as long as at
least 64 KiB a second arrive. ShareX starts all queued uploads at once; up to 12
of one address are heard out together, as long as they add up to no more than
twice those sizes. Beyond that the connection closes and ShareX shows a
connection error instead (`Error while copying content to a stream.`).

ShareX sends a failed upload **once more** by default (its setting
`MaxUploadFailRetry`, 1), so a refused file travels twice.

Names: ShareX's newer builds cannot send a file whose name holds `"` or a line
break (their own error, nothing reaches the server). A name over 512 characters
is shortened, its extension kept; an extension over 32 characters
(`model.<checksum>`) stays in the name, but the link has none.

Text uploads are ordinary files: ShareX sends the text as `<name>.txt`, and the
server stores those bytes. Everything the account has switched on for uploads
(default password, hidden uploads, removing metadata, file encryption) applies
to ShareX too.

## 3. Short links by hand

```json
{
  "Version": "16.1.0",
  "Name": "Modlight links",
  "DestinationType": "URLShortener",
  "RequestMethod": "POST",
  "RequestURL": "https://files.example.com/api/shortlinks",
  "Headers": { "x-api-key": "<token>" },
  "Body": "JSON",
  "Data": "{\"target\":\"{input}\"}",
  "URL": "{json:url}",
  "ErrorMessage": "{json:message}"
}
```

`Body` must be JSON: the server takes `Content-Type: application/json` and
nothing else here (a form is refused with 415). ShareX replaces `{input}` with
the address, escaped for JSON, so it belongs inside the quotes.

`Data` may carry more members: `"customCode"` (string), `"expiresInDays"`
(number), `"password"` (string, at most 1024 characters), `"useUserCode":
false` (a link without the account's tag, for accounts that may have one). At
most 16 KiB in all. `customCode` and `useUserCode: false` need a `write` token: a
`links` token makes links with a generated code under the account's tag only (403
`insufficient_scope` otherwise).

The answer is `201 {"ok": true, "code": "...", "url": "https://..."}`; `url` is
the whole short link. Refusals are `{"ok": false, "reason": "...", "message":
"..."}`: `invalid-url`, `invalid-code`, `code-too-long` (400), `code-taken` (409),
`root-not-allowed`, `insufficient_scope` (403), `no-tag` (422, the account has no
tag yet), `rate-limited` (429), `error`; 401 only has a `message` (`Token not
specified or not found.`, `Account disabled.`). Only `http` and `https`
addresses are shortened; one without a scheme (`example.com/x`) becomes `https`.

**ShareX does not show why shortening failed.** It keeps the original address,
puts that in the clipboard and reports success; a wrong token, a missing tag or
the rate limit look the same. The reason is only shown by **Test** (Custom
uploader settings, URL shortener), which creates a real short link when it works.

Tokens that may create short links: `links`, `write`, `full`. An `upload` token
may not. Use `links`.

## 4. Values ShareX would interpret

ShareX reads its own syntax in the URL, the headers, the arguments and the
response fields: `{...}` is a function, `|` separates its parameters, `\` is the
escape. In headers and arguments `%` starts a name pattern (`%y` is the year).
To write one of `\ { } | %` literally, put a `\` before it. Tokens, folder ids
and addresses of this server contain none of them. `Data` is different: only
`%` patterns, `{input}` and `{filename}` are replaced there, and its other
braces are plain text.

## 5. ShareX versions

- **14.0 and newer** (anything after 13.7.1) read the files above and the
  generated ones.
- **13.x** (up to 13.7.1) has the older syntax, `$json:url$` instead of
  `{json:url}`. A hand-written file works with that syntax and a `Version` of
  13.7.1 or less (`Data` is `$input$` there); newer versions convert it on import.
  A generated file imported into 13.x gives no error and uploads, but ShareX then
  copies the text `{json:copy_url}` instead of a link.
- **12.3.1 and older** files are refused by current ShareX versions.

Both ways ShareX has talked HTTP are tested (`tests/sharex_db.rs`): the older one
(`HttpWebRequest`: file names as plain UTF-8, it may send `Expect: 100-continue`) and the
newer one (`HttpClient`, as in the 21.0.0 sources: a quoted boundary,
`Content-Type` before `Content-Disposition`, a file name with any non-ASCII
character as one encoded word `=?utf-8?B?...?=`, possibly a chunked body). The
tests write the requests themselves, from ShareX's sources and .NET's documented
behaviour; the program itself was not run against the server.

## 6. Limits

- The account's quota, the server's free space and `MAX_UPLOAD_SIZE` (bytes, or
  with a unit: `10GB`; 0, the default, is no limit).
- A proxy in front may cap a request (Cloudflare: 100 MB on most plans). ShareX
  sends a file in one request, so larger ones have to go through the panel or
  the desktop app, which upload in pieces.
- Uploads are not rate limited. Short links are 60 a minute per account, and with
  `links` tokens 500 a day per account (counted in memory, so a restart of the
  server starts over).

## 7. Security

- **The `.sxcu` file holds its token in plain text**, and so does ShareX's own
  `UploadersConfig.json`, which people sync, back up and show in screenshots.
  Do not publish either. If one got out, revoke its token (Integrations,
  Advanced) and download a new file.
- The panel never writes a `write` or `full` token into a ShareX file. Do not do
  it by hand either: such a token reads and deletes the whole library.
- What the two scopes can do:
  - `upload`: send files; `GET /api/me` (the account's name, e-mail, role,
    quota) and the Downloads list, as every client that checks its own
    configuration needs. It sees, changes and deletes nothing.
  - `links`: `POST /api/shortlinks` and nothing else, and there only links with a
    generated code under the account's tag, 500 a day. No `/api/me`, no
    Downloads, no uploads, not even the list of the links it made; everything
    else answers 403 `insufficient_scope`.
- A token can be narrowed (`write` or `full` to `links`), never widened.
- Use `https`. Over plain `http` the token travels in the clear with every
  upload.
- The deletion link deletes without a sign-in, after a confirmation. Whoever has
  it can delete that one file.
- Giving somebody the file lets them upload as you, into your quota.

Going back to a server from before migration 0018: it starts on the newer
database and refuses every `links` token (403 `invalid_scope`, it fails closed);
other tokens work as they did. Short links from ShareX stop until the server is
updated again. Nothing has to be undone in the database; whoever wants the old
check constraint back has to delete the rows with the scope `links` first, revoked
ones included.

## 8. When something does not work

Uploads (ShareX shows the message):

| What ShareX shows | Why |
|---|---|
| `Token specified not found.` | the token was revoked, or the file belongs to another server |
| `This API token is scoped to ...` | the file holds a token made for something else; download it again |
| `Invalid JSON response` | something in front of the server answered: a proxy's error page (too large, down), or a redirect because the URL says `http` or ends with `/` |
| `User disk quota exceeded.` | the account is full |
| the upload works, the folder is wrong | the folder in the file was deleted; download a new file |
| links with the old domain | the address is inside the file; download a new one after changing the link domain |
| the copied text is `{json:copy_url}` | ShareX 13.x; update it, or see section 5 |
| `Upload stream failed.` or `Request without file attached.` for text only | the File form name is empty, so ShareX sends no file; write `upload` there |
| `returned invalid response content; JSON was expected` | the path is wrong (`/uplaod`, or the bare address): the server answered with a web page. It is `/upload` |
| `Error while copying content to a stream.` | the connection closed while ShareX was sending: a refused file beyond the sizes in section 2, too many refused ones at once, a proxy, or the network. Try one small file to see the reason |

Short links (ShareX shows nothing and copies the original address; press **Test**):

| What Test shows | Why |
|---|---|
| `Token not specified or not found.` | the token was revoked, or the file belongs to another server |
| `Account disabled.` | the account is switched off |
| `This API token is scoped to ...` | the file holds an upload token, or `Data` asks for a code of its own |
| `Your account has no tag yet ...` | set one in the profile |
| `Too many short links ...` | 60 a minute, or 500 a day with `links` tokens |
| `Content-Type must be application/json.` | `Body` is not JSON |
| `Enter a valid http(s) URL` | not an address, or not `http`/`https` |
| `That address is too long: at most 4096 characters.` | exactly that |

The same requests with curl:

```sh
curl -F upload=@shot.png -F folderId=root -H "x-api-key: <token>" <server>/upload
curl -H "x-api-key: <links token>" -H "Content-Type: application/json" \
  -d '{"target":"https://example.com"}' <server>/api/shortlinks
```

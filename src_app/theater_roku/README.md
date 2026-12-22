# theater_roku

A Roku SceneGraph channel for browsing a MediaKraken server and playing its
movies on a Roku device. The channel signs in against the mkwebaxum API,
lists a media category's titles with posters, opens a detail page for the
selected title (backdrop, poster, metadata — like the web app's movie detail
page), and streams the title as HLS while mktranscode transcodes it on
demand. Playback resumes where the user left off and marks the movie watched
when it runs to its end. During playback, `*` skips to the next chapter and a
held `*` opens the chapter list (jump to any chapter, including previous
ones).

The category layout mirrors `theater_tizen` (Movies, Music, TV, Sports,
Live TV, Image Gallery, Games, Books, iRadio, Home Movies, 3D, Internet),
but v1 only implements **Movies** — the other tiles explain that they are
not available on Roku yet.

## Layout

```
manifest                     # Roku channel manifest
bsconfig.json                # rokucommunity / VS Code BrightScript config
Makefile                     # `make` builds the sideload zip; `make sideload` pushes it
source/
  Main.brs                   # entry point, launches HomeScene, pumps the message port
  Registry.brs               # roRegistrySection helpers (server URL, session cookie)
  HttpCommon.brs             # shared HTTP helpers (server origin, JSON error text)
components/
  HomeScene.{xml,brs}        # single scene: login / categories / movies / detail / playing views
  CategoryTile.{xml,brs}     # label-only category tile for the MarkupGrid
  LoginTask.{xml,brs}        # POST /api/login
  CatalogTask.{xml,brs}      # GET /api/catalog/<category>
  MovieDetailTask.{xml,brs}  # GET /api/catalog/movie/<guid> (detail document)
  ChaptersTask.{xml,brs}     # GET /api/catalog/movie/<guid>/chapters (chapter markers)
  ResumeTask.{xml,brs}       # GET /user/playback/position (saved resume point)
  PositionTask.{xml,brs}     # periodic POST /user/playback/position while playing
  WatchedTask.{xml,brs}      # best-effort POST /api/catalog/movie/<guid>/watched
  HlsStartTask.{xml,brs}     # POST hls/start, then polls playlist readiness
  HlsStopTask.{xml,brs}      # best-effort POST hls/stop
images/                      # channel art (see images/README.md for required PNGs)
```

## Build and sideload

```
make            # produces build/theater_roku.zip
make sideload ROKU_HOST=192.168.1.50 ROKU_PASS=mypass
```

The default sideload credentials are `rokudev` / `rokudev`; override via env
or `make` arguments.

## Configuring the server URL

On first launch the channel reads the `ServerUrl` value from the
`MediaKraken` registry section. If unset, it falls back to the value returned
by `MK_DefaultServerUrl()` in `source/Registry.brs`
(`https://mk.mediakraken.media`).

To change the server URL press the `*` (Options) button on the categories or
movies screen and enter a new URL in the keyboard dialog. The value is
persisted to the registry and the stale session cookie is dropped, so the
next screen is sign-in.

## Remote control

| Key    | Login view        | Categories       | Movies            | Detail             | Playing                            |
|--------|-------------------|------------------|-------------------|--------------------|------------------------------------|
| OK     | open sign-in      | open category    | open details      | play title         | (handled by player)                |
| `*`    | —                 | server settings  | server settings   | —                  | next chapter (hold: chapter list)  |
| Back   | exit channel      | exit channel     | back to categories| back to movies     | close chapter list, else stop      |

Chapter skipping uses the chapter markers the server stores from the media
file's ffprobe pass (`GET /api/catalog/movie/<guid>/chapters`, fetched when
playback starts). A short `*` press jumps to the next chapter; holding `*`
opens the chapter list, where OK jumps to the selected chapter (Up/Down move,
`*` or Back close it) — that is also how you reach the previous chapter.
Titles without chapter markers (LD rips and the like) simply ignore the key;
a jump lands on the 4 s HLS segment boundary before the chapter start, the
closest sync frame the player's default seek mode picks.

Sign-in is two keyboard dialogs (username, then a masked password with
"Sign in" / "Sign in + remember" / "Cancel" buttons), then a `LoginTask`.
The session cookie from `POST /api/login` is stored in the registry
(`SessionCookie`) and echoed as the `Cookie` header on every authenticated
request. A 401/403 from any endpoint clears the cookie and returns to the
sign-in view.

"Sign in + remember" stores the credentials in the channel registry
(`RememberUrl`/`RememberUser`/`RememberPass` — the same per-channel
sandboxed storage as the session cookie, in plaintext, so treat the device
as trusted). A remembered login signs in automatically at startup and
re-authenticates silently after a session expiry — both only against the
server URL the credentials were saved for. A saved login rejected with
401/403 is forgotten and the manual dialogs appear; a plain "Sign in"
replaces any remembered credentials.

## API contract

All requests carry an `Origin` header equal to the configured server base
(without trailing slash); the server's same-origin middleware rejects
state-changing requests whose `Origin` is not listed in
`MKWEBAPP_ALLOWED_ORIGINS`.

### `POST /api/login`

JSON mirror of `/public/login` for non-browser clients: same credential
verification (including the Active Directory fallback), same fail-closed 2FA
handling, rate-limited with the same budget. Request and response:

```
POST <server>/api/login
Content-Type: application/json
Origin: <server base>

{ "username": "...", "password": "..." }

200 { "ok": true, "user_id": 42 }        + Set-Cookie: <session>=...
401 { "error": "Unknown user or password incorrect!" }
403 { "error": "2FA code is required for this account." }   (no 2FA UI in v1)
```

The response carries two `Set-Cookie` headers: the session cookie plus a
removal cookie for the session layer's unused "store" boolean (`store=`,
empty value). The channel scans every `Set-Cookie` via
`GetResponseHeadersArray()` and stores the first with a non-empty value —
`GetResponseHeaders()` keeps only the last value per header name and would
hand back the removal cookie, producing an empty-session sign-in loop. The
stored `name=value` pair (attributes stripped at the first `;`) is replayed
verbatim as `Cookie` on later requests.

### `GET /api/catalog/<category>`

Authenticated JSON catalog listing (cookie required, `User::View` right).
v1 supports only `movie`; any other category answers 404 JSON.

```json
{
  "category": "movie",
  "items": [
    {
      "type": "movie",
      "guid": "<mm_media_guid>",
      "title": "The Movie",
      "subtitle": "2020",
      "poster": "/thumbs/512/image/Movie/x.jpg"
    }
  ]
}
```

`guid` is what the playback endpoints take; `poster` is a server-relative
URL the client resolves against its configured server base — a
device-sized variant under the [`/thumbs`](#get-thumbswidthpath) resize
mount, or the `/static/image/Movie-icon.png` placeholder. One page covers
up to 1000 titles; the grid virtualizes.

### `GET /api/catalog/movie/<guid>`

The detail document of one catalog item, for the detail page (same session
auth): title, tagline, year, plot, runtime, rating, genres, top-billed cast,
and the `poster`/`backdrop` image paths. The image paths follow the catalog's
convention (server-relative resize variants under `/thumbs` — posters at
512px, backdrops at 1920px, the width the detail view renders them at);
`backdrop` is empty when the movie has none, and the client keeps the
placeholder icon / hidden backdrop in that case.

### `GET /api/catalog/movie/<guid>/chapters`

The chapter markers of one catalog item's media file (same session auth),
from the stored ffprobe document (probed with `-show_chapters` at scan
time):

```json
{
  "type": "movie",
  "guid": "<mm_media_guid>",
  "chapters": [
    { "position": 0.0, "title": "Chapter 1" },
    { "position": 1234.5, "title": "" }
  ]
}
```

`position` is the chapter start in seconds from the beginning of the media
(the unit the player's `seek` field takes), in ascending order; `title` is
ffprobe's chapter title, empty when the chapter has none. Media without
chapters answer an empty list — the channel then ignores the chapter keys.

### `POST /api/catalog/movie/<guid>/watched`

Fired when a playback runs to its end: the server marks the movie watched
for the session user (preserving the other status flags) and resets its
resume position, so a rewatch starts over.

### `GET /thumbs/<width>/<path>`

Server-side resized image: serves `metadata/<path>` resized to `<width>`
pixels wide (aspect preserved, JPEG), cached on disk per (path, width) so
each variant is decoded once. Unauthenticated like the `/metadata` mount —
the `Poster`/`PosterGrid` nodes fetch images with their own HTTP client,
without the session cookie. The catalog hands out `/thumbs/512/...` for
posters (the grid renders 240-340px) and `/thumbs/1920/...` for backdrops
(the detail view renders 1920x1080); a source already narrower than
`<width>` is served as-is. Roku devices decode every image they load into
RAM at full size, which is why the channel uses these instead of the
original-size `/metadata` files.

### `GET|POST /user/playback/position`

The resume position for the session user. The channel GETs the saved
position before playback starts (best effort, 3 s timeout — a failure just
starts from the beginning) and POSTs the current position every 15 s while
playing, so the next start resumes. Both take `media=<guid>`; the write also
takes `position=<seconds>`.

### `POST /user/playback/hls/start?media=<guid>`

Publishes the `FFMPEG/HlsStart` transcode message (the same queue message
the web player sends) and answers:

```json
{ "ok": true, "playlist_url": "/user/playback/hls/<guid>/<selection>/master.m3u8?token=<hmac>" }
```

The signed `playlist_url` lets the cookie-less Video node fetch the master
playlist and every nested playlist/segment with token auth instead of a
session cookie (HMAC-SHA256, 12 h TTL, bound to the exact media + track
selection). **`playlist_url` is only present when the server has
`MKWEBAPP_SIGNING_KEY` set** — without it the channel reports a clear error
instead of trying to play. The channel then polls the master playlist and
its first variant playlist (500 ms interval, 60 s deadline, mirroring the
web player's readiness wait) before handing the URL to the Video node.

### `POST /user/playback/hls/stop?media=<guid>`

Best-effort session teardown when playback ends or is abandoned. The server
sweeps stale transcode sessions by age, so a failed stop only delays cleanup.

## Server-side requirements

The mkwebaxum side of this contract (`/api/login`, `/api/catalog/{category}`,
token-authed HLS playlist fetching) lives in the server repo and must be
built and deployed for the channel to work:

- Rebuild/redeploy `mkwebapp` — the endpoints above are new.
- `MKWEBAPP_ALLOWED_ORIGINS` must include the server base URL **without a
  trailing slash** so the same-origin middleware accepts the `Origin` the
  channel sends on its POSTs.
- `MKWEBAPP_SIGNING_KEY` must be set, or `hls/start` omits `playlist_url`
  and playback cannot start.
- mktranscode is unchanged: it already consumes the `HlsStart` queue message
  and serves the HLS tree; the channel only uses its default track
  selection.

## v1 limitations

- Movies only; other categories show an "unavailable on Roku yet" dialog.
- Password entry is masked but has no show/hide toggle.
- No 2FA UI: accounts with an Authy token configured are rejected at sign-in
  (the server fails closed, exactly like the web flow without a token).
- Default audio/subtitle track selection only; no track picker.
- No search or pagination beyond the single 1000-title catalog page.
- Deep links (`contentId` launch argument) play immediately when a session
  exists, otherwise they are queued and started after sign-in.

## Required image assets

The manifest references PNGs under `images/`. They are not checked in; see
`images/README.md` for the list and recommended dimensions. The channel will
sideload without them but the channel tiles and splash will be blank.

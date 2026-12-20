# theater_tizen

A MediaKraken streaming client for Tizen 5.5+ TVs: a Rust application
compiled to WebAssembly (`wasm32-unknown-unknown`) that runs in the TV's
web-app runtime and is packaged as a Tizen widget (`.wgt`). It is the
WebAssembly sibling of [theater_roku](../theater_roku) — the same server
endpoints, the same view flow, and the same playback rules — with the
browser context replacing SceneGraph.

Sign in against the mkwebaxum API, browse a category's titles with
posters, open a detail page, and stream the title as HLS while
mktranscode transcodes it on demand. Playback resumes where the user left
off and marks the movie watched when it runs to its end. The menu key
skips to the next chapter; holding it opens the chapter list.

The category layout mirrors theater_roku (Movies, Music, TV, Sports,
Live TV, Image Gallery, Games, Books, iRadio, Home Movies, 3D,
Internet), but v1 only implements **Movies** — the other tiles explain
that they are not available yet.

## Layout

```
config.xml                   Tizen widget manifest (profile: tv)
Makefile                     `make` builds build/theater_tizen.wgt
src/
  lib.rs                     crate root
  interop.rs                 hand-rolled JS/WASM boundary (no wasm-bindgen)
  api.rs                     endpoint URLs + response parsing (Roku task ports)
  app.rs                     the view state machine (HomeScene.brs port)
  render.rs                  HTML view builders (10-foot TV UI)
web/
  index.html                 widget entry: #player video + #stage UI root
  shim.js                    the JS half of the interop (fetch/keys/video/storage/tick)
  style.css                  dark TV theme
  images/icon.png            widget icon
```

## How it works

- **No wasm-bindgen toolchain.** `cargo build --release --target
  wasm32-unknown-unknown` alone produces the deployable module. Rust calls
  into JS through `env` imports (fetch, render, video, storage, console,
  exit); JS calls Rust exports (`mk_startup`, `mk_key`, `mk_tick`,
  `mk_fetch_done`, `mk_fetch_failed`, `mk_video_event`, `mk_login_submit`,
  `mk_server_submit`, `mk_server_cancel`). JS-side strings are written
  into a fixed 8 MiB scratch region in wasm memory before an export call;
  Rust-side strings are passed as (pointer, length) pairs the shim reads
  synchronously. Single-threaded wasm, so one scratch slot is enough.
- **WASM has no timer**: `shim.js` runs a 250 ms interval that calls
  `mk_tick`, which drives the 15 s playback-position reporter and the HLS
  readiness poll (master playlist, then first variant playlist, until a
  `#EXTM3U` body — the same readiness rule the Roku channel and the web
  player use).
- **The session cookie lives in the webview's jar**, not in app storage
  (a browser won't let the widget set the `Cookie` header). Every fetch
  uses `credentials: "include"`; startup probes `GET /api/catalog/movie`
  to find out whether the stored session is still alive (the Roku
  channel checked its registry cookie the same way). The "remember
  me" login — stored in localStorage, offered only for the server URL it
  was entered for — is the fallback that re-authenticates silently after
  a session expiry, exactly like the Roku channel's remembered login.
- **HLS playback is a plain `<video>` element** (Tizen's web engine plays
  HLS natively); the signed `playlist_url` from `hls/start` authorizes
  every segment fetch without cookies. The element lives outside `#stage`
  so UI re-renders (dialogs, the chapter overlay) never destroy it.

## Remote control keys

| Key | Codes handled | Action |
| --- | --- | --- |
| OK / Enter | 13 | open / play / sign-in (form submit) / dialog dismiss |
| Back | 461 (8, 27, 10009) | back one view; exits the app on categories/login; stops playback |
| Arrows | 37–40 | grid navigation; inside forms they move focus between fields |
| Menu / tools | 457 | server settings; during playback: tap = next chapter, hold = chapter list |
| Play/Pause | 415, 179, 32 | toggle playback |
| Stop | 413, 178 | stop playback |
| Rewind / Fast-forward | 412, 416 | seek ∓10 s |

Text entry uses the Tizen soft keyboard (it appears when a form field has
focus); Up/Down move between fields, Enter submits.

## Build and sideload

```
rustup target add wasm32-unknown-unknown   # once
make                                      # -> build/theater_tizen.wgt
make install                              # via the Tizen CLI (Tizen Studio)
```

Without the Tizen CLI, copy `build/theater_tizen.wgt` to a
developer-mode TV and install it with `sdb` / Tizen Studio's device
manager. The TV must be in developer mode with this machine's IP
registered (same setup as the Roku channel's sideloading).

## Server deployment

The widget talks to the server **cross-origin from the TV's local
webview origin** (an `http://127.0.0.1:<port>`-style origin whose port
varies per install). The server settings view shows the widget's exact
origin at runtime (also logged to the web-inspector console). On the
server (mkwebaxum):

1. `MKWEBAPP_ALLOWED_ORIGINS` — add the widget origin, or `*` (the CSRF
   middleware accepts a literal `*` entry).
2. `MKWEBAPP_CORS_ORIGINS=*` — new: lets matching origins read
   cross-origin responses with credentials (`*` echoes whatever origin
   asks, which is what the varying widget port needs).
3. `MKWEBAPP_SESSION_COOKIE_SAME_SITE=None` — new: the session cookie
   must be sent on the widget's cross-site fetches (it keeps the `Secure`
   flag the session layer already sets). Default stays `Lax`, so existing
   deployments are unchanged.
4. `MKWEBAPP_SIGNING_KEY` must be set (already required for HLS): the
   signed `playlist_url` is the only auth the transcode segments see.

## Differences from theater_roku

- v1 implements Movies only, like the Roku channel's v1.
- No deep-link entry (Roku's `contentId` launch arg has no web-app
  equivalent in use yet).
- Login is an on-screen form with the Tizen soft keyboard instead of the
  Roku keyboard dialogs; the remember-me checkbox replaces the Roku
  dialog's remember button.
- Chapter skip / overlay use the menu (tools) key instead of `*`.
- Debug output goes to the web-inspector console instead of the Roku
  telnet debug console.
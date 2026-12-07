# Channel art

All art in this directory is generated and committed; `make` packages it
into the sideload zip automatically (the manifest's `pkg:/images/...`
references must resolve — a missing splash/icon file breaks channel launch).

## Manifest art

Generated from `src/art/K3.png` (the MediaKraken kraken logo, identical to
the removed Tizen client's `icon.png`), contained on the channel background
color `#101418` (the HomeScene background Rectangle). Tiles use 6% padding;
splashes show the logo at 60% of the canvas height.

| File                       | Size         |
| -------------------------- | ------------ |
| `home-tile-mm-hd.png`      | 290 x 218 px |
| `home-tile-mm-sd.png`      | 214 x 144 px |
| `side-tile-mm-hd.png`      | 108 x 69 px  |
| `side-tile-mm-sd.png`      | 80 x 46 px   |
| `splash-mm-hd.png`         | 1280 x 720 px|
| `splash-mm-sd.png`         | 720 x 480 px |

## Category tile art

Each tile renders its icon at 180 x 180 px (square source in a square slot,
so no distortion) above the caption inside the 260 x 260 grid cell. The
icons are 320 x 320 re-crops (center-crop to square, LANCZOS resize) of the
visually-equivalent icons from the Tizen client
(`src_app/theater_tizen/static/image/`, removed from the tree in the
"cleanup" commit — recover a source with
`git show aa4e8967^:src_app/theater_tizen/static/image/<name>.png`):

| Roku file           | Tizen source          |
| ------------------- | --------------------- |
| `cat-movie.png`     | `movie_ticket.png`    |
| `cat-music.png`     | `headphone.png`       |
| `cat-tv.png`        | `television.png`      |
| `cat-sports.png`    | `stadium.png`         |
| `cat-livetv.png`    | `television_live.png` |
| `cat-photo.png`     | `photo.png`           |
| `cat-games.png`     | `vid_game.png`        |
| `cat-books.png`     | `books.png`           |
| `cat-radio.png`     | `radio.png`           |
| `cat-homemovie.png` | `vid_camera.png`      |
| `cat-3d.png`        | `3D.png`              |
| `cat-internet.png`  | `planet-earth.png`    |

The tile-to-category wiring lives in `HomeScene.brs` (`icon` field per
category entry); `CategoryTile` reads it from `HDPosterUrl`.
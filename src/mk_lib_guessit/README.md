# mk_lib_guessit

Rust port of the [guessit](https://github.com/guessit-io/guessit) media-filename
parser core. Replaces the optional `mkguessitrest` Python service:
`guess()` takes a filename, file path, or release name and returns the
parsed title/year/episode/etc. as a guessit-style match object.

Canonical values and behavior are verified against guessit 4.5.5 by the
parity test (`tests/parity.rs` + `tests/data/guessit_corpus.json`).

## Import

From the local kellnr registry (same pattern as the other `mk_lib_*` crates):

```toml
[dependencies]
mk_lib_guessit = { version = "0.0.1", registry = "kellnr" }
```

The `kellnr` registry is already configured in the repo's
`.cargo/config` (see `docker/core/mkwebaxum/.cargo/config`); a standalone
crate needs the same `[registries]` block.

## Use

```rust
use mk_lib_guessit::guess;

let g = guess("The.Matrix.1999.1080p.BluRay.x264-GRP.mkv");

assert_eq!(g.title.as_deref(), Some("The Matrix"));
assert_eq!(g.year, Some(1999));
assert_eq!(g.screen_size.as_deref(), Some("1080p"));
assert_eq!(g.source.as_deref(), Some("Blu-ray"));
assert_eq!(g.container.as_deref(), Some("mkv"));
```

TV releases parse the same way:

```rust
let g = guess("Show.S01E02.720p.WEB-DL.x264-GROUP.mkv");

assert_eq!(g.title.as_deref(), Some("Show"));
assert_eq!(g.season, Some(1));
assert_eq!(g.episode, Some(mk_lib_guessit::Episode::Single(2)));
assert_eq!(g.guess_type, mk_lib_guessit::MediaType::Episode);
```

Every field is `Option` (except `guess_type`, which defaults to `Movie`)
and omitted from JSON when `None`. Multi-valued keys (`audio_codec`,
`other`, `edition`) serialize as a bare string for one value and a JSON
array for several — exactly like guessit's JSON output:

```rust
let g = guess("The.Matrix.1999.2160p.BluRay.x265.10bit.HDR.TrueHD.7.1.Atmos-GROUP.mkv");
let json = serde_json::to_value(&g).unwrap();
// json["audio_codec"] == ["Dolby TrueHD", "Dolby Atmos"]
// json["source"]      == "Ultra HD Blu-ray"
// json["other"]       == "HDR10"
```

`Episode` is `Single(i64)` or `Multiple(Vec<i64>)` for multi-episode
releases (`S01E01E02`); use `episode.as_slice()` to iterate either shape.

## Scope

Implemented keys, the guessit canonical-value tables, and the documented
deviations (what is not ported: mimetype, date, genre, country, episode
ranges, the full language list, ...) are listed in the crate docs at the
top of `src/lib.rs`.

## Development

```sh
cargo fmt
cargo check
cargo clippy -- -D warnings
cargo test          # unit tests + parity vs the committed guessit corpus
```

To refresh the ground-truth corpus after changing rules (needs
`pip install guessit==4.5.5`):

```sh
python3 tests/data/generate_corpus.py /tmp/new_corpus.json
cp /tmp/new_corpus.json tests/data/guessit_corpus.json
cargo test --test parity
```

Publishing follows the repo convention: bump via
`docker_build/verify_kellnr_versions.py`, push via
`docker_build/build_and_deploy_to_kellnr.py` (the crate is in the script's
default publish list; `-l mk_lib_guessit` publishes just this crate).
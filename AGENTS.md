# Working on Crocus

Crocus is a Rust desktop video editor inspired by AviUtl. This guide covers the
repository root and its first-party code. See [README.md](README.md) for the user
workflow, [docs/ROADMAP.md](docs/ROADMAP.md) for planned work and [LICENSE](LICENSE)
for the project license. The README specifies GPLv2 or later.

## Start here

- Run commands from the directory containing `Cargo.toml` and `bestsource-sys/`.
  Check `git status --short` and `git submodule status` before editing. Preserve
  unrelated local changes, including untracked files.
- The main Cargo package builds the Rune editor. There is one video source per
  session, two video tracks and a live preview. Closing the app discards edits.
  Audio playback, project persistence, export, multiple input files, effects,
  scripting and compositing beyond track priority are unfinished.
- The source of truth for current behavior is the code and its tests. Keep the
  README, roadmap, this guide and the headless script consistent when changing
  input handling, editing semantics or controls.

## Build and run

Use a recent stable Rust toolchain. The main binary uses Rust 2021 and the
path dependency `bestsource-sys` uses Rust 2024. Install a C++17 compiler,
libclang, pkg-config, FFmpeg 9 development libraries, xxHash headers and the
`ffmpeg` executable. On x86-64 Linux, [.cargo/config.toml](.cargo/config.toml)
selects clang and `/usr/bin/mold`. Headless rendering still needs a usable
graphics adapter and driver.

```sh
git submodule update --init --recursive
pkg-config --modversion libavformat libavcodec libavutil libswscale libxxhash
cargo build --locked
cargo test --locked
cargo run --locked -- /path/to/video.mp4
cargo build --release --locked
```

Use `--offline` only once Cargo has cached the registry and Git dependencies.
The first build fetches Rune and can take several minutes. The root
[Cargo.toml](Cargo.toml) pins `rune`, `rune-kit-core` and the five patched
dependencies to one Git revision. When upgrading, check Rune's patch list at
the new revision, update the pins together, regenerate `Cargo.lock` and test
both timeline interactions and actual rendering. Keep changes inside
`third_party/` separate from first-party edits. These directories are Git
submodules, and the parent repository records their commit IDs.

## Media selection and caches

1. `setup` in [src/main.rs](src/main.rs) reads the first argument left by
   Rune's CLI, then a nonempty `CROCUS_VIDEO` environment variable.
2. With no input, `cargo run --locked` opens Big Buck Bunny. Only builds with
   `debug_assertions` compile [src/sample.rs](src/sample.rs) and `Input::Sample`.
   The worker runs `curl` and `unzip` on first use. The official Blender archive
   is about 276 MB. Extraction checks the ZIP CRC and expected length before
   renaming the temporary file. Cache hits check length only.
3. A default release launch with no input shows an empty viewer. Drop a file
   onto the empty viewer or an error screen. The first dropped path is used.
   An explicit input that fails to open should show the error.
4. The movie lives in `target/debug/samples/Big Buck Bunny.mp4`. A Cargo clean
   removes it. Keep downloads, local footage, screenshots, tree dumps and
   generated indexes out of Git. Preserve Blender's attribution in the README.
   Cargo's offline flag does not disable the application's sample download.
   Use an explicit file for offline UI work.

## Code map and editing rules

| File | Responsibility |
| --- | --- |
| [src/main.rs](src/main.rs) | Rune AppSpec, Editor, playback clock, clip selection, splits, keyboard commands and UI tests |
| [src/ui.rs](src/ui.rs) | View construction, NativeSurface viewer, transport, file drop and Rune Kit Timeline callbacks |
| [src/preview.rs](src/preview.rs) | Input selection, worker thread, request and result channels, BGRA conversion and surface uploads |
| [src/video.rs](src/video.rs) | Frame API, backend selection and fallback, reference decoding tests |
| [src/transcode.rs](src/transcode.rs) | Standalone example logic compiled as a module. Its inner main is unused and produces dead-code warnings. The editor has no export command yet. |

- Timeline and source indices are zero-based integers. A clip covers
  `[start, start + duration)`. The source index is
  `source_in + (playhead - start)`. Search tracks from Video 2 (`upper`) to
  Video 1 (`base`). A gap has no source frame and displays black.
- A split shortens the left clip and advances the right clip's source in-point
  by the same number of frames. Preserve source bounds, clip IDs and the
  source frame under the cut. Current IDs depend on clip count. Revisit
  uniqueness before implementing deletion or undo.
- Space toggles playback, arrows step, X splits, +/− zoom and 0 fits the
  sequence. The ruler scrubs, Ctrl + wheel zooms, clip bodies move and edges
  trim. Rune Kit handles focused timeline keys, snapping and drag transactions.
- Timeline callbacks call `Editor::edited` to pause and request a poll.
  Rune can repaint a live canvas without rebuilding the rest of the view.
  Keep the preview and transport synchronized on that path.
- Playback derives the playhead from elapsed time and the average frame rate,
  defaulting to 30 fps if unavailable. Variable-rate playback timing is
  approximate even when stepping selects the correct source frame.

## Decode and render pipeline

The worker owns `Video` and its native handles. Keep blocking file, network,
index and decode work off the interactive UI thread. `Preview::update` keeps
one decode in flight, drops stale paused seeks and allows intermediate frames
during playback. Worker events wake Rune. The worker converts borrowed packed
RGB24 to owned BGRA bytes before sending them. The UI pushes each frame to a
`NativeSurface` with an increasing serial. Keep the distinction between a
requested frame and the last frame actually displayed.

`Video::open` selects the first video stream. Preserve this fallback order.

1. [tables.rs](src/video/tables.rs) reads MP4/MOV movie metadata, skipping
   payloads. It reconstructs presentation timestamps from decoding times,
   composition offsets, sync samples and the track start. Fragmented files
   and unsuitable tables fall through.
2. [packets.rs](src/video/packets.rs) scans demuxed packets with FFmpeg's
   bitstream parsers. [indexed.rs](src/video/indexed.rs) validates both fast
   indexes, sorts by presentation time and rejects ambiguous timestamps.
   These paths currently support H.264, HEVC, MPEG-4 Part 2 and MPEG-2 video.
   Random seeks start at a preceding keyframe and decode forward, checking
   each timestamp. Nearby forward requests can reuse the decoder. B-frames
   make decoding order different from presentation order.
3. [bestsource.rs](src/video/bestsource.rs) handles unsupported or unreliable
   inputs. A fast-path seek failure retries the same index with the next
   backend. Invalid user indices return an error. Only BestSource checks
   pixel hashes. Its first open can require a full decode. Automatic caching
   uses the upstream `bsindex` directory for clips of at least 100 frames.

[bestsource-sys/build.rs](bestsource-sys/build.rs) compiles the CPU video
subset of BestSource and libp2p, then links the system libraries.
[bridge.cpp](bestsource-sys/src/bridge.cpp) catches C++ exceptions, owns the
decoder and RGB buffer, and strips row padding. Keep the ABI in sync with
[the raw bindings](bestsource-sys/src/lib.rs). The safe wrapper closes its
handle once. A frame borrows the buffer until the next seek or close, so never
pass its raw pointer across threads or retain it after a seek.

## Verification

- Run `cargo test --locked` and `git diff --check`. Format touched Rust files
  with rustfmt. Avoid broad formatting changes in the legacy transcoder.
- `timeline_controls` drives Rune's runtime. Advance a frame after queued key
  events. Preserve element keys used by tests and [docs/rune-demo.json](docs/rune-demo.json).
- `random_seeks_match_sequential_decode` generates small videos with FFmpeg
  and compares RGB bytes to sequential decode. It covers B-frames, variable
  timestamps, regular and fragmented MP4, Matroska, invalid indices and forced
  fallback. Check the selected backend as well as the pixels. An unintended
  fallback can hide a performance regression.
- Input and sample tests exercise selection, incomplete downloads, retry and
  cache reuse without network access. For input changes, check a release build
  with and without a local file and confirm no sample download occurs.
- For visual changes, run the debug capture below with `CROCUS_VIDEO` unset.
  Inspect both outputs. The script uses the default 1120 × 760 window and
  absolute drag coordinates. Update the script if the layout changes.

```sh
cargo run --locked -- --script docs/rune-demo.json --at 0.5 --scale 1 \
    --snap target/crocus-demo.png --tree target/crocus-demo.json
```

With the current sample, expect 19,036 frames, a split across two tracks,
a gap and source frame 7,460 after the final Right key. Headless capture
waits for decoding. Measure interactive playback separately. When investigating
latency, distinguish cold indexing, cached opening, first frame, random seeks
and sequential playback. Record the media format and actual backend used.

# Working on Crocus

Crocus is a Rust desktop video editor inspired by AviUtl. This guide covers the
repository root and its first-party code. See [README.md](README.md) for the user
workflow, [docs/ROADMAP.md](docs/ROADMAP.md) for planned work and [LICENSE](LICENSE)
for the project license. The README specifies GPLv2 or later.

## Start here

- Run commands from the directory containing `Cargo.toml` and `bestsource-sys/`.
  Check `git status --short` and `git submodule status` before editing. Preserve
  unrelated local changes, including untracked files.
- The main Cargo package builds the Rune editor. Projects start with two video tracks.
  Import videos, PNG/JPEG still images and WAV/MP3/AAC audio into the media bin and
  place excerpts on editable tracks (embedded video audio links to its video by
  default). Visible layers composite in track order via `compositor::composite`, and
  audio tracks mix via `audio::mix_range` with waveforms, volume, pan, mute, solo,
  fades, stereo level meters and real-time `rune::AudioOutput` playback. Projects
  save and reopen as versioned `.crocus` JSON files with atomic writes, relative
  media paths, offline relinking, unsaved-change prompts and autosave recovery.
  MP4 export uses FFmpeg with libx264 and optional AAC. Additional effects and scripting are unfinished.
- The source of truth for current behavior is the code and its tests. Keep the
  README, roadmap, this guide and the headless script consistent when changing
  input handling, editing semantics or controls.

## Build and run

Use a recent stable Rust toolchain. The main binary uses Rust 2021 and the
path dependency `bestsource-sys` uses Rust 2024. Install a C++17 compiler,
libclang, pkg-config, FFmpeg 9 development libraries, xxHash headers and the
`ffmpeg` and `ffprobe` executables. On x86-64 Linux, [.cargo/config.toml](.cargo/config.toml)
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

For [live UI editing](README.md#live-ui-editing), run `rune doctor` and
`CROCUS_VIDEO="/absolute/path/to/video.mp4" rune dev --mode hot`. Only function bodies
in `src/ui.rs` are eligible for live patches. Keep the README installation
commands in sync with the pinned Rune revision and its required dx version.

## Media selection and caches

1. `setup` in [src/main.rs](src/main.rs) reads the first argument left by
   Rune's CLI, then a nonempty `CROCUS_VIDEO` environment variable.
   Extra paths queue as bin imports. Only the initial input is auto-placed.
2. With no input, `cargo run --locked` opens Big Buck Bunny. Only builds with
   `debug_assertions` compile [src/sample.rs](src/sample.rs) and `Input::Sample`.
   The worker runs `curl` and `unzip` on first use. The official Blender archive
   is about 276 MB. Extraction checks the ZIP CRC and expected length before
   renaming the temporary file. Cache hits check length only.
3. A default release launch with no input shows an empty viewer. Import or drop
   multiple videos at any time. Each queued import opens on a worker. A failed
   or cancelled input leaves existing edits intact and the queue continues.
4. The movie lives in `target/debug/samples/Big Buck Bunny.mp4`. A Cargo clean
   removes it. Keep downloads, local footage, screenshots, tree dumps and
   generated indexes out of Git. Preserve Blender's attribution in the README.
   Cargo's offline flag does not disable the application's sample download.
   Use an explicit file for offline UI work.

## Code map and editing rules

| File | Responsibility |
| --- | --- |
| [src/project.rs](src/project.rs) | Versioned document, nested tracks, typed objects, rational playback and effects. See [schema](docs/PROJECT.md) |
| [src/easing.rs](src/easing.rs) | Cubic Bézier timing, overshoot, spring, bounce and subdivision at inserted keyframes |
| [src/storage.rs](src/storage.rs) | `.crocus` file validation, migration hook, relative paths, atomic saves and crash recovery |
| [src/storage_tests.rs](src/storage_tests.rs) | Persistence, validation, atomic failure, autosave recovery, unsaved prompt and relink tests |
| [src/compositor.rs](src/compositor.rs) | PNG/JPEG decoding with alpha, transform/opacity effects and shared multi-layer compositing |
| [src/visual.rs](src/visual.rs) | Object effect parameters, FFmpeg LUT import, shared GPU uniform values and look presets |
| [src/compositor_tests.rs](src/compositor_tests.rs) | Image decoding, compositing, transform/fit/fill, still stretching and save/reopen tests |
| [src/audio.rs](src/audio.rs) | WAV/MP3/AAC & embedded audio decode/resample, waveform peaks, shared multi-track mixer and `AudioOutput` playback |
| [src/audio_tests.rs](src/audio_tests.rs) | Audio decode/resample, mixing, fades, mute/solo, clipping, A/V sync and save/reopen tests |
| [src/export.rs](src/export.rs) | Export options, worker snapshots, FFmpeg encoding and atomic replacement |
| [src/export_tests.rs](src/export_tests.rs) | Reopened acceptance project, stream timing, pixels, audio, cancellation and replacement |
| [src/media.rs](src/media.rs) | Runtime bin metadata, presentation timestamps and settings fields |
| [src/main.rs](src/main.rs) | Rune AppSpec, Editor, playback clock, import queue and track management |
| [src/editing.rs](src/editing.rs) | Edit commands, clipboard, placement review, validation and timeline history |
| [src/gesture.rs](src/gesture.rs) | Lane hit testing, selection, snapping, drag previews and bin drops |
| [src/edit_tests.rs](src/edit_tests.rs) | Multi-track workflow, linked edits, history and pointer tests |
| [src/ui.rs](src/ui.rs) | View construction, NativeSurface viewer, transport, file drop and Rune Kit Timeline callbacks |
| [src/preview.rs](src/preview.rs) | Input selection, worker thread, request and result channels, BGRA conversion and surface uploads |
| [src/video.rs](src/video.rs) | Frame API, backend selection and fallback, reference decoding tests |

- The project owns tracks in front-to-back order. Each track owns objects.
  Keep Rune's flat clips in sync with the document. Rune renders the
  sequence and ruler. The edit-lanes overlay handles pointer gestures.
  Stage edits on a snapshot and validate before committing. A rejected or
  cancelled drag leaves the project unchanged. Keep each edit to one undo
  entry. Leave decoder state, bin imports and the clipboard out of history.
- Timeline and source indices start at zero. Objects cover
  `[start, start + duration)`. Rune trim limits use project frames. The
  document uses rational seconds for sourceStart. Preserve this phase through
  trims and splits. Allocate IDs with `Editor::id`. Keep effects on their
  owners and decoder state outside the document.
- Selecting a bin item switches the monitor to source time. I and O set
  inclusive source marks. Placing the excerpt or scrubbing the sequence
  returns to timeline time. The Tracks menu on a track header chooses the
  destination for edits and manages tracks.
- Space toggles playback, arrows step, X splits, +/− zoom and 0 fits the
  sequence. The ruler scrubs, Ctrl + wheel zooms, clip bodies move and edges
  trim. Shift+wheel pans past the last clip. The wheel scrolls vertically
  beyond the last track. A single Rune spacer represents empty lanes outside
  the document. Create tracks on the staged snapshot for drops and header clicks.
  Poll drives edge scrolling and follows playback. Anchor drags in project
  frames and track coordinates. Double-click a track name to rename it inline.
  Enter or blur commits one edit and Escape cancels. Right-click the timeline
  for the Edit menu and a track header for the Tracks menu. Object keyframe
  markers drag horizontally within the clip and between same-type neighbors. Menu
  commands use the clicked clip ID. Inspector edits target the nearest
  visible key, preferring the later one on ties. The first and last visible
  frames are fixed transform keys. Use Rune's trim bars for these endpoints. Explicit insertions, preview and export use
  `Object::transform_at` and `Object::psd_overrides` at the actual frame. Keep PSD visibility snapshots independent of easing. Share
  `PsdDocument::inputs` across render paths and draw the transparency
  checkerboard only in the inspector and thumbnails. See the
  [controls](README.md#timeline-controls) for
  commands, placement modes and grouping. Keep toolbar actions and shortcuts
  on the same command path. Confirm affected ranges before applying changes.
- Keep Transform and PSD Layers as built-in sections of the visual inspector.
  Append optional effects through `Editor::edit_effect` from
  both the object menu and the effect picker. Folding is UI state only.
- Keep active visual effects in `LayerStyle` so the preview and export
  fast paths only bypass compositing for identity settings. Import LUTs
  off the UI thread and store the sampled lattice with its owning effect.
- Use `PsdDocument::rendered_overrides` for the inspector canvas, timeline
  and export. Layer edits read the underlying manual overrides. Keep the
  blink phase local to the clip and preserve it across trims and splits.
- Timeline callbacks call `Editor::edited` to pause and request a poll.
  Rune can repaint a live canvas without rebuilding the rest of the view.
  Keep the preview and transport synchronized on that path.
- The project clock uses the configured rational fps. The source monitor
  follows indexed timestamps. Invalid or missing timestamps use nominal fps.

## Decode and render pipeline

Each imported video's worker owns `Video` and its native handles. Keep blocking file, network,
index and decode work off the interactive UI thread. `Preview::update` keeps
one decode in flight, drops stale paused seeks and allows intermediate frames
during playback. Worker events wake Rune. The worker converts borrowed packed
RGB24 to owned BGRA bytes before sending them. The UI pushes each frame to a
`NativeSurface` with an increasing serial. Keep the distinction between a
requested frame and the last frame actually displayed.

`Video::index` selects the first video stream. Preserve this fallback order.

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
   pixel hashes. Its first open can require a full decode. The synchronous progress callback
   reads a cancellation flag and updates an atomic percentage. Automatic caching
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
  with rustfmt.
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

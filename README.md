# Crocus

Crocus is a simple, lightweight non-linear video editor. It uses Rust, [Rune](https://github.com/anomalyco/rune) and FFmpeg to bring frame-based editing in the style of AviUtl to a modern desktop.

> [!WARNING]  
> :construction: **WIP, DO NOT USE IN PRODUCTION** :construction:

## Roadmap

Wanna check where we are? Please refer to [ROADMAP.md](docs/ROADMAP.md).

## Features

The Rune editor previews videos, PNG/JPEG still images and WAV/MP3/AAC audio on
an editable stack of tracks. Move clips between tracks, drag their edges to trim
or stretch stills, split at the playhead, composite transparent overlays, and
mix audio with waveforms, volume, pan, mute, solo, fades and stereo level meters.
Gaps display black and output silence. Save, reopen and recover `.crocus`
projects with relative media paths and offline relinking. Export a finished edit or a frame range to MP4.

- [x] Rune timeline with zoom, snapping and frame stepping
- [ ] Cross-platform (Windows, macOS, Linux)
- [ ] I18N support
- [ ] Rhai/JavaScript scripting support
- [ ] Continuous support (the last update of AviUtl was in 2019, 6 years ago)

## Export a movie

Choose **Project → Export MP4…** or **File → Export MP4…**. The default range
covers the whole timeline, including gaps. Enter zero-based project frames
for a shorter range. **First frame** is included and **End** is excluded.
For example, 150 to 450 at 30 fps exports ten seconds starting at five seconds.

- Use even output dimensions and whole or fractional FPS (such as `30000/1001`).
  The project picture fits inside the output with black padding as needed.
  The project canvas and output are limited to 8192 pixels per side for export.
- H.264 quality defaults to CRF 18. Lower numbers give higher quality and
  generally larger files. Click **AAC stereo** to switch to **Silent** and omit audio.
- Choose a destination filename. An existing file is replaced atomically only
  after the export completes successfully; failed or cancelled exports leave it
  intact. Allow space for the movie and temporary encoder files.
- The editor takes a snapshot when you choose the destination. You can keep
  editing while the header shows progress. Keep source files in place until
  export finishes. **Cancel** discards the unfinished movie.

## Development

### Prerequisites

- Rust, you can install it from [rustup.rs](https://rustup.rs/)
- FFmpeg 9 development libraries and `ffmpeg` with libx264 and AAC for export, plus `ffprobe` for tests
- A C++17 compiler, libclang, pkg-config and xxHash development files
- BestSource and its pixel packing dependency libp2p, built by `bestsource-sys` from the pinned submodules
- mold & clang if you're using Linux
- `curl` and `unzip` on PATH for the first debug sample download only

### Build

```bash
# after cloning or changing submodule revisions
git submodule update --init --recursive
# Open your own video
cargo run --locked -- /path/to/video.mp4
# Open the debug sample
cargo run --locked
# Tests and release build
cargo test --locked
cargo build --release --locked
```

A video path on the command line takes precedence over `CROCUS_VIDEO`.
When neither is set, release builds open an empty viewer. Drop a video
onto it to start editing.

### Live UI editing

On x86-64 Linux, install LLVM’s `lld` alongside mold for hot builds.
On Linux or macOS, install the CLI matching the Rune revision in
`Cargo.toml` and the Dioxus CLI version it expects. Run these commands
from the checkout with the submodules initialized.

```sh
cargo install --locked --git https://github.com/anomalyco/rune --rev 89d88abc837098700409a1cd22e58a345934b136 rune-cli
cargo install --locked --version 0.7.10 dioxus-cli
rune doctor
CROCUS_VIDEO="/absolute/path/to/video.mp4" rune dev --mode hot
```

Edit a function body in `src/ui.rs` and save it. The window should update
with the current edit still open. Save your project before changing types,
function signatures or files outside the patch list. Those changes can
restart the editor. Press Ctrl+C to stop.

Plain `rune dev` falls back to rebuilding and restarting if live patching
is unavailable. The optional `hot` feature and `rune-hot` profile leave
normal Cargo builds unchanged. Rune builds in a local mirror, so use
absolute media paths and keep large footage outside the source tree.

### Debug sample

With no input, a debug run opens [Big Buck Bunny](https://www.bigbuckbunny.org/).
The worker downloads Blender’s [1080p, 30 fps archive](https://download.blender.org/demo/movies/BBB/bbb_sunflower_1080p_30fps_normal.mp4.zip)
on first use (about 276 MB) and caches the extracted movie in
`target/debug/samples/Big Buck Bunny.mp4`. Building and running the test suite
do not download the movie. Release builds exclude the sample loader.

© 2008 Blender Foundation / [www.bigbuckbunny.org](https://www.bigbuckbunny.org/).
[Creative Commons Attribution 3.0](https://peach.blender.org/about/).

### Project setup and import

- Choose **New** (`Ctrl+N`) to set width, height, frame rate (for example
  `30000/1001`) and audio sample rate in Hz. The first video sets the defaults
  unless you already created a project. **Match first video** restores those
  settings. Creating a project keeps the bin and asks before clearing clips.
- Use **Open** (`Ctrl+O`), **Save** (`Ctrl+S`) and **Save As** (`Ctrl+Shift+S`)
  to save and reopen `.crocus` projects (or pass a `.crocus` file on the command
  line or drop it onto the window). Saves write atomically and store relative
  media paths when possible. Missing media appears as offline clips that can be
  relinked individually or via **Relink folder…** without losing edits. Unsaved
  changes prompt before closing or replacing a project, and periodic autosaves
  offer recovery after an interrupted session.
- Click **Import** or drop videos, PNG/JPEG images and layered PSD files into the editor.
  **Cancel** skips the current import and lets the queue continue. Still images
  preserve PNG transparency, use an editable default duration in seconds, and
  can be stretched from either edge. Double-click an object on the timeline (or
  press `T`) to open the right-hand **Object Parameters** panel with Width/Height controls, an aspect-ratio chain
  lock, live sliders for size, position, rotation and opacity, Fit/Fill framing,
  blend modes, clipping masks (clip to below), rectangle/ellipse masks with
  feathering and invert, and draggable on-screen resize/move/rotate anchor
  handles on the viewer.
  BestSource reports progress during slow video indexing. The first command-line
  video goes straight to the timeline. Additional paths go to the bin.
- Click a bin item to preview it. Scrub the bar below the viewer or step by
  source frame. Press **I** and **O** to include the first and last frames you
  want. Choose **At playhead** or **Append** to add a copy to the destination
  track. Appending uses that track's end. Protect mode rejects overlaps.
  **Timeline** returns to the sequence without adding anything.
- Right-click a track header in the timeline to open the **Tracks** menu.
  It sets that track as the destination and offers Rename, Move up, Move down,
  Lock, Hide and Remove. Removing a populated track requires confirmation. The top visible clip wins. Each copy has independent trim and
  split points.
- The preview fits footage to the project aspect ratio. The project rate
  drives playback using source presentation timestamps. The audio rate is
  stored for future audio support. See the [project schema](docs/PROJECT.md).

### Object effects

Double-click a visual clip or press **T** to open **Effects**. Each section
has its own disclosure arrow. Expand several sections together and scroll to
compare their settings. **Transform** is built in. In its **Compositing** section,
choose a **Blend** mode from the dropdown or enable **Clip to below**.
PSD clips also include
**Layers**, initially expanded so you can see the isolated preview.

Choose **+** (Add effect) to append **Mask**, **Color adjustment**, **LUT**, **Warp**
or **Easing**. Layered PSD clips also support **Blink**.
The new section opens with the other sections collapsed. The stack lists
optional effects in insertion order, once each. Right-clicking the clip also
offers shortcuts for Easing and Blink. Use **On** or **Off** to bypass an
effect while retaining its settings. Click **×** on an effect to remove it.
These edits support undo and redo. Folding a section only changes the view.

**Mask** starts with a centered rectangle. Choose **Rect** or **Ellipse**,
then adjust the position, size, feathering and inversion. Disabling the mask
keeps its settings. Resetting Transform leaves the mask intact.

### Color and warp effects

- **Color adjustment** rotates hue and adjusts saturation, brightness and
  contrast. Drag a slider to see the result. Each drag is one undo step.
- **LUT** starts with the Warm look. Choose Cool or Mono, or use **Import
  .cube** to load a 3D LUT. **Strength** blends between the original and
  mapped colors. Switching presets keeps the custom table in the selector.
  Resetting LUT restores Warm at full strength and clears the imported table.
- **Warp** twists the image around a movable center. Positive **Bulge / pinch**
  expands the center and negative values contract it. At 100%, the radius
  covers half the shorter source dimension.

Color adjustment and LUT run in the order you add them. Warp changes the
sample position before color processing. The effects apply to the entire
clip and leave the source file unchanged.

Import uses [FFmpeg lut3d](https://ffmpeg.org/ffmpeg-filters.html#lut3d)
on a worker to sample a 33 × 33 × 33 RGB grid. The project embeds the
8-bit table, so reopening and exporting do not require the original file.
Preview and export use the same trilinear GPU lookup. Fine gradients and
sharp transitions may differ from applying the full LUT directly in FFmpeg.

### PSD layer visibility

Select a PSD object, press **T** and expand **Layers**. The inspector shows
the selected document with its active eye pose before timeline transforms, even when the
playhead is outside the clip. The checkerboard marks transparency and appears
only in the inspector and thumbnails. Hidden layers keep their thumbnails.

Layer changes initially apply to the entire clip. To animate a change, place
the playhead inside the clip and click **Add layer key** or right-click the
object and choose **Add layer keyframe**. The cyan square nearest the playhead
turns white. Layer edits update that snapshot. Use **Add layer key** to
insert the current visibility at another frame. Playback holds each snapshot
until the next key. Place the playhead on a square and click **Delete layer
key** to remove it. Transform keys and easing remain independent.
The PSDToolKit rules switch applies to the entire clip.

### Automatic blinking

Right-click a layered PSD clip and choose **Add blink…**. In **Blink**, assign
different layers or groups to **Open** and **Closed**. Optionally assign
**Mostly open**, **Half open** and **Mostly closed**. The eyes close through
the assigned poses and reopen in reverse order. Keep their parent groups
visible. The highlighted pose follows the playhead.

The controls follow [PSDToolKit's eye blink effect](https://oov.github.io/aviutl_psdtoolkit/psd.html).

- **Interval** sets the time between blink starts in seconds (default 4.0).
- **Speed** sets frames per pose (default 1). Increase it for slower blinks.
- **Offset** shifts the first blink in frames (default 0). Positive values
  delay it. Use different offsets to stagger characters.

The first blink starts after one interval plus the offset. Scrub or play
through that point to check it. **Edit blink…** reopens the same effect.
Switching Blink off keeps the assignments. Removing it clears them. Eye
poses override the assigned layers during rendering without writing any
timeline keys. Disabling the effect restores manual visibility.

### Transform keyframes

The first and last visible frames of a video, still image or PSD object
are fixed transform keys. A one-frame clip has just one pose. The inspector
edits the key nearest the playhead, choosing the later one on a tie.
The selected bar is bright white. Other bars are translucent. The viewer and export sample the animation
at the actual timeline frame.

1. Place the playhead near either end of the object. Drag the viewer handles
   or edit **Transform** to set the pose at that end.
2. To insert an intermediate pose, right-click the object and choose
   **Add keyframe**. It captures the interpolated pose at the playhead.
3. Drag an interior white bar horizontally to retime it. Hold Alt to bypass
   snapping. A key stops one frame before its neighbor. Dragging the end
   bars trims the object. The pointer shows a horizontal resize arrow
   over draggable bars and PSD layer squares.

**Delete keyframe** removes the nearest interior key only when it is selected.
The endpoints cannot be deleted. Keyframe commands affect only the clicked
object, support undo and redo, and require an unlocked track and a playhead
inside the object. Position, scale, rotation and opacity interpolate linearly
by default. Fit/Fill and aspect lock change at the keyed frame.

### Easing and Bézier curves

Place the playhead between two transform keyframes. Right-click the object
and choose **Add easing…** or **Edit easing…**. You can also use **+** (Add effect)
and choose **Easing**. Bypassing Easing uses linear interpolation. Removing
it clears every curve on the object and keeps the transform keyframes. The panel
shows the clip-relative frame range. At an interior keyframe you edit the
following segment. At the final keyframe you edit the preceding segment.

Open the preset dropdown above the curve and choose **Linear**, **Ease in**,
**Ease out** or **In-out** for a direct move. The dropdown shows **Custom**
for a hand-edited curve and **Section** for part of a split rebound.
Three more presets give the motion a different finish.

| Preset | Motion |
| --- | --- |
| Overshoot | Pass the target once and ease back. Drag either handle to tune the curve. |
| Spring | Oscillate around the target with decreasing amplitude. |
| Bounce | Drop toward the target and rebound three times with decreasing height. |

The white dot follows the playhead. The horizontal axis shows elapsed time
and the vertical axis shows progress. The shaded band spans 0% to 100%.
For a custom Bézier curve, drag the orange or teal handle above the band
to overshoot or below it to wind up in the opposite direction. Spring and
Bounce use fixed curves. Opacity stays within 0–100% and scale cannot go
negative, even when the curve goes outside the band.

Each drag counts as one undo step. Press Escape during a drag to cancel it.
Adding a keyframe inside a curve preserves the motion. For a rebound, the
panel highlights the retained section of the original curve. Choose a preset
to replace just that section. Editing a pose keeps its easing.

### Timeline controls

Right-click the timeline to open the **Edit** menu for commands and their
shortcuts. Use Command in place of Ctrl on macOS. The menu dims commands that
cannot run on the current selection.

| Action | Control |
| --- | --- |
| Open the Tracks menu | Right-click a track header (also selects it as destination) |
| Rename a track | Double-click its name in the timeline or choose Rename from the Tracks menu. Enter or click away to save, Esc to cancel. |
| Seek, play or step | Drag the ruler, Space, Left or Right |
| Select one or extend the selection | Click, Ctrl-click to toggle |
| Select a range | Drag a box from empty space, Ctrl-drag to add |
| Select all or clear | Ctrl+A or Esc |
| Move or trim selected objects together | Drag a body or edge. Esc cancels |
| Resize preview and timeline | Drag the horizontal divider above the timeline |
| Snap to cuts, markers and playhead | Snap button in the timeline corner. Hold Alt to bypass |
| Toggle a marker at the playhead | M |
| Open Object Parameters | Double-click an object on the timeline, or press T |
| Split at playhead | X or Split in the Edit menu (on selected objects, or the top visible object with no selection) |
| Trim selected starts or ends to playhead | [ or ] |
| Copy, cut, paste or duplicate | Ctrl+C, Ctrl+X, Ctrl+V or Ctrl+D |
| Delete or ripple delete | Delete or Shift+Delete |
| Group or ungroup | Ctrl+G or Ctrl+Shift+G |
| Toggle independent editing of group members | L |
| Undo or redo | Ctrl+Z or Ctrl+Shift+Z |
| Cycle Protect, Insert and Overwrite | P or the Mode item in the Edit menu |
| Scroll tracks | Wheel over the track headers or lanes, or Shift-drag empty space |
| Pan through time | Shift+wheel, horizontal trackpad scroll or Shift-drag empty space |
| Zoom or fit | +/− or Ctrl+wheel, 0 |

Scroll down past the last track to see empty rows. Drop or drag a clip onto an
empty row to create tracks implicitly through that row. Trailing empty tracks
are omitted when saving, while empty tracks above a populated track are kept to
preserve row positions. Linked clips keep their
relative track positions. Undo removes the new tracks and reverses the drop
together. Scrolling alone leaves the project and export length unchanged.

Scroll right past the last clip to work in empty time. Hold a clip, bin item
or selection rectangle near any edge to keep scrolling. Trim handles scroll
horizontally. Moving closer to the edge scrolls faster. Playback and frame
stepping keep the playhead in view. Press **0** to fit the edit and return
to the top track.

Drag a bin item onto a lane to place its marked range there. **Protect**
rejects overlaps. **Insert** opens space for the full span on each affected
track, splitting any object that straddles the insertion point. **Overwrite**
replaces only occupied parts of the incoming ranges. Review the before and
after ranges for insert and overwrite edits. Enter applies the change and
Esc discards it.

During a drag, the original dims and a translucent teal clip shows the
destination. Red indicates an invalid drop. Moving existing objects always
rejects collisions.

Paste aligns the earliest copied start to the playhead and preserves lane
positions and timing offsets. Duplicate places a copy immediately after the
selection's span. Each copy has fresh object and group IDs. Ripple delete
pulls subsequent objects earlier by the removed durations on their own tracks.
Existing gaps remain. Group members move and trim together by default. Use
independent editing to change just one member without removing the group.
A locked track blocks the whole edit if it would be changed.

Undo remembers the last 100 timeline actions, including track changes and
markers. The bin and clipboard survive undo. Creating a new project starts
a new history.

### Headless verification

The standalone Rune script exercises splitting, dragging a clip between
tracks, scrubbing and stepping. Run it from the repository root with the
default window size and no input override.

```sh
cargo run --locked -- --script docs/rune-demo.json --at 0.5 --scale 1 \
    --snap target/crocus-demo.png --tree target/crocus-demo.json
```

Headless snapshots wait for the requested frame. Interactive playback
uses the project rate and source presentation timestamps.

### Frame preview

Indexing and decoding run on a worker thread. The playhead maps to a zero-based
source frame on the first video stream of the input file.

For H.264, HEVC, MPEG-4 Part 2 and MPEG-2 video, Crocus tries these paths in order.

1. Read MP4/MOV sample timing, composition offsets and sync samples directly.
2. If the tables are missing or unsuitable, scan compressed packets with FFmpeg
   and parse picture headers to build an in-memory presentation index.
3. Use BestSource for unsupported codecs or ambiguous indexes. Its initial
   decode can take a while. BestSource caches indexes for clips with at least
   100 frames in its default `bsindex` directory.

The first two paths seek from a preceding keyframe and check decoded timestamps
against the index. A failed seek or timestamp mismatch retries the same frame
on the next path. Only BestSource checks decoded frame hashes.

## License

Crocus is licensed under GPLv2 or later, see [LICENSE](LICENSE) for details.

## About the name

I use flower names for my side projects.

`Crocus` (/ˈkroʊkəs/) is a genus of seasonal flowering plants in the family Iridaceae (Iris family). Its another famous name is `saffron`, a spice derived from the flower's stigmas, used in many cuisines, such as risotto alla milanese. :yum:

<p><a href="https://commons.wikimedia.org/wiki/File:Crocus-sp.-4637.jpg#/media/File:Crocus-sp.-4637.jpg"><img src="https://upload.wikimedia.org/wikipedia/commons/b/b8/Crocus-sp.-4637.jpg" alt="3 stamens and style"></a><br>By <a href="//commons.wikimedia.org/wiki/User:Bartiebert" class="mw-redirect" title="User:Bartiebert">Danny S.</a> - <span class="int-own-work" lang="en">Own work</span>, <a href="https://creativecommons.org/licenses/by-sa/3.0" title="Creative Commons Attribution-Share Alike 3.0">CC BY-SA 3.0</a>, <a href="https://commons.wikimedia.org/w/index.php?curid=14576633">Link</a></p>

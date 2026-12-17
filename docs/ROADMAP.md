# Crocus roadmap

The first release should let someone cut a short video from several recordings,
add a still image and a soundtrack, save the edit, reopen it, and export a movie
that matches the preview.

Checked items work in the current editor. Open items are proposed work, grouped
in suggested delivery order. Each milestone ends with a way to verify it.

## What works today

- [x] Import multiple videos and preview individual source frames.
- [x] Play, pause, step by frame and scrub with the Rune timeline.
- [x] Zoom, scroll past the last clip, fit the sequence and toggle snapping.
- [x] Scroll below the last track and create tracks by clicking an empty header or dropping clips.
- [x] Auto-scroll at the edges during timeline drags and follow playback.
- [x] Move and trim clips across video tracks. Split the top clip at the playhead.
- [x] Show the upper video where clips overlap and black where all visible tracks are empty.

- [x] Save, reopen and recover `.crocus` projects with relative paths, atomic writes and offline media relinking.
- [x] Import PNG/JPEG stills (with transparency), edit default duration and stretch edges, and composite layers with position, scale, rotation, opacity and fit/fill controls.
- [x] Import standalone and embedded audio (WAV, MP3, AAC), show waveforms, keep A/V synced, and mix tracks with volume, pan, mute, solo, fades, level meters and clipping warnings.

See the [README](../README.md) for controls and the [agent guide](../AGENTS.md) for implementation details.

## 1. Project setup and media import

- [x] Create a project with a resolution, frame rate and audio sample rate.
      Offer to match the first video and let the user override those settings.
- [x] Import multiple files through a file picker or drag and drop without
      replacing the current edit.
- [x] List sources in a media bin with names, thumbnails, duration and format.
      Preview a source and mark an in-point and out-point before adding it.
- [x] Give sources, tracks and clips stable IDs. Multiple clips can reference
      the same file with independent timing and properties.
- [x] Add, rename, reorder, lock, hide and remove tracks. Confirm removal of
      a populated track.
- [x] Map project time to source timestamps for mixed frame rates and
      variable-frame-rate footage. Keep source frame stepping available.
- [x] Show indexing progress and allow cancellation during slow BestSource opens.

**Verify** by importing two recordings with different frame rates, placing
three excerpts on two tracks and seeking across their boundaries. Trimming
one excerpt must leave the other references to its source unchanged.

## 2. Timeline object editing

The editor applies these commands to video today. Tests exercise linked
audio and still objects in the project model. Import and playback for those
types follow in milestones 4 and 5. Edits leave the source files unchanged.
See the [controls](../README.md#timeline-controls).

- [x] Add a clip at the playhead or drop it at a chosen track and frame.
      Provide insert and overwrite modes with a preview of affected clips.
- [x] Select one clip, extend a selection, select a range with a marquee,
      select all and clear the selection.
- [x] Move a selection across tracks while preserving relative timing.
      Snap to cuts, markers and the playhead.
- [x] Copy, cut, paste and duplicate clips. Paste at the playhead with
      fresh IDs while preserving track offsets, source ranges and properties.
- [x] Delete a selection and leave a gap. Offer a separate ripple delete
      that closes the gap on affected tracks.
- [x] Extend split and trim to selected clips and linked audio. Reject
      zero-length clips and edits outside the available source range.
- [x] Group and ungroup clips. Support linked and independent edits.
- [x] Undo and redo each completed gesture or command as one action.
      Cancel a drag without changing the project. Respect locked tracks.
- [x] Expose commands in menus and keyboard shortcuts. Disable unavailable
      actions and explain conflicts before overwriting material.

**Verify** by cutting a group across two tracks, pasting it twice, splitting
one copy and ripple-deleting part of it. Undo back to the original sequence
and redo to the final state. Check clip IDs, timing and locked tracks.

## 3. Save, reopen and recover projects

- [x] Add Open, Save and Save As to New project. Track unsaved changes and prompt
      before closing or replacing a modified project.
- [x] Save and reopen the [versioned project document](PROJECT.md) with its
      ordered tracks, typed objects, media references and effect stacks.
      Keep decoder indexes, thumbnails and playback buffers out of the file.
- [x] Resolve relative media paths when possible. Show missing media as
      offline clips and allow relinking without losing edits.
- [x] Write saves atomically. Preserve the last good project on failure.
      Add autosave and offer recovery after an interrupted session.
- [x] Validate files on open and give actionable errors for damaged or
      unsupported versions. Add migration tests as the format evolves.

**Verify** by reopening a saved sequence in a fresh process, moving its
media folder and relinking it. Compare preview frames at cuts and gaps.
Simulate a failed save and confirm the previous file still opens.

## 4. Still images and compositing

- [x] Import PNG and JPEG images, including PNG transparency. Give stills
      an editable default duration and allow stretching either edge.
- [x] Add position, scale, rotation, opacity and fit or fill controls.
      Preserve aspect ratio by default.
- [x] Composite visible layers in track order, including transparent image
      overlays, against the project background.
- [x] Save image timing, transforms and opacity. Use the same compositing
      rules in preview and export.

**Verify** by placing a transparent logo over a video cut and a full-frame
photo in a gap. Reopen the project and check the first and last visible
frame of each image.

## 5. Audio playback and mixing

- [x] Import standalone audio and embedded video audio. Start with WAV,
      MP3 and AAC. Link embedded audio to its video by default.
- [x] Show waveforms and support audio objects on any track, trimming, splitting,
      moving, unlinking and relinking.
- [x] Decode and resample to the project rate. Keep audio and video in sync
      across playback, seeks, pauses, cuts and gaps.
- [x] Mix overlapping clips with volume, pan, mute, solo, fades and level meters.
      Output silence in audio gaps and warn about clipping.
- [x] Save mix settings and links. Use the same mix for playback and export.

**Verify** with a clip containing synchronized flashes and clicks. Check
alignment after a split, a seek and several minutes of playback. Reopen the
project and confirm fades, muted tracks and silence in gaps are preserved.

## 6. Video export

- [x] Render the edited sequence from a snapshot of the project. Share frame
      selection, layer composition and audio mixing with preview.
- [x] Export the whole timeline or a marked range. Start with an MP4 preset
      using H.264 video and AAC audio where available. Support silent exports.
- [x] Choose the destination, resolution, frame rate and quality. Check
      encoder availability, missing media and destination validity before starting.
- [x] Encode and mux with FFmpeg on a worker thread. Report progress, allow
      cancellation, clean up partial files and replace an existing destination
      only after successful completion.
- [x] Preserve exact range boundaries, flush delayed frames and keep audio
      aligned through the last frame. Report errors with a useful recovery step.

Run `cargo test --locked export::tests` for the generated acceptance project.

**Verify** by exporting the project below and checking its streams, frame
count and duration with `ffprobe`. Decode frames around cuts and compare them
with the preview using a tolerance for lossy encoding. Check audio timing,
then cancel a second export and confirm the first file is intact.

## First release acceptance project

Build a 30-second sequence at 30 fps using two videos, a transparent PNG,
a still photo and a separate music track. Include a split, a pasted excerpt,
an intentional gap and an audio fade. Save, quit, reopen and export.

- [x] The reopened project preserves all edits and media links.
- [x] The full movie contains 900 video frames, numbered 0 through 899.
- [x] Exporting the half-open range `[150, 450)` produces 300 frames and
      10 seconds of the corresponding mix.
- [x] Preview and export agree on cuts, layers, gaps and audio timing.

## Later work

- [x] Transform keyframes for video, image and PSD objects with draggable timeline indicators and matching preview and export.
- [x] Per-segment easing with editable cubic Bézier curves, overshoot, spring and bounce.
- [x] Additional blend modes, shape masks and clipping masks.
- [x] Per-object color adjustment, 3D LUT presets and FFmpeg .cube import, twist and radial deformation.
- [ ] Additional effects, transitions and speed controls.
- [ ] Text objects, fonts, subtitles and automatic subtitle generation.
- [x] Layered PSD import (`ObjectKind::Psd`), independent layer-tree inspector and toggleable PSDToolKit naming rules (`!` forced on, `*` mutually exclusive groups).
- [x] Isolated PSD inspector preview, per-layer thumbnails and transparency checkerboards.
- [x] Step keyframes for PSD layer and group visibility with draggable timeline markers and matching export.
- [x] Collapsible object effect stack with built-in Transform and PSD Layers, plus optional Blink and Easing controls.
- [x] Procedural PSD blinking with five assignable poses, interval, speed and offset, independent of layer keys.
- [ ] Unpack `ObjectKind::Psd` into a nested sequence (once nested sequences land) and add scripted layer manipulation.
- [ ] Nested sequences or smart objects and a scripting API. Evaluate Lua and Rhai.
- [ ] Themes, localization, customizable keybindings and in-app help.

# Crocus project document, version 1

[Project](../src/project.rs) is the editor's in-memory document and the
versioned UTF-8 JSON `.crocus` file format handled by
[storage.rs](../src/storage.rs). Saves write atomically with relative media
paths when possible, and opening validates schema, references and versions.

The editor currently imports and renders video. The model also represents
audio, images, text, shapes, adjustment objects and effects so they can share
the same editing operations. Their rendering and controls are future work.

## Example

A logo appears over a recording starting five seconds into its source.
A separate soundtrack starts at sample 1,024 of a 48 kHz stream.
The schema test reads this example directly.

```json
{
  "version": 1,
  "settings": {
    "width": 1920, "height": 1080,
    "frameRate": [30000, 1001], "sampleRate": 48000
  },
  "sources": {
    "s1": { "path": "media/recording.mp4" },
    "s2": { "path": "media/logo.png" },
    "s3": { "path": "media/music.wav" }
  },
  "tracks": [
    {
      "id": "t1", "name": "Overlay", "locked": false, "hidden": false,
      "objects": [
        {
          "id": "o1", "type": "image", "start": 0, "duration": 150,
          "source": "s2",
          "effects": [
            {
              "id": "e1", "type": "crocus.transform", "enabled": true,
              "params": { "x": 100, "y": 80, "scale": 0.5, "rotation": 0 }
            }
          ]
        }
      ],
      "effects": []
    },
    {
      "id": "t2", "name": "Recording", "locked": false, "hidden": false,
      "objects": [
        {
          "id": "o2", "type": "video", "start": 0, "duration": 900,
          "source": "s1", "stream": 0, "sourceStart": [5, 1], "speed": [1, 1],
          "effects": []
        }
      ],
      "effects": []
    },
    {
      "id": "t3", "name": "Soundtrack", "locked": false, "hidden": false,
      "objects": [
        {
          "id": "o3", "type": "audio", "start": 0, "duration": 900,
          "source": "s3", "stream": 0, "sourceStart": [8, 375], "speed": [1, 1],
          "effects": []
        }
      ],
      "effects": [
        { "id": "e2", "type": "crocus.volume", "enabled": true, "params": { "gainDb": -6 } }
      ]
    }
  ],
  "effects": []
}
```

## Ownership and identity

- The settings define canvas pixels, project frames per second and output
  samples per second. Rational pairs use `[numerator, denominator]` with a
  positive denominator. Playback fractions use signed 64-bit integers in JSON\n  and 128-bit integers for arithmetic.
- The source map contains every bin entry, including unused media. Keys are
  `s` followed by a canonical unsigned decimal ID. Several objects may
  reference the same file and select different streams. A future writer
  should prefer paths relative to the project directory.
- Tracks run from front to back. Display numbers follow array order.
  Reordering a track moves its objects with it. Each track accepts any object
  type. Objects on the same track cannot overlap. Hidden tracks retain their
  duration. Locked tracks reject timeline edits. Both flags default to false.
- Optional `markers` at the document root are sorted, unique project frame
  numbers. Each object can carry a string `group` ID shared across tracks.
  Copying a selection remaps group IDs. Splitting a linked selection gives
  the right portions their own shared group. Independent editing, the
  clipboard, pending placements and history stay outside the document.
- Track and object IDs are stable strings. Moving an object changes its
  containing array. A split retains the left ID and allocates a new right ID.
  The Rune timeline uses flat clips internally and sends committed moves
  and trims back to the nested model.
- Source indexes, thumbnails, decoder handles, bin marks, playhead, selection
  and pending imports are runtime state. Keep them out of the document.

## Objects and timing

All objects have an ID, a type, a nonnegative start, a positive duration
and an ordered effect stack. Timeline positions count whole project frames
and cover the half-open interval `[start, start + duration)`.

| Type | Additional fields |
| --- | --- |
| `video`, `audio` | Source ID, zero-based container stream index, rational `sourceStart` in seconds and rational playback `speed` |
| `image` | Source ID only. Timeline duration determines how long the still appears |
| `text` | String `content` |
| `shape` | String `geometry` and `fill`, optional string `stroke` |
| `adjustment` | No extra fields. Its effects will operate on underlying layers |

At local frame `i`, source time is `sourceStart + i × speed / frameRate`.
The origin is the first presented sample of the chosen stream. Video uses
the last presentation timestamp at or before this time. Missing or ambiguous
timestamps use a nominal-rate index. Audio can start at a precise sample even
when the object starts on a project-frame boundary.

A left trim advances source time by the signed trim duration times speed.
A split advances the right object's source time by the left duration times
speed. Moving an object leaves source time unchanged. Keep fractions exact
until the final frame or sample lookup. The current UI places video at 1×.

## Effects

Each owner has an ordered `effects` array, empty by default. The intended
render order is object effects, track effects on the combined track output,
then project effects on the final composition or mix. Each effect has an ID
local to its owner, a namespaced type, an enabled flag and a JSON parameter
map. Copying an object gives the copy independent parameter values.

The visual inspector always includes Transform and includes Layers on PSD
objects. These built-in sections require no placeholder records. Optional
effects appear below them in array order. An object can have one
`crocus.easing` effect and a PSD can also have one `crocus.blink` effect.
Their targets are independent. Blink resolves source visibility before
compositing and Easing controls transform interpolation. Collapse state
belongs to the editor.

`crocus.easing` uses an empty `params` map. Curve data stays on the
transform keys. When disabled, interpolation is linear and the curves
remain intact. Removing Easing resets the curves and their subdivisions.
Existing curved keys without an explicit effect expose the Easing section.

A video, image or PSD object can have one enabled or disabled entry of each
of the following types. Numeric parameters are integers.

| Type | Parameters and defaults |
| --- | --- |
| `crocus.color` | `hue` 0 degrees (−180 to 180), `saturation` and `contrast` 100% (0 to 200), `brightness` 0% (−100 to 100) |
| `crocus.lut` | `look` defaults to `Warm`, with `Cool`, `Mono` and `Custom` also available. `strength` defaults to 100% (0 to 100). |
| `crocus.warp` | `twist` 0 degrees (−360 to 360), `bulge` 0% (−100 to 100), `radius` 75% (1 to 150), `centerX` and `centerY` 50% (0 to 100) |

An imported LUT adds a `cube` field beside `params` on the effect. It holds
`name`, `size` and a hex string `rgba` with four bytes per lattice point,
red changing fastest. A custom look requires this field. Built-in looks
can retain an imported cube for later selection. The import path is never
needed for rendering.

A static transform can use a uniform scale or independent axis scales.

```json
{
  "id": "transform",
  "type": "crocus.transform",
  "enabled": true,
  "params": { "x": 100, "y": 80, "scale": 0.5, "rotation": 0, "opacity": 1 }
}
```

## PSD visibility

A `psd` object references a PSD source. Its optional `layerOverrides` map
stores visibility by hierarchical layer or group path. Missing entries use
the document defaults. The clip-wide `psdToolkitRules` flag defaults to true
and applies forced visibility and mutually exclusive sibling rules.

```json
{
  "id": "portrait",
  "type": "psd",
  "source": "s1",
  "start": 90,
  "duration": 120,
  "layerOverrides": { "Face/Smile": false },
  "layerKeys": [
    { "frame": 15, "overrides": { "Face/Smile": true } },
    { "frame": 45, "overrides": {} }
  ]
}
```

Optional `layerKeys` hold complete override maps in strictly increasing
clip-local frame order. The base map applies before the first key. Each key
replaces the map on its exact frame, so the smile above appears at project
frame 105 and returns to the PSD default at frame 135. Trims and splits
retain off-clip keys and rebase them with the clip origin. The inspector
clamps out-of-range times to the nearest frame in the clip. Visibility
changes use no interpolation and have no effect on transform curves.

### Procedural blink

Example `crocus.blink` entry for three eye poses:

```json
{
  "id": "crocus.blink",
  "type": "crocus.blink",
  "enabled": true,
  "params": {
    "intervalSeconds": 4.0,
    "speedFrames": 2,
    "offsetFrames": 6,
    "sourceFrame": 0,
    "poses": ["Eyes/*Open", null, "Eyes/*Half", null, "Eyes/*Closed"]
  }
}
```

The five paths run from open to closed. Skip null entries. Both endpoints
are required for playback. Missing paths, forced-on poses under PSDToolKit
rules and ancestor/descendant pairs leave manual visibility unchanged.
Apply the active pose after layer keys, respecting radio groups. Never save
the resulting visibility as a layer key.

The interval ranges from 0.1 to 60 seconds, speed from 1 to 60 frames per
pose and offset from -600 to 600 frames. Round the interval to the nearest
project frame and extend short cycles to fit the sequence plus one open
frame. The first closing step occurs at one interval plus the signed offset.
Trims and splits advance `sourceFrame` by the change in source origin to
preserve the phase. Moving the object keeps its local timing.

## Transform animation

Video, image and PSD objects may include a `keyframes` array. An absent or
empty array uses the static effects above. Each entry captures the full
transform at a signed frame offset from the object start. For example,
the following array moves an object 120 pixels and fades it out in 30 frames.

```json
[
  { "frame": 0, "easing": [0.42, 0, 0.58, 1], "transform": {
    "x": 0, "y": 0, "scaleX": 1, "scaleY": 1, "lockAspect": true,
    "rotation": 0, "opacity": 1, "fit": "fit"
  }},
  { "frame": 30, "transform": {
    "x": 120, "y": 0, "scaleX": 1, "scaleY": 1, "lockAspect": true,
    "rotation": 0, "opacity": 0, "fit": "fit"
  }}
]
```

Frames must increase strictly. Scale values are nonnegative and opacity
ranges from 0 to 1. Each key stores the timing of the segment leading to
the next key. An omitted `easing` means linear timing. An array
`[x1, y1, x2, y2]` defines the two interior control points of a cubic
Bézier from (0, 0) to (1, 1). Time coordinates satisfy
`0 <= x1 <= x2 <= 1`. Each progress coordinate may range from -0.6 to
1.6. The example uses In-out. Overshoot uses `[0.25, 0.9, 0.35, 1.5]`.
The strings `"spring"` and `"bounce"` select a damped oscillation and a
sequence of parabolic rebounds, respectively.

For normalized elapsed time u, the editor solves x(t) = u and uses y(t)
as the interpolation fraction for numeric channels. Position and rotation
can go beyond the keyframe values. Rotation uses degrees without wrapping.
The final opacity stays in [0, 1] and scale stays nonnegative. Fit mode and
aspect lock hold until the next key. Outside the keyed interval the closest
pose holds. Layer blend and mask settings remain static.

Inserting a key divides an ordered, monotone cubic at t and normalizes each
half. For other curves, a key can store a `section` with the original
`from` and `to` transforms and a normalized time `range` of [start, end].
This preserves motion even between two impacts with identical poses.
Changes to the new endpoints add a linearly interpolated correction.
Choosing a preset clears the section for that segment.

Moves and copies preserve local offsets. A left trim subtracts the trim
length from each offset. A split applies the same adjustment to the right
copy. Both halves keep out-of-range keys to preserve interpolation across
the cut and restore motion when a trim is extended.

# Crocus project format proposal

Use a UTF-8 JSON document with a `.crocus` extension. Version 1 describes
one sequence and its media bin. This is a proposal for [milestone 3](ROADMAP.md).
The editor currently holds the edit in memory and discards it on close.

## Example

A two-second recording plays on the lower track. During the second half,
the upper track replays the first second of the same file.

```json
{
  "version": 1,
  "settings": {
    "width": 1920, "height": 1080,
    "frameRate": { "num": 30000, "den": 1001 },
    "sampleRateHz": 48000
  },
  "sources": [
    {
      "id": "s1", "kind": "video", "path": "media/park.mp4",
      "streamIndex": 0, "timeBase": { "num": 1, "den": 90000 }
    }
  ],
  "tracks": [
    { "id": "upper", "kind": "video", "name": "Replay", "locked": false, "hidden": false },
    { "id": "base", "kind": "video", "name": "Main", "locked": false, "hidden": false }
  ],
  "clips": [
    {
      "id": "c1", "trackId": "base", "sourceId": "s1",
      "startFrame": 0, "durationFrames": 60,
      "anchorTicks": 0, "offsetFrames": 0
    },
    {
      "id": "c2", "trackId": "upper", "sourceId": "s1",
      "startFrame": 30, "durationFrames": 30,
      "anchorTicks": 0, "offsetFrames": 0
    }
  ]
}
```

## Rules

- Keep IDs opaque and stable across saves, moves and renames. Assign fresh
  IDs to duplicates and the right half of a split. Track order runs from
  front to back. Hidden tracks still occupy time. Locking prevents edits.
- Use paths relative to the project folder when possible. Include unused bin
  items. Preserve offline references during relinking. Store the selected
  stream and the time base used to interpret the clip anchors.
- Use whole project frames for positions and durations. A clip owns
  `[startFrame, startFrame + durationFrames)`. The source monitor shows an
  inclusive Out frame. Its following timestamp defines the exclusive end.
- Measure `anchorTicks` from the first presented frame of the source. For
  local project frame `i`, look up the last presentation timestamp at or
  before `anchorTicks × timeBase + (offsetFrames + i) / frameRate` seconds.
  Compare rational numbers exactly. This holds a variable-rate frame until
  the next one starts. If timing is missing or ambiguous, use a uniform
  index at the nominal rate and its reciprocal as the time base.
- A left trim or a split changes the signed offset by the number of project
  frames removed from the left. Keeping the anchor preserves fractional
  timing when project and source rates differ. In memory, `Binding.anchor`
  indexes the timestamp table and `offsetFrames = clip.source_in - preroll`.
- Validate positive dimensions, rates and durations, nonnegative starts,
  unique IDs, valid references, available media bounds and same-track
  collisions. Reject unsupported versions before replacing an active edit.
- Rebuild thumbnails, timestamp indexes, decoder handles and preview buffers.
  Keep playhead, selection, pending imports and UI widgets outside the file.
  Future audio clips can carry sample offsets, stills can omit source timing,
  and transforms can live on individual clips. Version incompatible changes.

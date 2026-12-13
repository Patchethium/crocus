# Crocus

Crocus is a simple, lightweight non-linear video editor. It is written in Rust and ffmpeg, aiming to replace AviUtl in a modern environment.

> [!WARNING]  
> :construction: **WIP, DO NOT USE IN PRODUCTION** :construction:

## Roadmap

Wanna check where we are? Please refer to [ROADMAP.md](docs/ROADMAP.md).

## Features

Some features that AviUtl lacks and Crocus has or will have:

- [ ] Modern UI
- [ ] Cross-platform (Windows, macOS, Linux)
- [ ] I18N support
- [ ] Rhai/JavaScript scripting support
- [ ] Continuous support (the last update of AviUtl was in 2019, 6 years ago)

## Development

### Prerequisites

- Rust, you can install it from [rustup.rs](https://rustup.rs/)
- FFmpeg 9 development libraries and the `ffmpeg` executable for tests
- A C++17 compiler, libclang, pkg-config and xxHash development files
- BestSource and its pixel packing dependency libp2p, built by `bestsource-sys` from the pinned submodules
- mold & clang if you're using Linux

### Build

```bash
# after cloning or changing submodule revisions
git submodule update --init --recursive
# development build
cargo run
# tests
cargo test
# release build
cargo build --release
```

### Frame preview

The slider selects zero-based frames on the first video track of
`vendor/vids/ETS2-record.mp4`. Indexing and decoding run on a worker thread.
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

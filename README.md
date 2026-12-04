# BIK Player

A tiny, cross-platform desktop GUI for playing **Bink 1** (`.bik`) videos — the
old video format used by many PC games. It decodes through your **system
FFmpeg**, so it is small, has no bundled codecs, and works with the FFmpeg you
already trust.

The window shows the video on the left and, on the right:

- **Encoding information** — container, codecs, resolution, frame rate, pixel
  format, duration, bitrate, frame count, audio details.
- **System & decoder status** — whether FFmpeg/ffprobe are installed and whether
  the Bink demuxer and Bink video/audio decoders are present.

![no bundled media](https://img.shields.io/badge/media-none--bundled-brightgreen)

## Features

- Play / Pause / Stop (with audio)
- Open via button, drag-and-drop, or command line
- Encoding details read with `ffprobe`
- Decoder availability check with `ffmpeg -decoders` / `-demuxers`
- Headless CLI modes: `--check`, `--probe`, `--selftest`
- No network access, no telemetry

## Requirements

- Rust 1.85 or newer (2021 edition)
- **FFmpeg and ffprobe on your `PATH`**, built with Bink support.

Check your installation:

```sh
ffmpeg -hide_banner -decoders | grep -i bink
ffmpeg -hide_banner -demuxers  | grep -i bink
```

You should see `binkvideo`, `binkaudio_rdft`, `binkaudio_dct` and the `bink`
demuxer.

Install FFmpeg if needed:

| Platform | Command |
| --- | --- |
| macOS (Homebrew) | `brew install ffmpeg` |
| Debian / Ubuntu | `sudo apt install ffmpeg` |
| Fedora | `sudo dnf install ffmpeg` |
| Windows | Install an FFmpeg build that includes Bink (e.g. gyan.dev / BtbN) |

## Build & run

```sh
cargo run --release -- path/to/intro.bik
```

Or without a file argument and use **Open .bik…**:

```sh
cargo run --release
```

Release binary: `target/release/bik-player`

### macOS app bundle

To get a double-clickable **`BIK Player.app`** in the project folder (plus a
plain `bik-player` binary for the terminal):

```sh
./scripts/build-macos-app.sh
```

The app bundle is ad-hoc signed for local use. It finds Homebrew's FFmpeg even
when launched from Finder, which does not inherit your shell `PATH`.

Built artifacts (`BIK Player.app`, `bik-player`) are intentionally git-ignored.

## Controls

| Action | How |
| --- | --- |
| Open | `Open .bik…`, drag a file onto the window, or pass it on the command line |
| Play / Pause | Buttons, or `Space` |
| Stop | Button, or `S` |
| Volume | Toolbar slider, `Mute` checkbox |

## CLI

```sh
bik-player --check            # system + Bink decoder availability
bik-player --probe FILE.bik   # print encoding information
bik-player --selftest FILE.bik  # decode 30 frames + audio without a window
bik-player --help
bik-player --version
```

`--check` and `--selftest` are useful for confirming a machine can decode Bink
without opening the GUI.

## How it works

- `ffprobe -print_format json` supplies the encoding metadata.
- `ffmpeg` is spawned to decode video to raw RGBA frames; those are streamed
  over a bounded channel and uploaded as an egui texture. The bounded channel
  provides natural backpressure, so pausing does not burn CPU.
- Audio is decoded by a second `ffmpeg` pass to float32 PCM and played with
  [rodio](https://github.com/RustAudio/rodio).
- Decoder detection parses `ffmpeg -decoders` and `ffmpeg -demuxers`.

Because decoding is delegated to FFmpeg, this app contains **no proprietary
codec code** and **no media files**.

## Project layout

```
src/main.rs    entry point + CLI modes
src/app.rs     egui GUI, playback state, info panels
src/player.rs  FFmpeg video subprocess -> RGBA frame stream
src/audio.rs   FFmpeg audio subprocess -> rodio playback
src/ffmpeg.rs  ffprobe parsing + decoder detection
```

## Notes on Bink

Bink is a proprietary format created by RAD Game Tools (now part of Epic
Games). This project is not affiliated with or endorsed by RAD/Epic. It relies
on FFmpeg's independent, open-source Bink decoder. Bink is a trademark of its
respective owners.

Only **Bink 1** (`.bik`) is supported, matching FFmpeg's `binkvideo` decoder.
Bink 2 (`.bk2`) is not supported by this build because FFmpeg does not provide a
Bink 2 decoder.

## License

MIT — see [LICENSE](LICENSE).

# BIK Player

A tiny, cross-platform desktop GUI for playing **Bink 1** (`.bik`) videos — the
old video format used by many PC games. It decodes through your **system
FFmpeg**, so it is small, has no bundled codecs, and works with the FFmpeg you
already trust.

The window shows the video on the left and, on the right:

- **Encoding information** — container, codecs, resolution, frame rate, pixel
  format, duration, bitrate, frame count, audio details.
- **System & decoder status** — whether FFmpeg/ffprobe are installed, whether
  the Bink demuxer and Bink video/audio decoders are present, and whether H.264
  + AAC encoders are available for MP4 export.
- **Export** — convert to MP4, extract audio-only (M4A/WAV), or save all info
  and diagnostics as a TXT file.

![no bundled media](https://img.shields.io/badge/media-none--bundled-brightgreen)

## Features

- Play / Pause / Stop with drawn transport icons
- **Timeline seeking**: click or drag to scrub; `←`/`→` step 5 s,
  `Shift`+`←`/`→` step 1 s
- **Export to MP4** (H.264 + AAC) with progress and cancel
- **Audio-only export** (M4A/AAC or lossless WAV)
- **Diagnostics export** to a TXT file (system, decoders, encoders, full
  encoding info, raw `ffprobe` JSON)
- **Remembers** your last file, folder, volume, and window size between runs
- Open via button (`⌘O` / `Ctrl+O`), drag-and-drop, or command line
- Encoding details read with `ffprobe`
- Decoder / encoder availability check with `ffmpeg -decoders`, `-demuxers`,
  and `-encoders`
- Headless CLI modes: `--check`, `--probe`, `--selftest`, `--export`,
  `--diagnostics`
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
| Open | `Open…` button, `⌘O` / `Ctrl+O`, drag a file onto the window, or pass it on the command line |
| Play / Pause | Transport buttons, or `Space` |
| Stop | Transport button, or `S` |
| Seek | Click or drag the timeline; `←`/`→` step 5 s; `Shift`+`←`/`→` step 1 s |
| Export | `Export` menu in the toolbar, or the buttons in the side panel |
| Volume | Toolbar slider, `Mute` checkbox |

## Export

All exports run through the system FFmpeg with a live progress bar and a
**Cancel** button, and can also be done headless from the CLI.

### MP4 video

- H.264 video (`libx264`, or hardware `h264_videotoolbox` if `libx264` is absent)
- AAC audio at 192 kbit/s
- `+faststart` so the file starts quickly when streamed

The app checks for a usable H.264 and AAC encoder and disables MP4 export if
they are missing. Re-encoding is not lossless — it is meant for compatibility,
not archival.

### Audio only

Pick **Audio (M4A)…** for an AAC `.m4a` (small, plays everywhere) or
**Audio (WAV)…** for an uncompressed `.wav` (lossless).

### Diagnostics TXT

**Save diagnostics…** writes a TXT report with app/OS info, FFmpeg + ffprobe
versions and paths, every Bink decoder and export encoder status, the complete
parsed file information, the raw `ffprobe` JSON, and the current playback
state.

## Remembered settings

The app automatically remembers (via `eframe`'s storage):

- The last opened file (reopened on the next launch if it still exists)
- The last used folder for open/export dialogs
- Volume and mute state
- Window size and position

## CLI

```sh
bik-player --check            # system + Bink decoder availability
bik-player --probe FILE.bik   # print encoding information
bik-player --selftest FILE.bik  # decode 30 frames, seek, + audio without a window
bik-player --export IN OUT    # convert based on OUT's extension (.mp4/.m4a/.wav)
bik-player --diagnostics FILE # print the full diagnostics report
bik-player --help
bik-player --version
```

`--check` and `--selftest` are useful for confirming a machine can decode Bink
without opening the GUI. `--export` picks MP4, M4A, or WAV from the output
extension and prints progress in the terminal.

## How it works

- `ffprobe -print_format json` supplies the encoding metadata.
- `ffmpeg` is spawned to decode video to raw RGBA frames; those are streamed
  over a bounded channel and uploaded as an egui texture. The bounded channel
  provides natural backpressure, so pausing does not burn CPU.
- Audio is decoded by a second `ffmpeg` pass to float32 PCM and played with
  [rodio](https://github.com/RustAudio/rodio).
- Decoder detection parses `ffmpeg -decoders` and `ffmpeg -demuxers`.
- Exports run additional `ffmpeg` passes (`libx264` + `aac`, or audio-only) and
  read the `-progress` stream to drive the progress bar.
- Seeking re-spawns the video decoder at the target timestamp (`ffmpeg -ss`) and
  seeks the pre-decoded PCM buffer with rodio.
- Timeline scrubbing pauses the decoder while you drag, then seeks on release.

Because decoding is delegated to FFmpeg, this app contains **no proprietary
codec code** and **no media files**.

## Project layout

```
src/main.rs    entry point + CLI modes
src/app.rs     egui GUI, playback state, timeline, info panels
src/player.rs  FFmpeg video subprocess -> RGBA frame stream (with -ss seeking)
src/audio.rs   FFmpeg audio subprocess -> rodio playback
src/export.rs  FFmpeg MP4/M4A/WAV exports with progress + cancel
src/report.rs  diagnostics TXT report builder
src/ffmpeg.rs  ffprobe parsing + decoder/encoder detection
src/icon.png   app + window icon (bundled at compile time)
```

## App icon

`src/icon.png` is embedded into the window icon at compile time. On macOS,
`scripts/build-macos-app.sh` also turns it into an `.icns` so **BIK Player.app**
shows the icon in Finder, the Dock, and the app switcher.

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

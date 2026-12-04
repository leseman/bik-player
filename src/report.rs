//! Human-readable diagnostics reports (the "save info as TXT" feature).

use std::fmt::Write as _;
use std::path::Path;

use crate::ffmpeg::{DecoderStatus, Probe};

/// Snapshot of playback state included in the report.
pub struct PlaybackInfo<'a> {
    pub state: &'a str,
    pub duration: f64,
    pub fps: f64,
    pub total_frames: Option<u64>,
    pub current_time: f64,
    pub video_size: (usize, usize),
    pub audio_note: Option<&'a str>,
    pub volume: f32,
    pub muted: bool,
}

/// Build the full diagnostics text: system/decoder status, file info, every
/// parsed ffprobe field, the raw ffprobe JSON, and current playback state.
pub fn build(
    file: Option<&Path>,
    probe: Option<&Probe>,
    status: &DecoderStatus,
    playback: &PlaybackInfo<'_>,
    raw_probe: Option<&str>,
) -> String {
    let mut out = String::new();
    let mark = |ok: bool| if ok { "OK" } else { "missing" };

    let _ = writeln!(out, "BIK Player diagnostics");
    let _ = writeln!(out, "App version : {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(
        out,
        "OS / arch   : {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(
        out,
        "CPU cores   : {}",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    );
    let _ = writeln!(out);

    let _ = writeln!(out, "== System ==");
    let _ = writeln!(
        out,
        "ffmpeg          : {} ({})",
        if status.ffmpeg_version.is_empty() {
            "-"
        } else {
            &status.ffmpeg_version
        },
        mark(status.ffmpeg_found)
    );
    let _ = writeln!(out, "ffmpeg path     : {}", status.ffmpeg_path);
    let _ = writeln!(
        out,
        "ffprobe         : {} ({})",
        if status.ffprobe_version.is_empty() {
            "-"
        } else {
            &status.ffprobe_version
        },
        mark(status.ffprobe_found)
    );
    let _ = writeln!(out, "bink demuxer    : {}", mark(status.demuxer_bink));
    let _ = writeln!(out, "binkvideo       : {}", mark(status.dec_video));
    let _ = writeln!(out, "binkaudio_rdft  : {}", mark(status.dec_audio_rdft));
    let _ = writeln!(out, "binkaudio_dct   : {}", mark(status.dec_audio_dct));
    let _ = writeln!(out, "enc libx264     : {}", mark(status.enc_libx264));
    let _ = writeln!(
        out,
        "enc videotoolbox: {}",
        mark(status.enc_h264_videotoolbox)
    );
    let _ = writeln!(out, "enc aac         : {}", mark(status.enc_aac));
    let _ = writeln!(
        out,
        "MP4 export      : {}",
        if status.can_export_mp4() {
            format!(
                "ready (H.264 encoder: {})",
                status.h264_encoder_name().unwrap_or("?")
            )
        } else {
            "unavailable (needs an H.264 and an AAC encoder)".to_string()
        }
    );
    let _ = writeln!(
        out,
        "decode ready    : {}",
        if status.all_ok() { "yes" } else { "no" }
    );
    let _ = writeln!(out);

    if let Some(path) = file {
        let _ = writeln!(out, "== File ==");
        let _ = writeln!(out, "path: {}", path.display());
        if let Ok(meta) = std::fs::metadata(path) {
            let _ = writeln!(out, "size: {} bytes", meta.len());
        }
        let _ = writeln!(out);
    }

    if let Some(probe) = probe {
        write_probe(&mut out, probe);
    }

    if let Some(raw) = raw_probe {
        let _ = writeln!(out, "== Raw ffprobe JSON ==");
        let _ = writeln!(out, "{}", raw.trim());
        let _ = writeln!(out);
    }

    let _ = writeln!(out, "== Playback ==");
    let _ = writeln!(out, "state          : {}", playback.state);
    let _ = writeln!(out, "current time   : {}", fmt_time(playback.current_time));
    let _ = writeln!(out, "duration       : {}", fmt_time(playback.duration));
    let _ = writeln!(out, "frame rate     : {:.3} fps", playback.fps);
    if let Some(frames) = playback.total_frames {
        let _ = writeln!(out, "total frames   : {frames}");
    }
    let _ = writeln!(
        out,
        "video size     : {} x {}",
        playback.video_size.0, playback.video_size.1
    );
    if let Some(note) = playback.audio_note {
        let _ = writeln!(out, "audio          : {note}");
    }
    let _ = writeln!(
        out,
        "volume         : {:.0}%{}",
        playback.volume * 100.0,
        if playback.muted { " (muted)" } else { "" }
    );

    out
}

fn write_probe(out: &mut String, probe: &Probe) {
    let f = &probe.format;
    let _ = writeln!(out, "== Container ==");
    if let Some(name) = f.format_long_name.as_deref().or(f.format_name.as_deref()) {
        let _ = writeln!(out, "format: {name}");
    } else if let Some(name) = f.format_name.as_deref() {
        let _ = writeln!(out, "format: {name}");
    }
    if let Some(duration) = f.duration.as_deref() {
        let _ = writeln!(out, "duration: {duration} s");
    }
    if let Some(bitrate) = f.bit_rate.as_deref() {
        let _ = writeln!(out, "bitrate: {bitrate} bit/s");
    }
    if let Some(size) = f.size.as_deref() {
        let _ = writeln!(out, "size: {size} bytes");
    }
    let _ = writeln!(out);

    for (i, s) in probe.streams.iter().enumerate() {
        let _ = writeln!(out, "== Stream #{i} ==");
        if let Some(kind) = s.codec_type.as_deref() {
            let _ = writeln!(out, "type: {kind}");
        }
        if let Some(name) = s.codec_name.as_deref() {
            let _ = writeln!(out, "codec_name: {name}");
        }
        if let Some(name) = s.codec_long_name.as_deref() {
            let _ = writeln!(out, "codec_long_name: {name}");
        }
        if let (Some(w), Some(h)) = (s.width, s.height) {
            let _ = writeln!(out, "size: {w}x{h}");
        }
        if let Some(pix_fmt) = s.pix_fmt.as_deref() {
            let _ = writeln!(out, "pix_fmt: {pix_fmt}");
        }
        if let Some(rate) = s.r_frame_rate.as_deref() {
            let _ = writeln!(out, "r_frame_rate: {rate}");
        }
        if let Some(rate) = s.avg_frame_rate.as_deref() {
            let _ = writeln!(out, "avg_frame_rate: {rate}");
        }
        if let Some(rate) = s.sample_rate.as_deref() {
            let _ = writeln!(out, "sample_rate: {rate} Hz");
        }
        if let Some(channels) = s.channels {
            let _ = writeln!(out, "channels: {channels}");
        }
        if let Some(layout) = s.channel_layout.as_deref() {
            let _ = writeln!(out, "channel_layout: {layout}");
        }
        if let Some(duration) = s.duration.as_deref() {
            let _ = writeln!(out, "duration: {duration} s");
        }
        if let Some(frames) = s.nb_frames.as_deref() {
            let _ = writeln!(out, "nb_frames: {frames}");
        }
        if let Some(bitrate) = s.bit_rate.as_deref() {
            let _ = writeln!(out, "bit_rate: {bitrate} bit/s");
        }
        let _ = writeln!(out);
    }
}

fn fmt_time(seconds: f64) -> String {
    let total = seconds.max(0.0);
    format!("{:.3} s", total)
}

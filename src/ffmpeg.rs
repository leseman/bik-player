//! Thin helpers around the system `ffmpeg` / `ffprobe` binaries.
//!
//! The player deliberately shells out instead of linking against libav*: that
//! keeps the build dependency-free and lets the user use whatever FFmpeg they
//! already have installed.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Probe {
    #[serde(default)]
    pub streams: Vec<Stream>,
    #[serde(default)]
    pub format: Format,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Stream {
    pub codec_name: Option<String>,
    pub codec_long_name: Option<String>,
    pub codec_type: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pix_fmt: Option<String>,
    pub r_frame_rate: Option<String>,
    pub avg_frame_rate: Option<String>,
    pub sample_rate: Option<String>,
    pub channels: Option<u32>,
    pub channel_layout: Option<String>,
    pub duration: Option<String>,
    pub nb_frames: Option<String>,
    pub bit_rate: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Format {
    pub format_name: Option<String>,
    pub format_long_name: Option<String>,
    pub duration: Option<String>,
    pub bit_rate: Option<String>,
    pub size: Option<String>,
}

impl Probe {
    pub fn video(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|s| s.codec_type.as_deref() == Some("video"))
    }

    pub fn audio(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|s| s.codec_type.as_deref() == Some("audio"))
    }
}

fn run_probe(path: &Path) -> Result<Vec<u8>, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("could not run ffprobe: {e}. Is FFmpeg installed and on PATH?"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("ffprobe failed: {}", err.trim()));
    }

    Ok(out.stdout)
}

/// Run `ffprobe` and parse its JSON description of `path`.
pub fn probe(path: &Path) -> Result<Probe, String> {
    let raw = run_probe(path)?;
    serde_json::from_slice(&raw).map_err(|e| format!("could not parse ffprobe output: {e}"))
}

/// Run `ffprobe` and return the raw JSON, including fields the player does not
/// otherwise use. Handy for diagnostics.
pub fn probe_json(path: &Path) -> Result<String, String> {
    let raw = run_probe(path)?;
    String::from_utf8(raw).map_err(|e| format!("ffprobe output was not UTF-8: {e}"))
}

#[derive(Debug, Clone, Default)]
pub struct DecoderStatus {
    pub ffmpeg_found: bool,
    pub ffmpeg_path: String,
    pub ffmpeg_version: String,
    pub ffprobe_found: bool,
    pub ffprobe_version: String,
    pub demuxer_bink: bool,
    pub dec_video: bool,
    pub dec_audio_rdft: bool,
    pub dec_audio_dct: bool,
    pub enc_libx264: bool,
    pub enc_h264_videotoolbox: bool,
    pub enc_aac: bool,
}

impl DecoderStatus {
    /// Bink 1 needs the demuxer, the video decoder and at least one of the two
    /// Bink audio decoders (RDFT or DCT).
    pub fn all_ok(&self) -> bool {
        self.ffmpeg_found
            && self.ffprobe_found
            && self.demuxer_bink
            && self.dec_video
            && (self.dec_audio_rdft || self.dec_audio_dct)
    }

    pub fn h264_encoder_name(&self) -> Option<&'static str> {
        if self.enc_libx264 {
            Some("libx264")
        } else if self.enc_h264_videotoolbox {
            Some("h264_videotoolbox")
        } else {
            None
        }
    }

    pub fn can_export_mp4(&self) -> bool {
        self.h264_encoder_name().is_some() && self.enc_aac
    }
}

/// Make sure `ffmpeg` / `ffprobe` can be found even when the app was started
/// from Finder, where the process does not inherit the user's shell `PATH`.
pub fn ensure_runtime_path() {
    if find_in_path("ffmpeg").is_some() && find_in_path("ffprobe").is_some() {
        return;
    }

    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    let extra = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
    #[cfg(not(target_os = "macos"))]
    let extra = ["/usr/local/bin", "/usr/bin", "/bin"];

    for dir in extra {
        let candidate = PathBuf::from(dir);
        if candidate.is_dir() && !dirs.iter().any(|existing| existing == &candidate) {
            dirs.push(candidate);
        }
    }

    if let Ok(joined) = std::env::join_paths(&dirs) {
        std::env::set_var("PATH", joined);
    }
}

/// Query the system for FFmpeg and the Bink components we care about.
pub fn detect() -> DecoderStatus {
    let mut s = DecoderStatus::default();

    if let Ok(out) = Command::new("ffmpeg").arg("-version").output() {
        if out.status.success() {
            s.ffmpeg_found = true;
            s.ffmpeg_version = first_line(&out.stdout);
            s.ffmpeg_path = find_in_path("ffmpeg")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "ffmpeg".to_string());
        }
    }

    if let Ok(out) = Command::new("ffprobe").arg("-version").output() {
        if out.status.success() {
            s.ffprobe_found = true;
            s.ffprobe_version = first_line(&out.stdout);
        }
    }

    if s.ffmpeg_found {
        if let Ok(out) = Command::new("ffmpeg")
            .args(["-hide_banner", "-decoders"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            s.dec_video = text.contains(" binkvideo ");
            s.dec_audio_rdft = text.contains(" binkaudio_rdft ");
            s.dec_audio_dct = text.contains(" binkaudio_dct ");
        }

        if let Ok(out) = Command::new("ffmpeg")
            .args(["-hide_banner", "-demuxers"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            s.demuxer_bink = text
                .lines()
                .any(|line| line.split_whitespace().any(|token| token == "bink"));
        }

        if let Ok(out) = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let has = |name: &str| {
                text.lines()
                    .any(|line| line.split_whitespace().nth(1) == Some(name))
            };
            s.enc_libx264 = has("libx264");
            s.enc_h264_videotoolbox = has("h264_videotoolbox");
            s.enc_aac = has("aac");
        }
    }

    s
}

fn first_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Locate an executable on PATH without relying on a Unix-only `which`.
fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let candidates: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };

    for dir in std::env::split_paths(&path) {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

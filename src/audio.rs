//! Audio decoding and playback.
//!
//! Audio is decoded to a float32 PCM buffer with FFmpeg and then handed to
//! rodio. It is intentionally simple: pre-decode the whole track, then use a
//! `Player` for play/pause/stop. This keeps A/V control straightforward for
//! the short clips Bink is normally used for.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub struct AudioData {
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
}

impl AudioData {
    pub fn duration_secs(&self) -> f64 {
        let per_second = self.channels as f64 * self.sample_rate as f64;
        if per_second <= 0.0 {
            0.0
        } else {
            self.samples.len() as f64 / per_second
        }
    }
}

/// Decode the first audio track to interleaved stereo f32 PCM at 44.1 kHz.
pub fn decode(path: &Path) -> Result<AudioData, String> {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", "44100", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run ffmpeg for audio: {e}"))?;

    if !out.status.success() {
        return Err(format!(
            "audio decode failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }

    if out.stdout.len() % 4 != 0 {
        return Err("audio decoder returned misaligned PCM data".to_string());
    }

    let samples: Vec<f32> = out
        .stdout
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();

    if samples.is_empty() {
        return Err("no audio samples decoded".to_string());
    }

    Ok(AudioData {
        samples,
        channels: 2,
        sample_rate: 44_100,
    })
}

/// Owns the OS audio device and rodio player. Dropping it stops audio.
pub struct AudioOut {
    _sink: rodio::MixerDeviceSink,
    player: rodio::Player,
}

impl AudioOut {
    pub fn open() -> Result<Self, String> {
        let sink = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| format!("could not open audio device: {e}"))?;
        let player = rodio::Player::connect_new(sink.mixer());
        Ok(Self {
            _sink: sink,
            player,
        })
    }

    /// Replace whatever is queued with `data` and start at `offset` seconds.
    pub fn play_from(&self, data: &AudioData, offset: f64, volume: f32) {
        self.player.stop();
        // Keep the player paused until the seek has been applied so we do not
        // hear a sliver of audio from the start.
        self.player.pause();

        let channels = rodio::ChannelCount::new(data.channels).unwrap_or(std::num::NonZeroU16::MIN);
        let rate = rodio::SampleRate::new(data.sample_rate).unwrap_or(std::num::NonZeroU32::MIN);

        let source = rodio::buffer::SamplesBuffer::new(channels, rate, data.samples.clone());
        self.player.append(source);
        self.player.set_volume(volume.clamp(0.0, 1.0));

        if offset.is_finite() && offset > 0.0 {
            let _ = self.player.try_seek(Duration::from_secs_f64(offset));
        }

        self.player.play();
    }

    pub fn pause(&self) {
        self.player.pause();
    }

    pub fn resume(&self) {
        self.player.play();
    }

    pub fn stop(&self) {
        self.player.stop();
    }

    pub fn set_volume(&self, volume: f32) {
        self.player.set_volume(volume.clamp(0.0, 1.0));
    }
}

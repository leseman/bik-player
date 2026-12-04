//! Video decoding: spawn `ffmpeg`, read raw RGBA frames from its stdout, and
//! pace them from the GUI thread. Backpressure on the bounded channel keeps
//! FFmpeg from racing ahead while playback is paused.

use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

pub enum PollResult {
    Frame(Vec<u8>),
    Wait(Duration),
    Ended,
}

pub struct VideoStream {
    child: Child,
    rx: Receiver<Vec<u8>>,
    pub width: usize,
    pub height: usize,
    pub fps: f64,
    /// Presentation time of the first decoded frame.
    pub start_time: f64,
    pub frame_index: u64,
    next_deadline: Instant,
    ended: bool,
}

impl VideoStream {
    /// Start decoding `path` as raw `rgba` frames at its native resolution,
    /// beginning at `start_time` seconds.
    pub fn spawn(
        path: &Path,
        width: usize,
        height: usize,
        fps: f64,
        start_time: f64,
    ) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("invalid video dimensions".to_string());
        }

        let start_time = if start_time.is_finite() && start_time > 0.0 {
            start_time
        } else {
            0.0
        };

        let mut command = Command::new("ffmpeg");
        command.args(["-hide_banner", "-loglevel", "error"]);
        if start_time > 0.001 {
            command.args(["-ss", &format!("{start_time:.3}")]);
        }
        let mut child = command
            .arg("-i")
            .arg(path)
            .args(["-an", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("could not start ffmpeg: {e}"))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg produced no stdout".to_string())?;

        let frame_size = width * height * 4;
        let (tx, rx) = sync_channel(3);

        thread::spawn(move || {
            let mut reader = BufReader::with_capacity(frame_size.max(64 * 1024), stdout);
            loop {
                let mut buf = vec![0u8; frame_size];
                match reader.read_exact(&mut buf) {
                    Ok(()) => {
                        if tx.send(buf).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let fps = if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            15.0
        };
        let frame_dur = Duration::from_secs_f64(1.0 / fps);

        Ok(Self {
            child,
            rx,
            width,
            height,
            fps,
            start_time,
            frame_index: 0,
            next_deadline: Instant::now() + frame_dur,
            ended: false,
        })
    }

    /// Pull the next frame if it is due. Returns how long to wait otherwise.
    pub fn poll(&mut self) -> PollResult {
        if self.ended {
            return PollResult::Ended;
        }

        let now = Instant::now();
        if now < self.next_deadline {
            return PollResult::Wait(self.next_deadline - now);
        }

        match self.rx.try_recv() {
            Ok(frame) => {
                self.frame_index += 1;
                let frame_dur = Duration::from_secs_f64(1.0 / self.fps);
                self.next_deadline = now + frame_dur;
                PollResult::Frame(frame)
            }
            Err(TryRecvError::Empty) => PollResult::Wait(Duration::from_millis(2)),
            Err(TryRecvError::Disconnected) => {
                self.ended = true;
                PollResult::Ended
            }
        }
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ended = true;
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Decode the first frame to RGBA so the UI can show a poster before playback.
pub fn extract_first_frame(path: &Path, width: usize, height: usize) -> Result<Vec<u8>, String> {
    extract_frame_at(path, width, height, 0.0)
}

/// Decode a single frame at `time` seconds for scrubbing previews.
pub fn extract_frame_at(
    path: &Path,
    width: usize,
    height: usize,
    time: f64,
) -> Result<Vec<u8>, String> {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error"]);
    if time.is_finite() && time > 0.001 {
        command.args(["-ss", &format!("{time:.3}")]);
    }
    let out = command
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run ffmpeg: {e}"))?;

    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }

    let expected = width * height * 4;
    if out.stdout.len() < expected {
        return Err("ffmpeg returned an incomplete frame".to_string());
    }

    let mut frame = out.stdout;
    frame.truncate(expected);
    Ok(frame)
}

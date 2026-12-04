//! MP4 export through the system FFmpeg.
//!
//! Export is a second, independent `ffmpeg` pass that re-encodes the Bink file
//! to H.264 + AAC in an MP4 container. It runs on a background thread and
//! reports progress through a channel, so the GUI stays responsive and the
//! export can be cancelled.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[derive(Debug)]
pub enum ExportEvent {
    /// Encoded position in seconds, from `ffmpeg -progress`.
    Progress {
        seconds: f64,
    },
    Done {
        output: PathBuf,
    },
    Failed(String),
    Cancelled,
}

/// A running MP4 export. Dropping it asks FFmpeg to stop.
pub struct ExportJob {
    rx: Receiver<ExportEvent>,
    cancel: Arc<AtomicBool>,
    pub output: PathBuf,
    pub duration: f64,
}

impl ExportJob {
    /// Start encoding `input` to `output`.
    ///
    /// `duration` is only used for progress display; pass 0.0 if unknown.
    pub fn spawn(
        input: &Path,
        output: &Path,
        duration: f64,
        encoder: &str,
    ) -> Result<Self, String> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(input)
            .args(["-map", "0:v:0", "-map", "0:a?"])
            // Keep yuv420p happy with odd-sized sources.
            .args(["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2"]);

        if encoder == "libx264" {
            cmd.args(["-c:v", "libx264", "-preset", "medium", "-crf", "20"]);
        } else {
            // VideoToolbox (and other hardware encoders) ignore -crf.
            cmd.args(["-c:v", encoder, "-b:v", "6M"]);
        }

        cmd.args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k"])
            .args(["-movflags", "+faststart"])
            .args(["-progress", "pipe:1", "-nostats"])
            .arg(output)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start ffmpeg: {e}"))?;

        let stderr = child.stderr.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg produced no stdout".to_string())?;

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_thread = Arc::clone(&cancel);
        let out_path = output.to_path_buf();
        let (tx, rx) = channel();

        thread::spawn(move || {
            run_child(child, stdout, stderr, tx, cancel_thread, out_path);
        });

        Ok(Self {
            rx,
            cancel,
            output: output.to_path_buf(),
            duration,
        })
    }

    /// Non-blocking receive of the next event.
    pub fn try_recv(&self) -> Option<ExportEvent> {
        match self.rx.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(ExportEvent::Failed(
                "export thread stopped unexpectedly".to_string(),
            )),
        }
    }

    /// Ask FFmpeg to stop. The partial file is deleted afterwards.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run_child(
    mut child: Child,
    stdout: impl Read,
    stderr: Option<impl Read + Send + 'static>,
    tx: std::sync::mpsc::Sender<ExportEvent>,
    cancel: Arc<AtomicBool>,
    output: PathBuf,
) {
    let stderr_reader = stderr.map(|stderr| {
        thread::spawn(move || {
            let mut text = String::new();
            let mut reader = BufReader::new(stderr);
            let _ = reader.read_to_string(&mut text);
            text
        })
    });

    let mut consumer_gone = false;
    let reader = BufReader::new(stdout);
    for line in reader.lines() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(line) = line else { break };
        if let Some(seconds) = parse_progress_line(&line) {
            if tx.send(ExportEvent::Progress { seconds }).is_err() {
                consumer_gone = true;
                break;
            }
        }
    }

    if consumer_gone || cancel.load(Ordering::Relaxed) {
        let _ = child.kill();
    }

    let status = child.wait();
    let stderr = stderr_reader
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default();
    let cancelled = cancel.load(Ordering::Relaxed);

    if cancelled || consumer_gone {
        let _ = std::fs::remove_file(&output);
        let _ = tx.send(ExportEvent::Cancelled);
        return;
    }

    match status {
        Ok(status) if status.success() => {
            let _ = tx.send(ExportEvent::Done { output });
        }
        Ok(status) => {
            let _ = tx.send(ExportEvent::Failed(format!(
                "ffmpeg exited with {status}: {}",
                stderr.trim()
            )));
        }
        Err(e) => {
            let _ = tx.send(ExportEvent::Failed(format!(
                "could not wait for ffmpeg: {e}"
            )));
        }
    }
}

/// Blocking export used by the `--export` CLI mode.
pub fn export_blocking(
    input: &Path,
    output: &Path,
    duration: f64,
    encoder: &str,
) -> Result<(), String> {
    let job = ExportJob::spawn(input, output, duration, encoder)?;
    let mut last: Option<f64> = None;
    loop {
        match job.try_recv() {
            Some(ExportEvent::Progress { seconds }) => {
                if duration > 0.0 && last != Some(seconds) {
                    last = Some(seconds);
                    let percent = (seconds / duration * 100.0).clamp(0.0, 100.0);
                    eprint!("\r  encoding … {percent:5.1}%");
                }
            }
            Some(ExportEvent::Done { .. }) => {
                eprintln!("\r  encoding … 100.0%");
                return Ok(());
            }
            Some(ExportEvent::Failed(e)) => return Err(e),
            Some(ExportEvent::Cancelled) => return Err("export cancelled".to_string()),
            None => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn parse_progress_line(line: &str) -> Option<f64> {
    let (key, value) = line.split_once('=')?;
    let value = value.trim();
    match key.trim() {
        // FFmpeg reports both of these in microseconds despite the name of the
        // second one.
        "out_time_us" | "out_time_ms" => value.parse::<f64>().ok().map(|us| us / 1_000_000.0),
        "out_time" => parse_timestamp(value),
        _ => None,
    }
}

fn parse_timestamp(value: &str) -> Option<f64> {
    let mut parts = value.split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    let total = hours * 3600.0 + minutes * 60.0 + seconds;
    total.is_finite().then_some(total)
}

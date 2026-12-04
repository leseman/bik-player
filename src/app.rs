//! The egui GUI: video on the left, encoding + decoder/system info on the right.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui;

use crate::audio::{self, AudioData, AudioOut};
use crate::export::{AudioFormat, ExportEvent, ExportJob, ExportKind};
use crate::ffmpeg::{self, DecoderStatus, Probe};
use crate::player::{self, PollResult, VideoStream};
use crate::report;

const GREEN: egui::Color32 = egui::Color32::from_rgb(96, 200, 130);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(230, 170, 80);
const RED: egui::Color32 = egui::Color32::from_rgb(235, 105, 105);

/// How far the arrow keys scrub (Shift makes it finer).
const ARROW_STEP_SECS: f64 = 5.0;
const ARROW_FINE_STEP_SECS: f64 = 1.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum PlayState {
    #[default]
    NoFile,
    Ready,
    Playing,
    Paused,
    Ended,
}

#[derive(Clone, Copy)]
enum ExportAction {
    Video,
    AudioM4a,
    AudioWav,
    Diagnostics,
}

#[derive(Clone, Copy)]
enum TransportIcon {
    Play,
    Pause,
    Stop,
}

/// Persisted between runs via `eframe`'s storage.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct SavedState {
    last_file: Option<PathBuf>,
    last_folder: Option<PathBuf>,
    volume: f32,
    muted: bool,
}

impl Default for SavedState {
    fn default() -> Self {
        Self {
            last_file: None,
            last_folder: None,
            volume: 0.8,
            muted: false,
        }
    }
}

pub struct BikPlayerApp {
    egui_ctx: egui::Context,
    status: DecoderStatus,

    path: Option<PathBuf>,
    probe: Option<Probe>,
    state: PlayState,
    error: Option<String>,

    video_size: (usize, usize),
    fps: f64,
    total_frames: Option<u64>,
    current_time: f64,

    video: Option<VideoStream>,
    texture: Option<egui::TextureHandle>,
    poster: Option<(Vec<u8>, usize, usize)>,

    audio_rx: Option<Receiver<Result<AudioData, String>>>,
    audio_data: Option<AudioData>,
    audio_error: Option<String>,
    audio_out: Option<AudioOut>,
    audio_started: bool,
    /// Set after a (re)start so audio begins on the first decoded frame.
    pending_audio_start: bool,
    volume: f32,
    muted: bool,

    export: Option<ExportJob>,
    export_seconds: f64,
    export_message: Option<(bool, String)>,
    info_message: Option<(bool, String)>,

    scrubbing: bool,
    scrub_resume: bool,
    last_folder: Option<PathBuf>,
}

impl Default for BikPlayerApp {
    fn default() -> Self {
        Self {
            egui_ctx: egui::Context::default(),
            status: DecoderStatus::default(),
            path: None,
            probe: None,
            state: PlayState::NoFile,
            error: None,
            video_size: (0, 0),
            fps: 0.0,
            total_frames: None,
            current_time: 0.0,
            video: None,
            texture: None,
            poster: None,
            audio_rx: None,
            audio_data: None,
            audio_error: None,
            audio_out: None,
            audio_started: false,
            pending_audio_start: false,
            volume: 0.8,
            muted: false,
            export: None,
            export_seconds: 0.0,
            export_message: None,
            info_message: None,
            scrubbing: false,
            scrub_resume: false,
            last_folder: None,
        }
    }
}

impl BikPlayerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let saved: SavedState = cc
            .storage
            .and_then(|storage| eframe::get_value(storage, eframe::APP_KEY))
            .unwrap_or_default();

        let mut app = Self {
            egui_ctx: cc.egui_ctx.clone(),
            status: ffmpeg::detect(),
            volume: saved.volume,
            muted: saved.muted,
            last_folder: saved.last_folder,
            ..Self::default()
        };

        // Command-line file wins; otherwise reopen the last file if it still
        // exists on disk.
        if let Some(path) = initial.or_else(|| saved.last_file.filter(|path| path.is_file())) {
            app.open_file(path);
        }
        app
    }

    // ---------------------------------------------------------------- media

    fn open_file(&mut self, path: PathBuf) {
        self.reset_media();
        self.path = Some(path.clone());
        if let Some(parent) = path.parent() {
            self.last_folder = Some(parent.to_path_buf());
        }

        let probe = match ffmpeg::probe(&path) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e);
                return;
            }
        };

        let Some(video) = probe.video() else {
            self.error = Some("No video stream found in this file.".to_string());
            return;
        };

        let width = video.width.unwrap_or(0) as usize;
        let height = video.height.unwrap_or(0) as usize;
        if width == 0 || height == 0 {
            self.error = Some("The video stream reports invalid dimensions.".to_string());
            return;
        }

        let fps = parse_rate(
            video
                .r_frame_rate
                .as_deref()
                .or(video.avg_frame_rate.as_deref()),
        )
        .unwrap_or(15.0);

        self.video_size = (width, height);
        self.fps = fps;
        self.total_frames = compute_total_frames(video, fps);

        // Show the first frame as a poster while stopped.
        if let Ok(frame) = player::extract_first_frame(&path, width, height) {
            self.poster = Some((frame.clone(), width, height));
            self.upload_frame(frame, width, height);
        }

        // Decode audio in the background so the UI stays responsive.
        if probe.audio().is_some() {
            let (tx, rx) = std::sync::mpsc::channel();
            let audio_path = path.clone();
            std::thread::spawn(move || {
                let _ = tx.send(audio::decode(&audio_path));
            });
            self.audio_rx = Some(rx);
        } else {
            self.audio_error = Some("No audio track in this file.".to_string());
        }

        self.probe = Some(probe);
        self.state = PlayState::Ready;
        self.error = None;
    }

    fn reset_media(&mut self) {
        if let Some(mut v) = self.video.take() {
            v.stop();
        }
        self.stop_audio();

        self.probe = None;
        self.texture = None;
        self.poster = None;
        self.error = None;
        self.state = PlayState::NoFile;
        self.current_time = 0.0;
        self.total_frames = None;
        self.fps = 0.0;
        self.video_size = (0, 0);
        self.audio_rx = None;
        self.audio_data = None;
        self.audio_error = None;
        self.audio_started = false;
        self.pending_audio_start = false;
        self.scrubbing = false;
        self.scrub_resume = false;
    }

    fn open_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new().add_filter(
            "Video files",
            &["bik", "bk2", "mp4", "mov", "mkv", "avi", "webm"],
        );
        if let Some(dir) = &self.last_folder {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.open_file(path);
        }
    }

    // ------------------------------------------------------------- playback

    fn start_playing_at(&mut self, target: f64) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.probe.is_none() {
            return;
        }

        if let Some(mut v) = self.video.take() {
            v.stop();
        }
        self.stop_audio();

        let target = target.clamp(0.0, self.duration().max(0.0));
        self.current_time = target;

        let (w, h) = self.video_size;
        match VideoStream::spawn(&path, w, h, self.fps, target) {
            Ok(stream) => {
                self.video = Some(stream);
                self.audio_started = false;
                self.pending_audio_start = true;
                self.state = PlayState::Playing;
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
                self.state = PlayState::Paused;
            }
        }
    }

    fn play(&mut self) {
        match self.state {
            PlayState::Playing => {}
            PlayState::Paused if self.video.is_some() => {
                self.state = PlayState::Playing;
                if let Some(audio) = &self.audio_out {
                    audio.resume();
                }
            }
            _ => {
                let target = if self.state == PlayState::Ended {
                    0.0
                } else {
                    self.current_time
                };
                self.start_playing_at(target);
            }
        }
    }

    fn pause(&mut self) {
        if self.state == PlayState::Playing {
            self.state = PlayState::Paused;
            self.pending_audio_start = false;
            if let Some(audio) = &self.audio_out {
                audio.pause();
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut v) = self.video.take() {
            v.stop();
        }
        self.stop_audio();
        self.pending_audio_start = false;
        self.scrubbing = false;
        self.scrub_resume = false;

        self.current_time = 0.0;
        self.state = if self.probe.is_some() {
            PlayState::Ready
        } else {
            PlayState::NoFile
        };

        if let Some((frame, w, h)) = self.poster.clone() {
            self.upload_frame(frame, w, h);
        }
    }

    fn toggle_play_pause(&mut self) {
        if self.state == PlayState::Playing {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Jump to `target` seconds. `resume` keeps playback running afterwards.
    fn seek_to(&mut self, target: f64, resume: bool) {
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.probe.is_none() {
            return;
        }

        let duration = self.duration().max(0.0);
        let target = target.clamp(0.0, duration);

        if let Some(mut v) = self.video.take() {
            v.stop();
        }
        self.stop_audio();
        self.pending_audio_start = false;
        self.current_time = target;

        if resume {
            let (w, h) = self.video_size;
            match VideoStream::spawn(&path, w, h, self.fps, target) {
                Ok(stream) => {
                    self.video = Some(stream);
                    self.pending_audio_start = true;
                    self.state = PlayState::Playing;
                    self.error = None;
                }
                Err(e) => {
                    self.error = Some(e);
                    self.state = PlayState::Paused;
                }
            }
        } else {
            // Show a still frame at the new position while paused/ready.
            let (w, h) = self.video_size;
            match player::extract_frame_at(&path, w, h, target) {
                Ok(frame) => self.upload_frame(frame, w, h),
                Err(_) => {
                    if target <= 0.0 {
                        if let Some((frame, w, h)) = self.poster.clone() {
                            self.upload_frame(frame, w, h);
                        }
                    }
                }
            }
            self.state = if target <= 0.0 {
                PlayState::Ready
            } else {
                PlayState::Paused
            };
        }
    }

    fn seek_relative(&mut self, delta: f64) {
        if self.probe.is_none() || self.duration() <= 0.0 {
            return;
        }
        let resume = self.state == PlayState::Playing;
        let target = self.current_time + delta;
        self.seek_to(target, resume);
    }

    fn start_audio_if_ready(&mut self) {
        if self.audio_started || self.audio_data.is_none() {
            return;
        }

        if self.audio_out.is_none() {
            match AudioOut::open() {
                Ok(out) => {
                    out.set_volume(self.effective_volume());
                    self.audio_out = Some(out);
                }
                Err(e) => {
                    self.audio_error = Some(e);
                    return;
                }
            }
        }

        let data = self.audio_data.as_ref().unwrap();
        let out = self.audio_out.as_ref().unwrap();
        out.play_from(data, self.current_time, self.effective_volume());
        self.audio_started = true;
    }

    fn stop_audio(&mut self) {
        if let Some(audio) = &self.audio_out {
            audio.stop();
        }
        self.audio_started = false;
        self.pending_audio_start = false;
    }

    fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume
        }
    }

    fn apply_volume(&self) {
        if let Some(audio) = &self.audio_out {
            audio.set_volume(self.effective_volume());
        }
    }

    fn poll_audio_load(&mut self) {
        let result = match &self.audio_rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err("audio decoder stopped unexpectedly".to_string()))
                }
            },
            None => None,
        };

        if let Some(result) = result {
            self.audio_rx = None;
            match result {
                Ok(data) => {
                    self.audio_data = Some(data);
                    self.audio_error = None;
                    if self.state == PlayState::Playing {
                        self.start_audio_if_ready();
                    }
                }
                Err(e) => self.audio_error = Some(e),
            }
        }
    }

    fn upload_frame(&mut self, rgba: Vec<u8>, width: usize, height: usize) {
        if rgba.len() != width * height * 4 {
            return;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
        match &mut self.texture {
            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.texture = Some(self.egui_ctx.load_texture(
                    "video",
                    image,
                    egui::TextureOptions::LINEAR,
                ))
            }
        }
    }

    fn duration(&self) -> f64 {
        if let Some(p) = &self.probe {
            if let Some(d) = p
                .format
                .duration
                .as_deref()
                .and_then(|s| s.parse::<f64>().ok())
            {
                if d.is_finite() && d > 0.0 {
                    return d;
                }
            }
        }
        if let Some(total) = self.total_frames {
            if self.fps > 0.0 {
                return total as f64 / self.fps;
            }
        }
        0.0
    }

    fn progress(&self) -> f32 {
        let duration = self.duration();
        if duration > 0.0 {
            (self.current_time / duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    }

    fn current_frame(&self) -> u64 {
        if self.fps > 0.0 {
            (self.current_time * self.fps).round() as u64
        } else {
            0
        }
    }

    // --------------------------------------------------------------- export

    fn begin_export(&mut self, kind: ExportKind) {
        if self.export.is_some() {
            return;
        }
        let Some(input) = self.path.clone() else {
            return;
        };

        let (ext, filter_name, filter_exts) = match &kind {
            ExportKind::VideoMp4 { .. } => ("mp4", "MP4 video", vec!["mp4"]),
            ExportKind::Audio { format } => match format {
                AudioFormat::M4a => ("m4a", "M4A audio", vec!["m4a"]),
                AudioFormat::Wav => ("wav", "WAV audio", vec!["wav"]),
            },
        };

        let stem = input
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "video".to_string());

        let mut dialog = rfd::FileDialog::new()
            .add_filter(filter_name, &filter_exts)
            .set_file_name(format!("{stem}.{ext}"));
        if let Some(dir) = self
            .last_folder
            .clone()
            .or_else(|| input.parent().map(|p| p.to_path_buf()))
        {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let output = if path.extension().is_none() {
            path.with_extension(ext)
        } else {
            path
        };
        if let Some(parent) = output.parent() {
            self.last_folder = Some(parent.to_path_buf());
        }

        // Exporting and playing at the same time just competes for CPU.
        self.pause();

        match ExportJob::spawn(&input, &output, self.duration(), kind) {
            Ok(job) => {
                self.export_seconds = 0.0;
                self.export_message = None;
                self.export = Some(job);
            }
            Err(e) => {
                self.export_message = Some((false, format!("Could not start export: {e}")));
            }
        }
    }

    fn poll_export(&mut self, ctx: &egui::Context) {
        let mut latest: Option<f64> = None;
        let mut terminal: Option<ExportEvent> = None;

        if let Some(job) = &self.export {
            while let Some(event) = job.try_recv() {
                match event {
                    ExportEvent::Progress { seconds } => latest = Some(seconds),
                    other => {
                        terminal = Some(other);
                        break;
                    }
                }
            }
        }

        if let Some(seconds) = latest {
            self.export_seconds = seconds;
        }

        if let Some(event) = terminal {
            let duration = self.export.as_ref().map(|j| j.duration).unwrap_or(0.0);
            let label = self.export.as_ref().map(|j| j.label).unwrap_or("export");
            self.export = None;
            match event {
                ExportEvent::Done { output } => {
                    self.export_seconds = duration;
                    self.export_message =
                        Some((true, format!("Saved {label}: {}", output.display())));
                }
                ExportEvent::Failed(e) => {
                    self.export_message = Some((false, format!("Export failed: {e}")));
                }
                ExportEvent::Cancelled => {
                    self.export_message = Some((false, "Export cancelled.".to_string()));
                }
                ExportEvent::Progress { .. } => {}
            }
            ctx.request_repaint();
            return;
        }

        if self.export.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    // ---------------------------------------------------------- diagnostics

    fn save_diagnostics(&mut self) {
        let default_name = match &self.path {
            Some(path) => {
                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "video".to_string());
                format!("{stem}-info.txt")
            }
            None => "bik-player-info.txt".to_string(),
        };

        let mut dialog = rfd::FileDialog::new()
            .add_filter("Text file", &["txt"])
            .set_file_name(default_name);
        if let Some(dir) = &self.last_folder {
            dialog = dialog.set_directory(dir);
        }
        let Some(path) = dialog.save_file() else {
            return;
        };
        let path = if path.extension().is_none() {
            path.with_extension("txt")
        } else {
            path
        };
        if let Some(parent) = path.parent() {
            self.last_folder = Some(parent.to_path_buf());
        }

        let raw = self.path.as_ref().and_then(|p| ffmpeg::probe_json(p).ok());
        let audio_note = if let Some(data) = &self.audio_data {
            Some(format!(
                "{} ch, {} Hz, {:.1} s",
                data.channels,
                data.sample_rate,
                data.duration_secs()
            ))
        } else if self.audio_rx.is_some() {
            Some("decoding…".to_string())
        } else {
            self.audio_error.clone()
        };
        let playback = report::PlaybackInfo {
            state: &format!("{:?}", self.state),
            duration: self.duration(),
            fps: self.fps,
            total_frames: self.total_frames,
            current_time: self.current_time,
            video_size: self.video_size,
            audio_note: audio_note.as_deref(),
            volume: self.volume,
            muted: self.muted,
        };
        let text = report::build(
            self.path.as_deref(),
            self.probe.as_ref(),
            &self.status,
            &playback,
            raw.as_deref(),
        );

        match std::fs::write(&path, text) {
            Ok(()) => {
                self.info_message = Some((true, format!("Saved diagnostics: {}", path.display())));
            }
            Err(e) => {
                self.info_message = Some((false, format!("Could not save diagnostics: {e}")));
            }
        }
    }

    // ----------------------------------------------------------------- input

    fn handle_input(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(path) = dropped.into_iter().next() {
            self.open_file(path);
        }

        if ctx.egui_wants_keyboard_input() {
            return;
        }

        let (open_shortcut, space, stop, left, right, shift) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::O) && i.modifiers.command,
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::S),
                i.key_pressed(egui::Key::ArrowLeft),
                i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
            )
        });

        if open_shortcut {
            self.open_dialog();
        }
        if space {
            self.toggle_play_pause();
        }
        if stop {
            self.stop();
        }
        if left || right {
            let step = if shift {
                ARROW_FINE_STEP_SECS
            } else {
                ARROW_STEP_SECS
            };
            let delta = if right { step } else { -step };
            self.seek_relative(delta);
        }
    }

    // -------------------------------------------------------------------- ui

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let has_file = self.probe.is_some();
        let export_running = self.export.is_some();
        let can_video_export = has_file && !export_running && self.status.can_export_mp4();
        let has_audio = self.probe.as_ref().and_then(|p| p.audio()).is_some();
        let can_m4a = has_audio && !export_running && self.status.enc_aac;
        let can_wav = has_audio && !export_running;

        ui.horizontal(|ui| {
            if ui
                .button("Open…")
                .on_hover_text("Open a video file (⌘O / Ctrl+O)")
                .clicked()
            {
                self.open_dialog();
            }

            ui.separator();

            let can_play = has_file && self.state != PlayState::Playing;
            if transport_button(ui, TransportIcon::Play, can_play, "Play (Space)").clicked() {
                self.play();
            }
            let can_pause = self.state == PlayState::Playing;
            if transport_button(ui, TransportIcon::Pause, can_pause, "Pause (Space)").clicked() {
                self.pause();
            }
            let can_stop = matches!(
                self.state,
                PlayState::Playing | PlayState::Paused | PlayState::Ended
            );
            if transport_button(ui, TransportIcon::Stop, can_stop, "Stop (S)").clicked() {
                self.stop();
            }

            ui.separator();

            let mut action = None;
            ui.menu_button("Export", |ui| {
                if ui
                    .add_enabled(can_video_export, egui::Button::new("MP4 video…"))
                    .clicked()
                {
                    action = Some(ExportAction::Video);
                    ui.close();
                }
                if ui
                    .add_enabled(can_m4a, egui::Button::new("Audio (M4A)…"))
                    .clicked()
                {
                    action = Some(ExportAction::AudioM4a);
                    ui.close();
                }
                if ui
                    .add_enabled(can_wav, egui::Button::new("Audio (WAV)…"))
                    .clicked()
                {
                    action = Some(ExportAction::AudioWav);
                    ui.close();
                }
                if ui.button("Save diagnostics…").clicked() {
                    action = Some(ExportAction::Diagnostics);
                    ui.close();
                }
            });
            match action {
                Some(ExportAction::Video) => {
                    if let Some(encoder) = self.status.h264_encoder_name() {
                        self.begin_export(ExportKind::VideoMp4 {
                            encoder: encoder.to_string(),
                        });
                    }
                }
                Some(ExportAction::AudioM4a) => {
                    self.begin_export(ExportKind::Audio {
                        format: AudioFormat::M4a,
                    });
                }
                Some(ExportAction::AudioWav) => {
                    self.begin_export(ExportKind::Audio {
                        format: AudioFormat::Wav,
                    });
                }
                Some(ExportAction::Diagnostics) => self.save_diagnostics(),
                None => {}
            }

            ui.separator();

            ui.label("Volume");
            let mut volume = self.volume;
            if ui
                .add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false))
                .changed()
            {
                self.volume = volume;
                self.apply_volume();
            }
            if ui.checkbox(&mut self.muted, "Mute").changed() {
                self.apply_volume();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(path) = &self.path {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string());
                    ui.weak(name);
                }
            });
        });
    }

    fn video_ui(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let controls_height = 58.0;
        let video_height = (available.y - controls_height).max(100.0);

        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(available.x, video_height), egui::Sense::hover());

        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(6),
            egui::Color32::from_rgb(8, 8, 10),
        );

        if let Some(texture) = &self.texture {
            let tex_size = texture.resolution_vec2();
            if tex_size.x > 0.0 && tex_size.y > 0.0 {
                let scale = ((rect.width() - 16.0) / tex_size.x)
                    .min((rect.height() - 16.0) / tex_size.y)
                    .max(0.0001);
                let image_size = tex_size * scale;
                let image_rect = egui::Rect::from_center_size(rect.center(), image_size);
                painter.image(
                    texture.id(),
                    image_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Open a video file to begin",
                egui::FontId::proportional(18.0),
                egui::Color32::from_gray(150),
            );
        }

        ui.add_space(6.0);
        self.timeline_ui(ui);
        ui.add_space(4.0);

        let total = self.duration();
        ui.horizontal(|ui| {
            ui.monospace(fmt_time(self.current_time));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(frames) = self.total_frames {
                    ui.weak(format!(
                        "frame {} / {}",
                        self.current_frame().min(frames),
                        frames
                    ));
                }
                ui.monospace(fmt_time(total));
            });
        });
    }

    fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        let duration = self.duration();
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 20.0), egui::Sense::click_and_drag());
        let response = if duration > 0.0 {
            response.on_hover_text("Click or drag to seek (←/→ steps by 5s, Shift+←/→ by 1s)")
        } else {
            response
        };

        let painter = ui.painter_at(rect);
        let visuals = ui.visuals();
        painter.rect_filled(rect, egui::CornerRadius::same(4), visuals.extreme_bg_color);

        if duration > 0.0 {
            let frac = self.progress();
            let fill = egui::Rect::from_min_max(
                rect.min,
                egui::pos2(rect.min.x + rect.width() * frac, rect.max.y),
            );
            painter.rect_filled(fill, egui::CornerRadius::same(4), visuals.selection.bg_fill);

            let knob_x = rect.min.x + rect.width() * frac;
            let knob_radius = if response.hovered() || self.scrubbing {
                7.0
            } else {
                5.0
            };
            painter.circle_filled(
                egui::pos2(knob_x, rect.center().y),
                knob_radius,
                visuals.selection.bg_fill,
            );
        }

        if duration <= 0.0 || self.probe.is_none() {
            return;
        }

        if response.drag_started() {
            self.scrubbing = true;
            self.scrub_resume = self.state == PlayState::Playing;
            if self.scrub_resume {
                self.pause();
            }
        }

        let pointer_time = response.interact_pointer_pos().map(|pos| {
            let frac = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0) as f64;
            frac * duration
        });

        if self.scrubbing && response.dragged() {
            if let Some(t) = pointer_time {
                self.current_time = t;
            }
        }

        if response.drag_stopped() {
            let target = self.current_time;
            let resume = self.scrub_resume;
            self.scrubbing = false;
            self.scrub_resume = false;
            self.seek_to(target, resume);
        } else if response.clicked() {
            if let Some(t) = pointer_time {
                self.seek_to(t, self.state == PlayState::Playing);
            }
        }
    }

    fn encoding_ui(&self, ui: &mut egui::Ui) {
        let Some(p) = &self.probe else {
            ui.weak("No file loaded.");
            return;
        };

        let container = p
            .format
            .format_long_name
            .as_deref()
            .or(p.format.format_name.as_deref())
            .unwrap_or("unknown");
        field(ui, "Container", container);

        if let Some(v) = p.video() {
            let codec = format!(
                "{} ({})",
                v.codec_long_name.as_deref().unwrap_or("unknown"),
                v.codec_name.as_deref().unwrap_or("?")
            );
            field(ui, "Video codec", &codec);
            field(
                ui,
                "Resolution",
                &format!("{} × {}", v.width.unwrap_or(0), v.height.unwrap_or(0)),
            );
            field(ui, "Pixel format", v.pix_fmt.as_deref().unwrap_or("?"));
            field(ui, "Frame rate", &format!("{:.3} fps", self.fps));
            field(
                ui,
                "Frames",
                &self
                    .total_frames
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
            );
            if let Some(bits) = v.bit_rate.as_deref().and_then(|s| s.parse::<f64>().ok()) {
                field(ui, "Video bitrate", &format!("{:.0} kbit/s", bits / 1000.0));
            }
        }

        if let Some(bytes) = p.format.size.as_deref().and_then(|s| s.parse::<f64>().ok()) {
            field(ui, "File size", &format!("{:.1} MB", bytes / 1_048_576.0));
        }

        if let Some(d) = p
            .format
            .duration
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
        {
            field(ui, "Duration", &fmt_time(d));
        }

        if let Some(b) = p.format.bit_rate.as_deref() {
            if let Ok(bits) = b.parse::<f64>() {
                field(ui, "Bitrate", &format!("{:.0} kbit/s", bits / 1000.0));
            }
        }

        if let Some(a) = p.audio() {
            let codec = format!(
                "{} ({})",
                a.codec_long_name.as_deref().unwrap_or("unknown"),
                a.codec_name.as_deref().unwrap_or("?")
            );
            field(ui, "Audio codec", &codec);
            if let Some(rate) = a.sample_rate.as_deref() {
                field(ui, "Sample rate", &format!("{rate} Hz"));
            }
            if let Some(ch) = a.channels {
                field(ui, "Channels", &ch.to_string());
            }
            if let Some(layout) = a.channel_layout.as_deref() {
                field(ui, "Channel layout", layout);
            }
            if let Some(bits) = a.bit_rate.as_deref().and_then(|s| s.parse::<f64>().ok()) {
                field(ui, "Audio bitrate", &format!("{:.0} kbit/s", bits / 1000.0));
            }
        }
    }

    fn system_ui(&self, ui: &mut egui::Ui) {
        let s = &self.status;

        status_row(ui, "FFmpeg", s.ffmpeg_found, &s.ffmpeg_version);
        status_row(ui, "ffprobe", s.ffprobe_found, &s.ffprobe_version);
        status_row(ui, "Bink demuxer", s.demuxer_bink, "");
        status_row(ui, "Bink video decoder", s.dec_video, "");
        status_row(ui, "Bink audio (RDFT)", s.dec_audio_rdft, "");
        status_row(ui, "Bink audio (DCT)", s.dec_audio_dct, "");

        ui.add_space(6.0);
        ui.label(egui::RichText::new("MP4 export encoders").strong());
        status_row(ui, "H.264 (libx264)", s.enc_libx264, "");
        status_row(ui, "H.264 (VideoToolbox)", s.enc_h264_videotoolbox, "");
        status_row(ui, "AAC audio", s.enc_aac, "");

        ui.add_space(4.0);
        if s.all_ok() {
            ui.colored_label(GREEN, "Ready: this system can decode Bink video.");
        } else {
            ui.colored_label(
                ORANGE,
                "Some Bink components are missing. Install an FFmpeg build with Bink support.",
            );
        }

        ui.add_space(6.0);
        field(
            ui,
            "OS",
            &format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        );
        field(
            ui,
            "CPU cores",
            &std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .to_string(),
        );
        if !s.ffmpeg_path.is_empty() {
            field(ui, "ffmpeg path", &s.ffmpeg_path);
        }
    }

    fn export_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.export {
            let duration = job.duration;
            let progress = if duration > 0.0 {
                (self.export_seconds / duration).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(progress).show_percentage());
            field(
                ui,
                "Encoded",
                &format!("{} / {}", fmt_time(self.export_seconds), fmt_time(duration)),
            );
            field(ui, "Output", &job.output.display().to_string());
            if job.is_cancelling() {
                ui.weak("Cancelling…");
            } else if ui.button("Cancel export").clicked() {
                job.cancel();
            }
            ui.weak(format!(
                "Encoding {} with FFmpeg.",
                job.label.to_lowercase()
            ));
            return;
        }

        let has_file = self.probe.is_some();
        let can_video = has_file && self.status.can_export_mp4();
        if ui
            .add_enabled(can_video, egui::Button::new("Export MP4 video…"))
            .clicked()
        {
            if let Some(encoder) = self.status.h264_encoder_name() {
                self.begin_export(ExportKind::VideoMp4 {
                    encoder: encoder.to_string(),
                });
            }
        }

        let has_audio = self.probe.as_ref().and_then(|p| p.audio()).is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    has_audio && self.status.enc_aac,
                    egui::Button::new("Audio (M4A)…"),
                )
                .clicked()
            {
                self.begin_export(ExportKind::Audio {
                    format: AudioFormat::M4a,
                });
            }
            if ui
                .add_enabled(has_audio, egui::Button::new("Audio (WAV)…"))
                .clicked()
            {
                self.begin_export(ExportKind::Audio {
                    format: AudioFormat::Wav,
                });
            }
        });

        if !can_video {
            ui.colored_label(ORANGE, "MP4 export needs an H.264 + AAC encoder in FFmpeg.");
        }
        if let Some((ok, message)) = &self.export_message {
            ui.colored_label(if *ok { GREEN } else { ORANGE }, message);
        }
    }

    fn info_ui(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.heading("BIK Player");
                ui.small(format!("version {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);

                if let Some(error) = &self.error {
                    ui.colored_label(RED, error);
                    ui.add_space(4.0);
                }

                ui.separator();
                ui.heading("Encoding");
                self.encoding_ui(ui);

                ui.add_space(8.0);
                ui.separator();
                ui.heading("System & decoders");
                self.system_ui(ui);

                ui.add_space(8.0);
                ui.separator();
                ui.heading("Export");
                self.export_ui(ui);

                ui.add_space(8.0);
                ui.separator();
                ui.heading("Playback");
                field(ui, "State", &format!("{:?}", self.state));
                if let Some(audio) = &self.audio_data {
                    field(
                        ui,
                        "Audio buffer",
                        &format!("{:.1} s", audio.duration_secs()),
                    );
                } else if self.audio_rx.is_some() {
                    field(ui, "Audio buffer", "decoding…");
                }
                if let Some(err) = &self.audio_error {
                    ui.colored_label(ORANGE, err);
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Re-run system check").clicked() {
                        self.status = ffmpeg::detect();
                    }
                    if ui
                        .button("Save diagnostics…")
                        .on_hover_text("Write all info and diagnostics to a TXT file")
                        .clicked()
                    {
                        self.save_diagnostics();
                    }
                });
                if let Some((ok, message)) = &self.info_message {
                    ui.colored_label(if *ok { GREEN } else { ORANGE }, message);
                }

                ui.add_space(8.0);
                ui.weak(
                    "Decoding is performed by the system FFmpeg. This app bundles no codecs \
                     and no media. Bink is a trademark of its respective owners.",
                );
            });
    }
}

impl eframe::App for BikPlayerApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let state = SavedState {
            last_file: self.path.clone(),
            last_folder: self.last_folder.clone(),
            volume: self.volume,
            muted: self.muted,
        };
        eframe::set_value(storage, eframe::APP_KEY, &state);
    }

    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(5)
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_input(ctx);
        self.poll_audio_load();
        self.poll_export(ctx);

        if self.state != PlayState::Playing {
            return;
        }

        let mut frame_update: Option<(Vec<u8>, usize, usize)> = None;
        let mut started_at = 0.0;
        let mut fps = self.fps;
        let mut frame_index = 0u64;
        let mut wait: Option<Duration> = None;
        let mut ended = false;

        if let Some(stream) = self.video.as_mut() {
            started_at = stream.start_time;
            fps = stream.fps;
            match stream.poll() {
                PollResult::Frame(buffer) => {
                    frame_index = stream.frame_index;
                    wait = Some(Duration::from_secs_f64(1.0 / stream.fps.max(1.0)));
                    frame_update = Some((buffer, stream.width, stream.height));
                }
                PollResult::Wait(duration) => wait = Some(duration),
                PollResult::Ended => ended = true,
            }
        }

        if let Some((buffer, width, height)) = frame_update {
            if self.pending_audio_start {
                self.pending_audio_start = false;
                self.start_audio_if_ready();
            }
            self.upload_frame(buffer, width, height);
            if fps > 0.0 {
                self.current_time = started_at + frame_index as f64 / fps;
            }
        }

        if ended {
            self.video = None;
            self.stop_audio();
            self.state = PlayState::Ended;
            self.current_time = self.duration();
            ctx.request_repaint();
        } else if let Some(duration) = wait {
            ctx.request_repaint_after(duration);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });

        egui::Panel::right("info")
            .resizable(true)
            .default_size(370.0)
            .min_size(300.0)
            .max_size(600.0)
            .show(ui, |ui| {
                ui.add_space(6.0);
                self.info_ui(ui);
            });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(6.0);
            self.video_ui(ui);
        });
    }
}

// ------------------------------------------------------------------ helpers

fn parse_rate(value: Option<&str>) -> Option<f64> {
    let value = value?;
    let rate = if let Some((num, den)) = value.split_once('/') {
        let num: f64 = num.parse().ok()?;
        let den: f64 = den.parse().ok()?;
        if den == 0.0 {
            return None;
        }
        num / den
    } else {
        value.parse::<f64>().ok()?
    };
    if rate.is_finite() && rate > 0.0 {
        Some(rate)
    } else {
        None
    }
}

fn compute_total_frames(video: &ffmpeg::Stream, fps: f64) -> Option<u64> {
    if let Some(frames) = video
        .nb_frames
        .as_deref()
        .and_then(|s| s.parse::<u64>().ok())
    {
        return Some(frames);
    }
    if let Some(duration) = video
        .duration
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
    {
        if duration.is_finite() && duration > 0.0 {
            return Some((duration * fps).round() as u64);
        }
    }
    None
}

fn fmt_time(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let secs = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

fn field(ui: &mut egui::Ui, name: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(format!("{name}:")).strong());
        ui.label(value);
    });
}

fn status_row(ui: &mut egui::Ui, label: &str, ok: bool, detail: &str) {
    ui.horizontal_wrapped(|ui| {
        if ok {
            ui.colored_label(GREEN, egui::RichText::new("OK").strong());
        } else {
            ui.colored_label(RED, egui::RichText::new("MISSING").strong());
        }
        ui.label(label);
        if !detail.is_empty() {
            ui.weak(detail);
        }
    });
}

/// A square transport button whose icon is drawn with the painter, so it looks
/// the same on every platform and with every font.
fn transport_button(
    ui: &mut egui::Ui,
    icon: TransportIcon,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .min_size(egui::vec2(36.0, 28.0))
            .corner_radius(egui::CornerRadius::same(5)),
    );

    let visuals = ui.visuals();
    let color = if !enabled {
        visuals.weak_text_color()
    } else if response.hovered() {
        visuals.strong_text_color()
    } else {
        visuals.text_color()
    };

    let painter = ui.painter();
    let c = response.rect.center();
    let r = 7.0;
    match icon {
        TransportIcon::Play => {
            let points = vec![
                egui::pos2(c.x - r * 0.55, c.y - r),
                egui::pos2(c.x - r * 0.55, c.y + r),
                egui::pos2(c.x + r * 0.85, c.y),
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                color,
                egui::Stroke::NONE,
            ));
        }
        TransportIcon::Pause => {
            let bar = egui::vec2(4.0, 14.0);
            painter.rect_filled(
                egui::Rect::from_center_size(egui::pos2(c.x - 3.5, c.y), bar),
                egui::CornerRadius::same(1),
                color,
            );
            painter.rect_filled(
                egui::Rect::from_center_size(egui::pos2(c.x + 3.5, c.y), bar),
                egui::CornerRadius::same(1),
                color,
            );
        }
        TransportIcon::Stop => {
            painter.rect_filled(
                egui::Rect::from_center_size(c, egui::vec2(13.0, 13.0)),
                egui::CornerRadius::same(2),
                color,
            );
        }
    }

    response.on_hover_text(tooltip)
}

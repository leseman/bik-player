//! The egui GUI: video on the left, encoding + decoder/system info on the right.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui;

use crate::audio::{self, AudioData, AudioOut};
use crate::export::{ExportEvent, ExportJob};
use crate::ffmpeg::{self, DecoderStatus, Probe};
use crate::player::{self, PollResult, VideoStream};

const GREEN: egui::Color32 = egui::Color32::from_rgb(96, 200, 130);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(230, 170, 80);
const RED: egui::Color32 = egui::Color32::from_rgb(235, 105, 105);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum PlayState {
    #[default]
    NoFile,
    Ready,
    Playing,
    Paused,
    Ended,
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
    volume: f32,
    muted: bool,

    export: Option<ExportJob>,
    export_seconds: f64,
    export_message: Option<(bool, String)>,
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
            volume: 0.8,
            muted: false,
            export: None,
            export_seconds: 0.0,
            export_message: None,
        }
    }
}

impl BikPlayerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        let mut app = Self {
            egui_ctx: cc.egui_ctx.clone(),
            status: ffmpeg::detect(),
            ..Self::default()
        };
        if let Some(path) = initial {
            app.open_file(path);
        }
        app
    }

    // ---------------------------------------------------------------- media

    fn open_file(&mut self, path: PathBuf) {
        self.reset_media();
        self.path = Some(path.clone());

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
    }

    fn play(&mut self) {
        match self.state {
            PlayState::Paused => {
                self.state = PlayState::Playing;
                if let Some(audio) = &self.audio_out {
                    audio.resume();
                }
                self.start_audio_if_ready();
            }
            PlayState::Playing => {}
            _ => {
                let Some(path) = self.path.clone() else {
                    return;
                };
                if self.probe.is_none() {
                    return;
                }

                let (w, h) = self.video_size;
                match VideoStream::spawn(&path, w, h, self.fps) {
                    Ok(stream) => {
                        self.video = Some(stream);
                        self.audio_started = false;
                        self.current_time = 0.0;
                        self.state = PlayState::Playing;
                        self.error = None;
                        self.start_audio_if_ready();
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        }
    }

    fn pause(&mut self) {
        if self.state == PlayState::Playing {
            self.state = PlayState::Paused;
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
        out.play(data, self.effective_volume());
        self.audio_started = true;
    }

    fn stop_audio(&mut self) {
        if let Some(audio) = &self.audio_out {
            audio.stop();
        }
        self.audio_started = false;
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

    // ---------------------------------------------------------------- export

    fn begin_export(&mut self) {
        if self.export.is_some() {
            return;
        }
        let Some(input) = self.path.clone() else {
            return;
        };
        let Some(encoder) = self.status.h264_encoder_name() else {
            self.export_message = Some((false, "No H.264 encoder found in FFmpeg.".to_string()));
            return;
        };

        let stem = input
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "video".to_string());

        let Some(path) = rfd::FileDialog::new()
            .add_filter("MP4 video", &["mp4"])
            .set_file_name(format!("{stem}.mp4"))
            .save_file()
        else {
            return;
        };
        let output = if path.extension().is_none() {
            path.with_extension("mp4")
        } else {
            path
        };

        // Exporting and playing at the same time just competes for CPU.
        self.pause();

        match ExportJob::spawn(&input, &output, self.duration(), encoder) {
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
            self.export = None;
            match event {
                ExportEvent::Done { output } => {
                    self.export_seconds = duration;
                    self.export_message = Some((true, format!("Saved MP4: {}", output.display())));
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

        if !ctx.egui_wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                if self.state == PlayState::Playing {
                    self.pause();
                } else {
                    self.play();
                }
            }
            if ctx.input(|i| i.key_pressed(egui::Key::S)) {
                self.stop();
            }
        }
    }

    // -------------------------------------------------------------------- ui

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Open .bik…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Bink video", &["bik", "bk2"])
                    .pick_file()
                {
                    self.open_file(path);
                }
            }

            ui.separator();

            let can_play = self.probe.is_some() && self.state != PlayState::Playing;
            if ui
                .add_enabled(can_play, egui::Button::new("Play"))
                .clicked()
            {
                self.play();
            }

            let can_pause = self.state == PlayState::Playing;
            if ui
                .add_enabled(can_pause, egui::Button::new("Pause"))
                .clicked()
            {
                self.pause();
            }

            let can_stop = matches!(
                self.state,
                PlayState::Playing | PlayState::Paused | PlayState::Ended
            );
            if ui
                .add_enabled(can_stop, egui::Button::new("Stop"))
                .clicked()
            {
                self.stop();
            }

            ui.separator();

            let exporting = self.export.is_some();
            let can_export = self.probe.is_some() && !exporting && self.status.can_export_mp4();
            let response = ui.add_enabled(
                can_export,
                egui::Button::new(if exporting {
                    "Exporting…"
                } else {
                    "Export MP4…"
                }),
            );
            let response = if !self.status.can_export_mp4() {
                response.on_disabled_hover_text("This FFmpeg build has no H.264 + AAC encoders")
            } else {
                response
            };
            if response.clicked() {
                self.begin_export();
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
        let controls_height = 46.0;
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
                "Open a .bik file to begin",
                egui::FontId::proportional(18.0),
                egui::Color32::from_gray(150),
            );
        }

        ui.add_space(6.0);

        let total = self.duration();
        ui.horizontal(|ui| {
            ui.monospace(fmt_time(self.current_time));
            let bar_width = (ui.available_width() - 160.0).max(80.0);
            ui.add(egui::ProgressBar::new(self.progress()).desired_width(bar_width));
            ui.monospace(fmt_time(total));
            if let Some(frames) = self.total_frames {
                ui.weak(format!(
                    "frame {} / {}",
                    self.current_frame().min(frames),
                    frames
                ));
            }
        });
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
            ui.weak("Converting to H.264 + AAC with FFmpeg.");
            return;
        }

        let can_export = self.probe.is_some() && self.status.can_export_mp4();
        if ui
            .add_enabled(can_export, egui::Button::new("Export MP4…"))
            .clicked()
        {
            self.begin_export();
        }
        if !self.status.can_export_mp4() {
            ui.colored_label(
                ORANGE,
                "This FFmpeg build has no H.264 + AAC encoders, so MP4 export is unavailable.",
            );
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
                ui.separator();
                ui.heading("Export to MP4");
                self.export_ui(ui);

                ui.add_space(8.0);
                if ui.button("Re-run system check").clicked() {
                    self.status = ffmpeg::detect();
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
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_input(ctx);
        self.poll_audio_load();
        self.poll_export(ctx);

        if self.state != PlayState::Playing {
            return;
        }

        let mut frame_update: Option<(Vec<u8>, usize, usize)> = None;
        let mut frame_index = 0u64;
        let mut fps = self.fps;
        let mut wait: Option<Duration> = None;
        let mut ended = false;

        if let Some(stream) = self.video.as_mut() {
            match stream.poll() {
                PollResult::Frame(buffer) => {
                    frame_index = stream.frame_index;
                    fps = stream.fps;
                    wait = Some(Duration::from_secs_f64(1.0 / stream.fps.max(1.0)));
                    frame_update = Some((buffer, stream.width, stream.height));
                }
                PollResult::Wait(duration) => wait = Some(duration),
                PollResult::Ended => ended = true,
            }
        }

        if let Some((buffer, width, height)) = frame_update {
            self.upload_frame(buffer, width, height);
            if fps > 0.0 {
                self.current_time = frame_index as f64 / fps;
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

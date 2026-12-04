mod app;
mod audio;
mod export;
mod ffmpeg;
mod player;
mod report;

use std::path::PathBuf;

use eframe::egui;

fn main() -> eframe::Result {
    ffmpeg::ensure_runtime_path();

    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--help" || a == "-h") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("bik-player {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--check") {
        print_check();
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--probe") {
        match args.get(i + 1) {
            Some(path) => {
                print_probe(PathBuf::from(path));
                return Ok(());
            }
            None => {
                eprintln!("error: --probe requires a file path");
                std::process::exit(2);
            }
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--selftest") {
        match args.get(i + 1) {
            Some(path) => {
                run_selftest(PathBuf::from(path));
                return Ok(());
            }
            None => {
                eprintln!("error: --selftest requires a file path");
                std::process::exit(2);
            }
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--export") {
        match (args.get(i + 1), args.get(i + 2)) {
            (Some(input), Some(output)) => {
                run_export(PathBuf::from(input), PathBuf::from(output));
                return Ok(());
            }
            _ => {
                eprintln!("error: --export requires INPUT and OUTPUT paths");
                std::process::exit(2);
            }
        }
    }
    if let Some(i) = args.iter().position(|a| a == "--diagnostics") {
        match args.get(i + 1) {
            Some(path) => {
                run_diagnostics(PathBuf::from(path));
                return Ok(());
            }
            None => {
                eprintln!("error: --diagnostics requires a file path");
                std::process::exit(2);
            }
        }
    }

    let initial = args.iter().find(|a| !a.starts_with('-')).map(PathBuf::from);

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 760.0])
        .with_min_inner_size([900.0, 560.0])
        .with_title("BIK Player");
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("icon.png")) {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "BIK Player",
        options,
        Box::new(move |cc| Ok(Box::new(app::BikPlayerApp::new(cc, initial)))),
    )
}

fn print_help() {
    println!(
        "BIK Player {}\n\
         A tiny GUI player for Bink (.bik) videos, decoding through the system FFmpeg.\n\n\
         USAGE:\n\
           bik-player [FILE.bik]\n\n\
         OPTIONS:\n\
           -h, --help       Show this help\n\
           -V, --version    Show the version\n\
               --check      Print system / decoder availability and exit\n\
               --probe FILE Run ffprobe on FILE and print the encoding info\n\
               --selftest FILE  Decode a few frames + audio without opening a window\n\
               --export IN OUT  Convert IN to MP4/M4A/WAV at OUT (headless)\n\
               --diagnostics FILE  Print full system + encoding diagnostics\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn print_check() {
    let s = ffmpeg::detect();
    let mark = |ok: bool| if ok { "OK" } else { "MISSING" };
    println!("BIK Player system check");
    println!(
        "  OS              : {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "  CPU cores       : {}",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    );
    println!(
        "  ffmpeg          : {} ({})",
        s.ffmpeg_version,
        mark(s.ffmpeg_found)
    );
    println!(
        "  ffprobe         : {} ({})",
        s.ffprobe_version,
        mark(s.ffprobe_found)
    );
    println!(
        "  ffmpeg path     : {}",
        if s.ffmpeg_path.is_empty() {
            "(not found in PATH)"
        } else {
            &s.ffmpeg_path
        }
    );
    println!("  bink demuxer    : {}", mark(s.demuxer_bink));
    println!("  binkvideo       : {}", mark(s.dec_video));
    println!("  binkaudio_rdft  : {}", mark(s.dec_audio_rdft));
    println!("  binkaudio_dct   : {}", mark(s.dec_audio_dct));
    println!("  enc libx264     : {}", mark(s.enc_libx264));
    println!("  enc videotoolbox: {}", mark(s.enc_h264_videotoolbox));
    println!("  enc aac         : {}", mark(s.enc_aac));
    println!(
        "  MP4 export      : {}",
        if s.can_export_mp4() {
            "ready (H.264 + AAC)"
        } else {
            "unavailable (needs an H.264 and an AAC encoder)"
        }
    );
    println!(
        "  overall         : {}",
        if s.all_ok() {
            "ready to play Bink video"
        } else {
            "some components are missing"
        }
    );
}

fn run_selftest(path: PathBuf) {
    let result = (|| -> Result<String, String> {
        let probe = ffmpeg::probe(&path)?;
        let video = probe
            .video()
            .ok_or_else(|| "no video stream found".to_string())?;
        let width = video.width.unwrap_or(0) as usize;
        let height = video.height.unwrap_or(0) as usize;
        let fps = parse_rate(
            video
                .r_frame_rate
                .as_deref()
                .or(video.avg_frame_rate.as_deref()),
        )
        .unwrap_or(15.0);

        let first = player::extract_first_frame(&path, width, height)?;
        if first.len() != width * height * 4 {
            return Err("first frame has the wrong size".to_string());
        }

        let duration = probe
            .format
            .duration
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);

        let mut stream = player::VideoStream::spawn(&path, width, height, fps, 0.0)?;
        let mut frames = 0usize;
        let start = std::time::Instant::now();
        while frames < 30 && start.elapsed() < std::time::Duration::from_secs(10) {
            match stream.poll() {
                player::PollResult::Frame(buffer) => {
                    if buffer.len() != width * height * 4 {
                        return Err("decoded frame has the wrong size".to_string());
                    }
                    frames += 1;
                }
                player::PollResult::Wait(duration) => {
                    std::thread::sleep(duration.min(std::time::Duration::from_millis(10)))
                }
                player::PollResult::Ended => break,
            }
        }
        stream.stop();

        // Exercise the seek path: restart decode at a timestamp and grab a
        // single preview frame there too.
        let seek_target = if duration > 10.0 {
            5.0
        } else {
            (duration * 0.5).max(0.0)
        };
        let mut seek_stream = player::VideoStream::spawn(&path, width, height, fps, seek_target)?;
        let mut seek_frames = 0usize;
        let seek_start = std::time::Instant::now();
        while seek_frames < 5 && seek_start.elapsed() < std::time::Duration::from_secs(10) {
            match seek_stream.poll() {
                player::PollResult::Frame(buffer) => {
                    if buffer.len() != width * height * 4 {
                        return Err("seeked frame has the wrong size".to_string());
                    }
                    seek_frames += 1;
                }
                player::PollResult::Wait(duration) => {
                    std::thread::sleep(duration.min(std::time::Duration::from_millis(10)))
                }
                player::PollResult::Ended => break,
            }
        }
        seek_stream.stop();
        let preview = player::extract_frame_at(&path, width, height, seek_target)?;
        if preview.len() != width * height * 4 {
            return Err("preview frame has the wrong size".to_string());
        }

        let audio = audio::decode(&path)?;

        Ok(format!(
            "selftest OK: {width}x{height} @ {fps:.3} fps, first frame {} bytes, \
             decoded {frames} video frame(s), seek to {seek_target:.1}s gave {seek_frames} \
             frame(s) + preview, audio {:.1}s",
            first.len(),
            audio.duration_secs()
        ))
    })();

    match result {
        Ok(message) => println!("{message}"),
        Err(e) => {
            eprintln!("selftest FAILED: {e}");
            std::process::exit(1);
        }
    }
}

fn run_export(input: PathBuf, output: PathBuf) {
    let status = ffmpeg::detect();
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();

    let kind = match export::ExportKind::for_output_extension(&ext, status.h264_encoder_name()) {
        Ok(kind) => kind,
        Err(e) => {
            eprintln!("export FAILED: {e}");
            std::process::exit(1);
        }
    };

    if matches!(
        kind,
        export::ExportKind::Audio {
            format: export::AudioFormat::M4a
        }
    ) && !status.enc_aac
    {
        eprintln!("export FAILED: this FFmpeg build has no AAC encoder (use .wav instead)");
        std::process::exit(1);
    }
    if matches!(kind, export::ExportKind::VideoMp4 { .. }) && !status.enc_aac {
        eprintln!("export FAILED: this FFmpeg build has no AAC encoder");
        std::process::exit(1);
    }

    let probe = match ffmpeg::probe(&input) {
        Ok(probe) => probe,
        Err(e) => {
            eprintln!("export FAILED: {e}");
            std::process::exit(1);
        }
    };
    let duration = probe
        .format
        .duration
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    println!(
        "exporting {} -> {} ({})",
        input.display(),
        output.display(),
        kind.label()
    );
    match export::export_blocking(&input, &output, duration, kind) {
        Ok(()) => {
            let size = std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
            println!(
                "export OK: {} ({:.1} MB)",
                output.display(),
                size as f64 / 1_048_576.0
            );
        }
        Err(e) => {
            eprintln!("export FAILED: {e}");
            std::process::exit(1);
        }
    }
}

fn run_diagnostics(path: PathBuf) {
    let status = ffmpeg::detect();
    let probe = match ffmpeg::probe(&path) {
        Ok(probe) => Some(probe),
        Err(e) => {
            eprintln!("warning: could not probe file: {e}");
            None
        }
    };
    let raw = ffmpeg::probe_json(&path).ok();
    let video = probe.as_ref().and_then(|p| p.video());
    let video_size = video
        .map(|v| {
            (
                v.width.unwrap_or(0) as usize,
                v.height.unwrap_or(0) as usize,
            )
        })
        .unwrap_or((0, 0));
    let duration = probe
        .as_ref()
        .and_then(|p| {
            p.format
                .duration
                .as_deref()
                .and_then(|s| s.parse::<f64>().ok())
        })
        .unwrap_or(0.0);
    let fps = video
        .and_then(|v| parse_rate(v.r_frame_rate.as_deref().or(v.avg_frame_rate.as_deref())))
        .unwrap_or(0.0);
    let total_frames = video.and_then(|v| {
        v.nb_frames
            .as_deref()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| {
                v.duration
                    .as_deref()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map(|d| (d * fps).round() as u64)
            })
    });
    let playback = report::PlaybackInfo {
        state: "idle (CLI)",
        duration,
        fps,
        total_frames,
        current_time: 0.0,
        video_size,
        audio_note: probe
            .as_ref()
            .and_then(|p| p.audio())
            .map(|a| a.codec_name.as_deref().unwrap_or("unknown")),
        volume: 1.0,
        muted: false,
    };
    print!(
        "{}",
        report::build(
            Some(path.as_path()),
            probe.as_ref(),
            &status,
            &playback,
            raw.as_deref()
        )
    );
}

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

fn print_probe(path: PathBuf) {
    match ffmpeg::probe(&path) {
        Ok(p) => {
            println!("file: {}", path.display());
            if let Some(f) = p
                .format
                .format_long_name
                .as_deref()
                .or(p.format.format_name.as_deref())
            {
                println!("container: {f}");
            }
            if let Some(v) = p.video() {
                println!(
                    "video: {} ({}), {}x{}, {} fps, {}",
                    v.codec_long_name.as_deref().unwrap_or("?"),
                    v.codec_name.as_deref().unwrap_or("?"),
                    v.width.unwrap_or(0),
                    v.height.unwrap_or(0),
                    v.r_frame_rate.as_deref().unwrap_or("?"),
                    v.pix_fmt.as_deref().unwrap_or("?")
                );
            }
            if let Some(a) = p.audio() {
                println!(
                    "audio: {} ({}), {} Hz, {} ch",
                    a.codec_long_name.as_deref().unwrap_or("?"),
                    a.codec_name.as_deref().unwrap_or("?"),
                    a.sample_rate.as_deref().unwrap_or("?"),
                    a.channels.unwrap_or(0)
                );
            }
            if let Some(d) = p.format.duration.as_deref() {
                println!("duration: {d}s");
            }
            if let Some(b) = p.format.bit_rate.as_deref() {
                println!("bitrate: {b} bit/s");
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}

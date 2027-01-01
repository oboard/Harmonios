//! Capture the same immutable preview frames served to the desktop client.
//! Encoding and pipe backpressure stay off both the UI and the surface watcher.
use harmonios_runtime::host::EmulatorSession;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type Job = JoinHandle<Result<PathBuf, String>>;

#[derive(Default)]
struct Captures {
    screenshot: Option<Job>,
    video: Option<Job>,
    stop: Option<mpsc::Sender<()>>,
}

fn captures() -> &'static Mutex<Captures> {
    static JOBS: OnceLock<Mutex<Captures>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

fn directory() -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("Cannot locate the Pictures folder")?;
    let dir = PathBuf::from(home).join("Pictures/Harmonios");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn destination(extension: &str) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    Ok(directory()?.join(format!("Harmonios-{stamp}.{extension}")))
}

fn save_png(path: &Path, bmp: &[u8]) -> io::Result<()> {
    // Framebuffer::commit emits bottom-up BGR24 with four-byte row alignment.
    let width = u32::from_le_bytes(bmp[18..22].try_into().unwrap());
    let height = u32::from_le_bytes(bmp[22..26].try_into().unwrap());
    let row = width as usize * 3;
    let stride = (row + 3) & !3;
    let mut rgb = Vec::with_capacity(row * height as usize);
    for line in bmp[54..].chunks_exact(stride).rev() {
        for bgr in line[..row].chunks_exact(3) {
            rgb.extend_from_slice(&[bgr[2], bgr[1], bgr[0]]);
        }
    }
    let file = File::create_new(path)?;
    let result = (|| {
        let mut encoder = png::Encoder::new(&file, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&rgb)?;
        writer.finish()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn encoder(path: &Path) -> Result<std::process::Child, String> {
    let mut cmd = Command::new("ffmpeg");
    // Finder-launched apps often lack the Homebrew paths.
    if let Some(paths) = std::env::var_os("PATH") {
        let extra = [
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ];
        if let Ok(paths) = std::env::join_paths(std::env::split_paths(&paths).chain(extra)) {
            cmd.env("PATH", paths);
        }
    }
    cmd.args([
        "-nostdin",
        "-loglevel",
        "error",
        "-n",
        "-f",
        "image2pipe",
        "-framerate",
        "30",
        "-vcodec",
        "bmp",
        "-i",
        "pipe:0",
        "-an",
        "-vf",
        "pad=ceil(iw/2)*2:ceil(ih/2)*2",
        "-pix_fmt",
        "yuv420p",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-threads",
        "2",
    ])
    .arg(path)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .spawn()
    .map_err(|e| format!("Screen recording needs FFmpeg with libx264 ({e})"))
}

fn record(
    session: &EmulatorSession,
    path: PathBuf,
    stop: mpsc::Receiver<()>,
    mut child: std::process::Child,
) -> Result<PathBuf, String> {
    let mut pipe = child.stdin.take().unwrap();
    let started = Instant::now();
    let mut frames = 0u64;
    let mut size = None;
    let mut failed = false;
    while let Some(frame) = session.live_bmp() {
        // Close the current clip cleanly if the display changes resolution.
        let dimensions = <[u8; 8]>::try_from(&frame[18..26]).unwrap();
        if *size.get_or_insert(dimensions) != dimensions {
            break;
        }
        if pipe.write_all(&frame).is_err() {
            failed = true;
            break;
        }
        drop(frame);
        frames += 1;
        let due = Duration::from_secs_f64(frames as f64 / 30.);
        if !matches!(
            stop.recv_timeout(due.saturating_sub(started.elapsed())),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    drop(pipe);
    let status = child.wait().map_err(|e| e.to_string())?;
    if failed || frames == 0 || !status.success() {
        return Err(format!(
            "FFmpeg failed ({status}). Check libx264 and available disk space."
        ));
    }
    Ok(path)
}

pub fn stop() {
    if let Some(stop) = captures().lock().unwrap().stop.take() {
        let _ = stop.send(());
    }
}

pub fn action(session: &'static EmulatorSession, action: &str) -> Result<(), String> {
    if action == "folder" {
        let mut child = Command::new("open")
            .arg(directory()?)
            .spawn()
            .map_err(|e| e.to_string())?;
        thread::spawn(move || {
            let _ = child.wait();
        });
        return Ok(());
    }
    if action == "stop" {
        stop();
        return Ok(());
    }
    let frame = session
        .live_bmp()
        .ok_or("Wait for the first live frame before capturing.")?;
    let mut jobs = captures().lock().unwrap();
    match action {
        "screenshot" => {
            if jobs.screenshot.is_some() {
                return Err("A screenshot is still being saved.".into());
            }
            let path = destination("png")?;
            jobs.screenshot = Some(thread::spawn(move || {
                save_png(&path, &frame).map_err(|e| e.to_string())?;
                Ok(path)
            }));
        }
        "start" => {
            if jobs.video.is_some() {
                return Err("A recording is still in progress.".into());
            }
            let path = destination("mp4")?;
            let child = encoder(&path)?;
            let (tx, rx) = mpsc::channel();
            jobs.stop = Some(tx);
            jobs.video = Some(thread::spawn(move || record(session, path, rx, child)));
        }
        _ => return Err("Unknown capture action".into()),
    }
    Ok(())
}

/// Only collect completed jobs. Never wait on a live encoder from the UI.
pub fn poll() -> String {
    let mut jobs = captures().lock().unwrap();
    let mut events = Vec::new();
    let mut collect = |job: &mut Option<Job>, kind: &str| {
        if job.as_ref().is_some_and(|worker| worker.is_finished()) {
            let result = job
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err("Capture worker stopped unexpectedly".into()));
            events.push(match result {
                Ok(path) => serde_json::json!({"kind":kind, "path":path}),
                Err(error) => serde_json::json!({"kind":kind, "error":error}),
            });
        }
    };
    collect(&mut jobs.screenshot, "Screenshot");
    collect(&mut jobs.video, "Recording");
    if jobs.video.is_none() {
        jobs.stop = None;
    }
    serde_json::json!({
        "recording": jobs.stop.is_some(),
        "saving": jobs.video.is_some() && jobs.stop.is_none(),
        "events": events,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use harmonios_runtime::host::DeviceProfile;
    use std::io::BufReader;

    fn temp_path(extension: &str) -> PathBuf {
        let id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("hm-preview-{id}.{extension}"))
    }

    #[test]
    fn screenshot_preserves_row_order_colors_and_padding() {
        let session = EmulatorSession::new(DeviceProfile::Watch).unwrap();
        assert!(session.live_bmp().is_none());
        session.set_boot_state(true, "booting", "");
        assert!(session.live_sequence().is_none());
        assert!(session.push_bgra_frame(1, 2, 4, &[3, 2, 1, 255, 6, 5, 4, 255]));
        let seq = session.live_sequence().unwrap();
        let still = session.live_bmp().unwrap();
        assert!(session.push_bgra_frame(1, 1, 4, &[9, 8, 7, 255]));
        assert!(session.live_sequence().unwrap() > seq);
        session.set_boot_state(false, "stopped", "");
        assert!(session.live_bmp().is_none());
        let path = temp_path("png");
        save_png(&path, &still).unwrap();
        assert!(save_png(&path, &still).is_err());
        let mut reader = png::Decoder::new(BufReader::new(File::open(&path).unwrap()))
            .read_info()
            .unwrap();
        let mut data = [0; 6];
        let info = reader.next_frame(&mut data).unwrap();
        assert_eq!((info.width, info.height), (1, 2));
        assert_eq!(data, [1, 2, 3, 4, 5, 6]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn surface_reader_validates_stride_and_reuses_storage() {
        let path = temp_path("bgra");
        fs::write(&path, [7; 16]).unwrap();
        let mut buf = Vec::new();
        assert!(!crate::read_surface(&path, 4, 1, 8, &mut buf));
        assert!(!crate::read_surface(&path, 2, 3, 8, &mut buf));
        assert!(crate::read_surface(&path, 2, 2, 8, &mut buf));
        let ptr = buf.as_ptr();
        assert!(crate::read_surface(&path, 2, 1, 8, &mut buf));
        assert_eq!(ptr, buf.as_ptr());
        assert_eq!(buf, [7; 8]);
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires FFmpeg with libx264 and ffprobe"]
    fn recording_is_decodable_and_pads_odd_sizes() {
        let path = temp_path("mp4");
        let session = EmulatorSession::new(DeviceProfile::Iphone).unwrap();
        session.set_boot_state(true, "booting", "");
        let pixels = [10, 20, 30, 255].repeat(321 * 481);
        assert!(session.push_bgra_frame(321, 481, 321 * 4, &pixels));
        let (tx, rx) = mpsc::channel();
        let child = encoder(&path).unwrap();
        let stop = thread::spawn(move || {
            thread::sleep(Duration::from_millis(600));
            tx.send(()).unwrap();
        });
        record(&session, path.clone(), rx, child).unwrap();
        stop.join().unwrap();
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-count_frames",
                "-show_entries",
                "stream=codec_name,width,height,nb_read_frames",
                "-of",
                "json",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(probe.status.success());
        let result: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        let stream = &result["streams"][0];
        eprintln!("{stream}");
        assert_eq!(stream["codec_name"], "h264");
        assert_eq!(stream["width"], 322);
        assert_eq!(stream["height"], 482);
        assert!(
            stream["nb_read_frames"]
                .as_str()
                .unwrap()
                .parse::<u32>()
                .unwrap()
                >= 2
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "set HM_TEST_IPC_DIR to a VPM session containing surface_latest.json"]
    fn capture_published_vpm_frame() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let dir = PathBuf::from(std::env::var_os("HM_TEST_IPC_DIR").unwrap());
        let child = Command::new("sleep").arg("10").spawn().unwrap();
        let child = Arc::new(Mutex::new(Some(child)));
        let stop = Arc::new(AtomicBool::new(false));
        let session = crate::session();
        session.set_boot_state(true, "booting", "");
        let watcher = crate::spawn_surface_watcher(dir, stop.clone(), child.clone());
        let start = Instant::now();
        while session.live_sequence().is_none() && start.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(20));
        }
        stop.store(true, Ordering::Release);
        watcher.join().unwrap();
        if let Some(mut child) = child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let still = session.live_bmp().expect("no readable guest frame");
        let path = temp_path("png");
        save_png(&path, &still).unwrap();
        let state = session.snapshot();
        eprintln!(
            "VPM preview {}x{} saved to {}",
            state.preview_width,
            state.preview_height,
            path.display()
        );
    }
}

//! Ctrl+Alt+Shift+5: drag an area, record it with Windows Graphics Capture, and put the
//! MP4 (or a GIF) on the clipboard as a file. A Stop pill under the area ends it; 5 minutes max.

use std::cell::RefCell;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::encoder::{
    AudioSettingsBuilder, ContainerSettingsBuilder, VideoEncoder, VideoSettingsBuilder,
    VideoSettingsSubType,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

use super::audio::{self, Sound};
use super::{after, clipboard, emit, emit_text, on_helper, overlay, select};

const MAX_MS: u32 = 5 * 60 * 1000;
const GIF_MAX_WIDTH: u32 = 800;
// 100 ns steps between GIF frames: 10 fps.
const GIF_STEP: i64 = 1_000_000;

static GIF: AtomicBool = AtomicBool::new(false);

pub fn set_gif(on: bool) {
    GIF.store(on, Ordering::Relaxed);
}

enum State {
    Idle,
    Selecting,
    Starting,
    Recording(CaptureControl<Clip, String>),
    Stopping,
}

thread_local! {
    static STATE: RefCell<(State, u32)> = const { RefCell::new((State::Idle, 0)) };
}

fn set_state(state: State) {
    STATE.with(|slot| slot.borrow_mut().0 = state);
}

pub fn toggle() {
    let action = STATE.with(|slot| match slot.borrow().0 {
        State::Idle => 0,
        State::Selecting => 1,
        State::Recording(_) => 2,
        State::Starting | State::Stopping => 3,
    });
    match action {
        0 => begin_selection(),
        1 => select::send_key(true),
        2 => stop(),
        _ => {}
    }
}

fn begin_selection() {
    set_state(State::Selecting);
    audio::play(Sound::Open);
    emit("record-selecting");
    thread::spawn(|| {
        let area = select::area_to_record();
        on_helper(move || selected(area));
    });
}

fn selected(area: Result<Option<RECT>, String>) {
    match area {
        Ok(Some(area)) => {
            set_state(State::Starting);
            let gif = GIF.load(Ordering::Relaxed);
            thread::spawn(move || {
                let started = start(area, gif);
                on_helper(move || on_started(area, started));
            });
        }
        Ok(None) => {
            set_state(State::Idle);
            audio::play(Sound::Soft);
            emit("record-cancelled");
        }
        Err(err) => fail(&err),
    }
}

fn fail(err: &str) {
    set_state(State::Idle);
    overlay::hide_stop();
    audio::play(Sound::Soft);
    emit_text("capture-error", err);
}

fn on_started(area: RECT, started: Result<CaptureControl<Clip, String>, String>) {
    let control = match started {
        Ok(control) => control,
        Err(err) => return fail(&err),
    };
    let session = STATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.0 = State::Recording(control);
        slot.1 = slot.1.wrapping_add(1);
        slot.1
    });
    audio::play(Sound::Listen);
    overlay::show_stop(area);
    after(MAX_MS, move || {
        if STATE.with(|slot| slot.borrow().1) == session {
            stop();
        }
    });
    emit("recording");
}

pub fn stop() {
    let control = STATE.with(|slot| {
        let mut slot = slot.borrow_mut();
        match std::mem::replace(&mut slot.0, State::Stopping) {
            State::Recording(control) => Some(control),
            other => {
                slot.0 = other;
                None
            }
        }
    });
    let Some(control) = control else { return };
    overlay::hide_stop();
    audio::play(Sound::Stop);
    thread::spawn(move || {
        let clip = finish(control);
        on_helper(move || match clip {
            Ok(path) => {
                set_state(State::Idle);
                match clipboard::set_file(&path) {
                    Ok(()) => {
                        overlay::show_copied_pill();
                        emit_text("clip-done", &path.display().to_string());
                    }
                    Err(err) => fail(&err),
                }
            }
            Err(err) => fail(&err),
        });
    });
}

#[derive(Clone)]
pub struct Flags {
    // Inside the monitor: left, top, right, bottom.
    crop: (u32, u32, u32, u32),
    dir: PathBuf,
    gif: Option<(u16, u16)>,
}

impl Flags {
    fn output_path(&self) -> Result<PathBuf, String> {
        crate::screenshot::capture_path(
            &self.dir,
            "clip",
            if self.gif.is_some() { "gif" } else { "mp4" },
        )
    }
}

struct Gif {
    frames: SyncSender<(Vec<u8>, i64)>,
    writer: JoinHandle<Result<(), String>>,
    size: (u16, u16),
    last: Option<i64>,
}

pub struct Clip {
    crop: (u32, u32, u32, u32),
    file: PathBuf,
    video: Option<VideoEncoder>,
    gif: Option<Gif>,
    scratch: Vec<u8>,
    flipped: Vec<u8>,
}

impl GraphicsCaptureApiHandler for Clip {
    type Flags = Flags;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        // Windows may construct the handler before rejecting borderless capture.
        let file = ctx.flags.output_path()?;
        let Flags { crop, gif, .. } = ctx.flags;
        let (width, height) = (crop.2 - crop.0, crop.3 - crop.1);
        let (video, gif) = match gif {
            None => {
                let video = VideoEncoder::new(
                    VideoSettingsBuilder::new(width, height)
                        .sub_type(VideoSettingsSubType::H264)
                        .frame_rate(30)
                        .bitrate(8_000_000),
                    AudioSettingsBuilder::default().disabled(true),
                    ContainerSettingsBuilder::default(),
                    &file,
                )
                .map_err(|err| format!("Couldn't start the video: {err}"))?;
                (Some(video), None)
            }
            Some(size) => {
                // A short queue: if encoding falls behind, frames are dropped rather than piling up.
                let (frames, queue) = sync_channel(8);
                let path = file.clone();
                let writer = thread::spawn(move || write_gif(&path, size, &queue));
                (
                    None,
                    Some(Gif {
                        frames,
                        writer,
                        size,
                        last: None,
                    }),
                )
            }
        };
        Ok(Clip {
            crop,
            file,
            video,
            gif,
            scratch: Vec::new(),
            flipped: Vec::new(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let time = frame.timestamp().map_err(|err| err.to_string())?.Duration;
        let (left, top, right, bottom) = self.crop;
        let (width, height) = ((right - left) as usize, (bottom - top) as usize);
        let buffer = frame
            .buffer_crop(left, top, right, bottom)
            .map_err(|err| format!("Recording failed: {err}"))?;
        let mut scratch = std::mem::take(&mut self.scratch);
        let pixels = buffer.as_nopadding_buffer(&mut scratch);
        if let Some(video) = self.video.as_mut() {
            // The encoder's raw-buffer path wants rows from the bottom up.
            self.flipped.clear();
            for row in pixels.chunks_exact(width * 4).rev() {
                self.flipped.extend_from_slice(row);
            }
            video
                .send_frame_buffer(&self.flipped, time)
                .map_err(|err| format!("Recording failed: {err}"))?;
        }
        if let Some(gif) = self.gif.as_mut()
            && gif.last.is_none_or(|last| time - last >= GIF_STEP)
        {
            gif.last = Some(time);
            let _ = gif
                .frames
                .try_send((shrink(pixels, width, height, gif.size), time));
        }
        self.scratch = scratch;
        Ok(())
    }
}

/// Nearest-neighbour BGRA → RGBA at `size`.
fn shrink(bgra: &[u8], width: usize, height: usize, (w, h): (u16, u16)) -> Vec<u8> {
    let (w, h) = (usize::from(w), usize::from(h));
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let sy = y * height / h;
        for x in 0..w {
            let at = (sy * width + x * width / w) * 4;
            out.extend_from_slice(&[bgra[at + 2], bgra[at + 1], bgra[at], 255]);
        }
    }
    out
}

pub fn gif_size(width: u32, height: u32) -> (u16, u16) {
    let (w, h) = if width > GIF_MAX_WIDTH {
        (GIF_MAX_WIDTH, (height * GIF_MAX_WIDTH / width).max(1))
    } else {
        (width, height)
    };
    (
        w.min(u32::from(u16::MAX)) as u16,
        h.min(u32::from(u16::MAX)) as u16,
    )
}

// Each frame shows until the next one arrived (frames only come when something changes), looping forever.
fn write_gif(
    path: &Path,
    (width, height): (u16, u16),
    frames: &Receiver<(Vec<u8>, i64)>,
) -> Result<(), String> {
    let first = frames.recv().map_err(|_| "No frames were recorded.")?;
    let file =
        std::fs::File::create_new(path).map_err(|err| format!("Couldn't make the GIF: {err}"))?;
    let mut encoder = gif::Encoder::new(BufWriter::new(file), width, height, &[])
        .map_err(|err| format!("Couldn't make the GIF: {err}"))?;
    encoder
        .set_repeat(gif::Repeat::Infinite)
        .map_err(|err| format!("Couldn't make the GIF: {err}"))?;
    let mut pending = first;
    let mut write = |mut rgba: Vec<u8>, centiseconds: i64| {
        let mut frame = gif::Frame::from_rgba_speed(width, height, &mut rgba, 10);
        frame.delay = centiseconds.clamp(2, 6000) as u16;
        encoder
            .write_frame(&frame)
            .map_err(|err| format!("Couldn't make the GIF: {err}"))
    };
    for (rgba, time) in frames {
        write(pending.0, (time - pending.1) / 100_000)?;
        pending = (rgba, time);
    }
    write(pending.0, 10)
}

pub fn clip_dir() -> PathBuf {
    std::env::temp_dir().join("bitties-clips")
}

/// The part of `area` on the monitor holding its centre, relative to that monitor, in even sizes for H.264.
pub fn crop_on_monitor(area: RECT, monitor: RECT) -> Option<(u32, u32, u32, u32)> {
    let left = area.left.max(monitor.left) - monitor.left;
    let top = area.top.max(monitor.top) - monitor.top;
    let right = area.right.min(monitor.right) - monitor.left;
    let bottom = area.bottom.min(monitor.bottom) - monitor.top;
    let width = (right - left) & !1;
    let height = (bottom - top) & !1;
    (width >= 8 && height >= 8).then(|| {
        (
            left as u32,
            top as u32,
            (left + width) as u32,
            (top + height) as u32,
        )
    })
}

fn start(area: RECT, gif: bool) -> Result<CaptureControl<Clip, String>, String> {
    let centre = POINT {
        x: area.left + (area.right - area.left) / 2,
        y: area.top + (area.bottom - area.top) / 2,
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    // SAFETY: monitor queries with a valid, sized out-pointer.
    let monitor = unsafe {
        let monitor = MonitorFromPoint(centre, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &raw mut info);
        monitor
    };
    let crop = crop_on_monitor(area, info.rcMonitor).ok_or("That area is too small to record.")?;
    let dir = clip_dir();
    crate::screenshot::media_dir(&dir)?;
    crate::screenshot::prune_captures(&dir, SystemTime::now(), true);
    let flags = Flags {
        crop,
        dir,
        gif: gif.then(|| gif_size(crop.2 - crop.0, crop.3 - crop.1)),
    };
    let settings = |border| {
        Settings::new(
            Monitor::from_raw_hmonitor(monitor.0),
            CursorCaptureSettings::WithCursor,
            border,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Custom(Duration::from_millis(33)),
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            flags.clone(),
        )
    };
    // Windows 10 can't hide the yellow capture border; it records with it there.
    Clip::start_free_threaded(settings(DrawBorderSettings::WithoutBorder))
        .or_else(|_| Clip::start_free_threaded(settings(DrawBorderSettings::Default)))
        .map_err(|err| format!("Recording failed: {err}"))
}

fn finish(control: CaptureControl<Clip, String>) -> Result<PathBuf, String> {
    let clip = control.callback();
    control
        .stop()
        .map_err(|err| format!("Recording failed: {err}"))?;
    let mut clip = clip.lock();
    if let Some(video) = clip.video.take() {
        video
            .finish()
            .map_err(|err| format!("Couldn't finish the video: {err}"))?;
    }
    if let Some(gif) = clip.gif.take() {
        drop(gif.frames);
        gif.writer
            .join()
            .map_err(|_| "Couldn't make the GIF.".to_string())??;
    }
    crate::screenshot::mark_capture(&clip.file);
    Ok(clip.file.clone())
}

#[cfg(test)]
mod tests {
    use super::{crop_on_monitor, gif_size, shrink};
    use windows::Win32::Foundation::RECT;

    const MONITOR: RECT = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
    };

    #[test]
    fn crops_to_the_monitor_in_even_sizes() {
        let area = RECT {
            left: -1000,
            top: 100,
            right: -499,
            bottom: 301,
        };
        assert_eq!(crop_on_monitor(area, MONITOR), Some((920, 100, 1420, 300)));
        let spilling = RECT {
            left: -100,
            top: 1000,
            right: 300,
            bottom: 1300,
        };
        assert_eq!(
            crop_on_monitor(spilling, MONITOR),
            Some((1820, 1000, 1920, 1080))
        );
        let tiny = RECT {
            left: -10,
            top: 0,
            right: -5,
            bottom: 5,
        };
        assert_eq!(crop_on_monitor(tiny, MONITOR), None);
    }

    #[test]
    fn border_retry_gets_a_fresh_gif_and_no_empty_file() {
        let flags = super::Flags {
            crop: (0, 0, 2, 2),
            dir: std::env::temp_dir(),
            gif: Some((2, 2)),
        };
        let first = flags.output_path().unwrap();
        let (sender, frames) = super::sync_channel(1);
        drop(sender);
        assert!(super::write_gif(&first, (2, 2), &frames).is_err());
        assert!(!first.exists());
        let retry = flags.clone().output_path().unwrap();
        assert_ne!(first, retry);
        let (sender, frames) = super::sync_channel(1);
        sender.send((vec![255; 16], 0)).unwrap();
        drop(sender);
        super::write_gif(&retry, (2, 2), &frames).unwrap();
        assert!(std::fs::read(&retry).unwrap().starts_with(b"GIF"));
        std::fs::remove_file(retry).unwrap();
    }

    #[test]
    fn gifs_are_at_most_800_wide() {
        assert_eq!(gif_size(1600, 900), (800, 450));
        assert_eq!(gif_size(640, 480), (640, 480));
    }

    #[test]
    fn shrinking_swaps_to_rgba() {
        let bgra = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        assert_eq!(shrink(&bgra, 2, 2, (1, 1)), vec![3, 2, 1, 255]);
    }
}

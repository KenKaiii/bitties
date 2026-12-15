//! Hold Ctrl+Win to dictate: listen, transcribe with Parakeet on the CPU, tidy up if asked,
//! then copy and paste. State lives on the helper thread; audio and the model run elsewhere.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use transcribe_rs::onnx::Quantization;
use transcribe_rs::onnx::parakeet::{ParakeetModel, ParakeetParams};

use super::audio::{self, Capture, Recording, Sound};
use super::{
    after, capture, clipboard, emit, emit_done, emit_text, manifest, model, on_helper, overlay,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Starting,
    Listening,
    Finishing,
}

struct Dictation {
    phase: Phase,
    session: u32,
    capture: Option<Capture>,
    // Started by a double tap: Ctrl+Win can be let go; one more tap finishes, Esc cancels.
    hands_free: bool,
}

thread_local! {
    static STATE: RefCell<Dictation> = const {
        RefCell::new(Dictation { phase: Phase::Idle, session: 0, capture: None, hands_free: false })
    };
}

/// Starting or listening hands-free; read by the keyboard hook on the same thread.
pub fn is_hands_free() -> bool {
    STATE.with(|state| {
        let state = state.borrow();
        state.hands_free && matches!(state.phase, Phase::Starting | Phase::Listening)
    })
}

pub fn start_hands_free() {
    begin(true);
}

static MODEL_DIR: OnceLock<PathBuf> = OnceLock::new();
static TIDY: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_FAILED: AtomicBool = AtomicBool::new(false);
// Loaded once and kept; whoever needs it first loads it while holding the lock.
static ENGINE: Mutex<Option<ParakeetModel>> = Mutex::new(None);

pub fn set_tidy(on: bool) {
    TIDY.store(on, Ordering::Relaxed);
}

/// Remembers where the model lives and warms it up in the background if it's there.
pub fn prepare(data_dir: &Path) {
    let dir = manifest::model_dir(data_dir);
    let cached = manifest::is_ready(&dir);
    let _ = MODEL_DIR.set(dir);
    if cached {
        DOWNLOADING.store(true, Ordering::Release);
        thread::spawn(|| {
            finish_preparation(engine().map(drop), emit_text);
        });
    }
}

fn engine() -> Result<MutexGuard<'static, Option<ParakeetModel>>, String> {
    let mut guard = ENGINE.lock().unwrap_or_else(PoisonError::into_inner);
    if guard.is_none() {
        let dir = MODEL_DIR.get().ok_or("Dictation isn't set up yet.")?;
        if !manifest::FILES
            .iter()
            .all(|file| manifest::verified(&dir.join(file.name), file))
        {
            DOWNLOAD_FAILED.store(true, Ordering::Release);
            return Err("Speech model verification failed. Hold Ctrl+Win to repair it.".into());
        }
        let model = ParakeetModel::load(dir, &Quantization::Int8)
            .map_err(|err| format!("Couldn't load the speech model: {err}"))?;
        *guard = Some(model);
    }
    Ok(guard)
}

fn finish_preparation(result: Result<(), String>, report: impl FnOnce(&str, &str)) {
    DOWNLOAD_FAILED.store(result.is_err(), Ordering::Release);
    DOWNLOADING.store(false, Ordering::Release);
    match result {
        Ok(()) => report("ready", ""),
        Err(err) => report("error", &err),
    }
}

/// Setup's Download button; a model that's already there just reports ready.
pub fn download() {
    let Some(dir) = MODEL_DIR.get() else { return };
    if speech_state() == "ready" {
        emit("ready");
        return;
    }
    start_download(dir.clone());
}

/// missing, preparing (downloading), ready or failed, for setup's speech model row.
pub fn speech_state() -> &'static str {
    if DOWNLOADING.load(Ordering::Acquire) {
        "preparing"
    } else if DOWNLOAD_FAILED.load(Ordering::Acquire) {
        "failed"
    } else if MODEL_DIR.get().is_some_and(|dir| manifest::is_ready(dir)) {
        "ready"
    } else {
        "missing"
    }
}

// Fetches the model in the background; holding Ctrl+Win again while it runs just shows progress.
fn start_download(dir: PathBuf) {
    if DOWNLOADING.swap(true, Ordering::AcqRel) {
        emit_text("preparing", "Still preparing the speech model…");
        return;
    }
    emit_text(
        "preparing",
        "Downloading the speech model from Hugging Face (670 MB)…",
    );
    thread::spawn(move || {
        let last = std::sync::atomic::AtomicU64::new(u64::MAX);
        let result = model::download(&dir, &|done, total| {
            let percent = done * 100 / total.max(1);
            if last.swap(percent, Ordering::Relaxed) != percent {
                emit_text("model", &format!("{done} {total}"));
                emit_text(
                    "preparing",
                    &format!("Downloading the speech model: {percent}%"),
                );
            }
        });
        let result = result
            .map_err(|err| format!("{err} Hold Ctrl+Win to resume."))
            .and_then(|()| engine().map(drop));
        finish_preparation(result, emit_text);
    });
}

pub fn start() {
    begin(false);
}

fn begin(hands_free: bool) {
    let Some(dir) = MODEL_DIR.get() else { return };
    let session = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.phase != Phase::Idle {
            return None;
        }
        if speech_state() != "ready" {
            return Some(None);
        }
        state.phase = Phase::Starting;
        state.hands_free = hands_free;
        state.session = state.session.wrapping_add(1);
        Some(Some(state.session))
    });
    match session {
        None => {}
        Some(None) => {
            audio::play(Sound::Soft);
            start_download(dir.clone());
        }
        // Opening the mic can take a moment; the keyboard hook's thread mustn't wait for it.
        Some(Some(session)) => {
            thread::spawn(move || {
                let capture = Capture::start();
                on_helper(move || started(session, capture));
            });
        }
    }
}

fn started(session: u32, capture: Result<Capture, String>) {
    let ok = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.session != session || state.phase != Phase::Starting {
            return None;
        }
        match capture {
            Ok(capture) => {
                state.capture = Some(capture);
                state.phase = Phase::Listening;
                Some(Ok(state.hands_free))
            }
            Err(err) => {
                state.phase = Phase::Idle;
                Some(Err(err))
            }
        }
    });
    match ok {
        None => {}
        Some(Err(err)) => {
            audio::play(Sound::Soft);
            emit_text("error", &err);
        }
        Some(Ok(hands_free)) => {
            audio::play(Sound::Listen);
            // Mute once the start chirp has played, unless dictation already ended.
            after(audio::duration_ms(Sound::Listen), move || {
                let listening = STATE.with(|state| {
                    let state = state.borrow();
                    state.phase == Phase::Listening && state.session == session
                });
                if listening {
                    audio::mute_output();
                }
            });
            overlay::show_wave(hands_free);
            if hands_free {
                emit_text("listening", "hands-free");
                // Finishes by itself after 5 minutes, like recordings.
                after(crate::handsfree::LIMIT_MS, move || {
                    let still = STATE.with(|state| state.borrow().session == session);
                    if still && is_hands_free() {
                        stop(false);
                    }
                });
            } else {
                emit("listening");
            }
        }
    }
}

/// Ends dictation: `cancel` drops what was heard, otherwise it's transcribed and pasted.
pub fn stop(cancel: bool) {
    let taken = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.hands_free = false;
        match state.phase {
            Phase::Starting => {
                state.phase = Phase::Idle;
                state.session = state.session.wrapping_add(1);
                Some(None)
            }
            Phase::Listening => {
                state.phase = if cancel {
                    Phase::Idle
                } else {
                    Phase::Finishing
                };
                Some(state.capture.take().map(|capture| (capture, state.session)))
            }
            _ => None,
        }
    });
    let Some(taken) = taken else { return };
    let Some((capture, session)) = taken else {
        emit("cancelled");
        return;
    };
    let recording = capture.finish();
    audio::restore_output();
    audio::play(if cancel { Sound::Soft } else { Sound::Stop });
    if cancel {
        overlay::hide_wave();
        emit("cancelled");
        return;
    }
    overlay::wave_working();
    emit("transcribing");
    // Transcription can't be interrupted, so a slow one reports an error and its late result is dropped.
    let seconds = recording.samples.len() as u32 / audio::SPEECH_RATE;
    after(30_000 + seconds * 1000, move || {
        finish(
            session,
            Err("Speech recognition took too long. Try again.".to_string()),
            1.0,
        );
    });
    thread::spawn(move || {
        let peak = recording.peak;
        let text = transcribe(&recording);
        on_helper(move || finish(session, text, peak));
    });
}

fn transcribe(recording: &Recording) -> Result<String, String> {
    // Under a tenth of a second is a slip, not speech.
    if recording.samples.len() < audio::SPEECH_RATE as usize / 10 {
        return Ok(String::new());
    }
    let mut engine = engine()?;
    let engine = engine.as_mut().ok_or("The speech model isn't loaded.")?;
    engine
        .transcribe_with(&recording.samples, &ParakeetParams::default())
        .map(|result| result.text)
        .map_err(|err| format!("Speech recognition failed: {err}"))
}

fn empty_reason(error: Option<String>, peak: f32) -> String {
    if peak < 0.0001 {
        return "No sound. Check Microphone access and your input device.".to_string();
    }
    error.unwrap_or_else(|| "Didn't catch anything. Hold Ctrl+Win and try again.".to_string())
}

fn finish(session: u32, result: Result<String, String>, peak: f32) {
    let current = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let current = state.session == session && state.phase == Phase::Finishing;
        if current {
            state.phase = Phase::Idle;
        }
        current
    });
    if !current {
        return;
    }
    overlay::hide_wave();
    let (heard, error) = match result {
        Ok(text) => (text.trim().to_string(), None),
        Err(err) => (String::new(), Some(err)),
    };
    let text = if TIDY.load(Ordering::Relaxed) {
        crate::tidy_rules::tidy(&heard)
    } else {
        heard
    };
    if text.is_empty() {
        audio::play(Sound::Soft);
        emit_text("empty", &empty_reason(error, peak));
        return;
    }
    if capture::attach_note(&text) {
        overlay::show_copied_text("Shot + note copied");
        emit_text("shot-note", &text);
        return;
    }
    audio::play(Sound::Done);
    if let Err(err) = clipboard::set_text(&text) {
        emit_text("error", &err);
        return;
    }
    clipboard::paste_when_released(move |pasted| emit_done(&text, pasted));
}

pub fn shutdown() {
    stop(true);
    audio::restore_output();
}

#[cfg(test)]
mod tests {
    use super::empty_reason;

    #[test]
    fn warm_up_leaves_preparing_before_reporting_ready() {
        use super::{DOWNLOADING, Ordering, finish_preparation};
        DOWNLOADING.store(true, Ordering::Release);
        let mut event = String::new();
        finish_preparation(Ok(()), |kind, _| {
            assert!(!DOWNLOADING.load(Ordering::Acquire));
            event = kind.to_owned();
        });
        assert_eq!(event, "ready");
    }

    #[test]
    fn silence_points_at_the_microphone_settings() {
        assert!(empty_reason(None, 0.0).contains("Microphone access"));
        assert!(empty_reason(None, 0.2).contains("Hold Ctrl+Win"));
        assert_eq!(empty_reason(Some("boom".to_string()), 0.2), "boom");
    }
}

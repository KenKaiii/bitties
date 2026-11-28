//! Microphone capture through WASAPI (cpal), muting the speakers while you talk, and the chirps.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    IMMDeviceEnumerator, MMDeviceEnumerator, PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT,
    eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::PCWSTR;

use super::resample::{mono, resample};

pub const SPEECH_RATE: u32 = 16_000;
// Bitties' chirps play quietly, like the Mac helper's.
const VOLUME: f64 = 0.3;

// Loudness of the latest mic audio, 0...1 as f32 bits; the overlay takes the loudest since its last read.
static LEVEL: AtomicU32 = AtomicU32::new(0);
// True while Bitties muted the speakers, so it only ever unmutes what it muted.
static MUTED_BY_US: AtomicBool = AtomicBool::new(false);

pub struct Capture {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    peak: Arc<AtomicU32>,
    rate: u32,
}

pub struct Recording {
    /// Mono, 16 kHz.
    pub samples: Vec<f32>,
    pub peak: f32,
}

const PRIVACY: &str = "Allow the microphone in Settings › Privacy & security › Microphone, and turn on \"Let desktop apps access your microphone\".";

/// Windows has no prompt for desktop apps: the microphone is either allowed or switched off in
/// Settings › Privacy & security › Microphone (for the whole PC, this user, or desktop apps).
pub fn mic_allowed() -> bool {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::PCWSTR;

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let denied = |root: HKEY, sub: &str| {
        let (sub, name) = (super::wide(sub), super::wide("Value"));
        let mut buf = [0u16; 16];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: NUL-terminated strings and a buffer whose byte size is passed in `size`.
        let rc = unsafe {
            RegGetValueW(
                root,
                PCWSTR(sub.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&raw mut size),
            )
        };
        rc.is_ok()
            && String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)])
                .eq_ignore_ascii_case("Deny")
    };
    !(denied(HKEY_LOCAL_MACHINE, KEY)
        || denied(HKEY_CURRENT_USER, KEY)
        || denied(HKEY_CURRENT_USER, &format!(r"{KEY}\NonPackaged")))
}

fn describe(err: &cpal::Error) -> String {
    if err.kind() == cpal::ErrorKind::PermissionDenied {
        PRIVACY.to_string()
    } else {
        format!("Couldn't use the microphone: {err}")
    }
}

impl Capture {
    pub fn start() -> Result<Capture, String> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .ok_or("No microphone found. Plug one in or pick one in Settings › System › Sound.")?;
        let config = device
            .default_input_config()
            .map_err(|err| describe(&err))?;
        let channels = usize::from(config.channels());
        let rate = config.sample_rate();
        let format = config.sample_format();
        let samples = Arc::new(Mutex::new(Vec::with_capacity(rate as usize * 30)));
        let peak = Arc::new(AtomicU32::new(0));
        let sink = Sink {
            channels,
            samples: Arc::clone(&samples),
            peak: Arc::clone(&peak),
        };
        let config = config.into();
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, config, sink),
            SampleFormat::I16 => build::<i16>(&device, config, sink),
            SampleFormat::I32 => build::<i32>(&device, config, sink),
            SampleFormat::U16 => build::<u16>(&device, config, sink),
            SampleFormat::U8 => build::<u8>(&device, config, sink),
            other => {
                return Err(format!(
                    "The microphone uses an unsupported format ({other})."
                ));
            }
        }?;
        stream.play().map_err(|err| describe(&err))?;
        LEVEL.store(0, Ordering::Relaxed);
        Ok(Capture {
            stream,
            samples,
            peak,
            rate,
        })
    }

    pub fn finish(self) -> Recording {
        drop(self.stream);
        let raw = std::mem::take(&mut *self.samples.lock().unwrap_or_else(PoisonError::into_inner));
        Recording {
            samples: resample(&raw, self.rate, SPEECH_RATE),
            peak: f32::from_bits(self.peak.load(Ordering::Relaxed)),
        }
    }
}

struct Sink {
    channels: usize,
    samples: Arc<Mutex<Vec<f32>>>,
    peak: Arc<AtomicU32>,
}

impl Sink {
    fn push(&self, data: &[f32]) {
        let mut loudest = 0f32;
        let mut sum = 0f32;
        let mut count = 0usize;
        {
            let mut samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
            for sample in mono(data, self.channels) {
                loudest = loudest.max(sample.abs());
                sum += sample * sample;
                count += 1;
                samples.push(sample);
            }
        }
        if count == 0 {
            return;
        }
        let _ = self
            .peak
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |bits| {
                (loudest > f32::from_bits(bits)).then_some(loudest.to_bits())
            });
        let decibels = 20.0 * (sum / count as f32).sqrt().max(1e-6).log10();
        // -55 dB (room hush) maps to 0, -15 dB (close speech) to 1.
        let level = ((decibels + 55.0) / 40.0).clamp(0.0, 1.0);
        let _ = LEVEL.try_update(Ordering::Relaxed, Ordering::Relaxed, |bits| {
            (level > f32::from_bits(bits)).then_some(level.to_bits())
        });
    }
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    sink: Sink,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut scratch = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                scratch.clear();
                scratch.extend(data.iter().map(|sample| sample.to_sample::<f32>()));
                sink.push(&scratch);
            },
            |err| eprintln!("[bitties] microphone: {err}"),
            None,
        )
        .map_err(|err| describe(&err))
}

/// Loudest level since the last call, so short syllables between frames still show.
pub fn take_level() -> f32 {
    f32::from_bits(LEVEL.swap(0, Ordering::Relaxed))
}

fn output_volume() -> windows::core::Result<IAudioEndpointVolume> {
    // SAFETY: COM calls on a thread that initialised COM (the helper thread or the caller's).
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices
            .GetDefaultAudioEndpoint(eRender, eConsole)?
            .Activate(CLSCTX_ALL, None)
    }
}

/// Mutes the speakers unless they're already muted, so the mic doesn't hear them.
pub fn mute_output() {
    let Ok(volume) = output_volume() else { return };
    // SAFETY: reads and sets the mute flag on a live endpoint interface.
    unsafe {
        if volume.GetMute().is_ok_and(|muted| !muted.as_bool())
            && volume.SetMute(true, std::ptr::null()).is_ok()
        {
            MUTED_BY_US.store(true, Ordering::Release);
        }
    }
}

pub fn restore_output() {
    if !MUTED_BY_US.swap(false, Ordering::AcqRel) {
        return;
    }
    super::init_thread(false);
    if let Ok(volume) = output_volume() {
        // SAFETY: as above.
        unsafe {
            let _ = volume.SetMute(false, std::ptr::null());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Listen,
    Stop,
    Done,
    Soft,
    Open,
    Copied,
}

#[derive(Clone, Copy)]
struct Note {
    from: f64,
    to: f64,
    start: f64,
    length: f64,
    gain: f64,
    mallet: bool,
    wobble: bool,
}

const fn note(from: f64, to: f64, start: f64, length: f64, gain: f64) -> Note {
    Note {
        from,
        to,
        start,
        length,
        gain,
        mallet: false,
        wobble: false,
    }
}

const fn mallet(note: Note) -> Note {
    Note {
        mallet: true,
        ..note
    }
}

// The same notes as the Mac helper's chirps (src/dictation/main.swift).
fn notes(sound: Sound) -> Vec<Note> {
    match sound {
        Sound::Listen => vec![
            mallet(note(480.0, 1150.0, 0.0, 0.075, 0.75)),
            mallet(note(1500.0, 1580.0, 0.085, 0.06, 0.5)),
        ],
        Sound::Stop => vec![
            mallet(note(1320.0, 1320.0, 0.0, 0.05, 0.55)),
            mallet(note(990.0, 960.0, 0.06, 0.08, 0.6)),
        ],
        Sound::Done => vec![
            note(620.0, 1250.0, 0.0, 0.05, 0.6),
            note(820.0, 1650.0, 0.06, 0.06, 0.55),
        ],
        Sound::Soft => vec![Note {
            wobble: true,
            ..note(760.0, 500.0, 0.0, 0.18, 0.45)
        }],
        Sound::Open => vec![note(1400.0, 1300.0, 0.0, 0.035, 0.6)],
        Sound::Copied => vec![
            note(1046.0, 1046.0, 0.0, 0.06, 0.6),
            note(1318.0, 1318.0, 0.05, 0.06, 0.6),
            note(1568.0, 1568.0, 0.1, 0.14, 0.7),
        ],
    }
}

pub fn duration_ms(sound: Sound) -> u32 {
    let seconds = notes(sound)
        .iter()
        .map(|note| note.start + note.length)
        .fold(0.0, f64::max);
    (seconds * 1000.0).ceil() as u32
}

fn wav(sound: Sound) -> Vec<u8> {
    let rate = 44_100.0;
    let notes = notes(sound);
    let duration = notes
        .iter()
        .map(|note| note.start + note.length)
        .fold(0.0, f64::max);
    let count = (duration * rate) as usize + 1;
    let mut samples = vec![0.0; count];
    for note in &notes {
        let begin = (note.start * rate) as usize;
        let mut phase = 0.0;
        for index in 0..(note.length * rate) as usize {
            if begin + index >= count {
                break;
            }
            let t = index as f64 / rate;
            let progress = t / note.length;
            let wobble = if note.wobble {
                1.0 + 0.035 * (2.0 * std::f64::consts::PI * 11.0 * t).sin()
            } else {
                1.0
            };
            phase += 2.0
                * std::f64::consts::PI
                * note.from
                * (note.to / note.from).powf(progress)
                * wobble
                / rate;
            // Quick attack, gentle decay and a short release so nothing clicks.
            let envelope = (t / 0.004).min(1.0)
                * (-progress * 4.0).exp()
                * ((note.length - t) / 0.006).min(1.0);
            let mut tone = phase.sin() * 0.85 + (2.0 * phase).sin() * 0.15;
            if note.mallet {
                tone += (4.0 * phase).sin() * 0.3 * (-t / 0.012).exp();
            }
            samples[begin + index] += tone * envelope * note.gain;
        }
    }
    let mut data = Vec::with_capacity(44 + count * 2);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + count as u32 * 2).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&44_100u32.to_le_bytes());
    data.extend_from_slice(&88_200u32.to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&(count as u32 * 2).to_le_bytes());
    for sample in samples {
        let value = (sample * 0.5 * VOLUME).clamp(-1.0, 1.0) * 32_767.0;
        data.extend_from_slice(&(value as i16).to_le_bytes());
    }
    data
}

// Synthesised once; PlaySound reads straight from these while they play.
static WAVS: OnceLock<Vec<(Sound, Vec<u8>)>> = OnceLock::new();

pub fn play(sound: Sound) {
    let wavs = WAVS.get_or_init(|| {
        [
            Sound::Listen,
            Sound::Stop,
            Sound::Done,
            Sound::Soft,
            Sound::Open,
            Sound::Copied,
        ]
        .into_iter()
        .map(|sound| (sound, wav(sound)))
        .collect()
    });
    let Some((_, data)) = wavs.iter().find(|(kind, _)| *kind == sound) else {
        return;
    };
    // SAFETY: SND_MEMORY reads the WAV from `data`, which is static and never freed.
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(data.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

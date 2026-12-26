//! Automatic lyric sync (experimental).
//!
//! Lyrics come with timestamps for one particular recording; a music video
//! often has an intro, so its lines run early or late. This listens to what
//! the PC is playing, runs speech recognition on about half a minute of it
//! (whisper.cpp, a local engine), finds which lyric lines were sung when, and
//! stores the time difference as that song's automatic offset.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::sys::command;

use crate::lyrics::{Line, Lines};
use crate::media::Track;
use crate::syncmap::{Part, SyncMap};

#[cfg(windows)]
const ENGINE_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";
const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/";
/// Length of each stretch of the song that is checked. The whole song is
/// checked stretch by stretch while it plays, because the shift can change
/// partway through (e.g. a video with an added interlude).
const WINDOW_SECS: f64 = 20.0;
/// Chunk length when writing lyrics by ear.
const WRITE_CHUNK_SECS: f64 = 24.0;
/// Engine options when writing lyrics: cap phrases at about a lyric line.
const WRITE_OPTIONS: &[&str] = &["-ml", "36", "-nf"];
/// Engine options when syncing: short pieces, so each can be matched to its
/// own lyric line even when the singing runs on without a pause.
/// `-nf` stops the engine from retrying a hard passage again and again, which
/// made one 20 s stretch take 39 s to recognise.
const SYNC_OPTIONS: &[&str] = &["-ml", "28", "-nf"];
const SAMPLE_RATE: u32 = 16_000;
/// A recognised phrase must be at least this similar to a lyric line to count.
const MIN_SIMILARITY: f64 = 0.6;
/// Matches whose time differences agree within this many seconds vote together.
const AGREE_WITHIN: f64 = 0.8;
/// Estimates smaller than this are treated as "already in sync": recognition
/// timing is not precise enough to improve on lyrics that are nearly right.
const IGNORE_BELOW: f64 = 0.6;
/// Correction for how early or late the recogniser stamps a phrase compared
/// with a lyric's own timestamp. With phrases split into short pieces (the
/// `-ml` option) the pieces of two in-sync songs landed within about 0.1 s of
/// their lines on average, so no correction is applied.
const RECOGNISER_LEAD: f64 = 0.0;

#[derive(Default, Clone)]
pub struct Input {
    /// Line existing lyrics up with the audio.
    pub enabled: bool,
    /// Write lyrics by ear when no source has any.
    pub generate: bool,
    pub model: String,
    pub track: Option<Track>,
    /// Lyrics that may need lining up (None when there are none, or when
    /// they are already timed to this exact video).
    pub lines: Option<Lines>,
    /// True once every lyric source has been tried without success.
    pub missing: bool,
}

pub struct Handle {
    pub input: Arc<Mutex<Input>>,
    pub status: Arc<Mutex<String>>,
}

pub fn spawn() -> Handle {
    let handle = Handle {
        input: Arc::default(),
        status: Arc::default(),
    };
    let (input, status) = (handle.input.clone(), handle.status.clone());
    std::thread::spawn(move || run(input, status));
    handle
}

fn run(input: Arc<Mutex<Input>>, status: Arc<Mutex<String>>) {
    let say = |text: String| {
        if let Ok(mut s) = status.lock() {
            *s = text;
        }
    };
    let mut sync = SyncMap::default();
    let mut capture: Option<Capture> = None;

    loop {
        std::thread::sleep(Duration::from_millis(250));
        let Input { enabled, generate, model, track, lines, missing } = match input.lock() {
            Ok(i) => i.clone(),
            Err(_) => return,
        };
        let Some(track) = track else {
            capture = None;
            say("Waiting for a song".into());
            continue;
        };
        let key = track.key();

        // Decide what this song needs: its lyrics lined up, or lyrics written.
        let writing = lines.is_none();
        if writing {
            if !generate {
                capture = None;
                say(if missing { "No lyrics found (writing by ear is off)" } else { "Looking for lyrics" }.into());
                continue;
            }
            if !missing {
                capture = None;
                say("Looking for lyrics".into());
                continue;
            }
        } else {
            if !enabled {
                capture = None;
                say("Off".into());
                continue;
            }
        }
        if !track.playing || track.duration <= 0.0 {
            capture = None;
            say("Waiting for playback".into());
            continue;
        }
        let files = match ensure_files(&model, &say) {
            Ok(files) => files,
            Err(error) => {
                say(format!("Setup failed: {error}"));
                std::thread::sleep(Duration::from_secs(20));
                continue;
            }
        };

        let position = track.live_position();
        let job = format!("{}{key}", if writing { "write:" } else { "sync:" });
        let Some(active) = capture.as_mut() else {
            if let Some(lines) = &lines {
                // Only listen where the lyrics say someone is singing.
                let sung_soon = lines
                    .iter()
                    .filter(|l| !l.text.trim().is_empty())
                    .filter(|l| l.time >= position - 5.0 && l.time <= position + WINDOW_SECS + 5.0)
                    .count();
                if sung_soon < 2 {
                    say("Waiting for a sung part".into());
                    continue;
                }
            }
            match Capture::start(job) {
                Ok(started) => capture = Some(started),
                Err(error) => {
                    say(format!("Cannot record playback: {error}"));
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
            continue;
        };

        let heard = active.seconds();
        if heard > 0.0 && active.start.is_none() {
            active.start = Some(position - heard);
        }
        // A seek, pause, track change or audio glitch breaks the link between
        // recorded time and song position, so start the window over.
        let drifted = active.start.is_some_and(|start| (start + heard - position).abs() > 1.0);
        if active.key != job || drifted || active.broken.load(Ordering::Relaxed) {
            capture = None;
            continue;
        }

        if let Some(lines) = &lines {
            let checked = sync.parts(&track).len();
            say(if checked == 0 {
                format!("Listening: {heard:.0} of {WINDOW_SECS:.0} s")
            } else {
                format!(
                    "Checked {checked} parts; shift here {:+.2} s (listening {heard:.0}/{WINDOW_SECS:.0} s)",
                    sync.offset_at(&track, position)
                )
            });
            if heard < WINDOW_SECS {
                continue;
            }
            // Take this stretch and keep recording the next one meanwhile.
            let samples = active.take();
            let start = active.start.unwrap_or(position - heard);
            let end = start + samples.len() as f64 / SAMPLE_RATE as f64;
            active.start = Some(end);
            let sung = lines
                .iter()
                .filter(|l| !l.text.trim().is_empty() && l.time >= start - 3.0 && l.time <= end + 3.0)
                .count();
            // If recognition fell behind, drop the backlog instead of chasing it.
            if end - start > WINDOW_SECS * 1.8 {
                continue;
            }
            // Nothing to learn from an instrumental stretch or one already checked.
            if sung < 2 || sync.coverage(&track, start, end) >= 0.8 || sync.has_manual(&track, start, end) {
                continue;
            }
            let found = transcribe_with(&files, &samples, language(lines), SYNC_OPTIONS)
                .ok()
                .and_then(|segments| estimate(&at_position(segments, start), lines).offset);
            if let Some(offset) = found {
                let offset = offset - RECOGNISER_LEAD;
                let offset = if offset.abs() < IGNORE_BELOW { 0.0 } else { offset };
                sync.add(&track, Part { from: start, to: end, offset, manual: false });
            }
        } else {
            // Writing lyrics: recognise the song chunk by chunk as it plays and
            // save each chunk. Recording keeps running between chunks.
            say(format!("Writing lyrics by ear: heard {heard:.0} of {WRITE_CHUNK_SECS:.0} s"));
            if heard < WRITE_CHUNK_SECS {
                continue;
            }
            let samples = active.take();
            let start = active.start.unwrap_or(position - heard);
            let end = start + samples.len() as f64 / SAMPLE_RATE as f64;
            active.start = Some(end);
            if crate::generated::coverage(&track, start, end) >= 0.8 {
                say("Lyrics for this part are already written".into());
                continue;
            }
            say("Writing lyrics by ear: recognising".into());
            let hint = language_of_text(&format!("{} {}", track.title, track.artist));
            if let Ok(segments) = transcribe_with(&files, &samples, hint, WRITE_OPTIONS) {
                let written: Vec<Line> = segments
                    .into_iter()
                    .filter(|(_, text)| is_lyric(text))
                    .map(|(at, text)| Line {
                        // The recogniser stamps phrases a little early.
                        time: start + at + RECOGNISER_LEAD,
                        text,
                        romaji: None,
                    })
                    .collect();
                crate::generated::add(&track, written, start, end);
            }
        }
    }
}

/// False for what the recogniser emits over instrumental parts: sound tags
/// like "[Music]" and the stock phrases it tends to invent in silence.
fn is_lyric(text: &str) -> bool {
    let text = text.trim();
    let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
    if letters < 2 || text.starts_with(['[', '(', '（', '【', '♪', '*']) {
        return false;
    }
    let lower = text.to_lowercase();
    const INVENTED: [&str; 8] = [
        "thanks for watching", "thank you for watching", "subtitles by", "amara.org",
        "ご視聴ありがとう", "チャンネル登録", "字幕", "โปรดติดตาม",
    ];
    !INVENTED.iter().any(|phrase| lower.contains(phrase))
}

fn at_position(segments: Vec<(f64, String)>, start: f64) -> Vec<(f64, String)> {
    segments.into_iter().map(|(t, text)| (start + t, text)).collect()
}

// ---------------------------------------------------------------- capture

/// Records what the default output device is playing ("loopback"), as 16 kHz
/// mono. A background thread records until this is dropped: WASAPI loopback
/// on Windows, the output's monitor through `parec` on Linux, and a loopback
/// device (BlackHole and the like) on macOS.
struct Capture {
    key: String,
    /// Song position at the first recorded sample, once audio has arrived.
    start: Option<f64>,
    samples: Arc<Mutex<Vec<f32>>>,
    broken: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Capture {
    fn start(key: String) -> Result<Self, String> {
        check_recording()?;
        let samples: Arc<Mutex<Vec<f32>>> = Arc::default();
        let broken = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (sink, failed, halt) = (samples.clone(), broken.clone(), stop.clone());
        std::thread::spawn(move || {
            if record(&sink, &halt).is_err() {
                failed.store(true, Ordering::Relaxed);
            }
        });
        Ok(Self {
            key,
            start: None,
            samples,
            broken,
            stop,
        })
    }

    fn seconds(&self) -> f64 {
        self.samples.lock().map(|s| s.len()).unwrap_or(0) as f64 / SAMPLE_RATE as f64
    }

    fn take(&self) -> Vec<f32> {
        self.samples.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(windows)]
fn check_recording() -> Result<(), String> {
    Ok(())
}

/// Loopback-records the default playback device into `sink` until `stop`.
#[cfg(windows)]
fn record(sink: &Mutex<Vec<f32>>, stop: &AtomicBool) -> windows::core::Result<()> {
    unsafe { record_windows(sink, stop) }
}

#[cfg(windows)]
unsafe fn record_windows(sink: &Mutex<Vec<f32>>, stop: &AtomicBool) -> windows::core::Result<()> {
    use windows::Win32::Media::Audio::{
        eMultimedia, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
    };
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let format = client.GetMixFormat()?;
    let channels = ((*format).nChannels as usize).max(1);
    let rate = (*format).nSamplesPerSec.max(1);
    let bits = (*format).wBitsPerSample;
    // 200 ms buffer (the unit is 100 ns); loopback mode needs no event handle.
    let ready = client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        2_000_000,
        0,
        format,
        None,
    );
    CoTaskMemFree(Some(format as *const core::ffi::c_void));
    ready?;
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;

    // Averages each run of input frames that falls into one 16 kHz sample.
    let (mut sum, mut count, mut phase) = (0.0f32, 0u32, 0u32);
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
        while capture.GetNextPacketSize()? > 0 {
            let mut data = std::ptr::null_mut::<u8>();
            let (mut frames, mut flags) = (0u32, 0u32);
            capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
            if let Ok(mut out) = sink.lock() {
                for frame in 0..frames as usize {
                    let mut mono = 0.0f32;
                    if !silent {
                        for channel in 0..channels {
                            let index = frame * channels + channel;
                            mono += match bits {
                                32 => (data as *const f32).add(index).read_unaligned(),
                                16 => (data as *const i16).add(index).read_unaligned() as f32 / 32768.0,
                                _ => 0.0,
                            };
                        }
                        mono /= channels as f32;
                    }
                    sum += mono;
                    count += 1;
                    phase += SAMPLE_RATE;
                    if phase >= rate {
                        phase -= rate;
                        out.push(sum / count as f32);
                        sum = 0.0;
                        count = 0;
                    }
                }
            }
            capture.ReleaseBuffer(frames)?;
        }
    }
    let _ = client.Stop();
    Ok(())
}

/// Linux: needs `parec` (PulseAudio's recorder, also used by PipeWire).
#[cfg(all(unix, not(target_os = "macos")))]
fn check_recording() -> Result<(), String> {
    match command("parec").arg("--version").output() {
        Ok(_) => Ok(()),
        Err(_) => Err("install \"pulseaudio-utils\" (it provides parec), which records what is playing".into()),
    }
}

/// Linux: records the default output's monitor as 16 kHz mono with `parec`.
#[cfg(all(unix, not(target_os = "macos")))]
fn record(sink: &Mutex<Vec<f32>>, stop: &AtomicBool) -> Result<(), String> {
    let mut child = command("parec")
        .args(["--device=@DEFAULT_MONITOR@", "--format=s16le", "--rate=16000", "--channels=1", "--latency-msec=100"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().ok_or("no audio stream")?;
    let mut buffer = [0u8; 3200];
    let mut carry: Option<u8> = None;
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let n = match out.read(&mut buffer) {
            Ok(0) => break Err("the recorder stopped".to_string()),
            Ok(n) => n,
            Err(e) => break Err(e.to_string()),
        };
        let mut bytes: Vec<u8> = carry.take().into_iter().collect();
        bytes.extend_from_slice(&buffer[..n]);
        if bytes.len() % 2 == 1 {
            carry = bytes.pop();
        }
        if let Ok(mut samples) = sink.lock() {
            samples.extend(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0));
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

/// macOS cannot record what is playing directly; it needs a loopback audio
/// device such as BlackHole, set up as part of the output.
#[cfg(target_os = "macos")]
fn loopback_device() -> Option<cpal::Device> {
    use cpal::traits::{DeviceTrait, HostTrait};
    cpal::default_host().input_devices().ok()?.find(|device| {
        let name = device.name().unwrap_or_default().to_lowercase();
        ["blackhole", "loopback", "soundflower", "background music"].iter().any(|n| name.contains(n))
    })
}

#[cfg(target_os = "macos")]
fn check_recording() -> Result<(), String> {
    loopback_device().map(|_| ()).ok_or_else(|| {
        "macOS needs a loopback audio device: install BlackHole (brew install blackhole-2ch) and \
         add it to a Multi-Output Device with your speakers"
            .to_string()
    })
}

/// macOS: records the loopback device as 16 kHz mono.
#[cfg(target_os = "macos")]
fn record(sink: &Arc<Mutex<Vec<f32>>>, stop: &AtomicBool) -> Result<(), String> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let device = loopback_device().ok_or("no loopback device")?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let channels = config.channels().max(1) as usize;
    let rate = config.sample_rate().0.max(1);
    let downmix = Arc::new(Mutex::new((0.0f32, 0u32, 0u32)));
    let push = {
        let downmix = downmix.clone();
        move |frames: &mut dyn Iterator<Item = f32>, sink: &Mutex<Vec<f32>>| {
            let (Ok(mut state), Ok(mut out)) = (downmix.lock(), sink.lock()) else { return };
            let (sum, count, phase) = &mut *state;
            let mut frame = Vec::with_capacity(channels);
            for value in frames {
                frame.push(value);
                if frame.len() < channels {
                    continue;
                }
                *sum += frame.iter().sum::<f32>() / channels as f32;
                frame.clear();
                *count += 1;
                *phase += SAMPLE_RATE;
                if *phase >= rate {
                    *phase -= rate;
                    out.push(*sum / *count as f32);
                    *sum = 0.0;
                    *count = 0;
                }
            }
        }
    };
    let error = |e: cpal::StreamError| eprintln!("audio capture: {e}");
    let out = sink.clone();
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _: &_| push(&mut data.iter().copied(), &out),
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _: &_| push(&mut data.iter().map(|v| *v as f32 / 32768.0), &out),
            error,
            None,
        ),
        other => return Err(format!("unsupported audio format {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stream);
    Ok(())
}

// ----------------------------------------------------------------- engine

struct Files {
    engine: PathBuf,
    model: PathBuf,
}

fn folder() -> PathBuf {
    crate::config::config_path().with_file_name("whisper")
}

/// Makes sure the engine and the chosen model are on disk, downloading them
/// the first time. `say` receives progress text.
fn ensure_files(model: &str, say: &dyn Fn(String)) -> Result<Files, String> {
    let dir = folder();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    #[cfg(not(windows))]
    let engine = installed_engine().ok_or_else(|| {
        if cfg!(target_os = "macos") {
            "install the speech engine first: brew install whisper-cpp".to_string()
        } else {
            "install the speech engine first: whisper.cpp's whisper-cli (your package manager's whisper-cpp, \
             or build it from github.com/ggml-org/whisper.cpp)"
                .to_string()
        }
    })?;
    #[cfg(windows)]
    let engine = match find_engine(&dir) {
        Some(found) => found,
        None => {
            let zip = dir.join("whisper-bin-x64.zip");
            download(ENGINE_URL, &zip, say, "speech engine")?;
            let unpacked = command("tar")
                .arg("-xf")
                .arg(&zip)
                .arg("-C")
                .arg(&dir)
                .status()
                .map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&zip);
            if !unpacked.success() {
                return Err("could not unpack the speech engine".into());
            }
            find_engine(&dir).ok_or("the speech engine archive has no whisper-cli.exe")?
        }
    };

    let name = match model.trim().to_lowercase().as_str() {
        "base" => "ggml-base-q5_1.bin",
        "turbo" => "ggml-large-v3-turbo-q5_0.bin",
        _ => "ggml-small-q5_1.bin",
    };
    let model = dir.join(name);
    if !model.exists() {
        download(&format!("{MODEL_URL}{name}"), &model, say, "speech model")?;
    }
    Ok(Files { engine, model })
}

/// macOS and Linux: whisper.cpp's command-line program, wherever the
/// package manager put it.
#[cfg(not(windows))]
fn installed_engine() -> Option<PathBuf> {
    let names = ["whisper-cli", "whisper-cpp", "whisper.cpp"];
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/bin"));
    }
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

#[cfg(windows)]
fn find_engine(dir: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_engine(&path) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("whisper-cli.exe")) {
            return Some(path);
        }
    }
    None
}

fn download(url: &str, dest: &Path, say: &dyn Fn(String), what: &str) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let response = agent.get(url).call().map_err(|e| e.to_string())?;
    let total: Option<u64> = response.header("Content-Length").and_then(|v| v.parse().ok());
    let mut reader = response.into_reader();
    let part = dest.with_extension("part");
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut buffer = vec![0u8; 256 * 1024];
    let (mut done, mut reported) = (0u64, u64::MAX);
    loop {
        let read = reader.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| e.to_string())?;
        done += read as u64;
        let megabytes = done / (1024 * 1024);
        if megabytes != reported {
            reported = megabytes;
            say(match total {
                Some(total) if total > 0 => {
                    format!("Downloading {what}: {megabytes} of {} MB", total / (1024 * 1024))
                }
                _ => format!("Downloading {what}: {megabytes} MB"),
            });
        }
    }
    drop(file);
    if total.is_some_and(|total| total != done) {
        let _ = std::fs::remove_file(&part);
        return Err(format!("download of the {what} was cut short"));
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

/// Runs speech recognition; returns (seconds from the start of `samples`, text).
/// Runs speech recognition; returns (seconds from the start of `samples`,
/// text). `extra` holds engine options, e.g. `-ml 36` to break long phrases
/// into lyric-sized pieces.
fn transcribe_with(
    files: &Files,
    samples: &[f32],
    language: &str,
    extra: &[&str],
) -> Result<Vec<(f64, String)>, String> {
    let base = std::env::temp_dir().join(format!("puirkle-autosync-{}", std::process::id()));
    let wav = base.with_extension("wav");
    let json = base.with_extension("json");
    // Bring quiet playback up to full level first: at low volume the
    // recogniser hears little and returns almost nothing.
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let gain = if peak > 0.001 { (0.9 / peak).min(30.0) } else { 1.0 };
    let loud: Vec<f32> = samples.iter().map(|s| s * gain).collect();
    write_wav(&wav, &loud).map_err(|e| e.to_string())?;

    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 8) / 2 + 2);
    let output = command(&files.engine)
        .arg("-m").arg(&files.model)
        .arg("-f").arg(&wav)
        .arg("-l").arg(language)
        .arg("-t").arg(threads.to_string())
        .arg("-oj")
        .arg("-of").arg(&base)
        .arg("-np")
        .args(extra)
        .output();
    let _ = std::fs::remove_file(&wav);
    let output = output.map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&json);
    let _ = std::fs::remove_file(&json);
    if !output.status.success() {
        return Err(format!("the speech engine exited with {}", output.status));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&text.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(parsed
        .get("transcription")
        .and_then(|t| t.as_array())
        .into_iter()
        .flatten()
        .filter_map(|segment| {
            let from = segment.pointer("/offsets/from")?.as_f64()? / 1000.0;
            Some((from, segment.get("text")?.as_str()?.trim().to_string()))
        })
        .collect())
}

fn write_wav(path: &Path, samples: &[f32]) -> std::io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + samples.len() * 2);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/// Language hint for the recogniser, taken from the script the lyrics use.
fn language(lines: &[Line]) -> &'static str {
    let all: String = lines.iter().map(|l| l.text.as_str()).collect();
    language_of_text(&all)
}

fn language_of_text(text: &str) -> &'static str {
    let has = |low: char, high: char| text.chars().any(|c| (low..=high).contains(&c));
    if has('\u{3040}', '\u{30ff}') {
        "ja"
    } else if has('\u{0e00}', '\u{0e7f}') {
        "th"
    } else if has('\u{ac00}', '\u{d7af}') {
        "ko"
    } else if has('\u{4e00}', '\u{9fff}') {
        "zh"
    } else {
        "auto"
    }
}

// --------------------------------------------------------------- matching

#[derive(Debug)]
pub struct Match {
    pub heard_at: f64,
    pub heard: String,
    pub line_at: f64,
    pub line: String,
    pub similarity: f64,
    /// Long, a close match, and clearly better than any other line: reliable
    /// enough to be trusted on its own.
    pub sure: bool,
}

pub struct Estimate {
    pub matches: Vec<Match>,
    /// Seconds to add to the playback position so the lyrics line up.
    pub offset: Option<f64>,
}

/// Matches recognised phrases (song position, text) to lyric lines and finds
/// the time difference most of them agree on.
pub fn estimate(segments: &[(f64, String)], lines: &[Line]) -> Estimate {
    let prepared: Vec<(f64, &str, Vec<char>)> = lines
        .iter()
        .map(|l| (l.time, l.text.as_str(), normalize(&l.text)))
        .filter(|(_, _, chars)| chars.len() >= 4)
        .collect();

    let mut matches = Vec::new();
    for (heard_at, heard) in segments {
        let heard_chars = normalize(heard);
        if heard_chars.len() < 5 {
            continue;
        }
        let mut best: Option<Match> = None;
        let mut scores: Vec<(usize, f64)> = Vec::new();
        for (index, (line_at, line, chars)) in prepared.iter().enumerate() {
            if (line_at - heard_at).abs() > 20.0 {
                continue;
            }
            // A recognised phrase may span one lyric line, or two or three.
            let mut similarity = dice(&heard_chars, chars);
            let mut joined = chars.clone();
            for (_, _, next) in prepared.iter().skip(index + 1).take(2) {
                joined.extend(next.iter().copied());
                similarity = similarity.max(dice(&heard_chars, &joined));
            }
            // ... or only the first part of a long line.
            if chars.len() > heard_chars.len() + 3 {
                similarity = similarity.max(dice(&heard_chars, &chars[..heard_chars.len() + 2]));
            }
            scores.push((index, similarity));
            let closer = |b: &Match| (line_at - heard_at).abs() < (b.line_at - heard_at).abs();
            let better = best.as_ref().is_none_or(|b| {
                similarity > b.similarity + 0.02 || ((similarity - b.similarity).abs() <= 0.02 && closer(b))
            });
            if similarity >= MIN_SIMILARITY && better {
                best = Some(Match {
                    heard_at: *heard_at,
                    heard: heard.clone(),
                    line_at: *line_at,
                    line: line.to_string(),
                    similarity,
                    sure: false,
                });
            }
        }
        if let Some(found) = &mut best {
            // How well does the best line elsewhere in the song do? A repeated
            // or similar line some seconds away makes a lone match ambiguous.
            // (Lines right next to the match are skipped: they score well only
            // because they are compared joined with the matched line.)
            let rival = scores
                .iter()
                .filter(|(index, _)| (prepared[*index].0 - found.line_at).abs() > 8.0)
                .map(|(_, similarity)| *similarity)
                .fold(0.0, f64::max);
            found.sure = found.similarity >= 0.78
                && heard_chars.len() >= 10
                && found.similarity - rival >= 0.15;
        }
        matches.extend(best);
    }

    // Vote: the largest group of matches whose differences agree wins.
    let delta = |m: &Match| m.line_at - m.heard_at;
    let mut winner: Option<(f64, f64, usize)> = None; // (score, mean delta, members)
    for centre in &matches {
        let group: Vec<&Match> = matches
            .iter()
            .filter(|m| (delta(m) - delta(centre)).abs() <= AGREE_WITHIN)
            .collect();
        let score: f64 = group.iter().map(|m| m.similarity).sum();
        if winner.is_none_or(|(best, _, _)| score > best) {
            let mean = group.iter().map(|m| delta(m)).sum::<f64>() / group.len() as f64;
            winner = Some((score, mean, group.len()));
        }
    }
    // Two or more agreeing matches settle it; failing that, one match that is
    // unmistakable on its own.
    let agreed = winner.filter(|(_, _, members)| *members >= 2).map(|(_, mean, _)| mean);
    let lone = matches
        .iter()
        .filter(|m| m.sure)
        .max_by(|a, b| a.similarity.total_cmp(&b.similarity))
        .map(delta);
    let offset = agreed.or(lone).map(|d| d.clamp(-30.0, 30.0));
    Estimate { matches, offset }
}

/// Letters only, lower case. Text with kana or kanji is compared by its
/// romaji reading, so it matches whether the lyrics are written in Japanese
/// script or in romaji, and kanji-versus-kana spelling doesn't matter.
fn normalize(text: &str) -> Vec<char> {
    let japanese_script = text
        .chars()
        .any(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c));
    let reading;
    let text = if japanese_script {
        reading = kakasi::convert(text).romaji;
        reading.as_str()
    } else {
        text
    };
    text.to_lowercase()
        .chars()
        .filter_map(|c| match thai_sound(c) {
            Some(sound) => sound,
            None => c.is_alphanumeric().then_some(c),
        })
        .collect()
}

/// For a Thai character: `Some(Some(x))` gives the sound class of a consonant,
/// `Some(None)` drops a vowel sign or tone mark, `None` means "not Thai".
///
/// Speech recognition of sung Thai often gets the words right by sound but
/// spells them differently from the lyric sheet (another letter with the same
/// sound, a missing tone mark, a different vowel sign). Comparing consonant
/// sounds only makes those count as the same text.
fn thai_sound(c: char) -> Option<Option<char>> {
    if !('\u{0e00}'..='\u{0e7f}').contains(&c) {
        return None;
    }
    Some(match c {
        'ก' => Some('k'),
        'ข' | 'ฃ' | 'ค' | 'ฅ' | 'ฆ' => Some('x'),
        'ง' => Some('g'),
        'จ' => Some('j'),
        'ฉ' | 'ช' | 'ฌ' => Some('c'),
        'ซ' | 'ศ' | 'ษ' | 'ส' => Some('s'),
        'ญ' | 'ย' => Some('y'),
        'ฎ' | 'ด' => Some('d'),
        'ฏ' | 'ต' => Some('t'),
        'ฐ' | 'ฑ' | 'ฒ' | 'ถ' | 'ท' | 'ธ' => Some('q'),
        'ณ' | 'น' => Some('n'),
        'บ' => Some('b'),
        'ป' => Some('p'),
        'ผ' | 'พ' | 'ภ' => Some('v'),
        'ฝ' | 'ฟ' => Some('f'),
        'ม' => Some('m'),
        // r and l are merged: they are commonly sung and heard alike.
        'ร' | 'ล' | 'ฬ' => Some('l'),
        'ว' => Some('w'),
        'ห' | 'ฮ' => Some('h'),
        '๐'..='๙' => Some(c),
        // อ (a silent carrier), vowel signs and tone marks.
        _ => None,
    })
}

/// Dice similarity over character pairs: 1.0 = same text, 0.0 = nothing shared.
fn dice(a: &[char], b: &[char]) -> f64 {
    if a.len() < 2 || b.len() < 2 {
        return 0.0;
    }
    let mut pairs: HashMap<(char, char), i32> = HashMap::new();
    for w in a.windows(2) {
        *pairs.entry((w[0], w[1])).or_default() += 1;
    }
    let mut shared = 0;
    for w in b.windows(2) {
        if let Some(count) = pairs.get_mut(&(w[0], w[1])) {
            if *count > 0 {
                *count -= 1;
                shared += 1;
            }
        }
    }
    2.0 * shared as f64 / (a.len() - 1 + b.len() - 1) as f64
}

// ------------------------------------------------------------------- test

/// `--write-test`: writes one chunk of lyrics by ear for whatever is playing,
/// saves it the way the app does, and prints what the app would then show.
pub fn write_test() {
    let say = |text: String| println!("  {text}");
    let mut reader = crate::media::MediaReader::new();
    let Some(track) = reader.poll() else {
        println!("No media session found.");
        return;
    };
    let files = match ensure_files("small", &say) {
        Ok(files) => files,
        Err(error) => {
            println!("Setup failed: {error}");
            return;
        }
    };
    let capture = match Capture::start(track.key()) {
        Ok(capture) => capture,
        Err(error) => {
            println!("Cannot record playback: {error}");
            return;
        }
    };
    let mut start = None;
    while capture.seconds() < WRITE_CHUNK_SECS {
        std::thread::sleep(Duration::from_millis(200));
        if start.is_none() && capture.seconds() > 0.0 {
            start = reader.poll().map(|t| t.live_position() - capture.seconds());
        }
    }
    let samples = capture.take();
    drop(capture);
    let start = start.unwrap_or(0.0);
    let end = start + samples.len() as f64 / SAMPLE_RATE as f64;
    let hint = language_of_text(&format!("{} {}", track.title, track.artist));
    println!("Song: {} / {}  chunk {start:.1}-{end:.1}s  language hint {hint}", track.title, track.artist);
    match transcribe_with(&files, &samples, hint, WRITE_OPTIONS) {
        Ok(segments) => {
            let written: Vec<Line> = segments
                .into_iter()
                .inspect(|(at, text)| println!("  heard {:7.2}s  keep={}  {text}", start + at, is_lyric(text)))
                .filter(|(_, text)| is_lyric(text))
                .map(|(at, text)| Line { time: start + at + RECOGNISER_LEAD, text, romaji: None })
                .collect();
            crate::generated::add(&track, written, start, end);
        }
        Err(error) => println!("Recognition failed: {error}"),
    }
    println!("Coverage of that chunk now: {:.2}", crate::generated::coverage(&track, start, end));
    println!("Saved lyrics as the app reads them:");
    for line in crate::generated::Store::default().get(&track).iter().flat_map(|l| l.iter()) {
        println!("  {:7.2}s  {}  {}", line.time, line.text, line.romaji.as_deref().unwrap_or(""));
    }
}

/// `--autosync-test`: runs one pass on whatever is playing and prints every step.
pub fn test() {
    let say = |text: String| println!("  {text}");
    let mut reader = crate::media::MediaReader::new();
    let Some(track) = reader.poll() else {
        println!("No media session found.");
        return;
    };
    println!("Song: {} / {} at {:.1}s (playing: {})", track.title, track.artist, track.live_position(), track.playing);
    let lines = match crate::lyrics::search(&track.title, &track.artist, track.duration) {
        Ok(Some(found)) => {
            println!("Lyrics source: {}", found.source);
            found.lines
        }
        other => {
            println!("No lyrics: {:?}", other.map(|_| ()));
            return;
        }
    };
    println!("Lyrics: {} lines, language hint {}", lines.len(), language(&lines));
    let files = match ensure_files("small", &say) {
        Ok(files) => files,
        Err(error) => {
            println!("Setup failed: {error}");
            return;
        }
    };
    println!("Engine: {}\nModel: {}", files.engine.display(), files.model.display());

    let capture = match Capture::start(track.key()) {
        Ok(capture) => capture,
        Err(error) => {
            println!("Cannot record playback: {error}");
            return;
        }
    };
    let mut start = None;
    while capture.seconds() < WINDOW_SECS {
        std::thread::sleep(Duration::from_millis(200));
        if start.is_none() && capture.seconds() > 0.0 {
            start = reader.poll().map(|t| t.live_position() - capture.seconds());
        }
    }
    let samples = capture.take();
    drop(capture);
    let start = start.unwrap_or(0.0);
    let loudest = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    println!("Recorded {:.1}s starting at song position {start:.1}s (peak level {loudest:.3})", samples.len() as f64 / SAMPLE_RATE as f64);

    let began = std::time::Instant::now();
    let segments = match transcribe_with(&files, &samples, language(&lines), SYNC_OPTIONS) {
        Ok(segments) => segments,
        Err(error) => {
            println!("Recognition failed: {error}");
            return;
        }
    };
    println!("Recognised {} phrases in {:.1}s:", segments.len(), began.elapsed().as_secs_f64());
    let segments = at_position(segments, start);
    for (at, text) in &segments {
        println!("  {at:7.2}s  {text}");
    }
    println!("Lyric lines around that time:");
    let (first, last) = (start - 8.0, start + WINDOW_SECS + 8.0);
    for line in lines.iter().filter(|l| l.time >= first && l.time <= last) {
        println!("  {:7.2}s  {}", line.time, line.text);
    }
    let result = estimate(&segments, &lines);
    println!("Matches:");
    for m in &result.matches {
        println!(
            "  heard {:7.2}s  line {:7.2}s  diff {:+.2}s  sim {:.2}  sure {}  | {} | {}",
            m.heard_at, m.line_at, m.line_at - m.heard_at, m.similarity, m.sure, m.heard, m.line
        );
    }
    println!("Estimated offset: {:?}", result.offset);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn similarity(a: &str, b: &str) -> f64 {
        dice(&normalize(a), &normalize(b))
    }

    #[test]
    fn thai_spelling_variants_match_by_sound() {
        // Same words by sound, written with different letters and marks.
        assert!(similarity("ฉันรักเธอมากมาย", "ชั้นรักเทอมากมาย") > 0.9);
        assert!(similarity("เราจะไม่ลืมกัน", "เลาจะไม่ลืมกัน") > 0.9);
    }

    #[test]
    fn different_thai_sentences_do_not_match() {
        assert!(similarity("ฉันรักเธอมากมาย", "วันนี้ฝนตกหนักจริง") < 0.4);
    }

    #[test]
    fn other_languages_are_unchanged() {
        assert!(similarity("Hello, world!", "hello world") > 0.99);
    }
}

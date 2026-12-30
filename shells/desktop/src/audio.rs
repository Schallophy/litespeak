//! The microphone and the speaker.
//!
//! The client library owns the codec, the jitter buffer and the mix; this
//! module owns the two devices and nothing else. Everything crossing the
//! boundary is 48 kHz mono PCM16, because that is the only rate the library
//! speaks. A device that runs at another rate is resampled here rather than in
//! the session, so the library stays free of device quirks.
//!
//! Muting is local and instant: the microphone keeps running and its samples
//! are dropped, and the speaker keeps draining the queue while playing silence.
//! Neither waits for the server to confirm, and neither leaves stale audio
//! behind for the moment it is switched back on.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use litespeak_client::Voice;

/// A local microphone recording and repeatable, processed playback.
#[derive(Default)]
pub(crate) struct MicrophoneTest {
    capture: Option<TestCapture>,
    recording: Option<Arc<[i16]>>,
    playback: Option<TestPlayback>,
    monitor: InputMonitor,
}

#[derive(Default)]
enum InputMonitor {
    #[default]
    Off,
    Running(TestCapture),
    Failed(String),
}

const MIC_TEST_SECONDS: usize = 10;
const MIC_TEST_SAMPLES: usize = RATE as usize * MIC_TEST_SECONDS;

impl MicrophoneTest {
    pub(crate) fn is_active(&self) -> bool {
        self.is_recording() || self.is_playing()
    }

    pub(crate) fn is_recording(&self) -> bool {
        self.capture.is_some()
    }

    pub(crate) fn is_playing(&self) -> bool {
        self.playback.is_some()
    }

    pub(crate) fn has_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub(crate) fn input_level_db(&self) -> Option<f32> {
        self.capture
            .as_ref()
            .or(match &self.monitor {
                InputMonitor::Running(capture) => Some(capture),
                _ => None,
            })
            .map(|capture| f32::from_bits(capture.shared.level_db.load(Ordering::Relaxed)))
    }

    pub(crate) fn poll_monitor(&mut self, enabled: bool, device_id: Option<&str>) -> bool {
        if !enabled || self.is_active() {
            let changed = !matches!(self.monitor, InputMonitor::Off);
            self.stop_monitor();
            return changed;
        }
        match &self.monitor {
            InputMonitor::Off => {
                self.monitor = match TestCapture::start(device_id, false) {
                    Ok(capture) => InputMonitor::Running(capture),
                    Err(error) => InputMonitor::Failed(error),
                };
                true
            }
            InputMonitor::Running(capture) => {
                if capture.shared.failed.load(Ordering::Relaxed) {
                    self.monitor = InputMonitor::Failed("Microphone input stopped".into());
                }
                true
            }
            InputMonitor::Failed(_) => false,
        }
    }

    pub(crate) fn monitor_error(&self) -> Option<&str> {
        match &self.monitor {
            InputMonitor::Failed(error) => Some(error),
            _ => None,
        }
    }

    pub(crate) fn stop_monitor(&mut self) {
        self.monitor = InputMonitor::Off;
    }

    pub(crate) fn start_recording(&mut self, device_id: Option<&str>) -> Result<(), String> {
        if self.is_active() {
            return Ok(());
        }
        self.stop_monitor();
        self.capture = Some(TestCapture::start(device_id, true)?);
        self.recording = None;
        Ok(())
    }

    pub(crate) fn stop_recording(&mut self) {
        if let Some(capture) = self.capture.take() {
            let recording = capture.finish();
            if !recording.is_empty() {
                self.recording = Some(recording.into());
            }
        }
    }

    pub(crate) fn start_playback(
        &mut self,
        device: Option<String>,
        gate: Option<i32>,
        noise_suppression: bool,
    ) -> Result<(), String> {
        if self.is_active() {
            return Ok(());
        }
        let Some(recording) = self.recording.clone() else {
            return Ok(());
        };
        self.stop_monitor();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let (done, result) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("microphone-preview".into())
            .spawn(move || {
                let pcm = process_test_recording(&recording, gate, noise_suppression);
                let samples: Vec<f32> = pcm
                    .iter()
                    .map(|&sample| f32::from(sample) / 32768.)
                    .collect();
                let result = play_local_audio(
                    &samples,
                    RATE,
                    device.as_deref(),
                    std::time::Duration::from_secs(MIC_TEST_SECONDS as u64 + 5),
                    Some(&worker_cancelled),
                );
                let _ = done.send(result);
            })
            .map_err(|error| error.to_string())?;
        self.playback = Some(TestPlayback { cancelled, result });
        Ok(())
    }

    pub(crate) fn stop_playback(&mut self) {
        if let Some(playback) = self.playback.as_ref() {
            playback.cancelled.store(true, Ordering::Relaxed);
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stop_monitor();
        self.stop_recording();
        self.stop_playback();
    }

    pub(crate) fn clear(&mut self) {
        self.stop();
        self.recording = None;
    }

    pub(crate) fn poll(&mut self) -> Option<MicTestEnd> {
        if let Some(capture) = self.capture.as_ref() {
            if capture.shared.failed.load(Ordering::Relaxed) {
                self.stop_recording();
                return Some(MicTestEnd::CaptureFailed);
            }
            if capture.shared.full.load(Ordering::Relaxed) {
                self.stop_recording();
                return Some(MicTestEnd::Finished);
            }
        }
        if let Some(playback) = self.playback.as_ref() {
            let result = match playback.result.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => return None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err("Playback worker stopped".into())
                }
            };
            self.playback = None;
            return Some(match result {
                Ok(()) => MicTestEnd::Finished,
                Err(error) => MicTestEnd::PlaybackFailed(error),
            });
        }
        None
    }
}

pub(crate) enum MicTestEnd {
    Finished,
    CaptureFailed,
    PlaybackFailed(String),
}

struct TestPlayback {
    cancelled: Arc<AtomicBool>,
    result: std::sync::mpsc::Receiver<Result<(), String>>,
}

impl Drop for TestPlayback {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct TestCapture {
    stream: Stream,
    shared: Arc<TestCaptureBuffer>,
}

struct TestCaptureBuffer {
    level_db: AtomicU32,
    failed: AtomicBool,
    full: AtomicBool,
    samples: Option<Mutex<Vec<i16>>>,
}

impl TestCapture {
    fn start(device_id: Option<&str>, record: bool) -> Result<Self, String> {
        let host = cpal::default_host();
        let device = selected_device(&host, device_id)
            .or_else(|| host.default_input_device())
            .ok_or_else(|| "No input device is available".to_string())?;
        let supported = device
            .default_input_config()
            .map_err(|error| error.to_string())?;
        let config = supported.config();
        let shared = Arc::new(TestCaptureBuffer {
            level_db: AtomicU32::new(InputMeter::FLOOR.to_bits()),
            failed: AtomicBool::new(false),
            full: AtomicBool::new(false),
            samples: record.then(|| Mutex::new(Vec::with_capacity(MIC_TEST_SAMPLES))),
        });
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_test_capture::<f32>(&device, config, shared.clone()),
            SampleFormat::I16 => build_test_capture::<i16>(&device, config, shared.clone()),
            SampleFormat::U16 => build_test_capture::<u16>(&device, config, shared.clone()),
            other => Err(format!("unsupported microphone format {other}")),
        }?;
        stream.play().map_err(|error| error.to_string())?;
        Ok(Self { stream, shared })
    }

    fn finish(self) -> Vec<i16> {
        drop(self.stream);
        std::mem::take(
            &mut *self
                .shared
                .samples
                .as_ref()
                .expect("recording buffer")
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
        )
    }
}

fn build_test_capture<T: SizedSample + Send + 'static>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: Arc<TestCaptureBuffer>,
) -> Result<Stream, String>
where
    f32: FromSample<T>,
{
    let mut capture = Capture::new(usize::from(config.channels), config.sample_rate);
    let mut meter = InputMeter::default();
    let failed = shared.clone();
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if shared.full.load(Ordering::Relaxed) {
                    return;
                }
                let pcm = capture.frame(data, false);
                meter.update(pcm);
                shared.level_db.store(meter.db.to_bits(), Ordering::Relaxed);
                if let Some(samples) = &shared.samples
                    && let Ok(mut samples) = samples.try_lock()
                {
                    let remaining = MIC_TEST_SAMPLES - samples.len();
                    samples.extend_from_slice(&pcm[..remaining.min(pcm.len())]);
                    if samples.len() == MIC_TEST_SAMPLES {
                        shared.full.store(true, Ordering::Relaxed);
                    }
                }
            },
            move |error| {
                failed.failed.store(true, Ordering::Relaxed);
                log::warn!("Microphone test: {error}");
            },
            None,
        )
        .map_err(|error| error.to_string())
}

fn process_test_recording(
    recording: &[i16],
    gate: Option<i32>,
    noise_suppression: bool,
) -> Vec<i16> {
    let frame = nnnoiseless::DenoiseState::FRAME_SIZE;
    let mut processed = if noise_suppression {
        let padded = recording.len().next_multiple_of(frame) + frame;
        let mut samples: Vec<f32> = recording
            .iter()
            .map(|&sample| f32::from(sample) / 32768.)
            .collect();
        samples.resize(padded, 0.);
        let mut output = Vec::with_capacity(padded);
        NoiseFilter::new().process(&samples, &mut output);
        output
    } else {
        recording.to_vec()
    };
    if let Some(threshold) = gate {
        Voice::preview_volume_gate(&mut processed, threshold);
    }
    if noise_suppression {
        // Keep the live gate's frame boundaries, then trim RNNoise's latency.
        processed.drain(..frame);
        processed.truncate(recording.len());
    }
    processed
}

/// The rate the client library speaks, in both directions.
const RATE: u32 = 48_000;

/// The device buffer to ask for, in frames.
///
/// 256 frames is 5.3 ms at 48 kHz. The device's buffer is part of every round
/// trip — what it holds has been captured but not handed over, or handed over
/// and not yet played — and the platform default can be several times this.
const CAPTURE_FRAMES: u32 = 256;
const PLAYBACK_FRAMES: u32 = 256;

/// Both devices, held for as long as the connection lives.
///
/// The streams are not `Send`, so this type stays on the thread that opened
/// them — the window's. The callbacks themselves run on the device's own
/// threads and hold their own [`Voice`] handles.
pub(crate) struct Audio {
    /// Held so the streams stay open; dropping one stops its device.
    input: Option<Stream>,
    _output: Option<Stream>,
    voice: Voice,
    capture_control: Arc<Mutex<CaptureControl>>,
    muted_speech: Arc<MutedSpeech>,
    speaker_open: Arc<AtomicBool>,
    failed: Arc<AtomicU8>,
}

struct CaptureControl {
    open: bool,
    monitoring: bool,
    noise_suppression: bool,
    generation: u64,
    level_db: f32,
}

impl Default for CaptureControl {
    fn default() -> Self {
        Self {
            open: false,
            monitoring: false,
            noise_suppression: false,
            generation: 0,
            level_db: InputMeter::FLOOR,
        }
    }
}

/// RMS in 20 ms windows, like the volume gate. A slower fall keeps syllables
/// visible between settings refreshes.
struct InputMeter {
    energy: f64,
    frames: usize,
    db: f32,
}

impl Default for InputMeter {
    fn default() -> Self {
        Self {
            energy: 0.,
            frames: 0,
            db: Self::FLOOR,
        }
    }
}

impl InputMeter {
    const FLOOR: f32 = Voice::MIN_VOLUME_GATE_DB as f32;
    const WINDOW: usize = RATE as usize / 50;

    fn update(&mut self, mut pcm: &[i16]) {
        while !pcm.is_empty() {
            let count = (Self::WINDOW - self.frames).min(pcm.len());
            let (window, rest) = pcm.split_at(count);
            self.energy += window
                .iter()
                .map(|&sample| f64::from(sample).powi(2))
                .sum::<f64>();
            self.frames += count;
            if self.frames == Self::WINDOW {
                let rms = (self.energy / Self::WINDOW as f64).sqrt() / 32768.;
                let db = (20. * rms.log10()) as f32;
                self.db = db.max(self.db - 2.).max(Self::FLOOR);
                self.energy = 0.;
                self.frames = 0;
            }
            pcm = rest;
        }
    }
}

#[derive(Default)]
struct MutedSpeech {
    enabled: AtomicBool,
    pending: AtomicBool,
}

/// A device that could not be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioFailure {
    Microphone,
    Speaker,
}

impl AudioFailure {
    /// The i18n key the connection log uses for this failure.
    pub(crate) fn key(self) -> &'static str {
        match self {
            AudioFailure::Microphone => "audio_microphone",
            AudioFailure::Speaker => "audio_speaker",
        }
    }
}

impl Audio {
    /// Opens what it can.
    ///
    /// A missing microphone is not fatal: without one the client is a listener,
    /// which is a perfectly good way to be on a server. The failure is reported
    /// so the user knows why nobody hears them.
    pub(crate) fn start(
        voice: Voice,
        input_name: Option<&str>,
        output_name: Option<&str>,
    ) -> (Self, Vec<AudioFailure>) {
        let host = cpal::default_host();
        // Route callbacks stay silent until server mute/PTT state is applied.
        let capture_control = Arc::new(Mutex::new(CaptureControl::default()));
        let muted_speech = Arc::new(MutedSpeech::default());
        let speaker_open = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicU8::new(0));
        let mut failures = Vec::new();

        let input = match open_input(
            &host,
            voice.clone(),
            capture_control.clone(),
            input_name,
            failed.clone(),
            muted_speech.clone(),
        ) {
            Ok(stream) => Some(stream),
            Err(e) => {
                log::warn!("Microphone: {e}");
                failures.push(AudioFailure::Microphone);
                None
            }
        };
        let output = match open_output(
            &host,
            voice.clone(),
            speaker_open.clone(),
            output_name,
            failed.clone(),
        ) {
            Ok(stream) => Some(stream),
            Err(e) => {
                log::warn!("Speaker: {e}");
                failures.push(AudioFailure::Speaker);
                None
            }
        };

        (
            Self {
                input,
                _output: output,
                voice,
                capture_control,
                muted_speech,
                speaker_open,
                failed,
            },
            failures,
        )
    }

    /// Whether the microphone is being captured and sent.
    ///
    /// Closing it also drops what was already queued: audio captured a moment
    /// before the click is not something the user meant to say.
    pub(crate) fn set_microphone_open(&self, open: bool) {
        let Ok(mut capture) = self.capture_control.lock() else {
            self.voice.clear_capture();
            return;
        };
        if capture.open && !open {
            self.voice.clear_capture();
            capture.generation = capture.generation.wrapping_add(1);
            capture.level_db = InputMeter::FLOOR;
        }
        capture.open = open;
    }

    pub(crate) fn input_level_db(&self) -> Option<f32> {
        self.input.as_ref()?;
        let capture = self.capture_control.lock().ok()?;
        (capture.open || capture.monitoring).then_some(capture.level_db)
    }

    /// Keeps the level visible in settings while the transmit path is closed.
    pub(crate) fn set_input_monitoring(&self, enabled: bool) -> bool {
        let has_input = self.input.is_some();
        let Ok(mut capture) = self.capture_control.lock() else {
            return false;
        };
        let enabled = enabled && has_input;
        if capture.monitoring != enabled && !capture.open {
            capture.generation = capture.generation.wrapping_add(1);
            capture.level_db = InputMeter::FLOOR;
        }
        capture.monitoring = enabled;
        enabled
    }

    pub(crate) fn set_capture_processing(
        &self,
        volume_gate: Option<i32>,
        noise_suppression: bool,
        skip_music: bool,
    ) {
        self.voice.set_volume_gate(volume_gate);
        self.voice.set_skip_music_gate(skip_music);
        if let Ok(mut capture) = self.capture_control.lock()
            && capture.noise_suppression != noise_suppression
        {
            capture.noise_suppression = noise_suppression;
            capture.generation = capture.generation.wrapping_add(1);
            self.voice.clear_capture();
        }
    }

    /// Whether other people are heard.
    ///
    /// The queue keeps draining while this is closed, so switching back on
    /// starts with what is being said now rather than with what was said while
    /// the speaker was off.
    pub(crate) fn set_speaker_open(&self, open: bool) {
        self.speaker_open.store(open, Ordering::Relaxed);
    }

    pub(crate) fn monitor_muted_speech(&self, enabled: bool) {
        self.muted_speech.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            self.muted_speech.pending.store(false, Ordering::Relaxed);
        }
    }

    pub(crate) fn take_muted_speech(&self) -> bool {
        self.muted_speech.pending.swap(false, Ordering::Relaxed)
    }

    pub(crate) fn take_failures(&self) -> Vec<AudioFailure> {
        let flags = self.failed.swap(0, Ordering::Relaxed);
        let mut failures = Vec::new();
        if flags & 1 != 0 {
            failures.push(AudioFailure::Microphone);
        }
        if flags & 2 != 0 {
            failures.push(AudioFailure::Speaker);
        }
        failures
    }
}

fn selected_device(host: &cpal::Host, wanted: Option<&str>) -> Option<cpal::Device> {
    use std::str::FromStr;
    wanted
        .and_then(|id| cpal::DeviceId::from_str(id).ok())
        .and_then(|id| host.device_by_id(&id))
}

/// Opens the default microphone at 48 kHz when the device allows it.
fn open_input(
    host: &cpal::Host,
    voice: Voice,
    control: Arc<Mutex<CaptureControl>>,
    name: Option<&str>,
    failed: Arc<AtomicU8>,
    muted_speech: Arc<MutedSpeech>,
) -> Result<Stream, String> {
    let device = selected_device(host, name)
        .or_else(|| host.default_input_device())
        .ok_or_else(|| "no input device".to_string())?;
    let default = device.default_input_config().map_err(|e| e.to_string())?;
    let supported = device
        .supported_input_configs()
        .ok()
        .map(|ranges| ranges.collect::<Vec<_>>());
    let config = preferred(default, supported);

    // The device's own buffer is part of the round trip: whatever it holds is
    // audio that has been captured but not handed over yet. Asking for a small
    // one costs a few more wakeups; a device that will not take it keeps its
    // default rather than refusing to open.
    let stream = match build_input_device(
        &device,
        &config,
        cpal::BufferSize::Fixed(CAPTURE_FRAMES),
        voice.clone(),
        control.clone(),
        failed.clone(),
        muted_speech.clone(),
    ) {
        Ok(stream) => stream,
        Err(e) => {
            log::info!("Fixed capture buffer refused ({e}); using the device default");
            build_input_device(
                &device,
                &config,
                cpal::BufferSize::Default,
                voice,
                control,
                failed,
                muted_speech,
            )?
        }
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Opens the default speaker at 48 kHz when the device allows it.
fn open_output(
    host: &cpal::Host,
    voice: Voice,
    open: Arc<AtomicBool>,
    name: Option<&str>,
    failed: Arc<AtomicU8>,
) -> Result<Stream, String> {
    let device = selected_device(host, name)
        .or_else(|| host.default_output_device())
        .ok_or_else(|| "no output device".to_string())?;
    let default = device.default_output_config().map_err(|e| e.to_string())?;
    let supported = device
        .supported_output_configs()
        .ok()
        .map(|ranges| ranges.collect::<Vec<_>>());
    let config = preferred(default, supported);

    let stream = match build_output_device(
        &device,
        &config,
        cpal::BufferSize::Fixed(PLAYBACK_FRAMES),
        voice.clone(),
        open.clone(),
        failed.clone(),
    ) {
        Ok(stream) => stream,
        Err(e) => {
            log::info!("Fixed playback buffer refused ({e}); using the device default");
            build_output_device(
                &device,
                &config,
                cpal::BufferSize::Default,
                voice,
                open,
                failed,
            )?
        }
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Play one local cue on the output device independently of the voice session.
/// Runs on the notification worker, never on the UI or the capture callback.
pub(crate) fn play_notification(pcm: &[u8], output_name: Option<&str>) -> Result<(), String> {
    let mono: Vec<f32> = pcm
        .chunks_exact(2)
        .map(|sample| f32::from(i16::from_le_bytes([sample[0], sample[1]])) * (0.4 / 32768.))
        .collect();
    play_local_audio(
        &mono,
        24_000,
        output_name,
        std::time::Duration::from_secs(8),
        None,
    )
}

fn play_local_audio(
    mono: &[f32],
    rate: u32,
    output_name: Option<&str>,
    timeout: std::time::Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<(), String> {
    if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Ok(());
    }
    let host = cpal::default_host();
    let device = selected_device(&host, output_name)
        .or_else(|| host.default_output_device())
        .ok_or_else(|| "no output device".to_owned())?;
    let supported = device
        .default_output_config()
        .map_err(|error| error.to_string())?;
    let config = supported.config();
    let mut samples = Vec::new();
    Resampler::new(rate, config.sample_rate).push(mono, &mut samples);
    // A tail of silence lets the device drain the last audible frame before close.
    samples.resize(samples.len() + config.sample_rate as usize / 10, 0.);
    let (done, finished) = std::sync::mpsc::sync_channel(1);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_notification_output::<f32>(&device, config, samples, done),
        SampleFormat::I16 => build_notification_output::<i16>(&device, config, samples, done),
        SampleFormat::U16 => build_notification_output::<u16>(&device, config, samples, done),
        other => return Err(format!("unsupported notification playback format {other}")),
    }?;
    if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Ok(());
    }
    stream.play().map_err(|error| error.to_string())?;
    let Some(cancelled) = cancelled else {
        return finished
            .recv_timeout(timeout)
            .map_err(|error| error.to_string());
    };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match finished.recv_timeout(remaining.min(std::time::Duration::from_millis(50))) {
            Ok(()) => return Ok(()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !remaining.is_zero() => {}
            Err(error) => return Err(error.to_string()),
        }
    }
}

fn build_notification_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    samples: Vec<f32>,
    done: std::sync::mpsc::SyncSender<()>,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut samples = samples.into_iter();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if samples.len() == 0 {
                    let _ = done.try_send(());
                }
                for frame in data.chunks_mut(channels) {
                    frame.fill(T::from_sample(samples.next().unwrap_or_default()));
                }
            },
            |error| log::warn!("Notification output: {error}"),
            None,
        )
        .map_err(|error| error.to_string())
}

/// Builds an input stream for the negotiated config and sample format.
fn build_input_device(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buffer_size: cpal::BufferSize,
    voice: Voice,
    control: Arc<Mutex<CaptureControl>>,
    failed: Arc<AtomicU8>,
    muted_speech: Arc<MutedSpeech>,
) -> Result<Stream, String> {
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    match config.sample_format() {
        SampleFormat::F32 => {
            build_input::<f32>(device, stream_config, voice, control, failed, muted_speech)
        }
        SampleFormat::I16 => {
            build_input::<i16>(device, stream_config, voice, control, failed, muted_speech)
        }
        SampleFormat::U16 => {
            build_input::<u16>(device, stream_config, voice, control, failed, muted_speech)
        }
        other => Err(format!("unsupported capture format {other}")),
    }
}

/// Builds an output stream for the negotiated config and sample format.
fn build_output_device(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buffer_size: cpal::BufferSize,
    voice: Voice,
    open: Arc<AtomicBool>,
    failed: Arc<AtomicU8>,
) -> Result<Stream, String> {
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    match config.sample_format() {
        SampleFormat::F32 => build_output::<f32>(device, stream_config, voice, open, failed),
        SampleFormat::I16 => build_output::<i16>(device, stream_config, voice, open, failed),
        SampleFormat::U16 => build_output::<u16>(device, stream_config, voice, open, failed),
        other => Err(format!("unsupported playback format {other}")),
    }
}

/// The configuration to open a device with.
///
/// 48 kHz first, so the ordinary case needs no conversion at all. A device that
/// cannot do it keeps its own default and the stream is resampled; that is the
/// Bluetooth headset case, where forcing 48 kHz either fails or silently moves
/// the device into a different mode.
fn preferred(
    default: cpal::SupportedStreamConfig,
    supported: Option<Vec<cpal::SupportedStreamConfigRange>>,
) -> cpal::SupportedStreamConfig {
    if default.sample_rate() == RATE {
        return default;
    }
    supported
        .into_iter()
        .flatten()
        .find(|range| range.min_sample_rate() <= RATE && RATE <= range.max_sample_rate())
        .map(|range| range.with_sample_rate(RATE))
        .unwrap_or(default)
}

/// Turns device capture buffers into the library's 48 kHz mono PCM16.
struct Capture {
    channels: usize,
    resampler: Resampler,
    mono: Vec<f32>,
    resampled: Vec<f32>,
    pcm: Vec<i16>,
    noise_filter: Option<NoiseFilter>,
}

impl Capture {
    fn new(channels: usize, rate: u32) -> Self {
        Self {
            channels: channels.max(1),
            resampler: Resampler::new(rate, RATE),
            mono: Vec::new(),
            resampled: Vec::new(),
            pcm: Vec::new(),
            noise_filter: None,
        }
    }

    /// One device buffer, downmixed and brought to 48 kHz.
    fn frame<T>(&mut self, data: &[T], suppress_noise: bool) -> &[i16]
    where
        T: Sample,
        f32: FromSample<T>,
    {
        // The library takes mono; a stereo microphone is averaged rather than
        // left with one channel, so a headset that only speaks on the left
        // still gets heard.
        self.mono.clear();
        self.mono.extend(data.chunks(self.channels).map(|frame| {
            let sum: f32 = frame.iter().map(|s| <f32 as Sample>::from_sample(*s)).sum();
            sum / frame.len().max(1) as f32
        }));

        self.resampled.clear();
        self.resampler.push(&self.mono, &mut self.resampled);

        self.pcm.clear();
        if suppress_noise {
            self.noise_filter
                .get_or_insert_with(NoiseFilter::new)
                .process(&self.resampled, &mut self.pcm);
        } else {
            self.pcm.extend(self.resampled.iter().copied().map(to_pcm));
        }
        &self.pcm
    }
}

/// Adapts arbitrary device buffers to the denoiser's 10 ms PCM frames.
struct NoiseFilter {
    state: Box<nnnoiseless::DenoiseState<'static>>,
    input: [f32; nnnoiseless::DenoiseState::FRAME_SIZE],
    filled: usize,
}

impl NoiseFilter {
    fn new() -> Self {
        Self {
            state: nnnoiseless::DenoiseState::new(),
            input: [0.; nnnoiseless::DenoiseState::FRAME_SIZE],
            filled: 0,
        }
    }

    fn process(&mut self, mut samples: &[f32], pcm: &mut Vec<i16>) {
        let mut output = [0.; nnnoiseless::DenoiseState::FRAME_SIZE];
        while !samples.is_empty() {
            let count = samples.len().min(self.input.len() - self.filled);
            let end = self.filled + count;
            for (slot, sample) in self.input[self.filled..end]
                .iter_mut()
                .zip(&samples[..count])
            {
                *slot = *sample * 32768.;
            }
            self.filled = end;
            samples = &samples[count..];
            if self.filled == self.input.len() {
                self.state.process_frame(&mut output, &self.input);
                pcm.extend(
                    output
                        .iter()
                        .map(|&sample| sample.round().clamp(-32768., 32767.) as i16),
                );
                self.filled = 0;
            }
        }
    }
}

/// Turns the library's 48 kHz mix into device buffers.
///
/// Everything here is in device frames; the caller owns the sample type and
/// the channel duplication.
struct Playback {
    rate: u32,
    clock: SampleClock,
    resampler: Resampler,
    pcm: Vec<i16>,
    mono: Vec<f32>,
    mixed: Vec<f32>,
    /// Device-rate samples produced but not yet handed over.
    ///
    /// The resampler can produce one sample more or less than a callback asks
    /// for; keeping the remainder means nothing is dropped and the playback
    /// clock does not drift.
    carry: VecDeque<f32>,
    out: Vec<f32>,
    /// Playback gain, moved toward the mute state rather than jumping.
    gain: f32,
}

impl Playback {
    fn new(rate: u32) -> Self {
        Self {
            rate,
            clock: SampleClock::new(rate),
            resampler: Resampler::new(RATE, rate),
            pcm: Vec::new(),
            mono: Vec::new(),
            mixed: Vec::new(),
            carry: VecDeque::new(),
            out: Vec::new(),
            gain: 1.0,
        }
    }

    /// Fills `frames` mono samples at the device's rate.
    ///
    /// `read` is the voice queue: it returns how many samples it wrote.
    fn fill(
        &mut self,
        frames: usize,
        read: impl FnOnce(&mut [i16]) -> usize,
        open: bool,
    ) -> &[f32] {
        let wanted = self.clock.next(frames);
        self.pcm.resize(wanted, 0);
        let read = read(&mut self.pcm);

        self.mono.clear();
        self.mono.extend(
            self.pcm[..read]
                .iter()
                .map(|sample| f32::from(*sample) / f32::from(i16::MAX)),
        );
        // A starved queue plays silence, not the previous frame: a repeated
        // frame is a click, and silence is what was actually being said.
        self.mono.resize(wanted, 0.0);

        self.mixed.clear();
        self.resampler.push(&self.mono, &mut self.mixed);

        self.carry.extend(self.mixed.iter().copied());
        self.out.clear();
        let take = frames.min(self.carry.len());
        self.out.extend(self.carry.drain(..take));
        self.out.resize(frames, 0.0);

        self.apply_gain(open);
        &self.out
    }

    /// Moves the gain toward "on" or "off" over a few milliseconds.
    ///
    /// Cutting the speaker on or off mid-word is a step from full amplitude to
    /// nothing, which is heard as a click. The ramp is short enough to feel
    /// instant and long enough not to be one.
    fn apply_gain(&mut self, open: bool) {
        let target = if open { 1.0 } else { 0.0 };
        if self.gain == target {
            if self.gain == 0.0 {
                self.out.fill(0.0);
            }
            return;
        }
        let step = 1.0 / (FADE_SECONDS * self.rate as f32).max(1.0);
        for sample in &mut self.out {
            if self.gain < target {
                self.gain = (self.gain + step).min(target);
            } else {
                self.gain = (self.gain - step).max(target);
            }
            *sample *= self.gain;
        }
    }
}

/// How long the mute ramp takes, in seconds.
const FADE_SECONDS: f32 = 0.005;

fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    voice: Voice,
    control: Arc<Mutex<CaptureControl>>,
    failed: Arc<AtomicU8>,
    muted_speech: Arc<MutedSpeech>,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut capture = Capture::new(usize::from(config.channels), config.sample_rate);
    let mut generation = 0;
    let mut meter = InputMeter::default();
    let mut detector = MutedSpeechDetector::new(config.sample_rate, usize::from(config.channels));
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                // The device callback never waits for the UI. Holding the gate
                // through the write makes closing it and flushing the queue atomic
                // with respect to capture.
                let Ok(mut control) = control.try_lock() else {
                    return;
                };
                if generation != control.generation {
                    capture.noise_filter = None;
                    meter = InputMeter::default();
                    generation = control.generation;
                }
                if control.open || control.monitoring {
                    let pcm = capture.frame(data, control.noise_suppression);
                    meter.update(pcm);
                    control.level_db = meter.db;
                    if control.open {
                        voice.write(pcm);
                    }
                }
                if control.open {
                    detector.reset();
                } else if muted_speech.enabled.load(Ordering::Relaxed) {
                    if detector.observe(data) {
                        muted_speech.pending.store(true, Ordering::Relaxed);
                    }
                } else {
                    detector.reset();
                }
            },
            move |error| {
                failed.fetch_or(1, Ordering::Relaxed);
                log::warn!("Microphone: {error}");
            },
            None,
        )
        .map_err(|e| e.to_string())
}

struct MutedSpeechDetector {
    samples_per_second: usize,
    voiced: usize,
    quiet: usize,
    warned: bool,
}

impl MutedSpeechDetector {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            samples_per_second: rate as usize * channels.max(1),
            voiced: 0,
            quiet: 0,
            warned: false,
        }
    }

    fn reset(&mut self) {
        self.voiced = 0;
        self.quiet = 0;
        self.warned = false;
    }

    fn observe<T: Sample>(&mut self, data: &[T]) -> bool
    where
        f32: FromSample<T>,
    {
        let mean_square = data
            .iter()
            .map(|sample| {
                let sample = f32::from_sample(*sample);
                sample * sample
            })
            .sum::<f32>()
            / data.len().max(1) as f32;
        if mean_square < 0.035_f32.powi(2) {
            self.quiet += data.len();
            if self.quiet >= self.samples_per_second / 2 {
                self.reset();
            }
            return false;
        }
        self.quiet = 0;
        if self.warned {
            return false;
        }
        self.voiced += data.len();
        self.warned = self.voiced >= self.samples_per_second / 7;
        self.warned
    }
}

fn build_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    voice: Voice,
    open: Arc<AtomicBool>,
    failed: Arc<AtomicU8>,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    T: FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let mut playback = Playback::new(config.sample_rate);
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                let open = open.load(Ordering::Relaxed);
                let out = playback.fill(frames, |pcm| voice.read(pcm), open);
                for (index, frame) in data.chunks_mut(channels).enumerate() {
                    let sample = out.get(index).copied().unwrap_or(0.0);
                    let value = <T as Sample>::from_sample(sample);
                    for slot in frame.iter_mut() {
                        *slot = value;
                    }
                }
            },
            move |error| {
                failed.fetch_or(2, Ordering::Relaxed);
                log::warn!("Speaker: {error}");
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// How many 48 kHz samples a device call needs, kept exact over time.
///
/// A device that runs at 44.1 kHz needs 1.0884 samples for every frame it
/// plays. Rounding that per callback drifts: the fraction is the same every
/// time, so it always rounds the same way, and the playback clock ends up
/// running away from the frame clock — draining the queue until every callback
/// ends in silence, or growing it until the audio is late. Keeping the
/// fraction as a carried debt makes the long-run rate exact and the error per
/// callback less than one sample.
struct SampleClock {
    /// 48 kHz samples per device frame.
    ratio: f64,
    /// The part of a sample not yet asked for.
    owed: f64,
}

impl SampleClock {
    fn new(rate: u32) -> Self {
        Self {
            ratio: f64::from(RATE) / f64::from(rate),
            owed: 0.,
        }
    }

    fn next(&mut self, frames: usize) -> usize {
        self.owed += frames as f64 * self.ratio;
        let wanted = self.owed as usize;
        self.owed -= wanted as f64;
        wanted
    }
}

/// One sample as the library takes it.
fn to_pcm(sample: f32) -> i16 {
    (sample.clamp(-1., 1.) * f32::from(i16::MAX)) as i16
}

/// Linear resampling between a device's rate and the library's.
///
/// Voice is handed over 20 ms at a time, and the loss from linear
/// interpolation sits far below what a 24 kbps Opus stream carries. The
/// alternative — dropping or repeating whole samples — is audible as clicks.
///
/// The fractional position survives between callbacks, so a device buffer is
/// not spliced at its edges.
struct Resampler {
    /// Input samples consumed per output sample.
    step: f64,
    /// Where the next output sample falls, in input samples.
    position: f64,
    /// The last input sample of the previous buffer, for the first output
    /// sample when it falls between two buffers.
    last: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from) / f64::from(to),
            position: 0.,
            last: 0.,
        }
    }

    fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.step - 1.).abs() < f64::EPSILON {
            out.extend_from_slice(input);
            self.last = input[input.len() - 1];
            return;
        }

        let end = input.len() as f64;
        let mut position = self.position;
        while position < end {
            let index = position.floor();
            let fraction = (position - index) as f32;
            let left = if index < 0. {
                self.last
            } else {
                input[index as usize]
            };
            let right = match input.get(index as usize + 1) {
                Some(sample) => *sample,
                // The next buffer's first sample is not here yet; holding the
                // last one flat for a single sample is inaudible.
                None => left,
            };
            out.push(left + (right - left) * fraction);
            position += self.step;
        }

        self.position = position - end;
        self.last = input[input.len() - 1];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_input_meter_measures_rms_across_device_callbacks() {
        let mut meter = InputMeter::default();
        let half_window = [16_384; InputMeter::WINDOW / 2];
        meter.update(&half_window);
        assert_eq!(meter.db, InputMeter::FLOOR);
        meter.update(&half_window);
        assert!((meter.db + 6.02).abs() < 0.01);
        meter.update(&[0; InputMeter::WINDOW]);
        assert!((meter.db + 8.02).abs() < 0.01);
    }

    #[test]
    fn the_same_microphone_recording_can_be_replayed_with_different_settings() {
        let raw = vec![120; 7_213];
        assert_eq!(process_test_recording(&raw, None, false), raw);
        let gated = process_test_recording(&raw, Some(-30), false);
        assert_eq!(gated, vec![0; raw.len()]);

        let denoised = process_test_recording(&raw, None, true);
        assert_eq!(denoised.len(), raw.len());
        assert_ne!(denoised, raw);
        assert_eq!(process_test_recording(&raw, None, false), raw);
    }

    #[test]
    fn noise_filter_accepts_partial_frames_and_attenuates_steady_noise() {
        let mut seed = 1_u32;
        let mut rumble = 0.;
        let input: Vec<f32> = (0..96_000)
            .map(|index| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = f32::from((seed >> 16) as i16) / 32768.;
                rumble = 0.98 * rumble + 0.02 * noise;
                let hum = (std::f32::consts::TAU * index as f32 * 60. / RATE as f32).sin();
                rumble * 0.12 + hum * 0.02
            })
            .collect();
        let mut capture = Capture::new(1, RATE);
        let mut filtered = Vec::new();
        for block in input.chunks(173) {
            filtered.extend_from_slice(capture.frame(block, true));
        }
        assert_eq!(filtered.len(), input.len());
        let energy = |samples: &[i16]| samples.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>();
        let unfiltered: Vec<_> = input.iter().copied().map(to_pcm).collect();
        let ratio = energy(&filtered[24_000..]) / energy(&unfiltered[24_000..]);
        assert!(ratio < 0.5, "filtered-to-input energy ratio: {ratio}");
        assert_eq!(capture.frame(&input[..173], false), &unfiltered[..173]);
    }

    #[test]
    fn muted_speech_waits_for_sustained_audio_and_rearms_after_quiet() {
        let mut detector = MutedSpeechDetector::new(1000, 1);
        let speech = [0.10_f32; 100];
        assert!(!detector.observe(&speech));
        assert!(detector.observe(&speech));
        assert!(!detector.observe(&speech));
        assert!(!detector.observe(&[0.0_f32; 500]));
        assert!(!detector.observe(&speech));
        assert!(detector.observe(&speech));
    }

    #[test]
    fn the_same_rate_passes_samples_through() {
        let mut resampler = Resampler::new(48_000, 48_000);
        let mut out = Vec::new();
        resampler.push(&[0.25, -0.5, 1.0], &mut out);
        assert_eq!(out, vec![0.25, -0.5, 1.0]);
    }

    #[test]
    fn halving_the_rate_halves_the_samples() {
        let mut resampler = Resampler::new(48_000, 24_000);
        let input = vec![0.5f32; 4_800];
        let mut out = Vec::new();
        resampler.push(&input, &mut out);
        assert!(
            (out.len() as i64 - 2_400).abs() <= 2,
            "{} samples in, {} out",
            input.len(),
            out.len()
        );
    }

    #[test]
    fn doubling_the_rate_doubles_the_samples() {
        let mut resampler = Resampler::new(24_000, 48_000);
        let input = vec![0.5f32; 1_200];
        let mut out = Vec::new();
        resampler.push(&input, &mut out);
        assert!(
            (out.len() as i64 - 2_400).abs() <= 2,
            "{} samples in, {} out",
            input.len(),
            out.len()
        );
    }

    /// Device buffers arrive in whatever size the driver picked. Splitting the
    /// same input must not change how many samples come out — the fractional
    /// position carries across pushes — so playback and capture keep the same
    /// clock instead of drifting apart.
    ///
    /// One sample either way is allowed: when a buffer ends exactly on a step
    /// boundary, which side of it the comparison lands on is decided by the
    /// last bit of an `f64`.
    #[test]
    fn splitting_the_input_keeps_the_sample_count() {
        let input = vec![0.5f32; 480];

        let mut whole = Resampler::new(48_000, 44_100);
        let mut one = Vec::new();
        whole.push(&input, &mut one);

        let mut split = Resampler::new(48_000, 44_100);
        let mut two = Vec::new();
        split.push(&input[..211], &mut two);
        split.push(&input[211..], &mut two);

        assert!(
            (one.len() as i64 - two.len() as i64).abs() <= 1,
            "{} samples whole, {} split",
            one.len(),
            two.len()
        );
    }

    /// The playback clock must not drift against the frame clock: a device at
    /// 44.1 kHz needs a fractional number of 48 kHz samples per callback, and
    /// rounding that per callback would leave the queue slowly starving or
    /// growing.
    #[test]
    fn the_sample_clock_is_exact_over_a_thousand_callbacks() {
        let mut clock = SampleClock::new(44_100);
        let total: usize = (0..1_000).map(|_| clock.next(256)).sum();
        let expected = 1_000. * 256. * 48_000. / 44_100.;
        assert!(
            (total as f64 - expected).abs() <= 1.0,
            "{total} samples asked for, {expected} needed"
        );
    }

    /// At the library's own rate there is nothing to convert, and no debt to
    /// carry: every callback asks for exactly its own frames.
    #[test]
    fn the_sample_clock_passes_frames_through_at_48k() {
        let mut clock = SampleClock::new(48_000);
        for _ in 0..100 {
            assert_eq!(clock.next(256), 256);
        }
    }

    #[test]
    fn a_sample_becomes_its_own_value() {
        assert_eq!(to_pcm(0.0), 0);
        assert_eq!(to_pcm(1.0), i16::MAX);
        assert_eq!(to_pcm(-1.0), -i16::MAX);
        // Anything past full scale is clipped rather than wrapped.
        assert_eq!(to_pcm(4.0), i16::MAX);
        assert_eq!(to_pcm(-4.0), -i16::MAX);
    }

    /// A tone at 48 kHz feeding the playback queue the way the client does:
    /// one 20 ms frame at a time.
    struct Tone {
        queue: VecDeque<i16>,
        next: usize,
        hz: f32,
        amp: f32,
        /// 20 ms frames generated so far.
        frames: usize,
    }

    impl Tone {
        fn new(hz: f32, amp: f32) -> Self {
            Self {
                queue: VecDeque::new(),
                next: 0,
                hz,
                amp,
                frames: 0,
            }
        }

        fn push_frame(&mut self) {
            for _ in 0..960 {
                let value = if self.hz == 0.0 {
                    self.amp
                } else {
                    (2.0 * std::f32::consts::PI * self.hz * self.next as f32 / RATE as f32).sin()
                        * self.amp
                };
                self.queue.push_back((value * f32::from(i16::MAX)) as i16);
                self.next += 1;
            }
            self.frames += 1;
        }

        fn read(&mut self, out: &mut [i16]) -> usize {
            let count = out.len().min(self.queue.len());
            for slot in out.iter_mut().take(count) {
                *slot = self.queue.pop_front().unwrap_or(0);
            }
            count
        }
    }

    /// The largest step between neighbouring samples.
    fn worst_jump(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    /// Zeros in the middle of a tone mean a callback found the queue empty and
    /// padded silence — the audible artifact this whole file is careful about.
    fn has_gap(samples: &[f32]) -> bool {
        let mut run = 0;
        for sample in samples {
            if *sample == 0.0 {
                run += 1;
                if run >= 3 {
                    return true;
                }
            } else {
                run = 0;
            }
        }
        false
    }

    /// The largest step a clean sine can contain at the given rate.
    fn slope(hz: f32, rate: f32, amp: f32) -> f32 {
        2.0 * std::f32::consts::PI * hz / rate * amp
    }

    /// Plays one second of a tone into device callbacks of a given size, with
    /// the frame clock feeding 20 ms frames into the queue.
    fn play_second(rate: u32, frames: usize, hz: f32, amp: f32) -> (Vec<f32>, Tone) {
        let mut playback = Playback::new(rate);
        let mut tone = Tone::new(hz, amp);
        // A few frames are queued before playback starts, as they are once
        // audio begins arriving; before that the device plays silence anyway.
        for _ in 0..3 {
            tone.push_frame();
        }
        let mut played = Vec::new();
        let mut elapsed = 0.0f64;
        let callbacks = (f64::from(rate) / frames as f64).ceil() as usize;
        for _ in 0..callbacks {
            // The frame clock has fired once per 20 ms of device time.
            let due = 3 + (elapsed / 0.020).floor() as usize;
            while tone.frames < due {
                tone.push_frame();
            }
            played.extend_from_slice(playback.fill(frames, |pcm| tone.read(pcm), true));
            elapsed += frames as f64 / f64::from(rate);
        }
        (played, tone)
    }

    /// No click and no dropout at any device rate or buffer size the shell may
    /// open: every step stays within what the tone itself can do, and the
    /// queue never runs dry.
    #[test]
    fn playback_is_clean_at_every_rate_and_buffer_size() {
        for rate in [48_000u32, 44_100, 96_000] {
            for frames in [128usize, 256, 512, 1024] {
                let (played, _) = play_second(rate, frames, 1_000.0, 0.5);
                // The source is 48 kHz whatever the device runs at: upsampling
                // holds each sample for two frames at 96 kHz, so the largest
                // step is the 48 kHz one, not the device's.
                let allowed = slope(1_000.0, RATE as f32, 0.5) * 2.0;
                let worst = worst_jump(&played);
                assert!(
                    worst <= allowed,
                    "rate {rate}, {frames} frames: a step of {worst}, the tone allows {allowed}"
                );
                assert!(
                    !has_gap(&played[1_000..]),
                    "rate {rate}, {frames} frames: the queue ran dry"
                );
            }
        }
    }

    /// One second of device time must consume one second of the library's
    /// audio. Less and the queue grows into late audio; more and it starves.
    #[test]
    fn playback_consumes_one_second_per_second_of_device_time() {
        for rate in [48_000u32, 44_100, 96_000] {
            let frames = 256usize;
            let (_, tone) = play_second(rate, frames, 1_000.0, 0.5);
            let callbacks = (f64::from(rate) / frames as f64).ceil() as usize;
            let elapsed = callbacks as f64 * frames as f64 / f64::from(rate);

            let generated = tone.frames * 960;
            let consumed = generated - tone.queue.len();
            let expected = elapsed * f64::from(RATE);
            assert!(
                (consumed as f64 - expected).abs() < 200.0,
                "rate {rate}: consumed {consumed} 48 kHz samples in {elapsed:.3} s, expected {expected:.0}"
            );
        }
    }

    /// Capture is continuous across device buffers at its own rate and when it
    /// has to resample: a spliced buffer would show up as a step the tone
    /// cannot produce.
    #[test]
    fn capture_is_clean_at_every_rate_and_buffer_size() {
        let (hz, amp) = (440.0, 0.5);
        for rate in [48_000u32, 44_100] {
            for frames in [128usize, 256, 512] {
                let mut capture = Capture::new(1, rate);
                let total = rate as usize;
                let mut pcm = Vec::new();
                let mut produced = 0;
                while produced < total {
                    let count = frames.min(total - produced);
                    let data: Vec<f32> = (0..count)
                        .map(|i| {
                            let t = (produced + i) as f32 / rate as f32;
                            (2.0 * std::f32::consts::PI * hz * t).sin() * amp
                        })
                        .collect();
                    pcm.extend_from_slice(capture.frame(&data, false));
                    produced += count;
                }

                let expected = total as f64 * f64::from(RATE) / f64::from(rate);
                assert!(
                    (pcm.len() as f64 - expected).abs() < 100.0,
                    "rate {rate}, {frames} frames: {} samples, expected {expected:.0}",
                    pcm.len()
                );

                let samples: Vec<f32> = pcm
                    .iter()
                    .map(|s| f32::from(*s) / f32::from(i16::MAX))
                    .collect();
                let allowed = slope(hz, RATE as f32, amp) * 3.0;
                let worst = worst_jump(&samples);
                assert!(
                    worst <= allowed,
                    "rate {rate}, {frames} frames: a step of {worst}, allowed {allowed}"
                );
            }
        }
    }

    /// Muting the speaker mid-sound must be a ramp, not a step. A step from
    /// full amplitude to nothing is the click this test exists for.
    #[test]
    fn muting_fades_instead_of_stepping() {
        let mut playback = Playback::new(48_000);
        let mut tone = Tone::new(0.0, 0.5); // steady level: any step is the mute
        for _ in 0..10 {
            tone.push_frame();
        }

        let mut played = Vec::new();
        for _ in 0..4 {
            played.extend_from_slice(playback.fill(256, |pcm| tone.read(pcm), true));
        }
        let before = *played.last().expect("the tone played");

        let mut faded = Vec::new();
        for _ in 0..4 {
            faded.extend_from_slice(playback.fill(256, |pcm| tone.read(pcm), false));
        }

        let step = 0.5 / (FADE_SECONDS * 48_000.0);
        // The step that matters is the first sample after the mute: a jump
        // there is the click, and it is not visible inside either buffer.
        let crossed = (faded[0] - before).abs();
        assert!(
            crossed <= step * 2.0,
            "the mute jumped by {crossed}, the ramp moves {step} per sample"
        );
        let worst = worst_jump(&faded);
        assert!(
            worst <= step * 2.0,
            "the ramp itself stepped by {worst}, it should move {step} per sample"
        );
        assert!(
            faded.last().expect("something played").abs() < 1e-3,
            "still audible after the ramp"
        );
        assert!(before > 0.4, "the tone was not playing before the mute");
    }
}

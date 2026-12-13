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

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use litespeak_client::Voice;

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
    /// Held so the streams stay open; dropping one stops its device. The
    /// underscore is the point: the field is never read, its lifetime is the
    /// whole reason it exists.
    _input: Option<Stream>,
    _output: Option<Stream>,
    voice: Voice,
    microphone_open: Arc<AtomicBool>,
    speaker_open: Arc<AtomicBool>,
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
    pub(crate) fn start(voice: Voice) -> (Self, Vec<AudioFailure>) {
        let host = cpal::default_host();
        let microphone_open = Arc::new(AtomicBool::new(true));
        let speaker_open = Arc::new(AtomicBool::new(true));
        let mut failures = Vec::new();

        let input = match open_input(&host, voice.clone(), microphone_open.clone()) {
            Ok(stream) => Some(stream),
            Err(e) => {
                log::warn!("Microphone: {e}");
                failures.push(AudioFailure::Microphone);
                None
            }
        };
        let output = match open_output(&host, voice.clone(), speaker_open.clone()) {
            Ok(stream) => Some(stream),
            Err(e) => {
                log::warn!("Speaker: {e}");
                failures.push(AudioFailure::Speaker);
                None
            }
        };

        (
            Self {
                _input: input,
                _output: output,
                voice,
                microphone_open,
                speaker_open,
            },
            failures,
        )
    }

    /// Whether the microphone is being captured and sent.
    ///
    /// Closing it also drops what was already queued: audio captured a moment
    /// before the click is not something the user meant to say.
    pub(crate) fn set_microphone_open(&self, open: bool) {
        let was_open = self.microphone_open.swap(open, Ordering::Relaxed);
        if was_open && !open {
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
}

/// Opens the default microphone at 48 kHz when the device allows it.
fn open_input(host: &cpal::Host, voice: Voice, open: Arc<AtomicBool>) -> Result<Stream, String> {
    let device = host
        .default_input_device()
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
        open.clone(),
    ) {
        Ok(stream) => stream,
        Err(e) => {
            log::info!("Fixed capture buffer refused ({e}); using the device default");
            build_input_device(&device, &config, cpal::BufferSize::Default, voice, open)?
        }
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Opens the default speaker at 48 kHz when the device allows it.
fn open_output(host: &cpal::Host, voice: Voice, open: Arc<AtomicBool>) -> Result<Stream, String> {
    let device = host
        .default_output_device()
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
    ) {
        Ok(stream) => stream,
        Err(e) => {
            log::info!("Fixed playback buffer refused ({e}); using the device default");
            build_output_device(&device, &config, cpal::BufferSize::Default, voice, open)?
        }
    };
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Builds an input stream for the negotiated config and sample format.
fn build_input_device(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buffer_size: cpal::BufferSize,
    voice: Voice,
    open: Arc<AtomicBool>,
) -> Result<Stream, String> {
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    match config.sample_format() {
        SampleFormat::F32 => build_input::<f32>(device, stream_config, voice, open),
        SampleFormat::I16 => build_input::<i16>(device, stream_config, voice, open),
        SampleFormat::U16 => build_input::<u16>(device, stream_config, voice, open),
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
) -> Result<Stream, String> {
    let mut stream_config = config.config();
    stream_config.buffer_size = buffer_size;
    match config.sample_format() {
        SampleFormat::F32 => build_output::<f32>(device, stream_config, voice, open),
        SampleFormat::I16 => build_output::<i16>(device, stream_config, voice, open),
        SampleFormat::U16 => build_output::<u16>(device, stream_config, voice, open),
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

fn build_input<T>(
    device: &cpal::Device,
    config: StreamConfig,
    voice: Voice,
    open: Arc<AtomicBool>,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let mut resampler = Resampler::new(config.sample_rate, RATE);
    let mut mono: Vec<f32> = Vec::new();
    let mut resampled: Vec<f32> = Vec::new();
    let mut pcm: Vec<i16> = Vec::new();

    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if !open.load(Ordering::Relaxed) {
                    return;
                }
                // The library takes mono; a stereo microphone is averaged
                // rather than left with one channel, so a headset that only
                // speaks on the left still gets heard.
                mono.clear();
                mono.extend(data.chunks(channels).map(|frame| {
                    let sum: f32 = frame.iter().map(|s| <f32 as Sample>::from_sample(*s)).sum();
                    sum / frame.len().max(1) as f32
                }));

                resampled.clear();
                resampler.push(&mono, &mut resampled);

                pcm.clear();
                pcm.extend(resampled.iter().copied().map(to_pcm));
                voice.write(&pcm);
            },
            |error| log::warn!("Microphone: {error}"),
            None,
        )
        .map_err(|e| e.to_string())
}

fn build_output<T>(
    device: &cpal::Device,
    config: StreamConfig,
    voice: Voice,
    open: Arc<AtomicBool>,
) -> Result<Stream, String>
where
    T: SizedSample + Send + 'static,
    T: FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let rate = config.sample_rate;
    let mut resampler = Resampler::new(RATE, rate);
    let mut clock = SampleClock::new(rate);
    let mut pcm: Vec<i16> = Vec::new();
    let mut mono: Vec<f32> = Vec::new();
    let mut mixed: Vec<f32> = Vec::new();

    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                let wanted = clock.next(frames);
                pcm.resize(wanted, 0);
                let read = voice.read(&mut pcm);

                mono.clear();
                mono.extend(
                    pcm[..read]
                        .iter()
                        .map(|sample| f32::from(*sample) / f32::from(i16::MAX)),
                );
                // A starved queue plays silence, not the previous frame: a
                // repeated frame is a click, and silence is what was actually
                // being said.
                mono.resize(wanted, 0.0);

                mixed.clear();
                resampler.push(&mono, &mut mixed);

                let silent = !open.load(Ordering::Relaxed);
                for (index, frame) in data.chunks_mut(channels).enumerate() {
                    let sample = if silent {
                        0.0
                    } else {
                        mixed.get(index).copied().unwrap_or(0.0)
                    };
                    let value = <T as Sample>::from_sample(sample);
                    for slot in frame.iter_mut() {
                        *slot = value;
                    }
                }
            },
            |error| log::warn!("Speaker: {error}"),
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
}

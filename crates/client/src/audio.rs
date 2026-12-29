//! Voice: Opus in both directions, with the jitter/PLC handling tsclientlib
//! already provides.
//!
//! Capture and playback stay in the shell (AudioRecord/AudioTrack on Android,
//! AVAudioEngine on macOS, WASAPI elsewhere) because that is where echo
//! cancellation, noise suppression and device routing live. This module only
//! converts:
//!
//! ```text
//! mic PCM16 ──► encode ──► OutAudio ──► server
//! server ──► AudioHandler ──► mixed PCM16 ──► playback queue
//! ```
//!
//! Mixing happens inside `AudioHandler::fill_buffer`, which also applies each
//! talker's volume and drops clients that stopped sending.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use crate::session::audio::AudioHandler;
use crate::session::{ClientId, Connection};
use audiopus::coder::Encoder;
use audiopus::{Application, Bitrate, Channels, SampleRate};
use tsproto_packets::packets::{AudioData, CodecType, InAudioBuf, OutAudio, OutPacket};

use crate::handle::{FRAME_SAMPLES, Inner};

/// Where outgoing voice goes instead of the current channel.
///
/// Client and channel ids use the classic whisper packet; groups use the
/// new-protocol packet and are resolved by the server, so members who join
/// later still hear the target.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct WhisperTargets {
    pub clients: Vec<u16>,
    pub channels: Vec<u64>,
    /// `(GroupWhisperType, GroupWhisperTarget, group id)`.
    pub groups: Vec<(u8, u8, u64)>,
}

impl WhisperTargets {
    pub fn is_empty(&self) -> bool {
        self.clients.is_empty() && self.channels.is_empty() && self.groups.is_empty()
    }
}

/// One 20 ms frame as `tsclientlib` hands it back: **interleaved stereo**.
///
/// `AudioHandler` decodes with `Channels::Stereo`, so a frame is 960 samples per
/// channel — 1920 `f32` in total. Filling a mono-sized buffer instead would take
/// only half a frame per tick, which plays at half speed and sounds like someone
/// dragged the tape: exactly the "low pitch, slowed down" symptom.
const STEREO_FRAME_SAMPLES: usize = FRAME_SAMPLES * 2;

/// The codec a channel asked for, resolved into what the encoder needs.
///
/// TeamSpeak's channel setting is a codec *name* plus a quality 0–10, and the
/// bitrate is a lookup in a table the server never sends. These numbers are
/// from the official client SDK's codec table, which is what the server's own
/// bandwidth accounting uses; a client that invents its own is either wasting
/// bandwidth or — the usual failure — sending far less than the channel allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelCodec {
    pub kind: CodecKind,
    /// 0–10 as the server reports it. Clamped when used.
    pub quality: i32,
    /// Whether the encoder runs stereo. Fixed by the codec, not the quality.
    pub stereo: bool,
}

/// The channel codecs this client can encode.
///
/// Speex and Celt are in the protocol but not here: Opus is what every server
/// has defaulted to since 2013, and encoding the older ones would be a second
/// encoder for a case nobody has hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecKind {
    OpusVoice,
    OpusMusic,
}

impl CodecKind {
    pub fn name(self) -> &'static str {
        match self {
            CodecKind::OpusVoice => "opus_voice",
            CodecKind::OpusMusic => "opus_music",
        }
    }

    /// The wire's own name for the codec, for the packet header.
    fn wire(self) -> CodecType {
        match self {
            CodecKind::OpusVoice => CodecType::OpusVoice,
            CodecKind::OpusMusic => CodecType::OpusMusic,
        }
    }
}

impl Default for ChannelCodec {
    fn default() -> Self {
        ChannelCodec {
            kind: CodecKind::OpusVoice,
            quality: 5,
            stereo: false,
        }
    }
}

impl ChannelCodec {
    /// Builds the codec a channel reports, falling back to Opus Voice for
    /// anything this client cannot encode.
    pub fn from_channel(codec: &str, quality: i32) -> Self {
        let kind = match codec {
            "opus_music" => CodecKind::OpusMusic,
            _ => CodecKind::OpusVoice,
        };
        ChannelCodec {
            kind,
            quality,
            // The protocol fixes this: Opus Music is stereo, Opus Voice mono.
            stereo: kind == CodecKind::OpusMusic,
        }
    }

    /// The bitrate this client should send at, given what the channel asks for.
    ///
    /// The channel's quality number is a *request*, not a cap. The official
    /// table stops at quality 10 = 79,200 bps for music, but that is the
    /// official client's choice for a 528-byte transport, not a protocol limit:
    /// a TeamSpeak server forwards voice packets without transcoding, so what
    /// actually constrains the bitrate is whether a packet fits through the
    /// path. Measured against a real server, 192 kbps arrives intact and
    /// 224 kbps arrives as silence — the cliff is the packet crossing the
    /// transport's MTU, not the server refusing it.
    ///
    /// So the table stays the floor — a channel that asks for quality 3 gets
    /// quality 3, and a voice channel is never upgraded — and the top music
    /// quality is lifted to the highest rate that still leaves headroom for VBR
    /// peaks. Nothing is exposed as a setting: the channel already says whether
    /// it wants music, and the transport already says how much it can carry.
    pub fn bitrate_bps(self) -> i32 {
        const OPUS_VOICE: [i32; 11] = [
            4_096, 8_192, 12_288, 16_384, 20_480, 24_576, 28_672, 32_768, 36_864, 40_960, 45_056,
        ];
        const OPUS_MUSIC: [i32; 11] = [
            7_200, 14_400, 21_600, 28_800, 36_000, 43_200, 50_400, 57_600, 64_800, 72_000, 79_200,
        ];
        let index = self.quality.clamp(0, 10) as usize;
        let table = match self.kind {
            CodecKind::OpusVoice => OPUS_VOICE[index],
            CodecKind::OpusMusic => OPUS_MUSIC[index],
        };

        // Only the top music quality is lifted. A lower quality is a deliberate
        // bandwidth choice by whoever runs the channel, and overriding it would
        // spend someone else's upload.
        if self.kind == CodecKind::OpusMusic && index == 10 {
            table.max(Self::MUSIC_CEILING_BPS)
        } else {
            table
        }
    }

    /// The most a music packet can carry and still arrive.
    ///
    /// Arithmetic, not a preference. TeamSpeak sizes its voice transport for a
    /// 528-byte MTU, and measured against the real server a TS3 voice packet
    /// spends 44 bytes on its own header — which leaves 484 bytes of Opus per
    /// 20 ms frame, or 193 kbps. That is the ceiling on a direct connection; a
    /// packet one byte over is a packet the server drops, and the official
    /// client's connection info showed exactly that as outgoing loss over
    /// loopback, where the network cannot lose anything.
    ///
    /// **The real limit is whatever the listener's tunnel leaves.** The 528 is
    /// TeamSpeak's own assumption, and any encapsulation takes bytes out of it:
    /// PPPoE 8, GRE 24, IPsec 50, WireGuard 60, OpenVPN 69. Sizing for the
    /// direct path would work here and fail for anyone on a VPN, which is not a
    /// corner case worth 17 % more bitrate. At 164 kbps a packet is 454 bytes,
    /// which leaves 5 bytes under OpenVPN's 459-byte budget — small, but the
    /// arithmetic above is measured rather than modelled, so a few bytes of
    /// slack covers the difference between the model and a given tunnel.
    ///
    /// This is why the encoder runs CBR: with a variable rate the packet size is
    /// not knowable in advance, and the loud passages — the ones worth hearing —
    /// are the ones that cross the line. A fixed rate makes the check above a
    /// guarantee instead of an average.
    const MUSIC_CEILING_BPS: i32 = 164_000;

    fn wire(self) -> CodecType {
        self.kind.wire()
    }
}

/// The encoder plus the settings it was built with.
///
/// Kept together so a rebuild cannot leave the two disagreeing about whether
/// the frames are mono or stereo: the packet header and the sample layout both
/// depend on it.
struct EncoderSlot {
    encoder: Encoder,
    stereo: bool,
}

impl EncoderSlot {
    fn new(encoder: Encoder, stereo: bool) -> Self {
        EncoderSlot { encoder, stereo }
    }
}

/// Level gate deciding which captured frames are worth encoding.
///
/// A hard "peak above N" check clips word tails: the last 50 ms of a sentence
/// fall below the line and vanish. This mirrors the desktop/Android gate:
/// open above the configured level, stay open 3 dB lower, keep sending for 400 ms after
/// the level drops, and keep 300 ms of pre-speech frames so the onset is not
/// clipped when it opens.
struct VoiceGate {
    threshold_db: Option<i32>,
    active: bool,
    /// Frames below the close line while active, counted in 20 ms frames.
    below_frames: u32,
    pre_roll: VecDeque<Vec<i16>>,
}

impl VoiceGate {
    const HYSTERESIS_DB: f32 = 3.0;
    const HANGOVER_FRAMES: u32 = 20;
    const PRE_ROLL_FRAMES: usize = 15;

    fn new() -> Self {
        Self {
            threshold_db: Some(litespeak_client_base::handle::DEFAULT_VOLUME_GATE_DB),
            active: false,
            below_frames: 0,
            pre_roll: VecDeque::with_capacity(Self::PRE_ROLL_FRAMES),
        }
    }

    fn set_threshold(&mut self, threshold_db: Option<i32>) {
        if self.threshold_db != threshold_db {
            self.reset();
            self.threshold_db = threshold_db;
        }
    }

    fn configure(&mut self, threshold_db: Option<i32>, music: bool, skip_music: bool) {
        self.set_threshold(threshold_db.filter(|_| !(music && skip_music)));
    }

    /// Returns the frames to encode, in order; empty means stay silent.
    fn process(&mut self, frame: &[i16]) -> Vec<Vec<i16>> {
        let Some(threshold) = self.threshold_db else {
            return vec![frame.to_vec()];
        };
        let threshold = threshold as f32;
        let db = rms_db(frame);
        if !self.active {
            if db < threshold {
                self.push_pre_roll(frame);
                return Vec::new();
            }
            self.active = true;
            self.below_frames = 0;
            self.push_pre_roll(frame);
            return self.pre_roll.drain(..).collect();
        }
        if db >= threshold - Self::HYSTERESIS_DB {
            self.below_frames = 0;
            return vec![frame.to_vec()];
        }
        self.below_frames = self.below_frames.saturating_add(1);
        if self.below_frames < Self::HANGOVER_FRAMES {
            return vec![frame.to_vec()];
        }
        // Closed: this frame seeds the next pre-roll instead of disappearing.
        self.active = false;
        self.below_frames = 0;
        self.pre_roll.clear();
        self.push_pre_roll(frame);
        Vec::new()
    }

    fn push_pre_roll(&mut self, frame: &[i16]) {
        self.pre_roll.push_back(frame.to_vec());
        while self.pre_roll.len() > Self::PRE_ROLL_FRAMES {
            self.pre_roll.pop_front();
        }
    }

    fn reset(&mut self) {
        self.active = false;
        self.below_frames = 0;
        self.pre_roll.clear();
    }
}

fn rms_db(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return -120.0;
    }
    let energy: f64 = frame
        .iter()
        .map(|&sample| {
            let value = sample as f64;
            value * value
        })
        .sum();
    let rms = (energy / frame.len() as f64).sqrt();
    if rms <= 0.0 {
        -120.0
    } else {
        (20.0 * (rms / 32768.0).log10()) as f32
    }
}

/// Use the live gate on a local recording, rendering skipped frames as silence.
pub(crate) fn preview_volume_gate(samples: &mut [i16], threshold_db: i32) {
    use crate::handle::FRAME_SAMPLES;

    let mut gate = VoiceGate::new();
    gate.set_threshold(Some(threshold_db));
    for start in (0..samples.len()).step_by(FRAME_SAMPLES) {
        let end = (start + FRAME_SAMPLES).min(samples.len());
        let mut frame = [0; FRAME_SAMPLES];
        frame[..end - start].copy_from_slice(&samples[start..end]);
        let frames = gate.process(&frame);
        if frames.is_empty() {
            samples[start..end].fill(0);
        } else {
            let first = start - (frames.len() - 1) * FRAME_SAMPLES;
            for (output, input) in samples[first..end].chunks_mut(FRAME_SAMPLES).zip(frames) {
                output.copy_from_slice(&input[..output.len()]);
            }
        }
    }
}

/// Where a remote client sits relative to the listener.
///
/// The angle is a compass bearing in degrees: 0 is straight ahead, 90 is to the
/// right, 180 behind, 270 to the left. Distance is in the caller's own unit —
/// metres, tiles, whatever the shell draws — because only the ratio to
/// [`Position::FULL_VOLUME_DISTANCE`] matters for attenuation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub angle: f32,
    pub distance: f32,
}

impl Position {
    /// Inside this distance nothing is attenuated; beyond it the gain falls off.
    pub const FULL_VOLUME_DISTANCE: f32 = 1.0;
    /// At and beyond this distance a client is inaudible.
    pub const SILENT_DISTANCE: f32 = 8.0;

    /// The per-channel gains this position implies.
    ///
    /// Constant-power panning: `cos`/`sin` of the bearing rather than a linear
    /// fade, so a source crossing in front of the listener keeps the same
    /// perceived loudness instead of dipping in the middle. Distance is a linear
    /// falloff between the two bounds, which is what a small room sounds like;
    /// an inverse-square curve would make anyone a few metres away inaudible.
    pub fn gains(self) -> (f32, f32) {
        let distance_gain = if self.distance <= Self::FULL_VOLUME_DISTANCE {
            1.0
        } else if self.distance >= Self::SILENT_DISTANCE {
            0.0
        } else {
            let span = Self::SILENT_DISTANCE - Self::FULL_VOLUME_DISTANCE;
            1.0 - (self.distance - Self::FULL_VOLUME_DISTANCE) / span
        };

        // Bearing to a pan position in [-1, 1]: -1 hard left, 1 hard right.
        let pan = self.angle.to_radians().sin().clamp(-1.0, 1.0);
        // Equal-power: the two gains square to a constant, so the total energy
        // does not change as the source moves across the front.
        let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        let left = angle.cos() * distance_gain;
        let right = angle.sin() * distance_gain;
        (left, right)
    }
}

/// Adds positioned queues into the mix buffer with their pan and volume applied.
///
/// Split out of [`AudioEngine::tick`] because the tick needs a live decoder to
/// run at all, and the arithmetic is what can be wrong: an off-by-one in the
/// channel index swaps left and right, and applying the volume twice makes a
/// positioned client twice as loud as an unpositioned one at the same distance.
///
/// `samples` is interleaved stereo, so even indices are the left channel.
fn mix_panned(
    mix: &mut [f32],
    captured: &[(ClientId, Vec<f32>)],
    positions: &HashMap<ClientId, Position>,
    volumes: &HashMap<ClientId, f32>,
) {
    for (client, samples) in captured {
        let Some(position) = positions.get(client) else {
            continue;
        };
        let volume = volumes.get(client).copied().unwrap_or(1.0);
        let (left, right) = position.gains();
        for (index, sample) in samples.iter().enumerate().take(mix.len()) {
            let gain = if index % 2 == 0 { left } else { right };
            mix[index] += sample * gain * volume;
        }
    }
}

pub struct AudioEngine {
    /// The encoder and the channel codec it was built for.
    encoder: Option<EncoderSlot>,
    codec: Option<ChannelCodec>,
    handler: AudioHandler<ClientId>,
    /// Opus packet counter. Wraps on purpose: it is a `u16` on the wire.
    sequence: u16,
    enabled: bool,
    /// Linear capture gain, applied before the silence gate and the encoder.
    /// The shell sends raw PCM so every platform gets the same clipping.
    gain: f32,
    /// Linear playback volume per remote client. Stored separately because a
    /// client may be configured before its first packet creates a queue.
    volumes: HashMap<ClientId, f32>,
    /// Where each remote client sits relative to the listener, for 3D panning.
    ///
    /// Absent means "no position", which is the ordinary case: the mix stays
    /// centred and nothing is attenuated. Storing the position rather than a
    /// precomputed gain pair keeps the distance curve in one place and lets a
    /// client move without recomputing anything here.
    positions: HashMap<ClientId, Position>,
    /// Empty means ordinary channel talk.
    whisper: WhisperTargets,
    gate: VoiceGate,
    mix: Vec<f32>,
    /// The playback mix being written to disk, if a recording is running.
    ///
    /// Recording the playback side rather than the microphone is deliberate:
    /// the microphone is already available to any screen recorder, and a
    /// recording of only yourself says nothing about the conversation.
    recorder: Option<crate::recording::Recorder>,
}

impl AudioEngine {
    /// How much loss the encoder should prepare for, in percent.
    ///
    /// A hint to Opus's in-band FEC, which normally decides how much of the
    /// frame budget to spend on a redundant copy of the previous frame.
    ///
    /// Measured, it does nothing under CBR: at a fixed 164 kbps the payload is
    /// byte-identical whether the hint says 10 % or 25 %, and the packet stays
    /// 410 bytes either way. The redundancy is there — every packet differs
    /// from the same encoder's FEC-off output — but its size is set by the
    /// bitrate, not by this number. It is still passed because it costs
    /// nothing and matters the moment the encoder is not on CBR.
    const EXPECTED_LOSS_PERCENT: u8 = 10;

    pub fn new() -> Self {
        // The encoder is built for a voice channel and rebuilt when the
        // channel says otherwise; see `apply_channel_codec`. Starting at
        // Opus Voice is deliberate — a client that never syncs a channel
        // should still sound like a phone call rather than like nothing.
        let encoder = Self::build_encoder(ChannelCodec::default());
        AudioEngine {
            encoder: encoder.map(|e| EncoderSlot::new(e, false)),
            codec: None,
            handler: AudioHandler::new(),
            sequence: 0,
            enabled: true,
            gain: 1.0,
            volumes: HashMap::new(),
            positions: HashMap::new(),
            whisper: WhisperTargets::default(),
            gate: VoiceGate::new(),
            mix: vec![0.0; STEREO_FRAME_SAMPLES],
            recorder: None,
        }
    }

    /// Points the encoder at the channel's codec, rebuilding it when that
    /// changes.
    ///
    /// **This is where the codec lives, not in the shell.** The channel decides
    /// it: a voice channel is mono at 24 kbps and a music channel is stereo at
    /// up to 79 kbps, and the same client has to do both without being told
    /// which it is in. Rebuilding costs an encoder allocation, so it only
    /// happens when the values actually differ — which is on a channel move,
    /// not on a tick.
    pub fn apply_channel_codec(&mut self, codec: ChannelCodec) {
        if self.codec == Some(codec) {
            return;
        }
        let previous = self.codec;
        self.codec = Some(codec);
        self.encoder = Self::build_encoder(codec).map(|e| EncoderSlot::new(e, codec.stereo));

        // The sequence number is not reset: the far end tracks continuity
        // across a codec change the same way it does across a move.
        if previous.is_some() {
            log::info!(
                "Channel codec {} (quality {}), {} kbps {}",
                codec.kind.name(),
                codec.quality,
                codec.bitrate_bps() / 1000,
                if codec.stereo { "stereo" } else { "mono" }
            );
        }
    }

    fn build_encoder(codec: ChannelCodec) -> Option<Encoder> {
        let channels = if codec.stereo {
            Channels::Stereo
        } else {
            Channels::Mono
        };
        let application = if codec.stereo {
            // Music is not speech: the speech-tuned application spends its
            // bits on formants and discards the parts of a piano's spectrum
            // that make it sound like a piano.
            Application::Audio
        } else {
            Application::Voip
        };

        match Encoder::new(SampleRate::Hz48000, channels, application) {
            Ok(mut encoder) => {
                // The table's number is what the encoder wants, mono or stereo
                // alike. This was measured rather than assumed: `set_bitrate`
                // on a stereo encoder is easy to get wrong by a factor of two
                // in either direction, and the two errors look identical in
                // the logs — only the wire shows which way it went. At 79,200
                // the encoder produces 199 bytes per 20 ms frame, which is
                // 79.4 kbps; at half that it produces 38.9 kbps and at double
                // it produces 158.4 kbps, both exactly linear.
                if let Err(e) = encoder.set_bitrate(Bitrate::BitsPerSecond(codec.bitrate_bps())) {
                    log::warn!("Could not set the Opus bitrate: {e}");
                }

                // **Constant bitrate, because the transport drops big packets.**
                //
                // TeamSpeak sizes its voice transport for a 528-byte MTU and a
                // voice packet spends about 20 bytes on its own header, so an
                // Opus frame over ~508 bytes is a packet the server will not
                // deliver. VBR does not care: it spends whatever a passage
                // needs, and on dense music the loud frames cross that line.
                // Measured on a modern pop master at 158.4 kbps, 2 % of frames
                // exceeded it — and the official client's own connection info
                // for this bot showed 4.48 % outgoing loss over loopback, where
                // the network cannot lose anything.
                //
                // CBR fixes the budget per frame instead: the same 158.4 kbps
                // setting produces a flat 396 bytes, no frame over the line,
                // and the same total bandwidth. The cost is a little quality in
                // the passages VBR would have starved, which is a much better
                // trade than losing whole frames.
                //
                // Voice is left on VBR: its packets are far below the limit at
                // 45 kbps, and the constraint would only cost quality for
                // nothing.
                if codec.stereo {
                    if let Err(e) = encoder.set_vbr(false) {
                        log::warn!("Could not switch to constant bitrate: {e}");
                    }
                }

                // **In-band FEC, so a lost packet is a hole the far end can
                // fill instead of a gap it has to invent.**
                //
                // Opus can carry a lower-bitrate copy of the previous frame
                // inside the current one. When a packet goes missing the
                // receiver reconstructs it from its successor — and this works
                // with the official client and an unmodified server, because
                // the redundancy lives in the Opus payload: the server forwards
                // it like any other audio, and `tsclientlib` already calls the
                // decoder's FEC path when exactly one packet is missing.
                //
                // Under CBR this costs nothing in packet size, which was the
                // reason to check rather than assume: at 164 kbps the payload
                // is 410 bytes with FEC on and off, and every packet differs
                // from the FEC-off output, so the redundancy is real and the
                // budget is unchanged. Without CBR it would be paid for in
                // bytes, and those bytes would come out of the MTU margin.
                //
                // It does not rescue a burst — only the single-packet gap that
                // the next packet's redundancy covers. That is the common shape
                // of loss on a congested uplink, and the alternative for larger
                // gaps is concealment, which is what already happens.
                if let Err(e) = encoder.enable_inband_fec() {
                    log::warn!("Could not enable in-band FEC: {e}");
                }
                if let Err(e) = encoder.set_packet_loss_perc(Self::EXPECTED_LOSS_PERCENT) {
                    log::warn!("Could not set the expected loss: {e}");
                }
                Some(encoder)
            }
            Err(e) => {
                log::error!("No Opus encoder available; voice will not be sent: {e}");
                None
            }
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if !enabled {
            // A pre-roll captured before the mute must not be sent after it.
            self.gate.reset();
        }
        self.enabled = enabled;
        log::info!(
            "Voice transmit {}",
            if enabled { "enabled" } else { "muted" }
        );
    }

    /// Sets the capture gain. Clamped to the range the shells expose (20 %–400 %)
    /// so a bad value cannot blow the encoder input past the soft clip.
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = gain.clamp(0.2, 4.0);
        log::info!("Microphone gain {:.2}", self.gain);
    }

    /// 0.0 = silent, 1.0 = unchanged. Applied on top of the jitter queue's own
    /// volume, which stays at the client's server-side default.
    pub fn set_user_volume(&mut self, client: ClientId, volume: f32) {
        let volume = volume.clamp(0.0, 2.0);
        self.volumes.insert(client, volume);
        if let Some(queue) = self.handler.get_mut_queues().get_mut(&client) {
            queue.volume = volume;
        }
    }

    pub fn set_whisper_targets(&mut self, targets: WhisperTargets) {
        self.whisper = targets;
    }

    /// Places one client in the 3D field, or clears its position with `None`.
    ///
    /// A client with no position is mixed centred and unattenuated, which is
    /// also what happens when 3D sound is off: the map being empty is the same
    /// as the feature being disabled, so there is no separate switch to get out
    /// of sync with the positions.
    pub fn set_position(&mut self, client: ClientId, position: Option<Position>) {
        match position {
            Some(position) => {
                self.positions.insert(client, position);
            }
            None => {
                self.positions.remove(&client);
            }
        }
    }

    /// Clears every position, turning 3D sound off without touching volumes.
    pub fn clear_positions(&mut self) {
        self.positions.clear();
    }

    pub fn is_spatial(&self) -> bool {
        !self.positions.is_empty()
    }

    /// Starts writing the playback mix to `path`.
    ///
    /// Replaces a recording already in progress: two recorders writing the same
    /// tick would interleave, and a shell that starts twice means to restart.
    pub fn start_recording(&mut self, path: &std::path::Path) -> Result<PathBuf, String> {
        let recorder = crate::recording::Recorder::create(path)?;
        let path = recorder.path().to_path_buf();
        self.recorder = Some(recorder);
        log::info!("Recording to {}", path.display());
        Ok(path)
    }

    /// Stops the recording and patches its header. `None` when nothing was
    /// running, which is not an error: a stop on an idle session is a no-op.
    pub fn stop_recording(&mut self) -> Option<Result<(PathBuf, u64), String>> {
        self.recorder.take().map(|recorder| recorder.stop())
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Seconds recorded so far, or 0 when nothing is running.
    pub fn recording_seconds(&self) -> u64 {
        self.recorder
            .as_ref()
            .map_or(0, |recorder| recorder.seconds())
    }

    /// Where the recording is going, or empty when nothing is running.
    pub fn recording_path(&self) -> String {
        self.recorder
            .as_ref()
            .map(|recorder| recorder.path().to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// Encodes one 20 ms frame and sends it. With the gate on, silence is skipped.
    ///
    /// Returns whether a frame was sent, which is also the core's
    /// own "speaking" signal — the server never echoes our own voice back.
    pub fn transmit(
        &mut self,
        connection: &mut Connection,
        frame: &[i16],
        volume_gate: Option<i32>,
        skip_music_gate: bool,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        let scaled = scale_frame(frame, self.gain);
        // **The gate is a voice feature.** It exists to stop a silent
        // microphone from keeping the speaking indicator lit, and it costs
        // nothing on speech. On music it is actively harmful: every note onset
        // reopens it, and each reopening re-seeds the encoder, which then
        // spends its whole budget rebuilding a signal it had already described.
        // Measured on a piano recording, gating a music channel produced 140
        // kbps from a 79 kbps setting — the encoder was not misconfigured, it
        // was being restarted 44 times a second.
        //
        // Opus Music bypasses the gate by default to preserve the signal.
        let is_music = self.codec.is_some_and(|c| c.stereo);
        self.gate.configure(volume_gate, is_music, skip_music_gate);
        let gated: Vec<Vec<i16>>;
        let frames: Vec<&[i16]> = if self.gate.threshold_db.is_none() {
            vec![scaled.as_ref()]
        } else {
            gated = self.gate.process(scaled.as_ref());
            gated.iter().map(|frame| frame.as_slice()).collect()
        };
        if frames.is_empty() {
            return false;
        }
        let Some(slot) = self.encoder.as_mut() else {
            self.gate.reset();
            return false;
        };
        let stereo = slot.stereo;
        let codec = self.codec.unwrap_or_default().wire();

        let mut sent = false;
        let mut encoded = [0u8; 1500];
        // Reused across frames so a stereo channel does not allocate per
        // packet. Capture arrives mono from every shell, so the duplication
        // is this module's job.
        let mut interleaved: Vec<i16> = Vec::with_capacity(frame.len() * 2);

        for frame in frames.iter().copied() {
            let samples: &[i16] = if stereo {
                interleaved.clear();
                interleaved.reserve(frame.len() * 2);
                for &sample in frame.iter() {
                    interleaved.push(sample);
                    interleaved.push(sample);
                }
                &interleaved
            } else {
                frame
            };

            match slot.encoder.encode(samples, &mut encoded) {
                Ok(len) => {
                    let id = self.sequence;
                    self.sequence = self.sequence.wrapping_add(1);
                    for packet in outgoing_packets(&encoded[..len], id, &self.whisper, codec) {
                        if let Err(e) = connection.send_audio(packet) {
                            log::warn!("Sending audio failed: {e}");
                        }
                    }
                    sent = true;
                }
                Err(e) => log::warn!("Opus encode failed: {e}"),
            }
        }
        sent
    }

    /// Feeds one received packet into the jitter buffer and updates who is
    /// talking, so the UI can draw a speaking ring without a second timer.
    pub fn receive(&mut self, inner: &Arc<Inner>, packet: InAudioBuf) {
        // The sender is inside the packet, not next to it.
        let client = match packet.data().data() {
            AudioData::S2C { from, .. } => ClientId(*from),
            AudioData::S2CWhisper { from, .. } => ClientId(*from),
            _ => return,
        };
        if let Err(e) = self.handler.handle_packet(client, packet) {
            // Unsupported codec (CELT/Music modes) is normal on some servers.
            log::debug!("Ignoring audio packet from {}: {e}", client.0);
            return;
        }
        self.publish_talkers(inner);
    }

    /// Produces one playback frame per tick. Runs on a clock rather than on
    /// packet arrival so playback stays smooth when packets bunch up.
    pub fn tick(&mut self, inner: &Arc<Inner>) {
        // Apply configured volumes to queues that appeared after the setting.
        for (client, queue) in self.handler.get_mut_queues().iter_mut() {
            if let Some(volume) = self.volumes.get(client) {
                queue.volume = *volume;
            }
        }
        // `fill_buffer` fills up to `buf.len()` and does not clear it first.
        self.mix.iter_mut().for_each(|sample| *sample = 0.0);
        if !self.is_spatial() {
            // The common case: no 3D, so the handler's own mixing is enough and
            // nothing has to be panned.
            self.handler.fill_buffer(&mut self.mix);
        } else {
            // The handler merges each queue into the mix at its own volume and
            // the preprocessor hook is read-only, so a positioned queue is muted
            // for that merge and mixed back in here with its pan applied. The
            // handler still owns decoding, buffering and packet-loss handling.
            let muted: Vec<ClientId> = self
                .positions
                .keys()
                .filter(|client| self.handler.get_mut_queues().contains_key(client))
                .copied()
                .collect();
            for client in &muted {
                if let Some(queue) = self.handler.get_mut_queues().get_mut(client) {
                    queue.volume = 0.0;
                }
            }

            let mut captured: Vec<(ClientId, Vec<f32>)> = Vec::new();
            self.handler
                .fill_buffer_with_proc(&mut self.mix, |client, samples| {
                    if self.positions.contains_key(client) {
                        captured.push((*client, samples.to_vec()));
                    }
                });

            // Restore the volume the queue had, so the next tick and the
            // per-client volume setting are unaffected.
            for client in &muted {
                let volume = self.volumes.get(client).copied().unwrap_or(1.0);
                if let Some(queue) = self.handler.get_mut_queues().get_mut(client) {
                    queue.volume = volume;
                }
            }

            mix_panned(&mut self.mix, &captured, &self.positions, &self.volumes);
        }

        // Downmix L/R to the mono stream the phone plays. TS voice is mono to
        // begin with; the stereo split only exists inside the handler's decoder.
        let mut pcm = [0i16; FRAME_SAMPLES];
        for (index, slot) in pcm.iter_mut().enumerate() {
            let left = self.mix[index * 2];
            let right = self.mix[index * 2 + 1];
            let mono = (left + right) * 0.5;
            *slot = (mono.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        }
        inner.push_playback(&pcm);

        // The same frame the phone plays is what goes to disk, so a recording
        // sounds exactly like the call did. A write error ends the recording
        // rather than failing every tick: a full disk should not stop the voice.
        if let Some(recorder) = self.recorder.as_mut() {
            if let Err(e) = recorder.write(&pcm) {
                log::warn!("Recording stopped: {e}");
                self.recorder = None;
                inner.push_event(
                    crate::events::QueuedEvent::new("recording_stopped")
                        .str("reason", &e)
                        .bool("failed", true),
                );
            }
        }

        self.publish_talkers(inner);
    }

    fn publish_talkers(&self, inner: &Arc<Inner>) {
        let mut ids: Vec<i32> = self
            .handler
            .get_queues()
            .keys()
            .map(|id| id.0 as i32)
            .collect();
        ids.sort_unstable();
        inner.set_talking(ids);
    }
}

/// Applies capture gain before the silence gate and the encoder.
fn scale_frame(frame: &[i16], gain: f32) -> Cow<'_, [i16]> {
    if (gain - 1.0).abs() < f32::EPSILON {
        return Cow::Borrowed(frame);
    }
    Cow::Owned(
        frame
            .iter()
            .map(|&sample| soft_clip(sample as f32 * gain))
            .collect(),
    )
}

/// Soft-knee limiter: linear below half scale, smooth saturation above. The
/// same curve the Android reference applies, so a boosted microphone sounds
/// the same on every platform.
fn soft_clip(sample: f32) -> i16 {
    const LIMIT: f32 = i16::MAX as f32;
    let value = sample / LIMIT;
    let limited = if value > 0.5 {
        0.5 + 0.5 * (1.0 - 1.0 / (1.0 + (value - 0.5) * 2.0))
    } else if value < -0.5 {
        -(0.5 + 0.5 * (1.0 - 1.0 / (1.0 + (-value - 0.5) * 2.0)))
    } else {
        value
    };
    (limited.clamp(-1.0, 1.0) * LIMIT) as i16
}

/// One encoded frame as the outgoing packets it becomes. Empty targets are
/// ordinary channel voice; a mixed target list fans out one packet per group
/// plus one packet carrying the client/channel lists.
fn outgoing_packets(
    encoded: &[u8],
    id: u16,
    targets: &WhisperTargets,
    codec: CodecType,
) -> Vec<OutPacket> {
    if targets.is_empty() {
        return vec![OutAudio::new(&AudioData::C2S {
            id,
            codec,
            data: encoded,
        })];
    }

    let mut packets = Vec::new();
    if !targets.clients.is_empty() || !targets.channels.is_empty() {
        packets.push(OutAudio::new(&AudioData::C2SWhisper {
            id,
            codec,
            channels: targets.channels.clone(),
            clients: targets.clients.clone(),
            data: encoded,
        }));
    }
    for (whisper_type, target, target_id) in &targets.groups {
        packets.push(OutAudio::new(&AudioData::C2SWhisperNew {
            id,
            codec,
            whisper_type: *whisper_type,
            target: *target,
            target_id: *target_id,
            data: encoded,
        }));
    }
    packets
}

#[cfg(test)]
mod tests {
    use super::*;
    use tsproto_packets::packets::PacketType;

    #[test]
    fn a_source_dead_ahead_is_centred_and_full_volume() {
        let (left, right) = Position {
            angle: 0.0,
            distance: 0.5,
        }
        .gains();
        // Equal-power panning puts a centred source at 1/sqrt(2) per channel, so
        // the pair squares to 1 and the loudness matches a hard-panned source.
        assert!((left - right).abs() < 1e-6, "{left} vs {right}");
        assert!((left * left + right * right - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_source_to_the_right_is_louder_on_the_right() {
        let (left, right) = Position {
            angle: 90.0,
            distance: 0.5,
        }
        .gains();
        assert!(right > left, "right {right} should exceed left {left}");
        assert!(left < 1e-5, "the left channel should be silent, got {left}");
    }

    #[test]
    fn a_source_to_the_left_is_louder_on_the_left() {
        let (left, right) = Position {
            angle: 270.0,
            distance: 0.5,
        }
        .gains();
        assert!(left > right, "left {left} should exceed right {right}");
        assert!(
            right < 1e-5,
            "the right channel should be silent, got {right}"
        );
    }

    #[test]
    fn distance_attenuates_and_ends_silent() {
        let near = Position {
            angle: 0.0,
            distance: Position::FULL_VOLUME_DISTANCE,
        }
        .gains();
        let far = Position {
            angle: 0.0,
            distance: Position::SILENT_DISTANCE,
        }
        .gains();
        assert!(near.0 > far.0, "near should be louder than far");
        assert_eq!(far, (0.0, 0.0));

        // Inside the full-volume radius nothing is attenuated.
        let inside = Position {
            angle: 0.0,
            distance: 0.0,
        }
        .gains();
        assert!((inside.0 - near.0).abs() < 1e-6);
    }

    /// A positioned queue reaches the mix with its gains applied, and the two
    /// channels land on the right side.
    #[test]
    fn a_right_handed_source_lands_louder_in_the_right_channel() {
        let mut mix = vec![0.0f32; 8];
        // Four stereo frames of the same value, so every left slot and every
        // right slot should come out identical within its channel.
        let samples: Vec<f32> = vec![1.0; 8];
        let mut positions = HashMap::new();
        positions.insert(
            ClientId(1),
            Position {
                angle: 90.0,
                distance: 0.5,
            },
        );

        mix_panned(
            &mut mix,
            &[(ClientId(1), samples)],
            &positions,
            &HashMap::new(),
        );

        for (index, value) in mix.iter().enumerate() {
            if index % 2 == 0 {
                assert!(*value < 1e-5, "left slot {index} should be silent: {value}");
            } else {
                assert!(*value > 0.99, "right slot {index} should be full: {value}");
            }
        }
    }

    /// Volume multiplies on top of the pan and is applied exactly once.
    #[test]
    fn volume_scales_the_panned_mix_once() {
        let samples = vec![1.0f32; 8];
        let mut positions = HashMap::new();
        positions.insert(
            ClientId(1),
            Position {
                angle: 0.0,
                distance: 0.0,
            },
        );
        let mut volumes = HashMap::new();
        volumes.insert(ClientId(1), 0.5);

        let mut mix = vec![0.0f32; 8];
        mix_panned(
            &mut mix,
            &[(ClientId(1), samples.clone())],
            &positions,
            &volumes,
        );

        // Centred at 0.5 volume: each channel is 1/sqrt(2) * 0.5.
        let expected = std::f32::consts::FRAC_1_SQRT_2 * 0.5;
        for value in &mix {
            assert!(
                (value - expected).abs() < 1e-5,
                "expected {expected}, got {value}"
            );
        }
    }

    /// A client with no position is not touched by the panned path: the caller
    /// only captures positioned queues, and this is the guard that keeps a
    /// stray entry from being added twice.
    #[test]
    fn an_unpositioned_client_contributes_nothing_here() {
        let samples = vec![1.0f32; 8];
        let mut mix = vec![0.0f32; 8];
        mix_panned(
            &mut mix,
            &[(ClientId(9), samples)],
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(mix.iter().all(|value| *value == 0.0));
    }

    /// Two positioned clients add up rather than replacing one another.
    #[test]
    fn two_sources_sum_in_the_mix() {
        let mut positions = HashMap::new();
        positions.insert(
            ClientId(1),
            Position {
                angle: 0.0,
                distance: 0.0,
            },
        );
        positions.insert(
            ClientId(2),
            Position {
                angle: 0.0,
                distance: 0.0,
            },
        );
        let samples = vec![1.0f32; 4];
        let mut mix = vec![0.0f32; 4];
        mix_panned(
            &mut mix,
            &[(ClientId(1), samples.clone()), (ClientId(2), samples)],
            &positions,
            &HashMap::new(),
        );

        // Each contributes 1/sqrt(2) per channel, so the sum is twice that.
        let expected = 2.0 * std::f32::consts::FRAC_1_SQRT_2;
        for value in &mix {
            assert!((value - expected).abs() < 1e-5, "got {value}");
        }
    }

    #[test]
    fn a_bearing_past_a_full_turn_still_pans_sanely() {
        // 450 degrees is 90 degrees plus a full turn; the result must match 90.
        let a = Position {
            angle: 450.0,
            distance: 0.5,
        }
        .gains();
        let b = Position {
            angle: 90.0,
            distance: 0.5,
        }
        .gains();
        assert!((a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5);
    }

    #[test]
    fn unity_gain_does_not_touch_the_samples() {
        let frame = [0i16, 1000, -1000, i16::MAX];
        assert_eq!(scale_frame(&frame, 1.0).as_ref(), frame);
    }

    #[test]
    fn a_boosted_loud_sample_is_soft_limited_not_wrapped() {
        let scaled = scale_frame(&[i16::MAX], 4.0);
        assert!(scaled[0] > 0);
        assert!(scaled[0] < i16::MAX);
    }

    #[test]
    fn ordinary_talk_is_one_channel_packet() {
        let packets = outgoing_packets(
            &[1, 2, 3],
            7,
            &WhisperTargets::default(),
            CodecType::OpusVoice,
        );
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].header().packet_type(), PacketType::Voice);
    }

    #[test]
    fn whisper_targets_fan_out_one_packet_per_destination_group() {
        let targets = WhisperTargets {
            clients: vec![4],
            channels: vec![5],
            groups: vec![(0, 0, 6), (1, 1, 7)],
        };
        let packets = outgoing_packets(&[1, 2, 3], 7, &targets, CodecType::OpusVoice);
        assert_eq!(packets.len(), 3);
        assert!(
            packets
                .iter()
                .all(|p| p.header().packet_type() == PacketType::VoiceWhisper)
        );
    }
    fn level(amplitude: i16) -> Vec<i16> {
        vec![amplitude; 16]
    }

    #[test]
    fn volume_gate_threshold_and_bypass_reset_buffered_frames() {
        let mut gate = VoiceGate::new();
        let quiet = level(150);
        assert!(gate.process(&quiet).is_empty());
        gate.set_threshold(Some(-55));
        assert_eq!(gate.process(&quiet), vec![quiet.clone()]);
        gate.set_threshold(Some(-30));
        assert!(gate.process(&quiet).is_empty());
        gate.set_threshold(None);
        assert_eq!(gate.process(&quiet), vec![quiet.clone()]);
        gate.set_threshold(Some(-45));
        assert!(gate.process(&quiet).is_empty());
        assert_eq!(gate.pre_roll.len(), 1);
    }

    #[test]
    fn volume_gate_in_music_uses_the_bypass_setting() {
        let mut gate = VoiceGate::new();
        let quiet = level(150);
        gate.configure(Some(-45), true, true);
        assert_eq!(gate.process(&quiet), vec![quiet.clone()]);
        gate.configure(Some(-45), true, false);
        assert!(gate.process(&quiet).is_empty());
        gate.configure(None, true, false);
        assert_eq!(gate.process(&quiet), vec![quiet.clone()]);
        gate.configure(Some(-45), false, true);
        assert!(gate.process(&quiet).is_empty());
    }

    #[test]
    fn preview_gate_preserves_timing_and_restores_the_live_pre_roll() {
        use crate::handle::FRAME_SAMPLES;

        let mut samples = vec![120; 20 * FRAME_SAMPLES];
        samples.extend(std::iter::repeat_n(4000, FRAME_SAMPLES));
        samples.extend(std::iter::repeat_n(120, 123));
        let original = samples.clone();
        preview_volume_gate(&mut samples, -45);

        let restored_from = (21 - VoiceGate::PRE_ROLL_FRAMES) * FRAME_SAMPLES;
        assert_eq!(samples.len(), original.len());
        assert!(samples[..restored_from].iter().all(|&sample| sample == 0));
        assert_eq!(samples[restored_from..], original[restored_from..]);
    }

    #[test]
    fn gate_stays_closed_and_keeps_a_bounded_pre_roll() {
        let mut gate = VoiceGate::new();
        // 150/32768 is about -46.8 dBFS, below the -45 dB opening line.
        for _ in 0..40 {
            assert!(gate.process(&level(150)).is_empty());
        }
        assert_eq!(gate.pre_roll.len(), VoiceGate::PRE_ROLL_FRAMES);
    }

    #[test]
    fn gate_flushes_the_pre_roll_when_voice_starts() {
        let mut gate = VoiceGate::new();
        for _ in 0..3 {
            assert!(gate.process(&level(0)).is_empty());
        }
        let sent = gate.process(&level(8000));
        assert_eq!(sent.len(), 4);
        assert!(gate.pre_roll.is_empty());
        assert!(gate.active);
    }

    #[test]
    fn gate_holds_through_the_hangover_then_closes() {
        let mut gate = VoiceGate::new();
        assert_eq!(gate.process(&level(8000)).len(), 1);
        // Around -46.8 dBFS: below the opening line, above the closing one.
        assert_eq!(gate.process(&level(150)).len(), 1);
        for _ in 0..VoiceGate::HANGOVER_FRAMES - 1 {
            assert_eq!(gate.process(&level(0)).len(), 1);
        }
        assert!(gate.process(&level(0)).is_empty());
        assert!(!gate.active);
        // The closing frame seeds the next pre-roll.
        assert_eq!(gate.pre_roll.len(), 1);
    }

    #[test]
    fn gate_starts_the_next_phrase_with_its_pre_roll() {
        let mut gate = VoiceGate::new();
        gate.process(&level(8000));
        for _ in 0..VoiceGate::HANGOVER_FRAMES {
            gate.process(&level(0));
        }
        // Stay silent long enough for the pre-roll to fill up again.
        for _ in 0..VoiceGate::PRE_ROLL_FRAMES * 2 {
            gate.process(&level(0));
        }
        let sent = gate.process(&level(8000));
        assert_eq!(sent.len(), VoiceGate::PRE_ROLL_FRAMES);
    }

    /// Voice follows the official table exactly: those numbers come from the
    /// client SDK and the server's bandwidth accounting is built on them, so a
    /// client that drifts makes its own audio the odd one out in the channel.
    #[test]
    fn voice_follows_the_official_table() {
        let top = ChannelCodec {
            kind: CodecKind::OpusVoice,
            quality: 10,
            stereo: false,
        };
        assert_eq!(top.bitrate_bps(), 45_056);

        // Quality 5 is the client's default and the value the old hardcoded
        // 24 kbps was copied from.
        let default = ChannelCodec {
            kind: CodecKind::OpusVoice,
            quality: 5,
            stereo: false,
        };
        assert_eq!(default.bitrate_bps(), 24_576);

        let lowest = ChannelCodec {
            kind: CodecKind::OpusVoice,
            quality: 0,
            stereo: false,
        };
        assert_eq!(lowest.bitrate_bps(), 4_096);

        // Out of range, which a broken server or a future quality step could
        // produce, clamps rather than indexing past the table.
        let clamped = ChannelCodec {
            kind: CodecKind::OpusVoice,
            quality: 99,
            stereo: false,
        };
        assert_eq!(clamped.bitrate_bps(), 45_056);
    }

    /// The top music quality is the one place the table is a floor rather than
    /// the answer: the official 79.2 kbps is sized for a 528-byte transport,
    /// and this client lifts it as far as a packet can still fit. Below the top
    /// the channel's own choice wins.
    #[test]
    fn only_top_quality_music_is_lifted_above_the_table() {
        let top = ChannelCodec {
            kind: CodecKind::OpusMusic,
            quality: 10,
            stereo: true,
        };
        assert_eq!(top.bitrate_bps(), ChannelCodec::MUSIC_CEILING_BPS);
        assert!(
            top.bitrate_bps() > 79_200,
            "the ceiling must actually be above the official table"
        );

        // One step down is a deliberate bandwidth choice and is left alone.
        let nine = ChannelCodec {
            kind: CodecKind::OpusMusic,
            quality: 9,
            stereo: true,
        };
        assert_eq!(nine.bitrate_bps(), 72_000);

        let lowest = ChannelCodec {
            kind: CodecKind::OpusMusic,
            quality: 0,
            stereo: true,
        };
        assert_eq!(lowest.bitrate_bps(), 7_200);
    }

    /// The ceiling has to keep a 20 ms packet inside the transport.
    ///
    /// TeamSpeak assumes a 528-byte MTU. A stereo Opus frame at this bitrate
    /// averages 400 bytes, and a voice packet adds about 20 — so the check is
    /// that the *average* packet leaves real headroom for VBR, because the
    /// measurement that produced this number showed packets near the budget
    /// arriving as silence while packets under it arrived intact.
    #[test]
    fn the_music_ceiling_fits_through_a_tunnel() {
        // Every number here was measured, and each one is a place the budget
        // leaks: the encoder spends what the bitrate says, the TS3 header costs
        // 44 bytes (396-byte payloads arrived as 440-byte packets), and
        // TeamSpeak assumes a 528-byte MTU.
        let payload = ChannelCodec::MUSIC_CEILING_BPS as f64 / 8.0 / 50.0;
        let ts3_header = 44.0;
        let packet = payload + ts3_header;
        let mtu = 528.0;

        assert!(
            packet <= mtu,
            "a {packet:.0} B packet does not fit the {mtu:.0} B MTU"
        );

        // The point of the margin is not the direct path, it is the listener on
        // a VPN. OpenVPN is the widest common encapsulation at 69 bytes, and if
        // the packet does not fit through that then the ceiling is only valid
        // for some of the people listening.
        let openvpn_budget = mtu - 69.0;
        assert!(
            packet <= openvpn_budget,
            "a {packet:.0} B packet exceeds the {openvpn_budget:.0} B left by OpenVPN"
        );
    }

    /// A channel names its codec as a string in the snapshot, and the stereo
    /// flag is the codec's, not something the caller passes.
    #[test]
    fn a_channel_name_resolves_to_the_codec_it_means() {
        let music = ChannelCodec::from_channel("opus_music", 7);
        assert_eq!(music.kind, CodecKind::OpusMusic);
        assert!(music.stereo);

        let voice = ChannelCodec::from_channel("opus_voice", 5);
        assert_eq!(voice.kind, CodecKind::OpusVoice);
        assert!(!voice.stereo);

        // Codecs this client cannot encode fall back to voice rather than
        // sending a header it cannot fill.
        let speex = ChannelCodec::from_channel("speex_wideband", 10);
        assert_eq!(speex.kind, CodecKind::OpusVoice);
        assert!(!speex.stereo);
    }

    /// The header has to name the same codec the payload was encoded with.
    /// Sending mono Opus under an `OpusMusic` header makes every listener
    /// decode it as stereo.
    #[test]
    fn the_packet_header_names_the_codec_that_was_used() {
        let music = ChannelCodec::from_channel("opus_music", 10);
        assert_eq!(music.wire(), CodecType::OpusMusic);
        let voice = ChannelCodec::from_channel("opus_voice", 5);
        assert_eq!(voice.wire(), CodecType::OpusVoice);

        // The header byte the packet actually carries. `OutAudio` writes the
        // codec as a big-endian u16 after the sequence id, so the bytes are
        // checked here rather than through a getter that does not exist.
        let packets = outgoing_packets(&[1, 2, 3], 7, &WhisperTargets::default(), music.wire());
        let bytes = packets[0].data();
        // `data()` is the whole packet: the transport header tsproto builds
        // (14 bytes for an unencrypted C2S voice packet), then the sequence id
        // and the codec byte, then the payload. Only the last three are this
        // module's, so the assertion is about those.
        assert_eq!(
            &bytes[14..],
            &[7, 5, 1, 2, 3],
            "codec byte not 5 (OpusMusic)"
        );
    }
}

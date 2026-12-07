//! A client that joins a server and plays a file into its channel.
//!
//! It exists to answer one question: can another client *hear* this library? A
//! voice client's bugs are mostly in the path between the microphone and the
//! far end — capture rate, framing, packet pacing, codec — and none of that can
//! be tested by reading snapshots. A bot that speaks a known file makes the far
//! end either audible or not.
//!
//! The audio is fed at real time. `audio_write` queues PCM and the session sends
//! it on its own clock; pushing the whole file at once would fill the queue and
//! then play out as fast as the network allows, which is not what a listener
//! hears from a person talking.
//!
//! ```
//! cargo run -p litespeak-music-bot -- 127.0.0.1:9987 [audio-file] [nickname]
//! ```
//!
//! The file is optional: with no argument it plays the bundled Bach aria, which
//! is a clean studio recording rather than the noisy period pressing that used
//! to be here. Testing a voice path for distortion needs a source that has none
//! of its own.

use std::io::Read;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use litespeak_client::{Session, SessionConfig};

/// The rate the session's capture side expects: 48 kHz, mono, signed 16-bit.
const SAMPLE_RATE: u32 = 48_000;

/// What plays when no file is given.
///
/// Bach's Goldberg Variations, the Aria, played by Kimiko Ishizaka (Teldex
/// Studio, Berlin, 2012, CC0). Chosen over the period recording that came
/// before because its noise floor is around -65 LUFS: anything audible under
/// the music is the path, not the source.
const DEFAULT_TRACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/audio/goldberg-aria.mp3");

fn main() {
    let mut args = std::env::args().skip(1);
    let address = match args.next() {
        Some(value) => value,
        None => {
            eprintln!("usage: music-bot <host:port> [audio-file] [nickname]");
            std::process::exit(2);
        }
    };
    let file = args.next().unwrap_or_else(|| DEFAULT_TRACK.to_string());
    let nickname = args.next().unwrap_or_else(|| "MusicBot".to_string());

    // Decode first: a bad file should fail before the bot appears on the server
    // and has to be kicked out again.
    eprintln!("decoding {file}…");
    let pcm = match decode(&file) {
        Ok(samples) => samples,
        Err(message) => {
            eprintln!("could not decode {file}: {message}");
            std::process::exit(1);
        }
    };
    let seconds = pcm.len() as f64 / SAMPLE_RATE as f64;
    eprintln!(
        "{} samples, {:.1} seconds at {} Hz",
        pcm.len(),
        seconds,
        SAMPLE_RATE
    );

    let config = SessionConfig {
        address,
        nickname,
        ..SessionConfig::default()
    };
    let session = match Session::connect(config) {
        Ok(session) => session,
        Err(message) => {
            eprintln!("could not connect: {message}");
            std::process::exit(1);
        }
    };
    eprintln!("connected; waiting for the session to come up…");

    // The connection is not usable the moment `connect` returns: the handshake
    // finishes on the session's own thread. Pushing samples before that only
    // fills a queue that is dropped when the session starts.
    if !wait_until_connected(&session, Duration::from_secs(20)) {
        eprintln!("the session did not come up");
        std::process::exit(1);
    }
    eprintln!("playing");

    play(&session, &pcm);

    eprintln!("finished; leaving");
    session.disconnect();
    // The socket closes on the session's thread, and dropping the handle first
    // would cut it off mid-write.
    thread::sleep(Duration::from_millis(800));
}

/// Decodes any file ffmpeg understands into the session's sample format.
///
/// ffmpeg rather than a decoder in the tree: this is a test tool, and the point
/// is to produce audio, not to prove a decoder. `-f s16le` with a mono 48 kHz
/// output is exactly what `audio_write` takes.
fn decode(path: &str) -> Result<Vec<i16>, String> {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            path,
            "-f",
            "s16le",
            "-acodec",
            "pcm_s16le",
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not run ffmpeg: {error}"))?;

    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("ffmpeg produced no output")?
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read ffmpeg's output: {error}"))?;

    let output = child
        .wait_with_output()
        .map_err(|error| format!("ffmpeg did not finish: {error}"))?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(text.trim().to_string());
    }
    if bytes.is_empty() {
        return Err("the file decoded to nothing".to_string());
    }

    // Little-endian pairs, which is what `pcm_s16le` writes.
    Ok(bytes
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

/// Waits for the handshake to finish.
///
/// `snapshot().connected` is the only signal the core exposes for it, and it
/// flips when the server has accepted the client and the channel list is in.
fn wait_until_connected(session: &Session, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if session.snapshot().connected {
            return true;
        }
        thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Feeds the samples in real time, a frame at a time.
///
/// The queue is written in small blocks on a fixed clock rather than in one
/// call. A single call would hand the whole file to the sender, which would then
/// transmit it as fast as the network allows — the listener would hear the file
/// played at many times its speed.
fn play(session: &Session, samples: &[i16]) {
    // 20 ms of audio per step: short enough that the sender always has something
    // to transmit, long enough that the thread is not spinning.
    let block = (SAMPLE_RATE / 50) as usize;
    let step = Duration::from_millis(20);
    let started = Instant::now();

    for (index, chunk) in samples.chunks(block).enumerate() {
        // Wait for this chunk's place in the timeline rather than sleeping a
        // fixed amount: sleep accumulates error, and a long file would drift.
        let due = step * index as u32;
        let now = started.elapsed();
        if due > now {
            thread::sleep(due - now);
        }
        session.audio_write(chunk);
    }

    // Let the last frames leave before the caller disconnects.
    thread::sleep(Duration::from_millis(300));
}

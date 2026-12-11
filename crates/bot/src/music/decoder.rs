//! Streaming PCM decoding.
//!
//! The old music plugin decoded a whole file into a `Vec<i16>` before playing
//! it. That works for a local track and fails for everything else: a stream
//! would never finish decoding, and a long file would sit in memory whole.
//!
//! A [`Decoder`] owns a child process, converts its stdout to 48 kHz mono s16
//! PCM and hands the samples over a bounded channel. The bot loop takes one
//! block per tick, so the queue between the two is at most a couple of seconds
//! of audio. Cancelling kills the child, which is what makes `!skip` and
//! `!stop` immediate rather than "the download finishes first".

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::config::MusicConfig;

/// The rate the session's capture side expects: 48 kHz, mono, signed 16-bit.
pub const SAMPLE_RATE: u32 = 48_000;

/// One block of audio, in samples.
pub type Block = Vec<i16>;

/// A running decoder.
///
/// Dropping it stops the process. The channel is bounded, so a decoder that
/// outruns the player blocks instead of buffering without limit.
pub struct Decoder {
    samples: Receiver<Block>,
    cancel: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
}

impl Decoder {
    /// Starts a child process and streams its stdout as PCM blocks.
    ///
    /// `args` is the full command line except the program itself. The program
    /// is looked up in `PATH`; nothing is passed through a shell, so a source
    /// string cannot become a shell command.
    pub fn spawn(program: &str, args: &[String]) -> Result<Decoder, String> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not run {program}: {error}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or("the decoder produced no output")?;
        let stderr = child.stderr.take();

        let (sender, receiver) = sync_channel::<Block>(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let child_slot = Arc::new(Mutex::new(Some(child)));

        let worker_cancel = Arc::clone(&cancel);
        let worker_child = Arc::clone(&child_slot);
        thread::spawn(move || {
            let mut stdout = stdout;
            let mut pending: Vec<u8> = Vec::new();
            let mut buffer = [0u8; 8192];
            loop {
                if worker_cancel.load(Ordering::SeqCst) {
                    break;
                }
                match stdout.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        pending.extend_from_slice(&buffer[..read]);
                        let usable = pending.len() - (pending.len() % 2);
                        let samples: Vec<i16> = pending[..usable]
                            .chunks_exact(2)
                            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                            .collect();
                        pending.drain(..usable);
                        if samples.is_empty() {
                            continue;
                        }
                        for block in samples.chunks(block_size()) {
                            if sender.send(block.to_vec()).is_err() {
                                // The player is gone; stop decoding.
                                break;
                            }
                        }
                    }
                }
            }
            // A decoder that failed usually says why on stderr. The text is
            // only useful while nobody is listening to the channel, so it is
            // dropped rather than blocking the worker.
            if let Some(mut stderr) = stderr {
                let _ = stderr.read_to_end(&mut Vec::new());
            }
            kill(&worker_child);
        });

        Ok(Decoder {
            samples: receiver,
            cancel,
            child: child_slot,
        })
    }

    /// Takes the next block, if the decoder has produced one.
    pub fn try_next(&self) -> Option<Block> {
        self.samples.try_recv().ok()
    }

    /// Stops the decoder and kills its process.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        kill(&self.child);
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn kill(slot: &Arc<Mutex<Option<Child>>>) {
    let mut guard = slot.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(mut child) = guard.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The block size the player writes per tick: 20 ms at 48 kHz.
pub fn block_size() -> usize {
    (SAMPLE_RATE / 50) as usize
}

/// Builds the `ffmpeg` command line that turns a source into the session's
/// sample format.
pub fn ffmpeg_args(source: &str, max_seconds: u64, extra: &[String]) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-nostdin".to_string(),
        "-v".to_string(),
        "error".to_string(),
    ];
    if let Some(position) = extra.iter().position(|value| value == "--") {
        args.extend(extra[..position].iter().cloned());
        args.push("-i".to_string());
        args.push("pipe:0".to_string());
    } else {
        args.push("-i".to_string());
        args.push(source.to_string());
    }
    args.extend([
        "-t".to_string(),
        max_seconds.to_string(),
        "-f".to_string(),
        "s16le".to_string(),
        "-acodec".to_string(),
        "pcm_s16le".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        SAMPLE_RATE.to_string(),
        "-".to_string(),
    ]);
    args
}

/// The `ffmpeg` program name. Overridable so a deployment can point at a
/// different build.
pub fn ffmpeg_program(config: &MusicConfig) -> &str {
    if config.ffmpeg.is_empty() {
        "ffmpeg"
    } else {
        &config.ffmpeg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_ends_in_the_session_sample_format() {
        let args = ffmpeg_args("song.mp3", 600, &[]);
        assert_eq!(args[0], "-nostdin");
        assert!(args.windows(2).any(|pair| pair == ["-i", "song.mp3"]));
        assert!(args.windows(2).any(|pair| pair == ["-ac", "1"]));
        assert!(args.windows(2).any(|pair| pair == ["-ar", "48000"]));
        assert!(args.windows(2).any(|pair| pair == ["-f", "s16le"]));
        assert_eq!(args.last().unwrap(), "-");
    }

    #[test]
    fn a_piped_source_is_read_from_stdin() {
        let args = ffmpeg_args(
            "ignored",
            60,
            &["-f".to_string(), "mp3".to_string(), "--".to_string()],
        );
        assert!(args.windows(2).any(|pair| pair == ["-i", "pipe:0"]));
        assert!(!args.windows(2).any(|pair| pair == ["-i", "ignored"]));
    }
}

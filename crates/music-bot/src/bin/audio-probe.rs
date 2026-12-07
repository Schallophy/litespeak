//! Listens to a channel and reports whether any audio actually arrives.
//!
//! The counterpart to `music-bot`: one client speaks a known file, this one
//! reports what came back. Neither can answer the question alone — a bot that
//! claims to be playing proves nothing if nobody can hear it.
//!
//! ```
//! cargo run -p litespeak-music-bot --bin audio-probe -- 127.0.0.1:9987 12
//! ```

use std::thread;
use std::time::{Duration, Instant};

use litespeak_client::{Session, SessionConfig};

fn main() {
    let mut args = std::env::args().skip(1);
    let address = args.next().unwrap_or_else(|| "127.0.0.1:9987".to_string());
    let seconds: u64 = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12);
    let nickname = args.next().unwrap_or_else(|| "Probe".to_string());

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

    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if session.snapshot().connected {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !session.snapshot().connected {
        eprintln!("the session did not come up");
        std::process::exit(1);
    }
    eprintln!("listening for {seconds} seconds…");

    // Read at the rate the playback side is drained in a shell, so the queue is
    // emptied the way a real client empties it.
    let mut buffer = vec![0i16; 960]; // 20 ms at 48 kHz
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut total = 0usize;
    let mut loudest = 0i16;
    let mut non_silent_blocks = 0usize;
    let mut blocks = 0usize;

    while Instant::now() < deadline {
        let read = session.audio_read(&mut buffer);
        blocks += 1;
        if read > 0 {
            total += read;
            let peak = buffer[..read].iter().map(|s| s.abs()).max().unwrap_or(0);
            if peak > loudest {
                loudest = peak;
            }
            if peak > 50 {
                non_silent_blocks += 1;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }

    let seconds_of_audio = total as f64 / 48_000.0;
    println!("blocks read:      {blocks}");
    println!("samples received: {total} ({seconds_of_audio:.2} s of audio)");
    println!("non-silent blocks: {non_silent_blocks}");
    println!(
        "loudest sample:   {loudest} ({:.3} of full scale)",
        loudest as f64 / 32767.0
    );
    println!(
        "verdict: {}",
        if non_silent_blocks > 10 {
            "audio arrived"
        } else if total > 0 {
            "audio arrived but was silent"
        } else {
            "no audio arrived"
        }
    );

    session.disconnect();
    thread::sleep(Duration::from_millis(500));
}

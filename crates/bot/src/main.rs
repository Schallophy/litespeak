//! Resident bot supervisor.
//!
//! One process owns one TeamSpeak session. Network failures are retried in
//! process; the service manager only has to restart a crashed process.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use litespeak_bot::{BotCore, Config, LiveSession};
use log::{error, info, warn};

fn main() {
    let mut config_path = PathBuf::from("bot.toml");
    let mut check_config = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => {
                config_path = args.next().map(PathBuf::from).unwrap_or_else(|| {
                    eprintln!("--config needs a path");
                    std::process::exit(2);
                });
            }
            "--check-config" => check_config = true,
            "-h" | "--help" => {
                println!(
                    "usage: litespeak-bot [--config <bot.toml>] [--check-config]\n\
                     \n  --config        configuration file (default: bot.toml)\n  \
                     --check-config  parse and validate, then exit"
                );
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }

    let config = match Config::load(&config_path) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    init_logging(&config);
    if check_config {
        println!(
            "config ok: {} · permissions {} · plugins {}",
            config.bot.address,
            config.permission_mode(),
            plugin_names(&config)
        );
        return;
    }

    let shutdown = Arc::new(AtomicBool::new(false));
    let reload = Arc::new(AtomicBool::new(false));
    if let Err(error) = install_signals(&shutdown, &reload) {
        error!("could not install signal handlers: {error}");
        std::process::exit(1);
    }

    if let Err(error) = run(config, shutdown, reload) {
        error!("{error}");
        std::process::exit(1);
    }
}

fn init_logging(config: &Config) {
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| config.bot.log_level.clone());
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();
}

fn plugin_names(config: &Config) -> String {
    let mut names = Vec::new();
    if config.plugins.info {
        names.push("info");
    }
    if config.plugins.music {
        names.push("music");
    }
    if config.plugins.moderation {
        names.push("moderation");
    }
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(",")
    }
}

fn install_signals(shutdown: &Arc<AtomicBool>, reload: &Arc<AtomicBool>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        signal_hook::flag::register(signal_hook::consts::SIGINT, Arc::clone(shutdown))?;
        signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(shutdown))?;
        signal_hook::flag::register(signal_hook::consts::SIGHUP, Arc::clone(reload))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (shutdown, reload);
    }
    Ok(())
}

fn run(
    mut config: Config,
    shutdown: Arc<AtomicBool>,
    reload: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut identity = read_identity(&config.bot.identity_file)?;
    let mut backoff = config.bot.reconnect_min_secs.max(1);
    info!(
        "starting {} on {} (permissions {})",
        config.bot.nickname,
        config.bot.address,
        config.permission_mode()
    );

    while !shutdown.load(Ordering::SeqCst) {
        match run_session(&mut config, &mut identity, &shutdown, &reload) {
            Ok(Outcome::Shutdown) => break,
            Ok(Outcome::Disconnected { stable }) => {
                if stable {
                    backoff = config.bot.reconnect_min_secs.max(1);
                }
                warn!("session ended; reconnecting in {}s", backoff);
                if sleep_interruptible(backoff_with_jitter(backoff), &shutdown) {
                    break;
                }
                backoff = (backoff * 2).min(config.bot.reconnect_max_secs.max(1));
            }
            Err(error) => {
                error!("session failed: {error}");
                if sleep_interruptible(backoff_with_jitter(backoff), &shutdown) {
                    break;
                }
                backoff = (backoff * 2).min(config.bot.reconnect_max_secs.max(1));
            }
        }
    }

    info!("stopped");
    Ok(())
}

enum Outcome {
    Shutdown,
    Disconnected { stable: bool },
}

fn run_session(
    config: &mut Config,
    identity: &mut String,
    shutdown: &Arc<AtomicBool>,
    reload: &Arc<AtomicBool>,
) -> Result<Outcome, String> {
    let session = LiveSession::connect(config, identity)?;
    let mut bot = BotCore::new(config.clone(), Box::new(session))?;
    info!("connected");

    let deadline = Instant::now() + Duration::from_secs(config.bot.connect_timeout_secs);
    while Instant::now() < deadline {
        if shutdown.load(Ordering::SeqCst) {
            bot.disconnect();
            return Ok(Outcome::Shutdown);
        }
        bot.step(Instant::now());
        if bot.snapshot().connected {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !bot.snapshot().connected {
        bot.disconnect();
        return Err("the session did not come up".to_string());
    }

    if let Some(value) = bot.identity_ts_str() {
        if !value.is_empty() && value != *identity {
            *identity = value;
            if let Err(error) = save_identity(&config.bot.identity_file, identity) {
                warn!("could not save the bot identity: {error}");
            }
        }
    }

    let connected_at = Instant::now();
    let mut disconnected_since = None;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            bot.disconnect();
            thread::sleep(Duration::from_millis(800));
            return Ok(Outcome::Shutdown);
        }
        if reload.swap(false, Ordering::SeqCst) {
            match Config::load(&config.path) {
                Ok(next) => match bot.reload(next.clone()) {
                    Ok(()) => {
                        *config = next;
                        info!("configuration reloaded");
                    }
                    Err(error) => warn!("configuration reload rejected: {error}"),
                },
                Err(error) => warn!("could not reload configuration: {error}"),
            }
        }

        bot.step(Instant::now());
        if bot.snapshot().connected {
            disconnected_since = None;
        } else {
            let since = *disconnected_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= Duration::from_secs(config.bot.disconnect_grace_secs) {
                bot.disconnect();
                return Ok(Outcome::Disconnected {
                    stable: connected_at.elapsed() > Duration::from_secs(30),
                });
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_identity(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.trim().to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

fn save_identity(path: &Path, identity: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    fs::write(path, identity)
        .map_err(|error| format!("could not write {}: {error}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::Permissions::from_mode(0o600);
        fs::set_permissions(path, permissions)
            .map_err(|error| format!("could not protect {}: {error}", path.display()))?;
    }
    Ok(())
}

fn backoff_with_jitter(seconds: u64) -> Duration {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    Duration::from_millis(seconds * 1_000 + u64::from(nanos % 500))
}

fn sleep_interruptible(duration: Duration, shutdown: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if shutdown.load(Ordering::SeqCst) {
            return true;
        }
        thread::sleep(Duration::from_millis(200));
    }
    false
}
